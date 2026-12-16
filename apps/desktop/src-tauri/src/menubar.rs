use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use roost_core::{Project, ProjectId, event::EventKind};
use roost_ipc::{Client, ClientError, VERSION_MISMATCH, workers::ProjectParams};
use serde::Deserialize;
use tauri::{
    App, AppHandle, Emitter, Listener, Manager,
    menu::{Menu, MenuItem, PredefinedMenuItem, Submenu},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tokio::time::timeout;

use crate::{Bridge, feeds::EventStatus};

const NAVIGATE_PROJECT: &str = "roost://navigate-project";
const NAVIGATION_READY: &str = "roost://navigation-ready";
const NAVIGATION_APPLIED: &str = "roost://navigation-applied";
const STATUS_DEADLINE: Duration = Duration::from_secs(1);
const MAX_PROJECT_ITEMS: usize = 12;
const MAX_PROJECTS_PER_REFRESH: usize = 128;

#[derive(Clone, Debug, Deserialize)]
struct Counts {
    desired: u64,
    running: u64,
    unresolved: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct ProjectSummary {
    workers: Counts,
    scheduler: Counts,
}

#[derive(Clone)]
struct ProjectStatus {
    project: Project,
    summary: Option<ProjectSummary>,
}

#[derive(Clone)]
struct ProjectMenuEntry {
    id: ProjectId,
    label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectMenuPosition {
    Project(usize),
    ShowAll,
}

fn project_menu_order(project_count: usize, show_all: bool) -> Vec<ProjectMenuPosition> {
    let mut order = (0..project_count)
        .map(ProjectMenuPosition::Project)
        .collect::<Vec<_>>();
    if show_all {
        order.push(ProjectMenuPosition::ShowAll);
    }
    order
}

struct MenuPresentation {
    daemon: String,
    projects_summary: String,
    services_summary: String,
    helper_connection: String,
    helper_permission: String,
    helper_delivery: String,
    attention: String,
    project_menu_title: String,
    project_menu_enabled: bool,
    projects: Vec<ProjectMenuEntry>,
    show_all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PresentationPhase {
    Updating,
    Final,
}

struct PresentationJob {
    revision: u64,
    phase: PresentationPhase,
    requested_at: std::time::Instant,
    presentation: MenuPresentation,
}

impl PresentationJob {
    fn order(&self) -> (u64, PresentationPhase) {
        (self.revision, self.phase)
    }
}

#[derive(Default)]
struct PresentationQueue {
    pending: Option<PresentationJob>,
    running: bool,
    high_water: Option<(u64, PresentationPhase)>,
}

impl PresentationQueue {
    fn accepts(&self, job: &PresentationJob) -> bool {
        self.high_water
            .is_none_or(|watermark| job.order() > watermark)
    }

    fn enqueue(&mut self, job: PresentationJob) -> Option<bool> {
        if !self.accepts(&job) {
            return None;
        }
        self.high_water = Some(job.order());
        self.pending = Some(job);
        if self.running {
            Some(false)
        } else {
            self.running = true;
            Some(true)
        }
    }

    fn take(&mut self) -> Option<PresentationJob> {
        match self.pending.take() {
            Some(job) => Some(job),
            None => {
                self.running = false;
                None
            }
        }
    }

    fn has_newer(&self, job: &PresentationJob) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.order() > job.order())
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct ServiceTotals {
    workers_running: u64,
    workers_desired: u64,
    schedulers_running: u64,
    schedulers_desired: u64,
    unresolved: u64,
}

#[derive(Clone)]
struct Observation {
    daemon: &'static str,
    projects: Option<Vec<ProjectStatus>>,
    helper_connection: String,
    helper_permission: String,
    helper_delivery: String,
    observed_at: u64,
    stale: bool,
}

impl Observation {
    fn initial() -> Self {
        Self {
            daemon: "Checking",
            projects: None,
            helper_connection: "unknown".into(),
            helper_permission: "unknown".into(),
            helper_delivery: "unknown".into(),
            observed_at: 0,
            stale: false,
        }
    }
}

#[derive(Clone)]
struct MenuItems {
    daemon: MenuItem<tauri::Wry>,
    projects_summary: MenuItem<tauri::Wry>,
    services_summary: MenuItem<tauri::Wry>,
    helper_connection: MenuItem<tauri::Wry>,
    helper_permission: MenuItem<tauri::Wry>,
    helper_delivery: MenuItem<tauri::Wry>,
    attention: MenuItem<tauri::Wry>,
    projects: Submenu<tauri::Wry>,
    show_all: MenuItem<tauri::Wry>,
    project_items: Vec<MenuItem<tauri::Wry>>,
    show_all_attached: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct Navigation {
    project_id: Option<ProjectId>,
    revision: u64,
}

#[derive(Default)]
struct NavigationState {
    listener_ready: bool,
    pending: Option<Navigation>,
}

impl NavigationState {
    fn queue(&mut self, navigation: Navigation) -> bool {
        self.pending = Some(navigation);
        self.listener_ready
    }

    fn ready(&mut self) -> Option<Navigation> {
        self.listener_ready = true;
        self.pending.clone()
    }

    fn acknowledge(&mut self, revision: u64) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.revision == revision)
        {
            self.pending = None;
        }
    }
}

struct TrayState {
    state_dir: PathBuf,
    items: Mutex<MenuItems>,
    observation: Mutex<Observation>,
    revision_gate: Mutex<()>,
    request_revision: AtomicU64,
    request_started: Mutex<(u64, std::time::Instant)>,
    refresh_running: AtomicBool,
    refresh_pending: AtomicBool,
    navigation_revision: AtomicU64,
    navigation: Mutex<NavigationState>,
    presentations: Mutex<PresentationQueue>,
}

impl TrayState {
    fn new(state_dir: PathBuf, items: MenuItems) -> Self {
        Self {
            state_dir,
            items: Mutex::new(items),
            observation: Mutex::new(Observation::initial()),
            revision_gate: Mutex::new(()),
            request_revision: AtomicU64::new(0),
            request_started: Mutex::new((0, std::time::Instant::now())),
            refresh_running: AtomicBool::new(false),
            refresh_pending: AtomicBool::new(false),
            navigation_revision: AtomicU64::new(0),
            navigation: Mutex::new(NavigationState::default()),
            presentations: Mutex::new(PresentationQueue::default()),
        }
    }
}

pub(crate) fn setup(app: &mut App, state_dir: PathBuf) -> tauri::Result<()> {
    let daemon = MenuItem::with_id(
        app,
        "status-daemon",
        "Daemon · Checking",
        false,
        None::<&str>,
    )?;
    let projects_summary = MenuItem::with_id(
        app,
        "status-projects",
        "Projects · Checking",
        false,
        None::<&str>,
    )?;
    let services_summary = MenuItem::with_id(
        app,
        "status-services",
        "Workers and schedulers · Checking",
        false,
        None::<&str>,
    )?;
    let helper_connection = MenuItem::with_id(
        app,
        "status-helper-connection",
        "Notification helper · Unknown",
        false,
        None::<&str>,
    )?;
    let helper_permission = MenuItem::with_id(
        app,
        "status-helper-permission",
        "OS permission · Unknown",
        false,
        None::<&str>,
    )?;
    let helper_delivery = MenuItem::with_id(
        app,
        "status-helper-delivery",
        "Helper delivery · Unknown",
        false,
        None::<&str>,
    )?;
    let attention = MenuItem::with_id(
        app,
        "status-attention",
        "Latest event · Checking",
        false,
        None::<&str>,
    )?;
    let open = MenuItem::with_id(app, "open-roost", "Open Roost", true, None::<&str>)?;
    let show_all = MenuItem::with_id(
        app,
        "show-all-projects",
        "Show All Projects…",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit-roost", "Quit Roost", true, None::<&str>)?;
    let projects = Submenu::with_id(app, "project-navigation", "Projects · Checking", false)?;
    let separator_a = PredefinedMenuItem::separator(app)?;
    let separator_b = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(
        app,
        &[
            &daemon,
            &projects_summary,
            &services_summary,
            &helper_connection,
            &helper_permission,
            &helper_delivery,
            &attention,
            &separator_a,
            &open,
            &projects,
            &separator_b,
            &quit,
        ],
    )?;
    let items = MenuItems {
        daemon,
        projects_summary,
        services_summary,
        helper_connection,
        helper_permission,
        helper_delivery,
        attention,
        projects,
        show_all,
        project_items: Vec::new(),
        show_all_attached: false,
    };
    let state = Arc::new(TrayState::new(state_dir, items));
    app.manage(state.clone());
    let ready_state = state.clone();
    let navigation_app = app.handle().clone();
    app.listen(NAVIGATION_READY, move |_| {
        let pending = ready_state
            .navigation
            .lock()
            .ok()
            .and_then(|mut navigation| navigation.ready());
        if let Some(route) = pending {
            let _ = navigation_app.emit_to("main", NAVIGATE_PROJECT, route);
        }
    });
    let acknowledged_state = state.clone();
    app.listen(NAVIGATION_APPLIED, move |event| {
        #[derive(Deserialize)]
        struct Acknowledgement {
            revision: u64,
        }
        let Ok(acknowledgement) = serde_json::from_str::<Acknowledgement>(event.payload()) else {
            return;
        };
        if let Ok(mut navigation) = acknowledged_state.navigation.lock() {
            navigation.acknowledge(acknowledgement.revision);
        }
    });

    let handle = app.handle().clone();
    let startup_refresh_state = state.clone();
    let image = tauri::image::Image::from_bytes(include_bytes!("../icons/roost-template.png"))?;
    TrayIconBuilder::with_id("roost-status")
        .icon(image)
        .icon_as_template(true)
        .tooltip("Roost")
        .show_menu_on_left_click(true)
        .menu(&menu)
        .on_menu_event(|app, event| handle_menu(app, event.id().as_ref()))
        .on_tray_icon_event(move |_tray, event| {
            let refresh = matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Down,
                    ..
                }
            );
            trace(
                "tray_icon_event",
                Duration::ZERO,
                if refresh { "left_down" } else { "other" },
            );
            if refresh {
                request_refresh(handle.clone(), state.clone(), "menu_open");
            }
        })
        .build(app)?;
    request_refresh(app.handle().clone(), startup_refresh_state, "startup");
    Ok(())
}

fn handle_menu(app: &AppHandle, id: &str) {
    match id {
        "open-roost" => open_window(app, None),
        "show-all-projects" => open_window(app, Some(None)),
        "quit-roost" => {
            if let Some(window) = app.get_webview_window("main") {
                let bridge = window.state::<Bridge>();
                bridge.feeds.set_visible(&window, false);
                bridge.feeds.set_tray_events(false, &window);
            }
            app.exit(0);
        }
        _ => {
            let Some(id) = id
                .strip_prefix("project-")
                .and_then(|id| id.parse::<uuid::Uuid>().ok())
            else {
                return;
            };
            open_window(app, Some(Some(ProjectId(id))));
        }
    }
}

fn open_window(app: &AppHandle, project: Option<Option<ProjectId>>) {
    if reveal_main_window(app).is_some()
        && let Some(project) = project
        && let Some(state) = app.try_state::<Arc<TrayState>>()
    {
        queue_navigation(app, &state, project);
    }
}

/// Reuse the native reveal path so notification activation also restores
/// minimized windows and releases the window's visibility-scoped feed interest.
pub(crate) fn reveal_main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let window = app.get_webview_window("main")?;
    let _ = window.unminimize();
    let _ = window.show();
    window.state::<Bridge>().feeds.set_visible(&window, true);
    let _ = window.set_focus();
    Some(window)
}

fn queue_navigation(app: &AppHandle, state: &TrayState, project_id: Option<ProjectId>) {
    let route = Navigation {
        project_id,
        revision: state.navigation_revision.fetch_add(1, Ordering::AcqRel) + 1,
    };
    let ready = if let Ok(mut navigation) = state.navigation.lock() {
        navigation.queue(route.clone())
    } else {
        false
    };
    if ready
        && app.emit_to("main", NAVIGATE_PROJECT, &route).is_err()
        && let Ok(mut navigation) = state.navigation.lock()
        && navigation
            .pending
            .as_ref()
            .is_some_and(|pending| pending.revision == route.revision)
    {
        navigation.listener_ready = false;
    }
}

fn request_refresh(app: AppHandle, state: Arc<TrayState>, reason: &'static str) {
    let requested_at = std::time::Instant::now();
    let revision = {
        let _gate = state.revision_gate.lock().expect("menu revision gate");
        let revision = state.request_revision.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut started) = state.request_started.lock() {
            *started = (revision, requested_at);
        }
        revision
    };
    trace("menu_refresh_requested", Duration::ZERO, reason);
    state.refresh_pending.store(true, Ordering::Release);
    mark_updating(&app, state.clone(), revision, requested_at);
    if state
        .refresh_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        tauri::async_runtime::spawn(refresh_loop(app, state));
    }
}

