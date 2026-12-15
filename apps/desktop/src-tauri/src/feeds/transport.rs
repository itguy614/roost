use std::{path::Path, time::Duration};

use roost_core::event::{Event, EventKind};
use roost_ipc::{
    Client, ClientError, IO_TIMEOUT, RpcError,
    events::EventHistoryParams,
    metrics::Resolution,
    subscriptions::{EventScope, FeedMessage, MetricScope, Phase, Position, Record, Subscription},
};
use serde::Deserialize;
use tauri::WebviewWindow;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};

use super::{Activation, Checkpoint, Coordinator, Family, Health, Notice};

const MIN_RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(30);
const PAGE_LIMIT: u32 = 64;
const TURN: usize = 4;

pub(super) async fn run(
    coordinator: Coordinator,
    window: WebviewWindow,
    dir: std::path::PathBuf,
    family: Family,
    mut activations: watch::Receiver<[Option<Activation>; 2]>,
) {
    loop {
        let activation = activations.borrow_and_update()[family.index()];
        if let Some(active) = activation {
            let feed = Feed {
                coordinator: &coordinator,
                window: &window,
                dir: &dir,
                family,
                active,
            };
            // Cancellation drops an owned read future and closes the socket
            // before this family opens its next connection.
            tokio::select! {
                biased;
                _ = activations.wait_for(|set| set[family.index()] != Some(active)) => {}
                () = feed.follow() => {}
            }
        } else if activations.changed().await.is_err() {
            return;
        }
    }
}

struct Feed<'a> {
    coordinator: &'a Coordinator,
    window: &'a WebviewWindow,
    dir: &'a Path,
    family: Family,
    active: Activation,
}

