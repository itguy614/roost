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
    App, AppHandle, Emitter, Manager,
    menu::{Menu, MenuItem, PredefinedMenuItem, Submenu},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tokio::time::timeout;

use crate::Bridge;

const NAVIGATE_PROJECT: &str = "roost://navigate-project";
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
    project_labels: Vec<String>,
    show_all_attached: bool,
}

struct TrayState {
    state_dir: PathBuf,
    items: Mutex<MenuItems>,
    observation: Mutex<Observation>,
    request_revision: AtomicU64,
    refresh_running: AtomicBool,
    refresh_pending: AtomicBool,
    navigation_revision: AtomicU64,
}

impl TrayState {
    fn new(state_dir: PathBuf, items: MenuItems) -> Self {
        Self {
            state_dir,
            items: Mutex::new(items),
            observation: Mutex::new(Observation::initial()),
            request_revision: AtomicU64::new(0),
            refresh_running: AtomicBool::new(false),
            refresh_pending: AtomicBool::new(false),
            navigation_revision: AtomicU64::new(0),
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
        project_labels: Vec::new(),
        show_all_attached: false,
    };
    let state = Arc::new(TrayState::new(state_dir, items));
    app.manage(state.clone());

    let handle = app.handle().clone();
    let image = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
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
                request_refresh(handle.clone(), state.clone());
            }
        })
        .build(app)?;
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
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        window.state::<Bridge>().feeds.set_visible(&window, true);
        let _ = window.set_focus();
        if let Some(project) = project {
            let revision = app
                .try_state::<Arc<TrayState>>()
                .map(|state| state.navigation_revision.fetch_add(1, Ordering::AcqRel) + 1)
                .unwrap_or_default();
            let _ = app.emit_to(
                "main",
                NAVIGATE_PROJECT,
                Navigation {
                    project_id: project,
                    revision,
                },
            );
        }
    }
}

#[derive(Clone, serde::Serialize)]
struct Navigation {
    project_id: Option<ProjectId>,
    revision: u64,
}