async fn refresh_loop(app: AppHandle, state: Arc<TrayState>) {
    loop {
        state.refresh_pending.store(false, Ordering::Release);
        let revision = state.request_revision.load(Ordering::Acquire);
        let result = timeout(STATUS_DEADLINE, read_snapshot(&state.state_dir)).await;
        if revision == state.request_revision.load(Ordering::Acquire) {
            match result {
                Ok(Ok(observation)) => {
                    let projects = observation.projects.as_ref().map_or(0, Vec::len);
                    let summaries = observation.projects.as_ref().map_or(0, |items| {
                        items.iter().filter(|item| item.summary.is_some()).count()
                    });
                    let helper = if observation.helper_connection == "unknown" {
                        "unknown"
                    } else {
                        "known"
                    };
                    apply_observation(
                        &app,
                        state.clone(),
                        revision,
                        observation,
                        request_started(&state, revision),
                    );
                    trace(
                        "menu_status_read",
                        Duration::ZERO,
                        &format!("ok projects={projects} summaries={summaries} helper={helper}"),
                    );
                }
                Ok(Err(fault)) => {
                    mark_failed(
                        &app,
                        state.clone(),
                        revision,
                        fault,
                        request_started(&state, revision),
                    );
                    trace("menu_status_read", Duration::ZERO, "unavailable");
                }
                Err(_) => {
                    mark_failed(
                        &app,
                        state.clone(),
                        revision,
                        RefreshFault::Timeout,
                        request_started(&state, revision),
                    );
                    trace("menu_status_read", Duration::ZERO, "timeout");
                }
            }
        }
        if state.refresh_pending.swap(false, Ordering::AcqRel) {
            continue;
        }
        state.refresh_running.store(false, Ordering::Release);
        if state.refresh_pending.load(Ordering::Acquire)
            && state
                .refresh_running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            continue;
        }
        break;
    }
}