impl Feed<'_> {
    fn local(&self) -> (Option<Checkpoint>, bool) {
        let state = self
            .coordinator
            .state
            .lock()
            .expect("feed coordinator lock");
        let lane = &state.lanes[self.family.index()];
        (lane.checkpoint.clone(), lane.retained_start)
    }

    fn apply(
        &self,
        checkpoint: Checkpoint,
        dirty: bool,
        health: Option<Health>,
        attention: Option<Event>,
    ) {
        let attention = attention.map(|event| (event, checkpoint.lineage.clone()));
        self.coordinator
            .apply(self.window, self.family, self.active, attention, |lane| {
                lane.checkpoint = Some(checkpoint);
                lane.retained_start = false;
                if let Some(health) = health {
                    lane.health = health;
                }
                dirty
            });
    }

    fn health(&self, health: Health) {
        self.coordinator
            .apply(self.window, self.family, self.active, None, |lane| {
                lane.health = health;
                false
            });
    }

    fn recover_boundary(&self, error: &RpcError) -> bool {
        let Some(data) = error.data.as_ref() else {
            return false;
        };
        match data["kind"].as_str() {
            Some("cursor_lineage_changed") => {
                self.coordinator
                    .apply(self.window, self.family, self.active, None, |lane| {
                        lane.checkpoint = None;
                        lane.retained_start = true;
                        lane.notice = Some(Notice::Lineage);
                        lane.lineage_epoch += 1;
                        lane.health = Health::CatchingUp;
                        true
                    });
            }
            Some("cursor_expired") => {
                let (Some(token), Some(pruned_through)) = (
                    data["recovery_cursor"].as_str(),
                    data["pruned_through"].as_str(),
                ) else {
                    return false;
                };
                if token.is_empty() || token.len() > 1024 || sequence(pruned_through).is_none() {
                    return false;
                }
                self.coordinator
                    .apply(self.window, self.family, self.active, None, |lane| {
                        let Some(checkpoint) = &mut lane.checkpoint else {
                            return false;
                        };
                        checkpoint.cursor = token.to_owned();
                        checkpoint.event_scan_pending = false;
                        checkpoint.baseline_pending = false;
                        lane.notice = Some(Notice::Retention {
                            pruned_through: pruned_through.to_owned(),
                            earliest_at: data["earliest_retained"]["at"].as_u64(),
                        });
                        lane.health = Health::CatchingUp;
                        true
                    });
            }
            _ => return false,
        }
        true
    }

    fn metric_scope(&self) -> MetricScope {
        MetricScope::Process {
            project_id: self.active.project,
            profile_id: None,
            resolution: Resolution::Raw,
        }
    }

    async fn push(
        &self,
        checkpoint: Option<Checkpoint>,
        retained: bool,
        live: &mut bool,
    ) -> Result<(), ClientError> {
        let position = match &checkpoint {
            Some(checkpoint) => resume(checkpoint),
            None if retained => Position::Retained,
            None => Position::Latest,
        };
        self.coordinator
            .trace(&format!("{} subscribe_attempt", family_name(self.family)));
        let mut subscription = match self.family {
            Family::Events => {
                Subscription::events(
                    self.dir,
                    EventScope {
                        project_id: if self.active.global {
                            None
                        } else {
                            Some(self.active.project)
                        },
                    },
                    position,
                )
                .await?
            }
            Family::Metrics => {
                Subscription::metrics(self.dir, self.metric_scope(), position).await?
            }
        };
        let _socket = SocketTrace::opened(self.coordinator, self.family);
        let ack = subscription.acknowledgement();
        let lineage = ack.lineage.clone();
        if checkpoint
            .as_ref()
            .is_some_and(|checkpoint| checkpoint.lineage != lineage)
        {
            return Err(lineage_error());
        }
        let mut seen = checkpoint.as_ref().map_or(0, |point| point.seen);
        if sequence(&ack.replay_through).is_some_and(|watermark| watermark > seen) {
            self.health(Health::CatchingUp);
        }
        if checkpoint.is_none() {
            // Apply the deliberately chosen anchor. The handoff, not this
            // ACK, invalidates the canonical baseline.
            self.apply(
                Checkpoint {
                    cursor: ack.next_cursor.clone(),
                    lineage: lineage.clone(),
                    event_scan_pending: false,
                    baseline_pending: false,
                    seen,
                },
                false,
                None,
                None,
            );
        }
        loop {
            let message = subscription.next().await?;
            self.coordinator
                .trace(&format!("{} frame", family_name(self.family)));
            match message {
                FeedMessage::Data {
                    phase,
                    items,
                    next_cursor,
                    ..
                } => {
                    let handoff = phase == Phase::Live && !*live;
                    let effects = apply_records(
                        self.family,
                        (!self.active.global).then_some(self.active.project),
                        self.coordinator.event_presentation_project(self.active),
                        true,
                        items,
                        &mut seen,
                    )?;
                    let dirty = effects.dirty || handoff;
                    *live |= handoff;
                    self.apply(
                        Checkpoint {
                            cursor: next_cursor,
                            lineage: lineage.clone(),
                            event_scan_pending: false,
                            baseline_pending: false,
                            seen,
                        },
                        dirty,
                        handoff.then_some(Health::Live),
                        effects.attention,
                    );
                }
                FeedMessage::Heartbeat => {}
                FeedMessage::Terminal { error } => return Err(error.into()),
            }
        }
    }

    async fn poll(&self, mut checkpoint: Checkpoint) -> Result<bool, ClientError> {
        self.coordinator
            .trace(&format!("{} poll_connect", family_name(self.family)));
        let mut client = Client::connect(self.dir).await?;
        let method = match self.family {
            Family::Events => "event.history",
            Family::Metrics => "metrics.feed.history",
        };
        if !client.supports(method) {
            return Err(
                RpcError::new(roost_ipc::METHOD_NOT_FOUND, "feed polling unavailable").into(),
            );
        }
        for _ in 0..TURN {
            let allow_effects = !checkpoint.baseline_pending;
            let (items, cursor, lineage, more) = match self.family {
                Family::Events => {
                    let page: EventPage = serde_json::from_value(
                        client
                            .event_history(&EventHistoryParams {
                                project_id: if self.active.global {
                                    None
                                } else {
                                    Some(self.active.project)
                                },
                                limit: Some(PAGE_LIMIT),
                                cursor: Some(checkpoint.cursor.clone()),
                            })
                            .await?,
                    )?;
                    (page.items, page.next_cursor, page.lineage, page.has_more)
                }
                Family::Metrics => {
                    let page = client
                        .metric_feed_history(self.metric_scope(), resume(&checkpoint))
                        .await?;
                    (page.items, page.next_cursor, page.lineage, page.has_more)
                }
            };
            if lineage != checkpoint.lineage {
                return Err(lineage_error());
            }
            if cursor.is_empty()
                || items.len() > PAGE_LIMIT as usize
                || (more && cursor == checkpoint.cursor)
            {
                return Err(ClientError::Response);
            }
            checkpoint.cursor = cursor;
            checkpoint.event_scan_pending = self.family == Family::Events && more;
            if !more {
                checkpoint.baseline_pending = false;
            }
            let effects = apply_records(
                self.family,
                (!self.active.global).then_some(self.active.project),
                self.coordinator.event_presentation_project(self.active),
                allow_effects,
                items,
                &mut checkpoint.seen,
            )?;
            let health = if more {
                Health::CatchingUp
            } else {
                Health::Fallback
            };
            self.apply(
                checkpoint.clone(),
                effects.dirty,
                Some(health),
                effects.attention,
            );
            if !more {
                return Ok(true);
            }
            tokio::task::yield_now().await;
        }
        Ok(false)
    }

    async fn baseline(&self) -> Result<bool, ClientError> {
        if self.family != Family::Events {
            return Ok(false);
        }
        self.coordinator.trace("event_legacy_baseline");
        let mut client = Client::connect(self.dir).await?;
        if !client.supports("event.history") {
            return Err(
                RpcError::new(roost_ipc::METHOD_NOT_FOUND, "event history unavailable").into(),
            );
        }
        let mut cursor: Option<String> = None;
        let mut lineage: Option<String> = None;
        let mut seen = 0;
        for _ in 0..TURN {
            let page: EventPage = serde_json::from_value(
                client
                    .event_history(&EventHistoryParams {
                        project_id: None,
                        limit: Some(PAGE_LIMIT),
                        cursor: cursor.clone(),
                    })
                    .await?,
            )?;
            if lineage.as_ref().is_some_and(|value| value != &page.lineage) {
                return Err(lineage_error());
            }
            if page.next_cursor.is_empty()
                || page.items.len() > PAGE_LIMIT as usize
                || (page.has_more && cursor.as_deref() == Some(page.next_cursor.as_str()))
            {
                return Err(ClientError::Response);
            }
            lineage.get_or_insert_with(|| page.lineage.clone());
            let effects = apply_records(Family::Events, None, None, false, page.items, &mut seen)?;
            cursor = Some(page.next_cursor.clone());
            let more = page.has_more;
            self.apply(
                Checkpoint {
                    cursor: page.next_cursor,
                    lineage: page.lineage,
                    event_scan_pending: more,
                    baseline_pending: more,
                    seen,
                },
                effects.dirty,
                Some(if more {
                    Health::CatchingUp
                } else {
                    Health::Fallback
                }),
                None,
            );
            if !more {
                return Ok(true);
            }
            tokio::task::yield_now().await;
        }
        Ok(false)
    }

    async fn follow(&self) {
        let mut delay = MIN_RETRY;
        let mut polling_backlog = false;
        loop {
            let (checkpoint, retained) = self.local();
            if can_push(polling_backlog, checkpoint.as_ref()) {
                let mut live = false;
                let Err(error) = self.push(checkpoint, retained, &mut live).await else {
                    return;
                };
                if live {
                    delay = MIN_RETRY;
                }
                if matches!(&error, ClientError::Rpc(error) if self.recover_boundary(error)) {
                    delay = MIN_RETRY;
                }
            }
            if let Some(checkpoint) = self.local().0 {
                self.health(Health::Fallback);
                match timeout(IO_TIMEOUT * 2, self.poll(checkpoint)).await {
                    Ok(Ok(drained)) => polling_backlog = !drained,
                    Ok(Err(ClientError::Rpc(error))) if self.recover_boundary(&error) => {
                        polling_backlog = false;
                    }
                    _ => {
                        polling_backlog = false;
                        self.health(Health::Fallback);
                    }
                }
            } else {
                match timeout(IO_TIMEOUT * 2, self.baseline()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(ClientError::Rpc(error)))
                        if error.code == roost_ipc::METHOD_NOT_FOUND =>
                    {
                        self.health(Health::Unavailable)
                    }
                    _ => self.health(Health::Fallback),
                }
            }
            sleep(delay).await;
            delay = (delay * 2).min(MAX_RETRY);
        }
    }
}