fn request_refresh(app: AppHandle, state: Arc<TrayState>) {
    state.request_revision.fetch_add(1, Ordering::AcqRel);
    trace("menu_refresh_requested", Duration::ZERO, "left_click");
    state.refresh_pending.store(true, Ordering::Release);
    mark_updating(&app, &state);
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
        let started = std::time::Instant::now();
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
                    apply_observation(&app, &state, observation);
                    trace(
                        "menu_status_refresh",
                        started.elapsed(),
                        &format!("ok projects={projects} summaries={summaries} helper={helper}"),
                    );
                }
                Ok(Err(fault)) => {
                    mark_failed(&app, &state, fault);
                    trace("menu_status_refresh", started.elapsed(), "unavailable");
                }
                Err(_) => {
                    mark_failed(&app, &state, RefreshFault::Timeout);
                    trace("menu_status_refresh", started.elapsed(), "timeout");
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

fn mark_updating(app: &AppHandle, state: &TrayState) {
    let mut observation = state.observation.lock().ok().map(|value| value.clone());
    if let Some(observation) = &mut observation {
        observation.stale = true;
        if observation.observed_at == 0 {
            observation.daemon = "Checking";
        }
    }
    if let (Some(observation), Ok(items)) = (observation, state.items.lock()) {
        let (attention, feed_health) = event_status(app);
        apply_labels(&items, &observation, attention, feed_health);
        mark_project_items_stale(&items, true);
    }
}

fn mark_failed(app: &AppHandle, state: &TrayState, fault: RefreshFault) {
    if let Ok(mut observation) = state.observation.lock() {
        observation.stale = true;
        observation.daemon = match fault {
            RefreshFault::Offline => "Offline",
            RefreshFault::Incompatible => "Incompatible",
            RefreshFault::Unavailable => "Unavailable",
            RefreshFault::Timeout => "Timed out",
        };
        if let Ok(items) = state.items.lock() {
            let (attention, feed_health) = event_status(app);
            apply_labels(&items, &observation, attention, feed_health);
            mark_project_items_stale(&items, true);
        }
    }
}

fn apply_observation(app: &AppHandle, state: &TrayState, observation: Observation) {
    if let Ok(mut current) = state.observation.lock() {
        *current = observation;
        if let Ok(mut items) = state.items.lock() {
            let (attention, feed_health) = event_status(app);
            apply_labels(&items, &current, attention, feed_health);
            replace_project_items(app, &mut items, &current);
        }
    }
}

fn event_status(app: &AppHandle) -> (Option<(ProjectId, EventKind, u64)>, &'static str) {
    app.try_state::<Bridge>()
        .map(|bridge| {
            (
                bridge.feeds.event_attention(),
                bridge.feeds.event_feed_health(),
            )
        })
        .unwrap_or((None, "unavailable"))
}

fn apply_labels(
    items: &MenuItems,
    observation: &Observation,
    attention: Option<(ProjectId, EventKind, u64)>,
    feed_health: &str,
) {
    let stale = observation.stale;
    let freshness = observation_freshness(observation);
    let _ = items
        .daemon
        .set_text(format!("Daemon · {} · {freshness}", observation.daemon));
    match &observation.projects {
        Some(projects) => {
            let _ = items.projects_summary.set_text(format!(
                "Projects · {}{}",
                projects.len(),
                if stale { " · Stale" } else { "" }
            ));
            if let Some(totals) =
                aggregate_summaries(projects.iter().map(|project| project.summary.as_ref()))
            {
                let _ = items.services_summary.set_text(format!(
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
                ));
            } else {
                let _ = items
                    .services_summary
                    .set_text("Workers and schedulers · Unavailable");
            }
        }
        None => {
            let _ = items.projects_summary.set_text("Projects · Unavailable");
            let _ = items
                .services_summary
                .set_text("Workers and schedulers · Unavailable");
            let project_state = if observation.observed_at == 0 && observation.daemon == "Checking"
            {
                "Projects · Checking"
            } else {
                "Projects · Unavailable"
            };
            let _ = items.projects.set_text(project_state);
            let _ = items.projects.set_enabled(false);
        }
    }
    let helper_freshness = if stale {
        " · Stale"
    } else if observation.observed_at == 0 {
        " · Unknown"
    } else {
        ""
    };
    let _ = items.helper_connection.set_text(format!(
        "Notification helper · {}{helper_freshness}",
        helper_connection_label(&observation.helper_connection)
    ));
    let _ = items.helper_permission.set_text(format!(
        "OS notification permission · {}{helper_freshness}",
        title(&observation.helper_permission)
    ));
    let _ = items.helper_delivery.set_text(format!(
        "Helper delivery · {}{helper_freshness}",
        helper_delivery_label(&observation.helper_delivery)
    ));
    let attention_label = attention
        .map(|(project, kind, _)| {
            let name = match &observation.projects {
                Some(projects) => projects
                    .iter()
                    .find(|item| item.project.id == project)
                    .map(|item| truncate(&item.project.name, 36))
                    .unwrap_or_else(|| "Project no longer registered".into()),
                None => "Project status unavailable".into(),
            };
            format!("Latest event · {} · {}", event_label(kind), name)
        })
        .unwrap_or_else(|| match feed_health {
            "live" => "Latest event · None newer than the baseline".into(),
            "connecting" => "Latest event · Connecting".into(),
            "catching_up" => "Latest event · Catching up".into(),
            "fallback" => "Latest event · Polling fallback".into(),
            _ => "Latest event · Unavailable".into(),
        });
    let _ = items.attention.set_text(attention_label);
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

fn replace_project_items(app: &AppHandle, items: &mut MenuItems, observation: &Observation) {
    for item in &items.project_items {
        let _ = items.projects.remove(item);
    }
    // At most one bounded set of current project entries is mounted in AppKit.
    let mut next = Vec::new();
    let mut next_labels = Vec::new();
    if let Some(projects) = &observation.projects {
        let _ = items.projects.set_enabled(true);
        let _ = items.projects.set_text("Projects");
        if projects.is_empty()
            && let Ok(empty) = MenuItem::with_id(
                app,
                "projects-empty",
                "No Registered Projects",
                false,
                None::<&str>,
            )
            && items.projects.append(&empty).is_ok()
        {
            next.push(empty);
            next_labels.push("No Registered Projects".into());
        }
        let duplicates =
            projects
                .iter()
                .fold(HashMap::<&str, usize>::new(), |mut counts, project| {
                    *counts.entry(&project.project.name).or_default() += 1;
                    counts
                });
        for project in projects.iter().take(MAX_PROJECT_ITEMS) {
            let suffix = if duplicates
                .get(project.project.name.as_str())
                .copied()
                .unwrap_or(0)
                > 1
            {
                let peers = projects
                    .iter()
                    .filter(|peer| peer.project.name == project.project.name)
                    .map(|peer| peer.project.id);
                format!(" · {}", unique_id_prefix(project.project.id, peers))
            } else {
                String::new()
            };
            let (name, status) = match &project.summary {
                Some(summary) => (
                    truncate(&project.project.name, 40),
                    format!(
                        " · W {}/{} · S {}/{}{}",
                        summary.workers.running,
                        summary.workers.desired,
                        summary.scheduler.running,
                        summary.scheduler.desired,
                        if observation.stale { " · Stale" } else { "" }
                    ),
                ),
                None => (
                    truncate(&project.project.name, 40),
                    " · Status unavailable".to_owned(),
                ),
            };
            let item = match MenuItem::with_id(
                app,
                format!("project-{}", project.project.id.0),
                format!("{name}{suffix}{status}"),
                true,
                None::<&str>,
            ) {
                Ok(item) => item,
                Err(_) => continue,
            };
            if items.projects.append(&item).is_ok() {
                next_labels.push(format!("{name}{suffix}{status}"));
                next.push(item);
            }
        }
        let should_show_all = projects.len() > MAX_PROJECT_ITEMS;
        if should_show_all
            && !items.show_all_attached
            && items.projects.append(&items.show_all).is_ok()
        {
            items.show_all_attached = true;
        }
        if !should_show_all
            && items.show_all_attached
            && items.projects.remove(&items.show_all).is_ok()
        {
            items.show_all_attached = false;
        }
    } else {
        let _ = items.projects.set_text("Projects · Unavailable");
        let _ = items.projects.set_enabled(false);
    }
    items.project_items = next;
    items.project_labels = next_labels;
}

fn mark_project_items_stale(items: &MenuItems, stale: bool) {
    for (item, label) in items.project_items.iter().zip(&items.project_labels) {
        let text = if stale && !label.ends_with(" · Stale") {
            format!("{label} · Stale")
        } else {
            label.clone()
        };
        let _ = item.set_text(text);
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
        .find(|length| {
            peer_ids
                .iter()
                .all(|peer| peer[..*length] != id[..*length])
        })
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
        let first = ProjectId(uuid::Uuid::parse_str("aaaaaaab-0000-4000-8000-000000000001").unwrap());
        let second = ProjectId(uuid::Uuid::parse_str("aaaaaaac-0000-4000-8000-000000000002").unwrap());
        assert_eq!(unique_id_prefix(first, [first, second].into_iter()), "aaaaaaab");
        assert_eq!(unique_id_prefix(second, [first, second].into_iter()), "aaaaaaac");
    }
}