#[derive(Clone, Copy)]
enum RefreshFault {
    Offline,
    Incompatible,
    Unavailable,
    Timeout,
}

async fn read_snapshot(state_dir: &std::path::Path) -> Result<Observation, RefreshFault> {
    let mut client = Client::connect(state_dir)
        .await
        .map_err(|error| match error {
            ClientError::Rpc(ref rpc) if rpc.code == VERSION_MISMATCH => RefreshFault::Incompatible,
            ClientError::Io(ref error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                RefreshFault::Offline
            }
            _ => RefreshFault::Unavailable,
        })?;
    if !client.supports("daemon.status") || !client.supports("project.list") {
        return Err(RefreshFault::Incompatible);
    }
    let status = client
        .status()
        .await
        .map_err(|_| RefreshFault::Unavailable)?;
    let projects = client
        .list_projects()
        .await
        .map_err(|_| RefreshFault::Unavailable)?;
    if projects.len() > MAX_PROJECTS_PER_REFRESH {
        return Err(RefreshFault::Unavailable);
    }
    let mut project_statuses = Vec::with_capacity(projects.len());
    for project in projects {
        let summary = if client.supports("metrics.project.summary") {
            client
                .project_metrics(&ProjectParams { id: project.id })
                .await
                .ok()
                .and_then(|value| serde_json::from_value::<ProjectSummary>(value).ok())
        } else {
            None
        };
        project_statuses.push(ProjectStatus { project, summary });
    }
    let helper = if client.supports("notifications.helper.status") {
        client.notification_status().await.ok()
    } else {
        None
    };
    Ok(Observation {
        daemon: if status.protocol_version == roost_ipc::VERSION {
            "Connected"
        } else {
            "Incompatible"
        },
        projects: Some(project_statuses),
        helper_connection: helper
            .as_ref()
            .and_then(|v| v["connection"].as_str())
            .unwrap_or("unknown")
            .into(),
        helper_permission: helper
            .as_ref()
            .and_then(|v| v["permission"].as_str())
            .unwrap_or("unknown")
            .into(),
        helper_delivery: helper
            .as_ref()
            .and_then(|v| v["delivery"].as_str())
            .unwrap_or("unknown")
            .into(),
        observed_at: roost_core::unix_timestamp(),
        stale: false,
    })
}

fn request_started(state: &TrayState, revision: u64) -> std::time::Instant {
    state
        .request_started
        .lock()
        .map(|started| {
            if started.0 == revision {
                started.1
            } else {
                std::time::Instant::now()
            }
        })
        .unwrap_or_else(|_| std::time::Instant::now())
}

fn mark_updating(
    app: &AppHandle,
    state: Arc<TrayState>,
    revision: u64,
    requested_at: std::time::Instant,
) {
    let mut observation = state.observation.lock().ok().map(|value| value.clone());
    if let Some(observation) = &mut observation {
        observation.stale = true;
        if observation.observed_at == 0 {
            observation.daemon = "Checking";
        }
    }
    if let Some(observation) = observation {
        publish_presentation(
            app,
            state,
            revision,
            PresentationPhase::Updating,
            requested_at,
            observation,
        );
    }
}