struct RecordEffects {
    dirty: bool,
    attention: Option<Event>,
}

fn apply_records(
    family: Family,
    scope_project: Option<roost_core::ProjectId>,
    presentation_project: Option<roost_core::ProjectId>,
    allow_effects: bool,
    records: Vec<Record>,
    seen: &mut u64,
) -> Result<RecordEffects, ClientError> {
    let mut dirty = false;
    let mut attention = None;
    let mut previous = 0;
    for record in records {
        let sequence = sequence(&record.sequence).ok_or(ClientError::Response)?;
        if sequence <= previous {
            return Err(ClientError::Response);
        }
        previous = sequence;
        let affects_view = match family {
            Family::Metrics => true,
            Family::Events => {
                let event: Event = serde_json::from_value(serde_json::Value::Object(record.data))?;
                if scope_project.is_some_and(|project| event.project_id != project) {
                    return Err(ClientError::Response);
                }
                if allow_effects && sequence > *seen {
                    attention = Some(event.clone());
                }
                allow_effects
                    && Some(event.project_id) == presentation_project
                    && event.kind == EventKind::ResourceThreshold
            }
        };
        dirty |= sequence > *seen && affects_view;
    }
    *seen = (*seen).max(previous);
    Ok(RecordEffects { dirty, attention })
}

