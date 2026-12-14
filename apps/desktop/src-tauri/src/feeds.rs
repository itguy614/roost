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
    seen: u64,
}

#[derive(Default)]
struct Lane {
    scope: Option<ProjectId>,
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
        Some(Change {
            project: self.activation?.project,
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

    fn activate(&mut self, index: usize, project: Option<ProjectId>) {
        if self.lanes[index].activation.map(|active| active.project) == project {
            return;
        }
        let generation = self.serial();
        let lane = &mut self.lanes[index];
        if project.is_some() && lane.scope != project {
            *lane = Lane {
                scope: project,
                ..Lane::default()
            };
        }
        lane.activation = project.map(|project| Activation {
            project,
            generation,
        });
        lane.health = Health::Connecting;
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
        for (index, interest) in [interests.events, interests.metrics]
            .into_iter()
            .enumerate()
        {
            let project = interest
                .filter(|interest| interest.references > 0)
                .map(|interest| interest.project);
            self.activate(index, project);
        }
        true
    }

    fn set_visible(&mut self, visible: bool) -> Option<Visibility> {
        if self.visibility.visible == visible {
            return None;
        }
        self.visibility.visible = visible;
        self.visibility.epoch += 1;
        if !visible {
            for index in 0..self.lanes.len() {
                self.activate(index, None);
            }
            let generation = self.serial();
            self.logs.activate(None, generation);
            // A stalled webview may still have the previous notification queued.
            // Keep that ticket until the webview drains it.
        }
        Some(self.visibility)
    }

    fn apply(
        &mut self,
        family: Family,
        active: Activation,
        update: impl FnOnce(&mut Lane) -> bool,
    ) -> bool {
        let revision = self.serial();
        let lane = &mut self.lanes[family.index()];
        if lane.activation != Some(active) {
            return false;
        }
        let before = (lane.health, lane.notice.clone());
        let dirty = update(lane);
        if dirty {
            lane.dirty = revision;
        }
        dirty || before != (lane.health, lane.notice.clone())
    }

    fn ticket(&mut self) -> Option<u64> {
        if !self.listener_ready || self.outstanding.is_some() {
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
        self.set_visible(window, visibility::is_visible(window));
        Ok(())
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
        update: impl FnOnce(&mut Lane) -> bool,
    ) {
        let mut state = self.state.lock().expect("feed coordinator lock");
        if state.apply(family, active, update) {
            self.notify(window, &mut state);
        }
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
        assert!(!state.apply(Family::Metrics, initial, |_| panic!(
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
            assert!(state.apply(Family::Metrics, active, |lane| {
                lane.checkpoint = Some(Checkpoint {
                    cursor: format!("opaque-{n}"),
                    lineage: "lineage".into(),
                    event_scan_pending: false,
                    seen: n,
                });
                true
            }));
            assert!(state.ticket().is_none());
        }
        let first = state.drain(ticket).unwrap().metrics.unwrap().revision;
        assert_eq!(state.lanes[1].checkpoint.as_ref().unwrap().seen, 200);
        assert!(state.apply(Family::Metrics, active, |_| true));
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
        let visibility_ticket = state.ticket().unwrap();
        assert!(!state.accept(hidden.epoch, 2, metrics(project, 1)));
        let replay = state.drain(ticket).unwrap();
        assert!(!replay.visibility.visible);
        assert!(replay.metrics.is_none());
        assert_eq!(state.outstanding, Some(visibility_ticket));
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
        state.apply(Family::Metrics, first, |lane| {
            lane.checkpoint = Some(Checkpoint {
                cursor: "keep".into(),
                lineage: "lineage".into(),
                event_scan_pending: false,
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