fn mark_failed(
    app: &AppHandle,
    state: Arc<TrayState>,
    revision: u64,
    fault: RefreshFault,
    requested_at: std::time::Instant,
) {
    let mut observation = state
        .observation
        .lock()
        .ok()
        .map(|value| value.clone())
        .unwrap_or_else(Observation::initial);
    observation.stale = true;
    observation.daemon = match fault {
        RefreshFault::Offline => "Offline",
        RefreshFault::Incompatible => "Incompatible",
        RefreshFault::Unavailable => "Unavailable",
        RefreshFault::Timeout => "Timed out",
    };
    publish_presentation(
        app,
        state,
        revision,
        PresentationPhase::Final,
        requested_at,
        observation,
    );
}

fn apply_observation(
    app: &AppHandle,
    state: Arc<TrayState>,
    revision: u64,
    observation: Observation,
    requested_at: std::time::Instant,
) {
    publish_presentation(
        app,
        state,
        revision,
        PresentationPhase::Final,
        requested_at,
        observation,
    );
}

fn publish_presentation(
    app: &AppHandle,
    state: Arc<TrayState>,
    revision: u64,
    phase: PresentationPhase,
    requested_at: std::time::Instant,
    observation: Observation,
) {
    let presentation = prepare_presentation(&observation, &event_status(app));
    let job = PresentationJob {
        revision,
        phase,
        requested_at,
        presentation,
    };
    let start = enqueue_presentation_if_current(
        &state.revision_gate,
        &state.request_revision,
        &state.observation,
        &state.presentations,
        revision,
        observation,
        job,
    );
    if start == Some(true) {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || presentation_loop(app, state));
    } else if start.is_none() {
        trace(
            "menu_presentation",
            Duration::ZERO,
            "superseded_before_enqueue",
        );
    }
}

fn enqueue_presentation_if_current(
    revision_gate: &Mutex<()>,
    current_revision: &AtomicU64,
    observation: &Mutex<Observation>,
    presentations: &Mutex<PresentationQueue>,
    revision: u64,
    next: Observation,
    job: PresentationJob,
) -> Option<bool> {
    let Ok(_gate) = revision_gate.lock() else {
        return None;
    };
    if !refresh_revision_matches(revision, current_revision.load(Ordering::Acquire)) {
        return None;
    }
    let Ok(mut queue) = presentations.lock() else {
        return None;
    };
    if !queue.accepts(&job) {
        return None;
    }
    let Ok(mut current) = observation.lock() else {
        return None;
    };
    if !refresh_revision_matches(revision, current_revision.load(Ordering::Acquire)) {
        return None;
    }
    *current = next;
    queue.enqueue(job)
}

fn presentation_loop(app: AppHandle, state: Arc<TrayState>) {
    loop {
        let job = match state.presentations.lock() {
            Ok(mut queue) => queue.take(),
            Err(_) => return,
        };
        let Some(job) = job else { return };
        if !refresh_is_current(&state, job.revision) {
            trace(
                "menu_presentation",
                job.requested_at.elapsed(),
                "superseded_revision",
            );
            continue;
        }
        let has_newer = match state.presentations.lock() {
            Ok(queue) => queue.has_newer(&job),
            Err(_) => {
                trace(
                    "menu_presentation",
                    job.requested_at.elapsed(),
                    "queue_lock_failed",
                );
                continue;
            }
        };
        if has_newer {
            trace(
                "menu_presentation",
                job.requested_at.elapsed(),
                "superseded_order",
            );
            continue;
        }
        let Ok(mut items) = state.items.lock().map(|items| items.clone()) else {
            trace(
                "menu_presentation",
                job.requested_at.elapsed(),
                "item_lock_failed",
            );
            return;
        };
        // Native Tauri menu calls dispatch synchronously to the main thread.
        // No coordinator, observation, queue, or item-registry lock is held here.
        if !refresh_is_current(&state, job.revision) {
            trace(
                "menu_presentation",
                job.requested_at.elapsed(),
                "superseded_revision",
            );
            continue;
        }
        let applied = apply_presentation(&app, &mut items, job.presentation);
        if let Ok(mut current) = state.items.lock() {
            *current = items;
        } else {
            trace(
                "menu_presentation",
                job.requested_at.elapsed(),
                "item_registry_lock_failed",
            );
            continue;
        }
        if job.phase == PresentationPhase::Final {
            trace(
                "menu_status_refresh",
                job.requested_at.elapsed(),
                if applied {
                    "presentation_applied"
                } else {
                    "presentation_partial_error"
                },
            );
        }
    }
}

fn refresh_is_current(state: &TrayState, revision: u64) -> bool {
    refresh_revision_matches(revision, state.request_revision.load(Ordering::Acquire))
}

fn refresh_revision_matches(revision: u64, current: u64) -> bool {
    revision == current
}

fn event_status(app: &AppHandle) -> EventStatus {
    app.try_state::<Bridge>()
        .map(|bridge| bridge.feeds.event_status())
        .unwrap_or(EventStatus {
            attention: None,
            health: "unavailable",
            current_lineage: None,
            attention_is_current: false,
            lineage_changed: false,
        })
}

fn prepare_presentation(observation: &Observation, event_status: &EventStatus) -> MenuPresentation {
    let stale = observation.stale;
    let freshness = observation_freshness(observation);
    let (projects_summary, services_summary, project_menu_title, project_menu_enabled, projects) =
        match &observation.projects {
            Some(projects) => {
                let totals =
                    aggregate_summaries(projects.iter().map(|project| project.summary.as_ref()));
                let services = totals.map_or_else(
                    || "Workers and schedulers · Unavailable".to_owned(),
                    |totals| {
                        format!(
                            "Workers {}/{} · Schedulers {}/{}{}{}",
                            totals.workers_running,
                            totals.workers_desired,
                            totals.schedulers_running,
                            totals.schedulers_desired,
                            if totals.unresolved > 0 {
                                " · Recovery blocked"
                            } else {
                                ""
                            },
                            if stale { " · Stale" } else { "" }
                        )
                    },
                );
                let menu_entries = project_entries(projects, stale);
                (
                    format!(
                        "Projects · {}{}",
                        projects.len(),
                        if stale { " · Stale" } else { "" }
                    ),
                    services,
                    "Projects".to_owned(),
                    true,
                    menu_entries,
                )
            }
            None => (
                "Projects · Unavailable".to_owned(),
                "Workers and schedulers · Unavailable".to_owned(),
                if observation.observed_at == 0 && observation.daemon == "Checking" {
                    "Projects · Checking".to_owned()
                } else {
                    "Projects · Unavailable".to_owned()
                },
                false,
                Vec::new(),
            ),
        };
    let helper_freshness = if stale {
        " · Stale"
    } else if observation.observed_at == 0 {
        " · Unknown"
    } else {
        ""
    };
    MenuPresentation {
        daemon: format!("Daemon · {} · {freshness}", observation.daemon),
        projects_summary,
        services_summary,
        helper_connection: format!(
            "Notification helper · {}{helper_freshness}",
            helper_connection_label(&observation.helper_connection)
        ),
        helper_permission: format!(
            "OS notification permission · {}{helper_freshness}",
            title(&observation.helper_permission)
        ),
        helper_delivery: format!(
            "Helper delivery · {}{helper_freshness}",
            helper_delivery_label(&observation.helper_delivery)
        ),
        attention: attention_label(event_status, observation),
        project_menu_title,
        project_menu_enabled,
        show_all: observation
            .projects
            .as_ref()
            .is_some_and(|projects| projects.len() > MAX_PROJECT_ITEMS),
        projects,
    }
}