fn can_push(polling_backlog: bool, checkpoint: Option<&Checkpoint>) -> bool {
    !polling_backlog && !checkpoint.is_some_and(|point| point.event_scan_pending)
}

fn resume(checkpoint: &Checkpoint) -> Position {
    Position::Resume {
        cursor: checkpoint.cursor.clone(),
    }
}

fn sequence(value: &str) -> Option<u64> {
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse::<i64>().ok().map(|value| value as u64);
    }
    None
}

fn lineage_error() -> ClientError {
    let mut error = RpcError::new(
        roost_ipc::subscriptions::CURSOR_ERROR,
        "feed lineage changed",
    );
    error.data = Some(serde_json::json!({"kind":"cursor_lineage_changed"}));
    error.into()
}

#[derive(Deserialize)]
struct EventPage {
    items: Vec<Record>,
    next_cursor: String,
    lineage: String,
    has_more: bool,
}

struct SocketTrace<'a>(&'a Coordinator, Family);
impl<'a> SocketTrace<'a> {
    fn opened(coordinator: &'a Coordinator, family: Family) -> Self {
        coordinator.trace(&format!("{} stream_open", family_name(family)));
        Self(coordinator, family)
    }
}
impl Drop for SocketTrace<'_> {
    fn drop(&mut self) {
        self.0
            .trace(&format!("{} stream_close", family_name(self.1)));
    }
}

