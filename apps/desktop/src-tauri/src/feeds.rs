//! Window-scoped durable feed invalidation. Canonical reads use diagnostics.rs.
pub(crate) mod logs;
mod transport;
mod visibility;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use roost_core::ProjectId;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, WebviewWindow};
use tokio::sync::watch;

use crate::Bridge;

const CHANGED: &str = "roost://diagnostic-feed-changed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Events,
    Metrics,
}

impl Family {
    fn index(self) -> usize {
        match self {
            Self::Events => 0,
            Self::Metrics => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Activation {
    project: ProjectId,
    generation: u64,
    global: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Visibility {
    visible: bool,
    epoch: u64,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Interest {
    project: ProjectId,
    references: u16,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interests {
    events: Option<Interest>,
    metrics: Option<Interest>,
    logs: Option<logs::Interest>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Health {
    #[default]
    Connecting,
    Live,
    CatchingUp,
    Fallback,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Notice {
    Retention {
        pruned_through: String,
        earliest_at: Option<u64>,
    },
    Lineage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Checkpoint {
    cursor: String,
    lineage: String,
    event_scan_pending: bool,
    baseline_pending: bool,
    seen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentAttention {
    pub(crate) project: ProjectId,
    pub(crate) kind: roost_core::event::EventKind,
    pub(crate) at: u64,
    pub(crate) lineage: String,
    pub(crate) activation_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventStatus {
    pub(crate) attention: Option<RecentAttention>,
    pub(crate) health: &'static str,
    pub(crate) current_lineage: Option<String>,
    pub(crate) attention_is_current: bool,
    pub(crate) lineage_changed: bool,
}

#[derive(Default)]
struct Lane {
    scope: Option<ProjectId>,
    scope_global: bool,
    presentation_project: Option<ProjectId>,
    activation: Option<Activation>,
    checkpoint: Option<Checkpoint>,
    retained_start: bool,
    health: Health,
    notice: Option<Notice>,
    dirty: u64,
    lineage_epoch: u64,
}

#[derive(Serialize)]
struct Change {
    project: ProjectId,
    health: Health,
    notice: Option<Notice>,
    revision: u64,
    lineage_epoch: u64,
}

impl Lane {
    fn change(&self) -> Option<Change> {
        let active = self.activation?;
        Some(Change {
            project: self.presentation_project.unwrap_or(active.project),
            health: self.health,
            notice: self.notice.clone(),
            revision: self.dirty,
            lineage_epoch: self.lineage_epoch,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct Changes {
    visibility: Visibility,
    interest_revision: u64,
    events: Option<Change>,
    metrics: Option<Change>,
    logs: Option<logs::Change>,
}

struct State {
    lanes: [Lane; 2],
    window_event_project: Option<ProjectId>,
    tray_events: bool,
    recent_attention: Option<RecentAttention>,
    logs: logs::Lane,
    visibility: Visibility,
    frontend_revision: u64,
    serial: u64,
    outstanding: Option<u64>,
    last_drained: Option<u64>,
    listener_ready: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            lanes: [Lane::default(), Lane::default()],
            window_event_project: None,
            tray_events: false,
            recent_attention: None,
            logs: logs::Lane::default(),
            visibility: Visibility {
                visible: true,
                epoch: 1,
            },
            frontend_revision: 0,
            serial: 0,
            outstanding: None,
            last_drained: None,
            listener_ready: false,
        }
    }
}

impl State {
    fn serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    fn activate(&mut self, index: usize, project: Option<ProjectId>, global: bool) {
        if self.lanes[index]
            .activation
            .is_some_and(|active| Some(active.project) == project && active.global == global)
            || (self.lanes[index].activation.is_none() && project.is_none())
        {
            return;
        }
        let generation = self.serial();
        let lane = &mut self.lanes[index];
        if project.is_some()
            && ((!global && (lane.scope != project || lane.scope_global))
                || (global && !lane.scope_global))
        {
            *lane = Lane {
                scope: project,
                scope_global: global,
                ..Lane::default()
            };
        }
        if global {
            lane.scope_global = true;
        } else if project.is_some() {
            lane.scope = project;
            lane.scope_global = false;
        }
        lane.activation = project.map(|project| Activation {
            project,
            generation,
            global,
        });
        lane.health = Health::Connecting;
    }

    fn activate_events(&mut self) {
        let project = if self.tray_events {
            // The wire scope is global while tray interest exists. Keep this
            // transport key stable as the selected window project changes.
            Some(ProjectId(uuid::Uuid::nil()))
        } else {
            self.window_event_project
        };
        self.activate(Family::Events.index(), project, self.tray_events);
        self.lanes[Family::Events.index()].presentation_project = self.window_event_project;
    }

    fn accept(&mut self, epoch: u64, revision: u64, interests: Interests) -> bool {
        if !self.visibility.visible
            || epoch != self.visibility.epoch
            || revision <= self.frontend_revision
        {
            return false;
        }
        self.frontend_revision = revision;
        let generation = self.serial();
        self.logs.activate(interests.logs, generation);
        self.window_event_project = interests
            .events
            .filter(|interest| interest.references > 0)
            .map(|interest| interest.project);
        self.activate_events();
        let metric_project = interests
            .metrics
            .filter(|interest| interest.references > 0)
            .map(|interest| interest.project);
        self.activate(Family::Metrics.index(), metric_project, false);
        true
    }

    fn set_visible(&mut self, visible: bool) -> Option<Visibility> {
        if self.visibility.visible == visible {
            return None;
        }
        self.visibility.visible = visible;
        self.visibility.epoch += 1;
        if !visible {
            self.window_event_project = None;
            self.activate_events();
            self.activate(Family::Metrics.index(), None, false);
            let generation = self.serial();
            self.logs.activate(None, generation);
            // A stalled webview may still have the previous notification queued.
            // Keep that ticket until the webview drains it.
        }
        Some(self.visibility)
    }

    fn set_tray_events(&mut self, active: bool) -> bool {
        if self.tray_events == active {
            return false;
        }
        self.tray_events = active;
        self.activate_events();
        true
    }

    fn apply(
        &mut self,
        family: Family,
        active: Activation,
        attention: Option<(roost_core::event::Event, String)>,
        update: impl FnOnce(&mut Lane) -> bool,
    ) -> bool {
        let revision = self.serial();
        let lane = &mut self.lanes[family.index()];
        if lane.activation != Some(active) {
            return false;
        }
        if self.tray_events
            && family == Family::Events
            && let Some((event, lineage)) = attention
        {
            self.recent_attention = Some(RecentAttention {
                project: event.project_id,
                kind: event.kind,
                at: event.at,
                lineage,
                activation_generation: active.generation,
            });
        }
        let before = (lane.health, lane.notice.clone());
        let dirty = update(lane);
        if dirty {
            lane.dirty = revision;
        }
        dirty || before != (lane.health, lane.notice.clone())
    }

    fn ticket(&mut self) -> Option<u64> {
        if !self.listener_ready || !self.visibility.visible || self.outstanding.is_some() {
            return None;
        }
        let ticket = self.serial();
        self.outstanding = Some(ticket);
        Some(ticket)
    }

    fn drain(&mut self, ticket: u64) -> Option<Changes> {
        if self.outstanding == Some(ticket) {
            self.outstanding = None;
            self.last_drained = Some(ticket);
        } else if self.last_drained != Some(ticket) {
            return None;
        }
        // An executed drain can lose its reply. Replaying the last drained
        // ticket returns current metadata without acknowledging a newer ticket.
        Some(Changes {
            visibility: self.visibility,
            interest_revision: self.frontend_revision,
            events: self.lanes[0].change(),
            metrics: self.lanes[1].change(),
            logs: self.logs.change(),
        })
    }

    fn event_status(&self) -> EventStatus {
        let lane = &self.lanes[Family::Events.index()];
        let health = health_name(lane.health);
        let current_lineage = lane
            .checkpoint
            .as_ref()
            .map(|checkpoint| checkpoint.lineage.clone());
        let attention = self.recent_attention.clone();
        let attention_is_current = attention.as_ref().is_some_and(|attention| {
            lane.activation
                .is_some_and(|active| active.generation == attention.activation_generation)
                && lane.health == Health::Live
                && current_lineage.as_deref() == Some(attention.lineage.as_str())
        });
        EventStatus {
            attention,
            health,
            current_lineage,
            attention_is_current,
            lineage_changed: matches!(lane.notice, Some(Notice::Lineage)),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Coordinator {
    state: Arc<Mutex<State>>,
    activations: watch::Sender<[Option<Activation>; 2]>,
    log_signal: watch::Sender<Option<logs::Activation>>,
    log_acknowledged: watch::Sender<u64>,
    trace: bool,
}

impl Default for Coordinator {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            activations: watch::Sender::new([None, None]),
            log_signal: watch::Sender::new(None),
            log_acknowledged: watch::Sender::new(0),
            trace: std::env::var_os("ROOST_DESKTOP_FEED_DIAGNOSTICS").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        }
    }
}

fn health_name(health: Health) -> &'static str {
    match health {
        Health::Connecting => "connecting",
        Health::Live => "live",
        Health::CatchingUp => "catching_up",
        Health::Fallback => "fallback",
        Health::Unavailable => "unavailable",
    }
}

impl Coordinator {
    pub(crate) fn setup(&self, window: &WebviewWindow, dir: PathBuf) -> tauri::Result<()> {
        visibility::observe(window)?;
        for family in [Family::Events, Family::Metrics] {
            tauri::async_runtime::spawn(transport::run(
                self.clone(),
                window.clone(),
                dir.clone(),
                family,
                self.activations.subscribe(),
            ));
        }
        tauri::async_runtime::spawn(logs::run(
            self.clone(),
            window.clone(),
            dir,
            self.log_signal.subscribe(),
        ));
        self.set_tray_events(true, window);
        self.set_visible(window, visibility::is_visible(window));
        Ok(())
    }

    pub(crate) fn set_tray_events(&self, active: bool, window: &WebviewWindow) {
        let mut state = self.state.lock().expect("feed coordinator lock");
        if state.set_tray_events(active) {
            self.publish_activations(&state);
            self.notify(window, &mut state);
        }
    }

    pub(crate) fn event_status(&self) -> EventStatus {
        self.state.lock().map_or(
            EventStatus {
                attention: None,
                health: "unavailable",
                current_lineage: None,
                attention_is_current: false,
                lineage_changed: false,
            },
            |state| state.event_status(),
        )
    }

    fn publish_activations(&self, state: &State) {
        self.log_signal.send_replace(state.logs.activation);
        self.activations
            .send_replace([state.lanes[0].activation, state.lanes[1].activation]);
    }

    pub(crate) fn set_visible(&self, window: &WebviewWindow, visible: bool) {
        {
            let mut state = self.state.lock().expect("feed coordinator lock");
            if state.set_visible(visible).is_none() {
                return;
            }
            self.trace(if visible {
                "window_visible"
            } else {
                "window_hidden"
            });
            self.publish_activations(&state);
            self.notify(window, &mut state);
        }
        let _ = window.emit_to(window.label(), crate::WINDOW_VISIBLE, visible);
    }

    fn notify(&self, window: &WebviewWindow, state: &mut State) {
        if let Some(ticket) = state.ticket() {
            if window.emit_to(window.label(), CHANGED, ticket).is_err() {
                state.outstanding = None;
            } else {
                self.trace("bridge_notification outstanding=1");
            }
        }
    }

    pub(super) fn trace(&self, message: &str) {
        if self.trace {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros();
            eprintln!("roost_feed {stamp} {message}");
        }
    }

    fn apply(
        &self,
        window: &WebviewWindow,
        family: Family,
        active: Activation,
        attention: Option<(roost_core::event::Event, String)>,
        update: impl FnOnce(&mut Lane) -> bool,
    ) {
        let mut state = self.state.lock().expect("feed coordinator lock");
        if state.apply(family, active, attention, update) {
            self.notify(window, &mut state);
        }
    }

    fn event_presentation_project(&self, active: Activation) -> Option<ProjectId> {
        let state = self.state.lock().ok()?;
        (state.lanes[Family::Events.index()].activation == Some(active)).then(|| {
            if active.global {
                state.window_event_project
            } else {
                Some(active.project)
            }
        })?
    }
}

#[tauri::command]
pub(crate) fn diagnostic_feed_visibility(
    window: WebviewWindow,
    bridge: tauri::State<'_, Bridge>,
) -> Visibility {
    if !visibility::is_visible(&window) {
        bridge.feeds.set_visible(&window, false);
    }
    let mut state = bridge.feeds.state.lock().expect("feed coordinator lock");
    state.listener_ready = true;
    state.visibility
}

#[tauri::command]
pub(crate) fn diagnostic_feed_interests(
    window: WebviewWindow,
    bridge: tauri::State<'_, Bridge>,
    epoch: u64,
    revision: u64,
    interests: Interests,
) {
    if !visibility::is_visible(&window) {
        bridge.feeds.set_visible(&window, false);
    }
    let coordinator = &bridge.feeds;
    let mut state = coordinator.state.lock().expect("feed coordinator lock");
    if state.accept(epoch, revision, interests) {
        coordinator.publish_activations(&state);
        coordinator.notify(&window, &mut state);
    }
}

#[tauri::command]
pub(crate) fn diagnostic_feed_drain(
    bridge: tauri::State<'_, Bridge>,
    ticket: u64,
) -> Option<Changes> {
    bridge
        .feeds
        .state
        .lock()
        .expect("feed coordinator lock")
        .drain(ticket)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(project: ProjectId, references: u16) -> Interests {
        Interests {
            metrics: Some(Interest {
                project,
                references,
            }),
            events: None,
            logs: None,
        }
    }

    fn events(project: ProjectId, references: u16) -> Interests {
        Interests {
            metrics: None,
            events: Some(Interest {
                project,
                references,
            }),
            logs: None,
        }
    }

    #[test]
    fn tray_and_window_share_one_global_event_activation_and_keep_its_checkpoint() {
        let mut state = State::default();
        let project = ProjectId(uuid::Uuid::new_v4());
        let other_project = ProjectId(uuid::Uuid::new_v4());
        state.set_tray_events(true);
        let global = state.lanes[Family::Events.index()].activation.unwrap();
        assert!(global.global);
        assert_eq!(global.project, ProjectId(uuid::Uuid::nil()));
        state.lanes[0].checkpoint = Some(Checkpoint {
            cursor: "global-cursor".into(),
            lineage: "lineage".into(),
            event_scan_pending: false,
            baseline_pending: false,
            seen: 3,
        });
        assert!(state.accept(1, 1, events(project, 1)));
        let with_window = state.lanes[0].activation.unwrap();
        assert!(with_window.global);
        assert_eq!(with_window, global);
        assert_eq!(state.lanes[0].presentation_project, Some(project));
        assert_eq!(
            state.lanes[0].checkpoint.as_ref().unwrap().cursor,
            "global-cursor"
        );
        assert!(state.accept(1, 2, events(other_project, 1)));
        assert_eq!(state.lanes[0].activation, Some(global));
        assert_eq!(state.lanes[0].presentation_project, Some(other_project));
        assert_eq!(
            state.lanes[0].checkpoint.as_ref().unwrap().cursor,
            "global-cursor"
        );
        assert!(state.set_visible(false).is_some());
        let tray_only = state.lanes[0].activation.unwrap();
        assert!(tray_only.global);
        assert_eq!(tray_only, global);
        assert_eq!(state.lanes[0].presentation_project, None);
        assert_eq!(
            state.lanes[0].checkpoint.as_ref().unwrap().cursor,
            "global-cursor"
        );
    }

    #[test]
    fn recent_attention_is_current_only_for_healthy_matching_lineage_and_activation() {
        let mut state = State::default();
        let project = ProjectId(uuid::Uuid::new_v4());
        state.set_tray_events(true);
        let active = state.lanes[0].activation.unwrap();
        let event = roost_core::event::Event {
            id: uuid::Uuid::new_v4(),
            project_id: project,
            profile_id: uuid::Uuid::new_v4(),
            slot: 0,
            process_kind: roost_core::metrics::ProcessKind::Worker,
            kind: roost_core::event::EventKind::ProcessCrash,
            at: 100,
            crash_id: None,
            actions_suppressed: false,
        };
        assert!(state.apply(
            Family::Events,
            active,
            Some((event.clone(), "lineage-a".into())),
            |lane| {
                lane.checkpoint = Some(Checkpoint {
                    cursor: "cursor".into(),
                    lineage: "lineage-a".into(),
                    event_scan_pending: false,
                    baseline_pending: false,
                    seen: 1,
                });
                lane.health = Health::Live;
                true
            }
        ));
        assert!(state.event_status().attention_is_current);

        state.lanes[0].health = Health::Unavailable;
        assert!(!state.event_status().attention_is_current);
        assert!(state.event_status().attention.is_some());
        state.lanes[0].health = Health::CatchingUp;
        assert!(!state.event_status().attention_is_current);
        state.lanes[0].health = Health::Live;
        state.lanes[0].checkpoint.as_mut().unwrap().lineage = "lineage-b".into();
        assert!(!state.event_status().attention_is_current);
        assert_eq!(state.event_status().attention.unwrap().lineage, "lineage-a");

        let new_lineage = "lineage-b".to_owned();
        state.lanes[0].notice = Some(Notice::Lineage);
        state.lanes[0].health = Health::Fallback;
        assert!(state.apply(
            Family::Events,
            active,
            Some((event.clone(), new_lineage.clone())),
            |lane| {
                lane.checkpoint = Some(Checkpoint {
                    cursor: "cursor-b".into(),
                    lineage: new_lineage,
                    event_scan_pending: false,
                    baseline_pending: false,
                    seen: 2,
                });
                true
            }
        ));
        let status = state.event_status();
        assert_eq!(status.attention.unwrap().lineage, "lineage-b");
        assert!(!status.attention_is_current);
        assert!(status.lineage_changed);

        state.set_tray_events(false);
        state.set_tray_events(true);
        state.lanes[0].checkpoint = Some(Checkpoint {
            cursor: "new-cursor".into(),
            lineage: "lineage-a".into(),
            event_scan_pending: false,
            baseline_pending: false,
            seen: 1,
        });
        state.lanes[0].health = Health::Live;
        assert!(!state.event_status().attention_is_current);
    }

    #[test]
    fn hiding_releases_window_metrics_but_tray_quit_releases_the_last_event_feed() {
        let mut state = State::default();
        let project = ProjectId(uuid::Uuid::new_v4());
        state.set_tray_events(true);
        assert!(state.accept(1, 1, events(project, 1)));
        assert!(state.accept(1, 2, metrics(project, 1)));
        assert!(state.lanes[Family::Events.index()].activation.is_some());
        assert!(state.lanes[Family::Metrics.index()].activation.is_some());

        assert!(state.set_visible(false).is_some());
        assert!(state.lanes[Family::Events.index()].activation.is_some());
        assert!(state.lanes[Family::Metrics.index()].activation.is_none());

        assert!(state.set_tray_events(false));
        assert!(state.lanes[Family::Events.index()].activation.is_none());
        assert!(!state.accept(2, 3, events(project, 1)));
    }

    #[test]
    fn changing_from_tray_global_to_window_scope_clears_incompatible_checkpoint() {
        let mut state = State::default();
        let project = ProjectId(uuid::Uuid::new_v4());
        state.set_tray_events(true);
        state.lanes[0].checkpoint = Some(Checkpoint {
            cursor: "global-cursor".into(),
            lineage: "lineage".into(),
            event_scan_pending: false,
            baseline_pending: false,
            seen: 3,
        });
        state.set_tray_events(false);
        assert!(state.lanes[0].activation.is_none());
        assert!(state.accept(1, 1, events(project, 1)));
        assert!(
            state.lanes[0]
                .activation
                .is_some_and(|activation| !activation.global)
        );
        assert!(state.lanes[0].checkpoint.is_none());
    }

    #[test]
    fn reference_counts_share_activation_and_late_registrations_cannot_restore_it() {
        let mut state = State::default();
        let a = ProjectId(uuid::Uuid::new_v4());
        let b = ProjectId(uuid::Uuid::new_v4());
        assert!(state.accept(1, 1, metrics(a, 2)));
        let initial = state.lanes[1].activation.unwrap();
        assert!(state.accept(1, 2, metrics(a, 1)));
        assert_eq!(state.lanes[1].activation, Some(initial));
        assert!(state.accept(1, 4, metrics(b, 1)));
        let replacement = state.lanes[1].activation.unwrap();
        assert_ne!(initial, replacement);
        assert!(!state.accept(1, 3, metrics(a, 1)));
        assert!(!state.apply(Family::Metrics, initial, None, |_| panic!(
            "displaced reader still active"
        )));
        let hidden = state.set_visible(false).unwrap();
        assert!(state.lanes[1].activation.is_none());
        assert!(!state.accept(hidden.epoch, 5, metrics(a, 1)));
        let reopened = state.set_visible(true).unwrap();
        assert!(!state.accept(1, 6, metrics(a, 1)));
        assert!(state.accept(reopened.epoch, 7, metrics(b, 1)));
        assert_ne!(state.lanes[1].activation, Some(replacement));
        assert!(state.accept(reopened.epoch, 8, Interests::default()));
        assert!(state.lanes[1].activation.is_none());
    }

    #[test]
    fn stalled_webview_gets_one_ticket_and_drain_keeps_newer_applied_work() {
        let mut state = State {
            listener_ready: true,
            ..State::default()
        };
        let project = ProjectId(uuid::Uuid::new_v4());
        state.accept(1, 1, metrics(project, 1));
        let active = state.lanes[1].activation.unwrap();
        let ticket = state.ticket().unwrap();
        for n in 1..=200 {
            assert!(state.apply(Family::Metrics, active, None, |lane| {
                lane.checkpoint = Some(Checkpoint {
                    cursor: format!("opaque-{n}"),
                    lineage: "lineage".into(),
                    event_scan_pending: false,
                    baseline_pending: false,
                    seen: n,
                });
                true
            }));
            assert!(state.ticket().is_none());
        }
        let first = state.drain(ticket).unwrap().metrics.unwrap().revision;
        assert_eq!(state.lanes[1].checkpoint.as_ref().unwrap().seen, 200);
        assert!(state.apply(Family::Metrics, active, None, |_| true));
        let second = state.ticket().unwrap();
        assert!(state.drain(ticket).unwrap().metrics.unwrap().revision > first);
        assert_eq!(state.outstanding, Some(second));
        assert!(state.drain(second).unwrap().metrics.unwrap().revision > first);
        assert!(state.drain(ticket).is_none());
        assert!(state.lanes[1].checkpoint.is_some());
    }

    #[test]
    fn replay_recovers_lost_replies_without_changing_activation_or_reissuing_a_ticket() {
        let mut state = State {
            listener_ready: true,
            ..State::default()
        };
        let project = ProjectId(uuid::Uuid::new_v4());
        assert!(state.accept(1, 1, metrics(project, 1)));
        let active = state.lanes[1].activation.unwrap();
        let ticket = state.ticket().unwrap();
        assert!(!state.accept(1, 1, metrics(project, 1)));
        assert_eq!(state.lanes[1].activation, Some(active));
        assert!(state.ticket().is_none());

        let first = state.drain(ticket).unwrap();
        let replay = state.drain(ticket).unwrap();
        assert_eq!(first.interest_revision, replay.interest_revision);
        assert_eq!(
            first.metrics.unwrap().revision,
            replay.metrics.unwrap().revision
        );
        assert!(state.outstanding.is_none());

        let hidden = state.set_visible(false).unwrap();
        assert!(state.ticket().is_none());
        assert!(!state.accept(hidden.epoch, 2, metrics(project, 1)));
        let replay = state.drain(ticket).unwrap();
        assert!(!replay.visibility.visible);
        assert!(replay.metrics.is_none());
        assert!(state.outstanding.is_none());
    }

    #[test]
    fn hidden_preserves_undrained_ticket_and_same_scope_checkpoint() {
        let mut state = State {
            listener_ready: true,
            ..State::default()
        };
        let project = ProjectId(uuid::Uuid::new_v4());
        state.accept(1, 1, metrics(project, 1));
        let first = state.lanes[1].activation.unwrap();
        state.apply(Family::Metrics, first, None, |lane| {
            lane.checkpoint = Some(Checkpoint {
                cursor: "keep".into(),
                lineage: "lineage".into(),
                event_scan_pending: false,
                baseline_pending: false,
                seen: 10,
            });
            true
        });
        let ticket = state.ticket().unwrap();
        state.set_visible(false);
        assert!(state.ticket().is_none());
        let shown = state.set_visible(true).unwrap();
        state.accept(shown.epoch, 2, metrics(project, 1));
        assert!(state.ticket().is_none());
        assert_eq!(
            state.drain(ticket).unwrap().metrics.unwrap().project,
            project
        );
        assert_eq!(state.lanes[1].checkpoint.as_ref().unwrap().cursor, "keep");
        state.accept(shown.epoch, 3, metrics(ProjectId(uuid::Uuid::new_v4()), 1));
        assert!(state.lanes[1].checkpoint.is_none());
    }
}
