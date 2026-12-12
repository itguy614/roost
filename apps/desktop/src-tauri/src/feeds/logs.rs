//! A single foreground log interest within the shared Diagnostics coordinator.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use roost_core::{ProjectId, worker_runtime::OutputStream};
use roost_ipc::{
    Client, ClientError, IO_TIMEOUT,
    logs::{Entry, GapReason, Message, Page, Record, Scope, Source, Subscription},
    subscriptions::Position,
};
use serde::{Deserialize, Serialize};
use tauri::WebviewWindow;
use tokio::{
    sync::watch,
    time::{Instant, sleep, sleep_until, timeout},
};

use super::{Coordinator, Health, visibility};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interest {
    project: ProjectId,
    source: Source,
    owner: u64,
    /// A single explicit read while paused. Omitted for a live interest.
    refresh: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Activation {
    interest: Interest,
    generation: u64,
}

impl Interest {
    fn scope(self) -> Scope {
        Scope {
            project_id: self.project,
            source: self.source,
        }
    }
}

#[derive(Clone)]
struct Checkpoint {
    cursor: String,
    lineage: String,
    through: u64,
}

#[derive(Clone, Serialize)]
struct Batch {
    id: u64,
    identities: Vec<Attribution>,
    items: Vec<CompactRecord>,
    lineage: String,
    checkpoint: String,
    notices: Vec<Notice>,
}

#[derive(Clone, Debug, Deserialize, Hash, PartialEq, Eq, Serialize)]
struct Attribution {
    profile_id: uuid::Uuid,
    instance_id: uuid::Uuid,
    slot: u32,
    generation: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CompactRecord {
    Output {
        sequence: String,
        identity: u8,
        at: u64,
        stream: OutputStream,
        text: String,
    },
    CaptureGap {
        sequence: String,
        identity: u8,
        at: u64,
        stream: OutputStream,
        reason: GapReason,
        omitted: Option<u32>,
    },
}

fn compact_records(records: Vec<Record>) -> (Vec<Attribution>, Vec<CompactRecord>) {
    let mut identities = Vec::new();
    let mut indices = HashMap::new();
    let mut compact = Vec::with_capacity(records.len());
    for record in records {
        let Record {
            sequence,
            profile_id,
            slot,
            entry,
            ..
        } = record;
        match entry {
            Entry::Output { summary } => {
                let attribution = Attribution {
                    profile_id,
                    instance_id: summary.instance_id,
                    slot,
                    generation: summary.generation,
                };
                let identity = identity_index(attribution, &mut identities, &mut indices);
                compact.push(CompactRecord::Output {
                    sequence,
                    identity,
                    at: summary.at,
                    stream: summary.stream,
                    text: summary.text,
                });
            }
            Entry::CaptureGap {
                instance_id,
                generation,
                at,
                stream,
                reason,
                omitted,
            } => {
                let attribution = Attribution {
                    profile_id,
                    instance_id,
                    slot,
                    generation,
                };
                let identity = identity_index(attribution, &mut identities, &mut indices);
                compact.push(CompactRecord::CaptureGap {
                    sequence,
                    identity,
                    at,
                    stream,
                    reason,
                    omitted,
                });
            }
        }
    }
    (identities, compact)
}

fn identity_index(
    attribution: Attribution,
    identities: &mut Vec<Attribution>,
    indices: &mut HashMap<Attribution, u8>,
) -> u8 {
    if let Some(index) = indices.get(&attribution) {
        return *index;
    }
    let index =
        u8::try_from(identities.len()).expect("one frame cannot contain 256 worker identities");
    identities.push(attribution.clone());
    indices.insert(attribution, index);
    index
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Notice {
    Retention { through: String },
    Lineage,
    Recent { through: String },
}

struct Pending {
    batch: Batch,
    point: Checkpoint,
}

#[derive(Serialize)]
pub(super) struct Change {
    project: ProjectId,
    source: Source,
    owner: u64,
    generation: u64,
    refresh: Option<u64>,
    health: Health,
    batch: Option<Batch>,
}

#[derive(Default)]
pub(super) struct Lane {
    scope: Option<(Scope, u64)>,
    pub(super) activation: Option<Activation>,
    checkpoint: Option<Checkpoint>,
    pending: Option<Pending>,
    acknowledged: Option<(u64, u64)>,
    health: Health,
}

impl Lane {
    pub(super) fn activate(&mut self, interest: Option<Interest>, generation: u64) {
        if self.activation.map(|active| active.interest) == interest {
            return;
        }
        if let Some(next) = interest
            && self.scope != Some((next.scope(), next.owner))
        {
            *self = Self {
                scope: Some((next.scope(), next.owner)),
                ..Self::default()
            };
        }
        self.pending = None;
        self.acknowledged = None;
        self.health = Health::Connecting;
        self.activation = interest.map(|interest| Activation {
            interest,
            generation,
        });
    }

    pub(super) fn change(&self) -> Option<Change> {
        let active = self.activation?;
        Some(Change {
            project: active.interest.project,
            source: active.interest.source,
            owner: active.interest.owner,
            generation: active.generation,
            refresh: active.interest.refresh,
            health: self.health,
            batch: self.pending.as_ref().map(|pending| pending.batch.clone()),
        })
    }

    fn acknowledge(&mut self, generation: u64, id: u64) -> bool {
        if self.activation.map(|activation| activation.generation) != Some(generation) {
            return false;
        }
        if self.acknowledged == Some((generation, id)) {
            return true;
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.batch.id != id)
        {
            return false;
        }
        self.checkpoint = self.pending.take().map(|pending| pending.point);
        self.acknowledged = Some((generation, id));
        true
    }
}

#[tauri::command]
pub(crate) fn diagnostic_log_acknowledge(
    window: WebviewWindow,
    bridge: tauri::State<'_, crate::Bridge>,
    generation: u64,
    batch: u64,
) -> bool {
    let coordinator = &bridge.feeds;
    if !visibility::is_visible(&window) {
        coordinator.set_visible(&window, false);
        return false;
    }
    let mut state = coordinator.state.lock().expect("feed coordinator lock");
    if !state.visibility.visible {
        return false;
    }
    let counts = coordinator
        .trace
        .then(|| {
            state
                .logs
                .pending
                .as_ref()
                .filter(|pending| pending.batch.id == batch)
                .map(|pending| {
                    let records = pending.batch.items.len();
                    let output = pending
                        .batch
                        .items
                        .iter()
                        .filter(|record| matches!(record, CompactRecord::Output { .. }))
                        .count();
                    (records, output)
                })
        })
        .flatten();
    if !state.logs.acknowledge(generation, batch) {
        return false;
    }
    if let Some((records, output)) = counts {
        coordinator.trace(&format!("logs_applied records={records} output={output}"));
    }
    coordinator.log_acknowledged.send_replace(batch);
    true
}

pub(super) async fn run(
    coordinator: Coordinator,
    window: WebviewWindow,
    dir: PathBuf,
    mut activations: watch::Receiver<Option<Activation>>,
) {
    loop {
        let activation = *activations.borrow_and_update();
        if let Some(active) = activation {
            let feed = Feed {
                coordinator: &coordinator,
                window: &window,
                dir: &dir,
                active,
            };
            tokio::select! {
                biased;
                _ = activations.wait_for(|current| *current != Some(active)) => {}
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
    active: Activation,
}

impl Feed<'_> {
    fn point(&self) -> Option<Checkpoint> {
        self.coordinator
            .state
            .lock()
            .expect("feed coordinator lock")
            .logs
            .checkpoint
            .clone()
    }

    fn health(&self, health: Health) {
        let mut state = self
            .coordinator
            .state
            .lock()
            .expect("feed coordinator lock");
        if state.logs.activation == Some(self.active) && state.logs.health != health {
            state.logs.health = health;
            self.coordinator.notify(self.window, &mut state);
        }
    }

    async fn deliver(
        &self,
        records: Vec<Record>,
        point: Checkpoint,
        notices: Vec<Notice>,
        health: Health,
    ) -> Result<(), ClientError> {
        let (identities, items) = compact_records(records);
        let mut ack = self.coordinator.log_acknowledged.subscribe();
        let id = {
            let mut state = self
                .coordinator
                .state
                .lock()
                .expect("feed coordinator lock");
            if state.logs.activation != Some(self.active) || state.logs.pending.is_some() {
                return Err(ClientError::Response);
            }
            let id = state.serial();
            state.logs.pending = Some(Pending {
                batch: Batch {
                    id,
                    identities,
                    items,
                    lineage: point.lineage.clone(),
                    checkpoint: point.through.to_string(),
                    notices,
                },
                point,
            });
            state.logs.health = health;
            self.coordinator.notify(self.window, &mut state);
            id
        };
        // Bound socket custody even if the WebView stalls. The pending page
        // survives a transport timeout and can still be acknowledged.
        timeout(
            Duration::from_secs(2),
            ack.wait_for(|applied| *applied >= id),
        )
        .await?
        .map_err(|_| ClientError::Response)?;
        Ok(())
    }

    async fn settle_pending(&self) -> Result<(), ClientError> {
        let mut ack = self.coordinator.log_acknowledged.subscribe();
        let pending = self
            .coordinator
            .state
            .lock()
            .expect("feed coordinator lock")
            .logs
            .pending
            .as_ref()
            .map(|pending| pending.batch.id);
        if let Some(id) = pending {
            ack.wait_for(|applied| *applied >= id)
                .await
                .map_err(|_| ClientError::Response)?;
        }
        Ok(())
    }

    async fn follow(&self) {
        if self.active.interest.refresh.is_some() {
            if self.poll(self.point()).await.is_err() {
                // If a page was staged, keep it eligible for an acknowledgement
                // even though the response deadline closed the transport.
                if self.settle_pending().await.is_ok()
                    && self
                        .coordinator
                        .state
                        .lock()
                        .expect("feed coordinator lock")
                        .logs
                        .acknowledged
                        .is_none()
                {
                    self.health(Health::Unavailable);
                }
            }
            std::future::pending::<()>().await;
            return;
        }
        let mut push_retry = Instant::now();
        let mut backoff = Duration::from_secs(2);
        loop {
            if self.settle_pending().await.is_err() {
                return;
            }
            if Instant::now() >= push_retry
                && let Some(point) = self.point()
            {
                // A catch-up boundary is normal. Failed push negotiations
                // back off independently of successful cursor polling.
                if self.push(point).await.is_ok() {
                    backoff = Duration::from_secs(2);
                    push_retry = Instant::now();
                } else {
                    push_retry = Instant::now() + backoff;
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                }
            }
            if self.settle_pending().await.is_err() {
                return;
            }
            self.health(Health::CatchingUp);
            let delay = match self.poll(self.point()).await {
                Ok(true) => Duration::from_millis(150),
                Ok(false) if Instant::now() >= push_retry => Duration::ZERO,
                Ok(false) => Duration::from_secs(2),
                Err(_) => {
                    self.health(Health::Unavailable);
                    Duration::from_secs(2)
                }
            };
            sleep(delay).await;
        }
    }

    async fn push(&self, mut point: Checkpoint) -> Result<(), ClientError> {
        const FRAMES: usize = 4;
        let scope = self.active.interest.scope();
        let mut subscription = timeout(
            IO_TIMEOUT,
            Subscription::open(self.dir, scope, resume(&point)),
        )
        .await??;
        let ack = subscription.acknowledgement();
        if ack.lineage != point.lineage || sequence(&ack.checkpoint_through)? != point.through {
            return Err(ClientError::Response);
        }
        let mut items = Vec::new();
        let mut frames = 0;
        let mut deadline = Instant::now();
        let mut health = Health::CatchingUp;
        loop {
            // Keep the same read future through the flush. Cancelling an
            // in-flight frame makes the typed transport terminal.
            let mut next = std::pin::pin!(subscription.next());
            let message = tokio::select! {
                _ = sleep_until(deadline), if frames > 0 => {
                    self.deliver(std::mem::take(&mut items), point.clone(), Vec::new(), health).await?;
                    frames = 0;
                    next.await
                }
                message = &mut next => message,
            };
            match message {
                Ok(Message::Heartbeat) => {}
                Ok(Message::Data {
                    phase,
                    items: records,
                    next_cursor,
                    checkpoint_through,
                }) => {
                    let through = sequence(&checkpoint_through)?;
                    health = if phase == roost_ipc::subscriptions::Phase::Live {
                        Health::Live
                    } else {
                        Health::CatchingUp
                    };
                    if through == point.through && records.is_empty() {
                        self.health(health);
                        continue;
                    }
                    if frames == 0 {
                        deadline = Instant::now() + Duration::from_millis(80);
                    }
                    point = Checkpoint {
                        cursor: next_cursor,
                        through,
                        lineage: point.lineage,
                    };
                    items.extend(records);
                    frames += 1;
                    if frames == FRAMES {
                        self.deliver(
                            std::mem::take(&mut items),
                            point.clone(),
                            Vec::new(),
                            health,
                        )
                        .await?;
                        frames = 0;
                    }
                }
                result => {
                    if frames != 0 {
                        self.deliver(items, point, Vec::new(), health).await?;
                    }
                    return match result {
                        Ok(Message::Terminal { error })
                            if error
                                .data
                                .as_ref()
                                .is_some_and(|data| data["kind"] == "catch_up_required") =>
                        {
                            Ok(())
                        }
                        Ok(Message::Terminal { error }) => Err(error.into()),
                        Err(error) => Err(error),
                        _ => unreachable!("handled log message"),
                    };
                }
            }
        }
    }

    async fn poll(&self, previous: Option<Checkpoint>) -> Result<bool, ClientError> {
        let mut client = timeout(IO_TIMEOUT, Client::connect(self.dir)).await??;
        let scope = self.active.interest.scope();
        let requested = previous.as_ref().map_or(Position::Recent, resume);
        let (page, notice, previous) = match timeout(IO_TIMEOUT, client.log_read(scope, requested))
            .await?
        {
            Ok(page) => (page, None, previous),
            Err(ClientError::Rpc(error)) => {
                let data = error.data.as_ref().ok_or(ClientError::Response)?;
                match data["kind"].as_str() {
                    Some("cursor_expired") => {
                        let cursor = data["recovery_cursor"]
                            .as_str()
                            .ok_or(ClientError::Response)?;
                        let through = data["pruned_through"]
                            .as_str()
                            .ok_or(ClientError::Response)?;
                        let old = previous.ok_or(ClientError::Response)?;
                        let boundary = sequence(through)?;
                        if boundary <= old.through {
                            return Err(ClientError::Response);
                        }
                        let point = Checkpoint {
                            cursor: cursor.into(),
                            lineage: old.lineage,
                            through: boundary,
                        };
                        let page =
                            timeout(IO_TIMEOUT, client.log_read(scope, resume(&point))).await??;
                        (
                            page,
                            Some(Notice::Retention {
                                through: through.into(),
                            }),
                            Some(point),
                        )
                    }
                    Some("cursor_lineage_changed") => {
                        // Explicitly start the replacement transcript and surface the boundary.
                        let page =
                            timeout(IO_TIMEOUT, client.log_read(scope, Position::Recent)).await??;
                        (page, Some(Notice::Lineage), None)
                    }
                    _ => return Err(error.into()),
                }
            }
            Err(error) => return Err(error),
        };
        drop(client);
        self.accept_page(page, previous.as_ref(), notice).await
    }

    async fn accept_page(
        &self,
        page: Page,
        previous: Option<&Checkpoint>,
        notice: Option<Notice>,
    ) -> Result<bool, ClientError> {
        let through = validate_page(&page, previous)?;
        let mut notices: Vec<_> = notice.into_iter().collect();
        if previous.is_none() && page.pruned_through != "0" {
            notices.push(Notice::Retention {
                through: page.pruned_through,
            });
        }
        if let Some(through) = page.skipped_through {
            notices.push(Notice::Recent { through });
        }
        let point = Checkpoint {
            cursor: page.next_cursor,
            lineage: page.lineage,
            through,
        };
        self.deliver(
            page.items,
            point,
            notices,
            if page.has_more {
                Health::CatchingUp
            } else {
                Health::Fallback
            },
        )
        .await?;
        Ok(page.has_more)
    }
}

fn validate_page(page: &Page, previous: Option<&Checkpoint>) -> Result<u64, ClientError> {
    let through = sequence(&page.checkpoint_through)?;
    if let Some(old) = previous
        && (page.lineage != old.lineage
            || sequence(&page.pruned_through)? > old.through
            || through < old.through
            || page.has_more && through == old.through
            || page
                .items
                .iter()
                .any(|item| sequence(&item.sequence).is_ok_and(|seq| seq <= old.through)))
    {
        return Err(ClientError::Response);
    }
    Ok(through)
}

fn resume(point: &Checkpoint) -> Position {
    Position::Resume {
        cursor: point.cursor.clone(),
    }
}

fn sequence(raw: &str) -> Result<u64, ClientError> {
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ClientError::Response);
    }
    raw.parse().map_err(|_| ClientError::Response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use roost_core::worker_runtime::OutputSummary;

    #[test]
    fn polling_checks_caller_owned_lineage_and_numeric_progress() {
        let old = Checkpoint {
            cursor: "opaque".into(),
            lineage: "boot".into(),
            through: 40,
        };
        let mut page = Page {
            items: vec![],
            next_cursor: "opaque-next".into(),
            checkpoint_through: "41".into(),
            lineage: "boot".into(),
            pruned_through: "39".into(),
            replay_through: "41".into(),
            has_more: false,
            skipped_through: None,
        };
        assert_eq!(validate_page(&page, Some(&old)).unwrap(), 41);
        page.lineage = "other".into();
        assert!(validate_page(&page, Some(&old)).is_err());
        page.lineage = "boot".into();
        page.pruned_through = "41".into();
        assert!(validate_page(&page, Some(&old)).is_err());
        page.pruned_through = "40".into();
        page.checkpoint_through = "40".into();
        page.has_more = true;
        assert!(validate_page(&page, Some(&old)).is_err());
        page.has_more = false;
        assert_eq!(validate_page(&page, Some(&old)).unwrap(), 40);
    }

    #[test]
    fn compact_batches_dictionary_encode_attribution_without_changing_record_order_or_content() {
        let project = ProjectId(uuid::Uuid::new_v4());
        let profile = uuid::Uuid::new_v4();
        let first_instance = uuid::Uuid::new_v4();
        let second_instance = uuid::Uuid::new_v4();
        let records = vec![
            Record {
                sequence: "1".into(),
                project_id: project,
                source: Source::Workers,
                profile_id: profile,
                slot: 0,
                entry: Entry::Output {
                    summary: OutputSummary {
                        instance_id: first_instance,
                        generation: 3,
                        at: 100,
                        stream: OutputStream::Stdout,
                        bytes: 6,
                        newlines: 1,
                        text: "first".into(),
                    },
                },
            },
            Record {
                sequence: "2".into(),
                project_id: project,
                source: Source::Workers,
                profile_id: profile,
                slot: 0,
                entry: Entry::Output {
                    summary: OutputSummary {
                        instance_id: first_instance,
                        generation: 3,
                        at: 101,
                        stream: OutputStream::Stderr,
                        bytes: 7,
                        newlines: 1,
                        text: "second".into(),
                    },
                },
            },
            Record {
                sequence: "3".into(),
                project_id: project,
                source: Source::Workers,
                profile_id: profile,
                slot: 1,
                entry: Entry::CaptureGap {
                    instance_id: second_instance,
                    generation: 1,
                    at: 102,
                    stream: OutputStream::Stderr,
                    reason: GapReason::IngressLimit,
                    omitted: Some(4),
                },
            },
        ];

        let (identities, items) = compact_records(records);
        assert_eq!(identities.len(), 2);
        assert_eq!(
            identities[0],
            Attribution {
                profile_id: profile,
                instance_id: first_instance,
                slot: 0,
                generation: 3
            }
        );
        assert_eq!(
            identities[1],
            Attribution {
                profile_id: profile,
                instance_id: second_instance,
                slot: 1,
                generation: 1
            }
        );
        assert!(
            matches!(&items[0], CompactRecord::Output { sequence, identity: 0, text, .. } if sequence == "1" && text == "first")
        );
        assert!(
            matches!(&items[1], CompactRecord::Output { sequence, identity: 0, stream: OutputStream::Stderr, text, .. } if sequence == "2" && text == "second")
        );
        assert!(
            matches!(&items[2], CompactRecord::CaptureGap { sequence, identity: 1, omitted: Some(4), .. } if sequence == "3")
        );
        let encoded = serde_json::to_value(&items).unwrap();
        assert!(encoded[0].get("profile_id").is_none());
        assert_eq!(encoded[0]["identity"], 0);
    }

    #[test]
    fn only_the_applied_batch_advances_and_displaced_acknowledgements_are_rejected() {
        let mut lane = Lane::default();
        let interest = Interest {
            project: ProjectId(uuid::Uuid::nil()),
            source: Source::Workers,
            owner: 1,
            refresh: None,
        };
        lane.activate(Some(interest), 1);
        let point = Checkpoint {
            cursor: "opaque".into(),
            lineage: "boot".into(),
            through: 9,
        };
        lane.pending = Some(Pending {
            batch: Batch {
                id: 2,
                identities: vec![],
                items: vec![],
                lineage: "boot".into(),
                checkpoint: "9".into(),
                notices: Vec::new(),
            },
            point,
        });
        assert_eq!(lane.change().unwrap().batch.unwrap().id, 2);
        assert!(lane.checkpoint.is_none());
        assert!(!lane.acknowledge(2, 2));
        assert!(lane.acknowledge(1, 2));
        assert!(lane.acknowledge(1, 2));
        assert_eq!(lane.checkpoint.as_ref().unwrap().through, 9);
        lane.activate(None, 3);
        assert!(!lane.acknowledge(1, 2));
        lane.activate(Some(interest), 4);
        assert_eq!(lane.checkpoint.as_ref().unwrap().cursor, "opaque");
        lane.activate(
            Some(Interest {
                source: Source::Scheduler,
                ..interest
            }),
            5,
        );
        assert!(lane.checkpoint.is_none());
    }
}