fn attention_label(event_status: &EventStatus, observation: &Observation) -> String {
    if let Some(attention) = &event_status.attention {
        let name = match &observation.projects {
            Some(projects) => projects
                .iter()
                .find(|item| item.project.id == attention.project)
                .map(|item| truncate(&item.project.name, 36))
                .unwrap_or_else(|| "Project no longer registered".into()),
            None => "Project status unavailable".into(),
        };
        let heading = if event_status.attention_is_current {
            "Latest event"
        } else if event_status
            .current_lineage
            .as_ref()
            .is_some_and(|lineage| lineage != &attention.lineage)
        {
            "Earlier event · Previous history"
        } else if event_status.current_lineage.is_none() && event_status.lineage_changed {
            "Earlier event · Current history unknown"
        } else {
            "Earlier event · Not verified as latest"
        };
        let age = roost_core::unix_timestamp().saturating_sub(attention.at);
        let age = if age < 60 {
            format!("{age}s ago")
        } else if age < 3_600 {
            format!("{}m ago", age / 60)
        } else {
            format!("{}h ago", age / 3_600)
        };
        let health = match event_status.health {
            "live" if event_status.attention_is_current => "feed live",
            "connecting" => "feed connecting",
            "catching_up" => "feed catching up",
            "fallback" => "polling fallback",
            "unavailable" => "feed unavailable",
            _ => "feed not current",
        };
        return format!(
            "{heading} · {} · {name} · {age} · {health}",
            event_label(attention.kind)
        );
    }
    match event_status.health {
        "live" => "Latest event · None newer than the baseline".into(),
        "connecting" => "Latest event · Connecting".into(),
        "catching_up" => "Latest event · Catching up".into(),
        "fallback" => "Latest event · Polling fallback".into(),
        _ => "Latest event · Unavailable".into(),
    }
}

fn project_entries(projects: &[ProjectStatus], stale: bool) -> Vec<ProjectMenuEntry> {
    let displayed = projects.iter().take(MAX_PROJECT_ITEMS).collect::<Vec<_>>();
    let normalized = displayed
        .iter()
        .map(|project| normalize_menu_text(&truncate(&project.project.name, 40)))
        .collect::<Vec<_>>();
    let mut counts = HashMap::<String, usize>::new();
    for name in &normalized {
        *counts.entry(name.clone()).or_default() += 1;
    }
    let ids = displayed
        .iter()
        .map(|project| project.project.id)
        .collect::<Vec<_>>();
    let mut labels = displayed
        .iter()
        .zip(&normalized)
        .map(|(project, normalized_name)| {
            let mut name = truncate(&project.project.name, 40);
            if counts.get(normalized_name).copied().unwrap_or(0) > 1 {
                name.push_str(" · ");
                name.push_str(&unique_id_prefix(project.project.id, ids.iter().copied()));
            }
            let status = match &project.summary {
                Some(summary) => format!(
                    " · W {}/{} · S {}/{}{}",
                    summary.workers.running,
                    summary.workers.desired,
                    summary.scheduler.running,
                    summary.scheduler.desired,
                    if stale { " · Stale" } else { "" }
                ),
                None => " · Status unavailable".to_owned(),
            };
            (project.project.id, name, status)
        })
        .collect::<Vec<_>>();
    for _ in 0..=labels.len() {
        let mut duplicates = HashMap::<String, Vec<usize>>::new();
        for (index, (_, name, status)) in labels.iter().enumerate() {
            duplicates
                .entry(format!("{name}{status}"))
                .or_default()
                .push(index);
        }
        let collisions = duplicates
            .values()
            .filter(|indices| indices.len() > 1)
            .cloned()
            .collect::<Vec<_>>();
        if collisions.is_empty() {
            break;
        }
        for indices in collisions {
            for index in indices {
                let id = labels[index].0;
                labels[index].1.push_str(" · ");
                labels[index]
                    .1
                    .push_str(&unique_id_prefix(id, ids.iter().copied()));
            }
        }
    }
    labels
        .into_iter()
        .map(|(id, name, status)| ProjectMenuEntry {
            id,
            label: format!("{name}{status}"),
        })
        .collect()
}

