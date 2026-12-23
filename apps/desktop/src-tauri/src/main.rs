mod dashboard;
mod diagnostics;
mod feeds;
mod group_ops;
mod menubar;
mod notification_routes;
mod onboarding;
mod portable_config;
mod project_ops;

use std::path::PathBuf;

use serde::Serialize;
use tauri::{Manager, RunEvent, Theme, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::Mutex;

const WINDOW_VISIBLE: &str = "roost://window-visible";

struct Bridge {
    state_dir: PathBuf,
    active: Mutex<()>,
    diagnostics: Mutex<()>,
    feeds: feeds::Coordinator,
    operation: Mutex<Operations>,
}

#[derive(Default)]
struct Operations {
    prepared: Option<project_ops::PreparedLaunch>,
    last: Option<Pending>,
}

enum Pending {
    Project(project_ops::WireAction),
    Group(group_ops::Request),
    Setup(onboarding::SetupRequest),
}

impl Pending {
    fn key(&self) -> uuid::Uuid {
        match self {
            Self::Project(request) => request.key(),
            Self::Group(request) => request.key(),
            Self::Setup(request) => request.key(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum BridgeError {
    Offline,
    Disconnected,
    Incompatible,
    Unsupported,
    Timeout,
    AccessDenied,
    InvalidResponse,
    NotFound,
    HistoryExpired {
        retention_floor: u64,
        recovery_cursor: String,
    },
    HistoryLineageChanged,
    Unavailable,
    Busy,
}

#[tauri::command]
async fn dashboard_snapshot(
    bridge: tauri::State<'_, Bridge>,
    page: u32,
    selected_id: Option<roost_core::ProjectId>,
    group_id: Option<roost_core::GroupId>,
) -> Result<dashboard::Dashboard, BridgeError> {
    bridge.feeds.trace("dashboard_read");
    let _active = bridge.active.try_lock().map_err(|_| BridgeError::Busy)?;
    dashboard::read_view(&bridge.state_dir, page, selected_id, group_id).await
}

/// Read-only service observations. This does not launch, stop, register, or
/// mutate the daemon or any user setting.
#[tauri::command]
async fn service_status(
    bridge: tauri::State<'_, Bridge>,
) -> Result<roost_service::ServiceSnapshot, &'static str> {
    Ok(roost_service::inspect(&bridge.state_dir).await)
}

#[tauri::command]
async fn choose_project_directory(app: tauri::AppHandle) -> Result<Option<PathBuf>, BridgeError> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Add Laravel project")
        .pick_folder(move |path| {
            let _ = send.send(path);
        });
    receive
        .await
        .map_err(|_| BridgeError::Unavailable)?
        .map(|path| path.into_path().map_err(|_| BridgeError::Unavailable))
        .transpose()
}

#[tauri::command]
async fn resolve_project_php(
    bridge: tauri::State<'_, Bridge>,
    id: roost_core::ProjectId,
    provider: Option<roost_core::PhpProvider>,
) -> Result<uuid::Uuid, BridgeError> {
    let mut ops = bridge.operation.try_lock().map_err(|_| BridgeError::Busy)?;
    let prepared = project_ops::prepare(&bridge.state_dir, id, provider).await?;
    let ticket = prepared.ticket();
    ops.prepared = Some(prepared);
    Ok(ticket)
}

#[tauri::command]
async fn discover_project_queues(
    bridge: tauri::State<'_, Bridge>,
    id: roost_core::ProjectId,
    provider: Option<roost_core::PhpProvider>,
) -> Result<project_ops::Discovery, BridgeError> {
    let _active = bridge.operation.try_lock().map_err(|_| BridgeError::Busy)?;
    project_ops::discover(&bridge.state_dir, id, provider).await
}

#[tauri::command]
async fn check_project_php(
    bridge: tauri::State<'_, Bridge>,
    params: roost_ipc::projects::CheckPhpParams,
) -> Result<roost_ipc::projects::PhpCheck, &'static str> {
    let _active = bridge.operation.try_lock().map_err(|_| "busy")?;
    project_ops::check_php(&bridge.state_dir, &params).await
}

#[tauri::command]
async fn project_action(
    bridge: tauri::State<'_, Bridge>,
    action: project_ops::Action,
    key: uuid::Uuid,
) -> Result<project_ops::Receipt, project_ops::ActionError> {
    let mut ops =
        bridge
            .operation
            .try_lock()
            .map_err(|_| project_ops::ActionError::Connection {
                fault: BridgeError::Busy,
            })?;
    if ops.last.as_ref().is_some_and(|last| last.key() == key) {
        return Err(project_ops::ActionError::Uncertain);
    }
    let request = project_ops::WireAction::new(action, key, ops.prepared.as_ref())?;
    let result = request.submit(&bridge.state_dir).await;
    ops.last = Some(Pending::Project(request));
    result
}

#[tauri::command]
async fn reconcile_project_action(
    bridge: tauri::State<'_, Bridge>,
    key: uuid::Uuid,
    discard: bool,
) -> Result<Option<project_ops::Receipt>, project_ops::ActionError> {
    let mut ops =
        bridge
            .operation
            .try_lock()
            .map_err(|_| project_ops::ActionError::Connection {
                fault: BridgeError::Busy,
            })?;
    let Some(Pending::Project(request)) = ops.last.as_ref().filter(|last| last.key() == key) else {
        return Ok(None);
    };
    if discard {
        ops.last = None;
        return Ok(None);
    }
    request.recover(&bridge.state_dir).await
}

#[tauri::command]
async fn group_action(
    bridge: tauri::State<'_, Bridge>,
    action: group_ops::Action,
    key: uuid::Uuid,
) -> Result<group_ops::Receipt, project_ops::ActionError> {
    let mut ops =
        bridge
            .operation
            .try_lock()
            .map_err(|_| project_ops::ActionError::Connection {
                fault: BridgeError::Busy,
            })?;
    if ops.last.as_ref().is_some_and(|last| last.key() == key) {
        return Err(project_ops::ActionError::Uncertain);
    }
    let mut request = group_ops::Request::prepare(&bridge.state_dir, action, key).await?;
    let result = request.submit(&bridge.state_dir).await;
    ops.last = Some(Pending::Group(request));
    result
}

#[tauri::command]
async fn reconcile_group_action(
    bridge: tauri::State<'_, Bridge>,
    key: uuid::Uuid,
    discard: bool,
) -> Result<Option<group_ops::Receipt>, project_ops::ActionError> {
    let mut ops =
        bridge
            .operation
            .try_lock()
            .map_err(|_| project_ops::ActionError::Connection {
                fault: BridgeError::Busy,
            })?;
    let Some(Pending::Group(request)) = ops.last.as_ref().filter(|last| last.key() == key) else {
        return Ok(None);
    };
    if discard {
        ops.last = None;
        return Ok(None);
    }
    request.recover(&bridge.state_dir).await
}

fn main() {
    let state_dir = std::env::var_os("ROOST_DESKTOP_STATE_DIR")
        .map(PathBuf::from)
        .map_or_else(roost_ipc::state_dir, Ok)
        .expect("Roost requires an absolute state directory");
    assert!(
        state_dir.is_absolute(),
        "Roost requires an absolute state directory"
    );
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_deep_link::init())
        .manage(Bridge {
            state_dir,
            active: Mutex::new(()),
            diagnostics: Mutex::new(()),
            feeds: feeds::Coordinator::default(),
            operation: Mutex::new(Operations::default()),
        })
        .setup(|app| {
            // Apply an app-local appearance for visual smoke runs. System appearance is the default.
            let appearance = match std::env::var("ROOST_DESKTOP_APPEARANCE").as_deref() {
                Ok("light") => Some(Theme::Light),
                Ok("dark") => Some(Theme::Dark),
                _ => None,
            };
            let state_dir = app.state::<Bridge>().state_dir.clone();
            if let Some(window) = app.get_webview_window("main") {
                window.set_theme(appearance)?;
                let bridge = app.state::<Bridge>();
                bridge.feeds.setup(&window, state_dir.clone())?;
            }
            menubar::setup(app, state_dir)?;
            notification_routes::NotificationRoutes::setup(
                app,
                app.state::<Bridge>().state_dir.clone(),
            )?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            service_status,
            dashboard_snapshot,
            diagnostics::project_diagnostics,
            feeds::diagnostic_feed_visibility,
            feeds::diagnostic_feed_interests,
            feeds::diagnostic_feed_drain,
            feeds::logs::diagnostic_log_acknowledge,
            choose_project_directory,
            onboarding::inspect_project_setup,
            onboarding::discover_project_setup,
            onboarding::review_project_setup,
            onboarding::finish_project_setup,
            onboarding::reconcile_project_setup,
            onboarding::project_setup_services,
            onboarding::start_project_setup_service,
            resolve_project_php,
            discover_project_queues,
            check_project_php,
            portable_config::read_portable_config,
            portable_config::review_portable_config,
            portable_config::export_portable_config,
            notification_routes::notification_route_frontend_ready,
            project_action,
            reconcile_project_action,
            group_action,
            reconcile_group_action,
            notification_routes::notification_route_dismiss,
            notification_routes::notification_route_retry
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if let Some(main) = window.app_handle().get_webview_window(window.label()) {
                    window.state::<Bridge>().feeds.set_visible(&main, false);
                }
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("could not start the Roost desktop");
    app.run(|app, event| match event {
        RunEvent::Reopen { .. } => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                window.state::<Bridge>().feeds.set_visible(&window, true);
                let _ = window.set_focus();
            }
        }
        RunEvent::ExitRequested { .. } => {
            if let Some(window) = app.get_webview_window("main") {
                let bridge = window.state::<Bridge>();
                bridge.feeds.set_visible(&window, false);
                bridge.feeds.set_tray_events(false, &window);
            }
        }
        _ => {}
    });
}