fn family_name(family: Family) -> &'static str {
    match family {
        Family::Events => "events",
        Family::Metrics => "metrics",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roost_core::ProjectId;
    use serde_json::json;
    use uuid::Uuid;

    fn event(project: ProjectId, sequence: u64, kind: &str) -> Record {
        serde_json::from_value(json!({
            "sequence":sequence.to_string(), "id":Uuid::new_v4(),
            "project_id":project,"profile_id":Uuid::new_v4(),"slot":0,
            "process_kind":"worker","kind":kind,"at":15,"actions_suppressed":false
        }))
        .unwrap()
    }

    #[test]
    fn scoped_events_skip_duplicate_effects_and_unrelated_event_kinds() {
        let project = ProjectId(Uuid::new_v4());
        let alert = event(project, 1, "resource_threshold");
        let crash = event(project, 2, "process_crash");
        let mut seen = 0;
        assert!(
            apply_records(
                Family::Events,
                Some(project),
                Some(project),
                true,
                vec![alert.clone(), crash.clone()],
                &mut seen,
            )
            .unwrap()
            .dirty
        );
        assert_eq!(seen, 2);
        assert!(
            !apply_records(
                Family::Events,
                Some(project),
                Some(project),
                true,
                vec![alert.clone(), crash.clone()],
                &mut seen,
            )
            .unwrap()
            .dirty
        );
        assert!(
            apply_records(
                Family::Events,
                Some(project),
                Some(project),
                true,
                vec![crash, alert],
                &mut seen,
            )
            .is_err()
        );
        assert!(
            apply_records(
                Family::Events,
                Some(project),
                Some(project),
                true,
                vec![event(ProjectId(Uuid::new_v4()), 3, "resource_threshold")],
                &mut seen,
            )
            .is_err()
        );
        assert_eq!(seen, 2);
    }

    #[test]
    fn global_event_transport_updates_only_the_selected_projects_alert_snapshot() {
        let selected = ProjectId(Uuid::new_v4());
        let unrelated = ProjectId(Uuid::new_v4());
        let mut seen = 0;
        let effects = apply_records(
            Family::Events,
            None,
            Some(selected),
            true,
            vec![
                event(unrelated, 1, "process_crash"),
                event(selected, 2, "resource_threshold"),
            ],
            &mut seen,
        )
        .unwrap();
        assert!(effects.dirty);
        assert_eq!(seen, 2);
        assert_eq!(effects.attention.unwrap().project_id, selected);

        let effects = apply_records(
            Family::Events,
            None,
            Some(selected),
            true,
            vec![event(unrelated, 3, "resource_threshold")],
            &mut seen,
        )
        .unwrap();
        assert!(!effects.dirty);
        assert_eq!(seen, 3);
    }

    #[test]
    fn unfinished_event_poll_stays_on_polling_after_reactivation() {
        let mut point = Checkpoint {
            cursor: "unchanged opaque value".into(),
            lineage: "store".into(),
            event_scan_pending: true,
            baseline_pending: false,
            seen: 41,
        };
        assert!(!can_push(false, Some(&point)));
        assert!(matches!(resume(&point), Position::Resume { cursor } if cursor == point.cursor));
        point.event_scan_pending = false;
        assert!(!can_push(true, Some(&point)));
        assert!(can_push(false, Some(&point)));
        assert_eq!(point.seen, 41);
    }

    #[test]
    fn legacy_latest_baseline_suppresses_attention_and_invalidates_no_alert_snapshot() {
        let project = ProjectId(Uuid::new_v4());
        let mut seen = 0;
        let alert = event(project, 1, "resource_threshold");
        let effects =
            apply_records(Family::Events, None, None, false, vec![alert], &mut seen).unwrap();
        assert!(!effects.dirty);
        assert!(effects.attention.is_none());
        assert_eq!(seen, 1);
    }

    #[test]
    fn malformed_trailing_event_has_no_partial_attention_or_checkpoint_effect() {
        let project = ProjectId(Uuid::new_v4());
        let mut seen = 4;
        let valid = event(project, 5, "process_crash");
        let mut invalid = event(project, 6, "process_crash");
        invalid.data.clear();
        assert!(
            apply_records(
                Family::Events,
                None,
                None,
                true,
                vec![valid, invalid],
                &mut seen
            )
            .is_err()
        );
        assert_eq!(seen, 4);
    }
}