fn normalize_menu_text(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn apply_presentation(
    app: &AppHandle,
    items: &mut MenuItems,
    presentation: MenuPresentation,
) -> bool {
    let mut success = true;
    success &= items.daemon.set_text(presentation.daemon).is_ok();
    success &= items
        .projects_summary
        .set_text(presentation.projects_summary)
        .is_ok();
    success &= items
        .services_summary
        .set_text(presentation.services_summary)
        .is_ok();
    success &= items
        .helper_connection
        .set_text(presentation.helper_connection)
        .is_ok();
    success &= items
        .helper_permission
        .set_text(presentation.helper_permission)
        .is_ok();
    success &= items
        .helper_delivery
        .set_text(presentation.helper_delivery)
        .is_ok();
    success &= items.attention.set_text(presentation.attention).is_ok();
    success &= items
        .projects
        .set_text(presentation.project_menu_title)
        .is_ok();
    success &= items
        .projects
        .set_enabled(presentation.project_menu_enabled)
        .is_ok();
    if items.show_all_attached {
        if items.projects.remove(&items.show_all).is_err() {
            return false;
        }
        items.show_all_attached = false;
    }
    let mut could_not_remove = Vec::new();
    for item in items.project_items.drain(..) {
        if items.projects.remove(&item).is_err() {
            could_not_remove.push(item);
        }
    }
    if !could_not_remove.is_empty() {
        items.project_items = could_not_remove;
        return false;
    }
    let mut next_items = Vec::new();
    if presentation.project_menu_enabled
        && presentation.projects.is_empty()
        && let Ok(empty) = MenuItem::with_id(
            app,
            "projects-empty",
            "No Registered Projects",
            false,
            None::<&str>,
        )
        && items.projects.append(&empty).is_ok()
    {
        next_items.push(empty);
    } else if presentation.project_menu_enabled && presentation.projects.is_empty() {
        success = false;
    }
    for position in project_menu_order(presentation.projects.len(), presentation.show_all) {
        match position {
            ProjectMenuPosition::Project(index) => {
                let project = &presentation.projects[index];
                if let Ok(item) = MenuItem::with_id(
                    app,
                    format!("project-{}", project.id.0),
                    project.label.clone(),
                    true,
                    None::<&str>,
                ) && items.projects.append(&item).is_ok()
                {
                    next_items.push(item);
                } else {
                    success = false;
                }
            }
            ProjectMenuPosition::ShowAll => {
                if items.projects.append(&items.show_all).is_ok() {
                    items.show_all_attached = true;
                } else {
                    success = false;
                }
            }
        }
    }
    items.project_items = next_items;
    success
}

fn aggregate_summaries<'a>(
    mut summaries: impl Iterator<Item = Option<&'a ProjectSummary>>,
) -> Option<ServiceTotals> {
    summaries.try_fold(ServiceTotals::default(), |mut totals, summary| {
        let summary = summary?;
        totals.workers_running = totals
            .workers_running
            .saturating_add(summary.workers.running);
        totals.workers_desired = totals
            .workers_desired
            .saturating_add(summary.workers.desired);
        totals.schedulers_running = totals
            .schedulers_running
            .saturating_add(summary.scheduler.running);
        totals.schedulers_desired = totals
            .schedulers_desired
            .saturating_add(summary.scheduler.desired);
        totals.unresolved = totals
            .unresolved
            .saturating_add(summary.workers.unresolved)
            .saturating_add(summary.scheduler.unresolved);
        Some(totals)
    })
}

fn observation_freshness(observation: &Observation) -> String {
    if observation.observed_at == 0 {
        return "Unknown".into();
    }
    let age = roost_core::unix_timestamp().saturating_sub(observation.observed_at);
    if observation.stale {
        format!("Stale · {age}s old")
    } else {
        format!("Observed {age}s ago")
    }
}

fn helper_connection_label(value: &str) -> &'static str {
    match value {
        "connected" => "Connected",
        "connecting" => "Connecting",
        "disconnected" => "Disconnected",
        "incompatible" => "Incompatible",
        "degraded" => "Degraded",
        "stale" => "Stale",
        _ => "Unknown",
    }
}
fn helper_delivery_label(value: &str) -> &'static str {
    match value {
        "operational" => "Operational",
        "waiting_for_authorization" => "Waiting for authorization",
        "journal_uncertain" => "Needs attention",
        _ => "Unknown",
    }
}
fn title(value: &str) -> String {
    value
        .replace('_', " ")
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().collect::<String>() + chars.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn event_label(kind: EventKind) -> &'static str {
    match kind {
        EventKind::ProcessCrash => "Process failure",
        EventKind::PermanentRecoveryFailure => "Recovery blocked",
        EventKind::ResourceThreshold => "Resource alert",
    }
}
fn truncate(value: &str, max: usize) -> String {
    let normalized = value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let result = chars.by_ref().take(max).collect::<String>();
    if chars.next().is_some() {
        format!("{result}…")
    } else {
        result
    }
}

fn unique_id_prefix(id: ProjectId, peers: impl Iterator<Item = ProjectId>) -> String {
    let id = id.0.simple().to_string();
    let peer_ids = peers
        .map(|peer| peer.0.simple().to_string())
        .filter(|peer| *peer != id)
        .collect::<Vec<_>>();
    let length = (6..=id.len())
        .find(|length| peer_ids.iter().all(|peer| peer[..*length] != id[..*length]))
        .unwrap_or(id.len());
    id[..length].to_owned()
}

fn trace(phase: &str, elapsed: Duration, outcome: &str) {
    if std::env::var_os("ROOST_TRAY_DIAGNOSTICS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        eprintln!(
            "roost_tray {phase} elapsed_ms={} outcome={outcome}",
            elapsed.as_millis()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roost_core::{ConfigOwner, DesiredState, PhpProvider, Revision, WatchRules};

    fn summary(running: u64, desired: u64, unresolved: u64) -> ProjectSummary {
        ProjectSummary {
            workers: Counts {
                running,
                desired,
                unresolved,
            },
            scheduler: Counts {
                running: 1,
                desired: 1,
                unresolved: 0,
            },
        }
    }

    fn project(id: ProjectId, name: String) -> ProjectStatus {
        ProjectStatus {
            project: Project {
                id,
                group_id: None,
                name,
                path: PathBuf::from("/tmp/project"),
                provider: PhpProvider::System,
                php_override: None,
                desired_state: DesiredState::Stopped,
                autostart: false,
                watch_enabled: false,
                watch_rules: WatchRules::default(),
                config_owner: ConfigOwner::Local,
                revision: Revision(1),
            },
            summary: Some(summary(0, 0, 0)),
        }
    }

    #[test]
    fn aggregates_only_complete_project_observations() {
        let first = summary(2, 3, 1);
        let second = summary(1, 4, 0);
        let total = aggregate_summaries([Some(&first), Some(&second)].into_iter()).unwrap();
        assert_eq!(
            total,
            ServiceTotals {
                workers_running: 3,
                workers_desired: 7,
                schedulers_running: 2,
                schedulers_desired: 2,
                unresolved: 1,
            }
        );
        assert!(aggregate_summaries([Some(&first), None].into_iter()).is_none());
        assert_eq!(
            aggregate_summaries(std::iter::empty()).unwrap(),
            ServiceTotals::default()
        );
    }

    #[test]
    fn native_menu_text_is_single_line_and_helper_state_does_not_claim_presentation() {
        assert_eq!(truncate("Alpha\n\tCheckout", 40), "Alpha Checkout");
        assert_eq!(helper_delivery_label("operational"), "Operational");
        assert!(!helper_delivery_label("operational").contains("Presented"));
        assert_eq!(event_label(EventKind::ProcessCrash), "Process failure");
    }

    #[test]
    fn duplicate_project_names_expand_identity_prefix_until_unique() {
        let first =
            ProjectId(uuid::Uuid::parse_str("aaaaaaab-0000-4000-8000-000000000001").unwrap());
        let second =
            ProjectId(uuid::Uuid::parse_str("aaaaaaac-0000-4000-8000-000000000002").unwrap());
        assert_eq!(
            unique_id_prefix(first, [first, second].into_iter()),
            "aaaaaaab"
        );
        assert_eq!(
            unique_id_prefix(second, [first, second].into_iter()),
            "aaaaaaac"
        );
    }

    #[test]
    fn show_all_stays_after_every_project_across_refresh_thresholds() {
        for count in [14, 14, 12, 13, 0] {
            let order = project_menu_order(count.min(MAX_PROJECT_ITEMS), count > MAX_PROJECT_ITEMS);
            if count > MAX_PROJECT_ITEMS {
                assert_eq!(order.last(), Some(&ProjectMenuPosition::ShowAll));
                assert_eq!(
                    order
                        .iter()
                        .filter(|entry| **entry == ProjectMenuPosition::ShowAll)
                        .count(),
                    1
                );
            } else {
                assert!(!order.contains(&ProjectMenuPosition::ShowAll));
            }
        }
    }

    fn presentation_job(revision: u64, phase: PresentationPhase) -> PresentationJob {
        PresentationJob {
            revision,
            phase,
            requested_at: std::time::Instant::now(),
            presentation: MenuPresentation {
                daemon: String::new(),
                projects_summary: String::new(),
                services_summary: String::new(),
                helper_connection: String::new(),
                helper_permission: String::new(),
                helper_delivery: String::new(),
                attention: String::new(),
                project_menu_title: String::new(),
                project_menu_enabled: false,
                projects: Vec::new(),
                show_all: false,
            },
        }
    }

    #[test]
    fn presentation_queue_coalesces_to_latest_revision_and_final_phase() {
        let mut queue = PresentationQueue::default();
        assert!(
            queue
                .enqueue(presentation_job(1, PresentationPhase::Updating))
                .unwrap()
        );
        let active = queue.take().unwrap();
        assert_eq!(active.order(), (1, PresentationPhase::Updating));
        assert!(
            !queue
                .enqueue(presentation_job(1, PresentationPhase::Final))
                .unwrap()
        );
        assert!(
            queue
                .enqueue(presentation_job(1, PresentationPhase::Updating))
                .is_none()
        );
        for revision in 2..=100 {
            assert!(
                !queue
                    .enqueue(presentation_job(revision, PresentationPhase::Updating))
                    .unwrap()
            );
            assert!(
                !queue
                    .enqueue(presentation_job(revision, PresentationPhase::Final))
                    .unwrap()
            );
        }
        assert!(
            queue
                .enqueue(presentation_job(1, PresentationPhase::Final))
                .is_none()
        );
        assert!(queue.has_newer(&active));
        assert_eq!(
            queue.pending.as_ref().unwrap().order(),
            (100, PresentationPhase::Final)
        );
        let latest = queue.take().unwrap();
        assert_eq!(latest.order(), (100, PresentationPhase::Final));
        assert!(queue.take().is_none());
        assert!(!queue.running);
    }

    #[test]
    fn timeout_presentation_is_replaced_by_latest_recovery_result() {
        let mut queue = PresentationQueue::default();
        assert!(
            queue
                .enqueue(presentation_job(4, PresentationPhase::Updating))
                .unwrap()
        );
        let active = queue.take().unwrap();
        assert!(
            !queue
                .enqueue(presentation_job(4, PresentationPhase::Final))
                .unwrap()
        ); // timeout
        assert!(
            !queue
                .enqueue(presentation_job(5, PresentationPhase::Updating))
                .unwrap()
        );
        assert!(
            !queue
                .enqueue(presentation_job(5, PresentationPhase::Final))
                .unwrap()
        ); // recovery
        assert!(queue.has_newer(&active));
        let recovery = queue.take().unwrap();
        assert_eq!(recovery.order(), (5, PresentationPhase::Final));
    }

    #[test]
    fn attention_lineage_notice_does_not_mislabel_matching_attention_as_old() {
        let project_id = ProjectId(uuid::Uuid::new_v4());
        let observation = Observation {
            daemon: "Connected",
            projects: Some(vec![project(project_id, "Billing".into())]),
            helper_connection: "unknown".into(),
            helper_permission: "unknown".into(),
            helper_delivery: "unknown".into(),
            observed_at: 100,
            stale: false,
        };
        let mut status = EventStatus {
            attention: Some(crate::feeds::RecentAttention {
                project: project_id,
                kind: EventKind::ProcessCrash,
                at: 95,
                lineage: "new-lineage".into(),
                activation_generation: 2,
            }),
            health: "fallback",
            current_lineage: Some("new-lineage".into()),
            attention_is_current: false,
            lineage_changed: true,
        };
        assert!(
            attention_label(&status, &observation)
                .starts_with("Earlier event · Not verified as latest")
        );
        status.current_lineage = None;
        assert!(
            attention_label(&status, &observation)
                .starts_with("Earlier event · Current history unknown")
        );
        status.current_lineage = Some("prior-lineage".into());
        assert!(
            attention_label(&status, &observation).starts_with("Earlier event · Previous history")
        );
    }

    #[test]
    fn displayed_project_labels_disambiguate_normalized_and_truncated_collisions() {
        let first = ProjectId(uuid::Uuid::new_v4());
        let second = ProjectId(uuid::Uuid::new_v4());
        let third = ProjectId(uuid::Uuid::new_v4());
        let fourth = ProjectId(uuid::Uuid::new_v4());
        let projects = vec![
            project(first, format!("{}-first", "A".repeat(40))),
            project(second, format!("{}-second", "A".repeat(40))),
            project(third, "Billing\n Service".into()),
            project(fourth, "Billing   Service".into()),
        ];
        let labels = project_entries(&projects, false)
            .into_iter()
            .map(|entry| entry.label)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(labels.len(), projects.len());
    }

    #[test]
    fn navigation_keeps_only_latest_pending_and_only_matching_ack_clears_it() {
        let mut state = NavigationState::default();
        let first = Navigation {
            project_id: Some(ProjectId(uuid::Uuid::new_v4())),
            revision: 1,
        };
        let latest = Navigation {
            project_id: Some(ProjectId(uuid::Uuid::new_v4())),
            revision: 2,
        };
        assert!(!state.queue(first));
        assert!(!state.queue(latest.clone()));
        assert_eq!(state.pending.as_ref().unwrap().revision, 2);
        assert_eq!(state.ready().unwrap().revision, 2);
        state.acknowledge(1);
        assert_eq!(state.pending.as_ref().unwrap().revision, 2);
        state.acknowledge(2);
        assert!(state.pending.is_none());
    }

    #[test]
    fn attention_label_does_not_call_historical_events_latest_during_recovery() {
        let project_id = ProjectId(uuid::Uuid::new_v4());
        let observation = Observation {
            daemon: "Connected",
            projects: Some(vec![project(project_id, "Billing".into())]),
            helper_connection: "unknown".into(),
            helper_permission: "unknown".into(),
            helper_delivery: "unknown".into(),
            observed_at: 100,
            stale: false,
        };
        let status = EventStatus {
            attention: Some(crate::feeds::RecentAttention {
                project: project_id,
                kind: EventKind::ProcessCrash,
                at: 95,
                lineage: "old-lineage".into(),
                activation_generation: 1,
            }),
            health: "catching_up",
            current_lineage: Some("new-lineage".into()),
            attention_is_current: false,
            lineage_changed: true,
        };
        let label = attention_label(&status, &observation);
        assert!(label.starts_with("Earlier event · Previous history"));
        assert!(label.contains("feed catching up"));
        assert!(!label.starts_with("Latest event · Process failure"));
    }

    #[test]
    fn stale_refresh_revisions_are_rejected_at_menu_application_boundary() {
        assert!(!refresh_revision_matches(6, 7));
        assert!(refresh_revision_matches(7, 7));
    }

    #[test]
    fn displaced_observation_cannot_overwrite_the_newer_cached_snapshot() {
        let current_revision = AtomicU64::new(8);
        let gate = Mutex::new(());
        let cached = Mutex::new(Observation::initial());
        let stale = Observation {
            daemon: "Offline",
            projects: None,
            helper_connection: "unknown".into(),
            helper_permission: "unknown".into(),
            helper_delivery: "unknown".into(),
            observed_at: 1,
            stale: true,
        };
        assert!(
            enqueue_presentation_if_current(
                &gate,
                &current_revision,
                &cached,
                &Mutex::new(PresentationQueue::default()),
                7,
                stale,
                presentation_job(7, PresentationPhase::Final)
            )
            .is_none()
        );
        assert_eq!(cached.lock().unwrap().daemon, "Checking");
    }

    fn observation(daemon: &'static str) -> Observation {
        Observation {
            daemon,
            projects: None,
            helper_connection: "unknown".into(),
            helper_permission: "unknown".into(),
            helper_delivery: "unknown".into(),
            observed_at: 10,
            stale: daemon != "Connected",
        }
    }

    #[test]
    fn late_updating_cannot_regress_cache_after_final_is_taken() {
        let revision = AtomicU64::new(3);
        let gate = Mutex::new(());
        let cache = Mutex::new(Observation::initial());
        let queue = Mutex::new(PresentationQueue::default());
        assert_eq!(
            enqueue_presentation_if_current(
                &gate,
                &revision,
                &cache,
                &queue,
                3,
                observation("Connected"),
                presentation_job(3, PresentationPhase::Final)
            ),
            Some(true)
        );
        assert_eq!(
            queue.lock().unwrap().take().unwrap().order(),
            (3, PresentationPhase::Final)
        );
        assert!(
            enqueue_presentation_if_current(
                &gate,
                &revision,
                &cache,
                &queue,
                3,
                observation("Checking"),
                presentation_job(3, PresentationPhase::Updating)
            )
            .is_none()
        );
        assert_eq!(cache.lock().unwrap().daemon, "Connected");
        assert!(queue.lock().unwrap().pending.is_none());
    }

    #[test]
    fn late_updating_cannot_regress_cache_after_final_is_applied_and_idle() {
        let revision = AtomicU64::new(9);
        let gate = Mutex::new(());
        let cache = Mutex::new(Observation::initial());
        let queue = Mutex::new(PresentationQueue::default());
        assert_eq!(
            enqueue_presentation_if_current(
                &gate,
                &revision,
                &cache,
                &queue,
                9,
                observation("Connected"),
                presentation_job(9, PresentationPhase::Final)
            ),
            Some(true)
        );
        assert_eq!(
            queue.lock().unwrap().take().unwrap().order(),
            (9, PresentationPhase::Final)
        );
        assert!(queue.lock().unwrap().take().is_none()); // applied; presenter idle
        assert!(
            enqueue_presentation_if_current(
                &gate,
                &revision,
                &cache,
                &queue,
                9,
                observation("Checking"),
                presentation_job(9, PresentationPhase::Updating)
            )
            .is_none()
        );
        assert_eq!(cache.lock().unwrap().daemon, "Connected");
        assert!(queue.lock().unwrap().pending.is_none());
        assert_eq!(
            queue.lock().unwrap().high_water,
            Some((9, PresentationPhase::Final))
        );
    }
}
