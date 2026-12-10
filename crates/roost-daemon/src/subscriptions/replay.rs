use roost_core::queue_metrics::safe_identifier;
use roost_ipc::{
    RpcError,
    metrics::Resolution,
    subscriptions::{self as wire, EventScope, MetricScope, Page, Phase, Position, Record},
};
use roost_store::{
    Store,
    events::{EventBoundary, EventPage, EventQuery},
    metric_feed::{MetricFeedQuery, MetricFeedScope},
    metrics::{HistoryPage, HistoryState},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{decode, event_rpc, internal_error, rpc, store_error};

pub(super) const SCAN_WINDOW: u64 = 1024;

#[derive(Clone)]
pub(super) enum Scope {
    Event(EventScope),
    Metric(MetricScope),
    Log(roost_ipc::logs::Scope),
}

#[derive(Clone)]
pub(super) struct Checkpoint {
    pub lineage: String,
    pub after: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MetricCursor {
    feed_version: u32,
    scope: MetricScope,
    lineage: String,
    after: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogCursor {
    log_version: u32,
    scope: roost_ipc::logs::Scope,
    lineage: String,
    after: u64,
}

pub(super) struct Prepared {
    pub checkpoint: Checkpoint,
    pub high: u64,
    pub pruned: u64,
    pub skipped: Option<u64>,
}

struct Scan<T = Value> {
    state: HistoryState,
    rows: Vec<T>,
}

pub(super) struct Batch<T = Record> {
    pub page: Page<T>,
    after: u64,
    scanned: u64,
    frame: Option<Vec<u8>>,
}

pub(super) struct Delivery {
    pub after: u64,
    pub scanned: u64,
    pub has_more: bool,
    pub frame: Vec<u8>,
}

impl<T> Batch<T> {
    pub fn delivery(self) -> Result<Delivery, RpcError> {
        Ok(Delivery {
            after: self.after,
            scanned: self.scanned,
            has_more: self.page.has_more,
            frame: self.frame.ok_or_else(internal_error)?,
        })
    }
}

trait Sequenced {
    fn sequence(&self) -> &str;
}

impl Sequenced for Record {
    fn sequence(&self) -> &str {
        &self.sequence
    }
}

impl Sequenced for rpc::logs::Record {
    fn sequence(&self) -> &str {
        &self.sequence
    }
}

impl Scope {
    pub fn validate(&self) -> Result<(), RpcError> {
        if let Self::Metric(MetricScope::Queue {
            connection, queue, ..
        }) = self
            && ![connection, queue]
                .into_iter()
                .all(|name| name.as_deref().is_none_or(safe_identifier))
        {
            return Err(RpcError::new(
                rpc::INVALID_PARAMS,
                "queue filters require symbolic identifiers",
            ));
        }
        Ok(())
    }

    pub fn limits(&self) -> (usize, usize) {
        if matches!(self, Self::Log(_)) {
            (roost_ipc::logs::MAX_ITEMS, roost_ipc::logs::MAX_FRAME)
        } else {
            (wire::MAX_ITEMS, wire::MAX_FRAME)
        }
    }

    pub fn validate_project(&self, store: &Store) -> Result<(), RpcError> {
        let project = match self {
            Self::Event(scope) => scope.project_id,
            Self::Log(scope) => Some(scope.project_id),
            Self::Metric(
                MetricScope::Process { project_id, .. } | MetricScope::Queue { project_id, .. },
            ) => Some(*project_id),
        };
        if let Some(id) = project
            && store.get_project(id).map_err(store_error)?.is_none()
        {
            return Err(RpcError::new(rpc::NOT_FOUND, "project not found"));
        }
        Ok(())
    }

    pub fn cursor(&self, lineage: &str, after: u64) -> Result<String, RpcError> {
        match self {
            Self::Event(scope) => serde_json::to_string(&event_rpc::Cursor {
                project: scope.project_id,
                lineage: lineage.to_owned(),
                after,
                high: None,
            }),
            Self::Log(scope) => serde_json::to_string(&LogCursor {
                log_version: wire::STREAM_VERSION,
                scope: *scope,
                lineage: lineage.to_owned(),
                after,
            }),
            Self::Metric(scope) => serde_json::to_string(&MetricCursor {
                feed_version: wire::STREAM_VERSION,
                scope: scope.clone(),
                lineage: lineage.to_owned(),
                after,
            }),
        }
        .map_err(|_| internal_error())
    }

    fn resume(&self, cursor: &str) -> Result<Checkpoint, RpcError> {
        if cursor.len() > 1024 {
            return Err(cursor_error("cursor_invalid"));
        }
        let (lineage, after) = match self {
            Self::Event(scope) => {
                let cursor: event_rpc::Cursor =
                    serde_json::from_str(cursor).map_err(|_| cursor_error("cursor_invalid"))?;
                if cursor.project != scope.project_id {
                    return Err(cursor_error("cursor_scope_mismatch"));
                }
                if cursor.high.is_some() {
                    return Err(cursor_error("cursor_not_drained"));
                }
                (cursor.lineage, cursor.after)
            }
            Self::Log(scope) => {
                let cursor: LogCursor =
                    serde_json::from_str(cursor).map_err(|_| cursor_error("cursor_invalid"))?;
                if cursor.log_version != wire::STREAM_VERSION {
                    return Err(cursor_error("cursor_invalid"));
                }
                if &cursor.scope != scope {
                    return Err(cursor_error("cursor_scope_mismatch"));
                }
                (cursor.lineage, cursor.after)
            }
            Self::Metric(scope) => {
                let cursor: MetricCursor =
                    serde_json::from_str(cursor).map_err(|_| cursor_error("cursor_invalid"))?;
                if cursor.feed_version != wire::STREAM_VERSION {
                    return Err(cursor_error("cursor_invalid"));
                }
                if &cursor.scope != scope {
                    return Err(cursor_error("cursor_scope_mismatch"));
                }
                (cursor.lineage, cursor.after)
            }
        };
        if lineage.is_empty() || after > i64::MAX as u64 {
            return Err(cursor_error("cursor_invalid"));
        }
        Ok(Checkpoint { lineage, after })
    }

    pub fn prepare(&self, store: &Store, position: Position) -> Result<Prepared, RpcError> {
        self.validate_project(store)?;
        let checkpoint = match &position {
            Position::Resume { cursor } => Some(self.resume(cursor)?),
            Position::Latest | Position::Retained => None,
            Position::Recent => {
                return Err(RpcError::new(
                    rpc::INVALID_PARAMS,
                    "recent position requires a log feed",
                ));
            }
        };
        let Scan { state, .. } = self.scan(store, checkpoint.as_ref(), Some(0), 0)?;
        let after = match position {
            Position::Latest => state.high,
            Position::Retained => state.pruned,
            Position::Resume { .. } => checkpoint.expect("resume checkpoint").after,
            Position::Recent => unreachable!("recent logs are prepared from the journal"),
        };
        Ok(Prepared {
            checkpoint: Checkpoint {
                lineage: state.lineage,
                after,
            },
            high: state.high,
            pruned: state.pruned,
            skipped: None,
        })
    }

    fn scan(
        &self,
        store: &Store,
        checkpoint: Option<&Checkpoint>,
        high: Option<u64>,
        limit: u32,
    ) -> Result<Scan, RpcError> {
        let lineage = checkpoint.map(|cursor| cursor.lineage.as_str());
        let after = checkpoint.map_or(0, |cursor| cursor.after);
        let result = match self {
            Self::Log(_) => unreachable!("log feeds scan the journal"),
            Self::Event(scope) => match store
                .event_history(EventQuery {
                    project: scope.project_id,
                    lineage,
                    after,
                    high,
                    limit,
                })
                .map_err(store_error)?
            {
                EventPage::Rows { state, rows } => Scan { state, rows },
                EventPage::DifferentLineage => return Err(cursor_error("cursor_lineage_changed")),
                EventPage::Expired { state, earliest } => {
                    return Err(self.expired(state, earliest)?);
                }
            },
            Self::Metric(scope) => {
                let resolution = match scope {
                    MetricScope::Process { resolution, .. }
                    | MetricScope::Queue { resolution, .. } => *resolution,
                };
                let resolution = match resolution {
                    Resolution::Raw => roost_store::metrics::Resolution::Raw,
                    Resolution::FiveMinutes => roost_store::metrics::Resolution::FiveMinutes,
                };
                let profile = match scope {
                    MetricScope::Process { profile_id, .. } => profile_id.map(|id| id.to_string()),
                    MetricScope::Queue { .. } => None,
                };
                let metric_scope = match scope {
                    MetricScope::Process { project_id, .. } => MetricFeedScope::Process {
                        project: *project_id,
                        profile: profile.as_deref(),
                    },
                    MetricScope::Queue {
                        project_id,
                        connection,
                        queue,
                        ..
                    } => MetricFeedScope::Queue {
                        project: *project_id,
                        connection: connection.as_deref(),
                        queue: queue.as_deref(),
                    },
                };
                let page = store
                    .metric_feed(MetricFeedQuery {
                        scope: metric_scope,
                        resolution,
                        lineage,
                        after,
                        high: high.unwrap_or(i64::MAX as u64),
                        limit,
                    })
                    .map_err(store_error)?;
                match page {
                    HistoryPage::Rows { state, rows } => Scan { state, rows },
                    HistoryPage::DifferentLineage => {
                        return Err(cursor_error("cursor_lineage_changed"));
                    }
                    HistoryPage::Expired(state) => return Err(self.expired(state, None)?),
                }
            }
        };
        if checkpoint.is_some() && after > result.state.high {
            return Err(cursor_error("cursor_invalid"));
        }
        Ok(result)
    }

    pub fn prepare_log(
        &self,
        store: &Store,
        logs: &std::sync::Mutex<crate::logs::Journal>,
        position: Position,
    ) -> Result<Prepared, RpcError> {
        self.validate_project(store)?;
        let Self::Log(scope) = self else {
            unreachable!("log feed scope")
        };
        let journal = logs.lock().map_err(|_| internal_error())?;
        let (after, skipped) = match position {
            Position::Latest => (
                journal.high,
                journal.has_retained(*scope).then_some(journal.high),
            ),
            Position::Retained => (journal.pruned, None),
            Position::Recent => journal.recent(*scope),
            Position::Resume { cursor } => {
                let checkpoint = self.resume(&cursor)?;
                self.check_log_checkpoint(&journal, &checkpoint)?;
                (checkpoint.after, None)
            }
        };
        Ok(Prepared {
            checkpoint: Checkpoint {
                lineage: journal.lineage.clone(),
                after,
            },
            high: journal.high,
            pruned: journal.pruned,
            skipped,
        })
    }

    fn check_log_checkpoint(
        &self,
        journal: &crate::logs::Journal,
        point: &Checkpoint,
    ) -> Result<(), RpcError> {
        if point.lineage != journal.lineage {
            let mut error = cursor_error("cursor_lineage_changed");
            error.data = Some(
                json!({"kind":"cursor_lineage_changed","lineage":journal.lineage,
                "recovery_cursor":self.cursor(&journal.lineage, journal.pruned)?}),
            );
            return Err(error);
        }
        if point.after < journal.pruned {
            let mut error = cursor_error("cursor_expired");
            error.data = Some(
                json!({"kind":"cursor_expired","pruned_through":journal.pruned.to_string(),
                "missing_from":(point.after+1).to_string(), "scope_uncertain":true,
                "recovery_cursor":self.cursor(&journal.lineage, journal.pruned)?}),
            );
            return Err(error);
        }
        if point.after > journal.high {
            return Err(cursor_error("cursor_invalid"));
        }
        Ok(())
    }

    pub fn log_batch(
        &self,
        logs: &std::sync::Mutex<crate::logs::Journal>,
        checkpoint: &Checkpoint,
        replay_high: Option<u64>,
        frame: Frame,
    ) -> Result<Batch<rpc::logs::Record>, RpcError> {
        let Self::Log(scope) = self else {
            unreachable!("log feed scope")
        };
        let ceiling = checkpoint.after.saturating_add(SCAN_WINDOW);
        let ceiling = replay_high.map_or(ceiling, |high| ceiling.min(high));
        let (state, rows, scanned) = {
            let journal = logs.lock().map_err(|_| internal_error())?;
            self.check_log_checkpoint(&journal, checkpoint)?;
            let state = HistoryState {
                lineage: journal.lineage.clone(),
                high: journal.high,
                pruned: journal.pruned,
            };
            let (rows, scanned) = journal.scan(
                *scope,
                checkpoint.after,
                ceiling.min(journal.high),
                self.limits().0 + 1,
            );
            (state, rows, scanned)
        };
        let mut batch = self.pack_records(
            Scan { state, rows },
            checkpoint.after,
            ceiling,
            replay_high,
            frame,
        )?;
        batch.scanned = scanned;
        Ok(batch)
    }

    fn expired(
        &self,
        state: HistoryState,
        earliest: Option<EventBoundary>,
    ) -> Result<RpcError, RpcError> {
        let mut error = cursor_error("cursor_expired");
        let mut data = json!({"kind":"cursor_expired","pruned_through":state.pruned.to_string(),
            "recovery_cursor":self.cursor(&state.lineage, state.pruned)?});
        if matches!(self, Self::Event(_)) {
            data["earliest_retained"] = json!(earliest);
        }
        error.data = Some(data);
        Ok(error)
    }

    pub fn batch(
        &self,
        store: &Store,
        checkpoint: &Checkpoint,
        replay_high: Option<u64>,
        frame: Frame,
    ) -> Result<Batch, RpcError> {
        let ceiling = checkpoint
            .after
            .saturating_add(SCAN_WINDOW)
            .min(i64::MAX as u64);
        let ceiling = replay_high.map_or(ceiling, |high| ceiling.min(high));
        let scan = self.scan(
            store,
            Some(checkpoint),
            Some(ceiling),
            wire::MAX_ITEMS as u32 + 1,
        )?;
        self.pack(scan, checkpoint.after, ceiling, replay_high, frame)
    }

    fn pack(
        &self,
        scan: Scan,
        previous: u64,
        ceiling: u64,
        replay_high: Option<u64>,
        frame: Frame,
    ) -> Result<Batch, RpcError> {
        let rows = scan
            .rows
            .into_iter()
            .map(|row| decode::<Record>(row).map_err(|_| internal_error()))
            .collect::<Result<Vec<_>, _>>()?;
        self.pack_records(
            Scan {
                state: scan.state,
                rows,
            },
            previous,
            ceiling,
            replay_high,
            frame,
        )
    }

    fn pack_records<T: Clone + Serialize + Sequenced>(
        &self,
        scan: Scan<T>,
        previous: u64,
        ceiling: u64,
        replay_high: Option<u64>,
        frame: Frame,
    ) -> Result<Batch<T>, RpcError> {
        let Scan { state, rows: items } = scan;
        if replay_high.is_some_and(|high| high > state.high) {
            // A restored database can preserve its lineage string while
            // rolling back the allocation head. Do not scan to the old pin.
            return Err(cursor_error("cursor_lineage_changed"));
        }
        let target = replay_high.unwrap_or(state.high);
        let scanned_through = ceiling.min(target);
        let scanned = scanned_through.saturating_sub(previous);
        let (max_items, max_frame) = self.limits();
        let mut delivered = items.len().min(max_items);

        // Serialize the real envelope at a small, bounded number of probes.
        // A shortened frame keeps the checkpoint at the last delivered row.
        loop {
            let after = if delivered == items.len() {
                scanned_through
            } else if delivered > 0 {
                items[delivered - 1]
                    .sequence()
                    .parse()
                    .map_err(|_| internal_error())?
            } else {
                return Err(feed_error("record_too_large"));
            };
            let page = Page {
                items: items[..delivered].to_vec(),
                next_cursor: self.cursor(&state.lineage, after)?,
                checkpoint_through: after.to_string(),
                lineage: state.lineage.clone(),
                pruned_through: state.pruned.to_string(),
                has_more: after < target,
                skipped_through: None,
                replay_through: None,
            };
            let (bytes, encoded) = frame.encode(&page)?;
            if bytes <= max_frame {
                return Ok(Batch {
                    page,
                    after,
                    scanned,
                    frame: encoded,
                });
            }
            if delivered <= 1 {
                return Err(feed_error("record_too_large"));
            }
            delivered /= 2;
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Frame {
    Poll,
    Push {
        id: uuid::Uuid,
        phase: Phase,
        method: &'static str,
    },
}

impl Frame {
    fn encode<T: Serialize>(self, page: &Page<T>) -> Result<(usize, Option<Vec<u8>>), RpcError> {
        #[derive(Serialize)]
        struct Data<'a, T> {
            kind: &'static str,
            phase: Phase,
            items: &'a [T],
            next_cursor: &'a str,
            checkpoint_through: &'a str,
        }
        #[derive(Serialize)]
        struct Params<'a, T> {
            subscription_id: uuid::Uuid,
            message: Data<'a, T>,
        }
        #[derive(Serialize)]
        struct Notification<'a, T> {
            jsonrpc: &'static str,
            method: &'static str,
            params: Params<'a, T>,
        }

        match self {
            Self::Poll => {
                let bytes = serde_json::to_vec(page).map_err(|_| internal_error())?;
                // Bounded request ID and envelope, including log poll metadata.
                Ok((bytes.len() + 256, None))
            }
            Self::Push { id, phase, method } => {
                let bytes = serde_json::to_vec(&Notification {
                    jsonrpc: "2.0",
                    method,
                    params: Params {
                        subscription_id: id,
                        message: Data {
                            kind: "data",
                            phase,
                            items: &page.items,
                            next_cursor: &page.next_cursor,
                            checkpoint_through: &page.checkpoint_through,
                        },
                    },
                })
                .map_err(|_| internal_error())?;
                Ok((bytes.len(), Some(bytes)))
            }
        }
    }
}

fn cursor_error(kind: &str) -> RpcError {
    let mut error = RpcError::new(wire::CURSOR_ERROR, "feed cursor could not be resumed");
    error.data = Some(json!({"kind":kind}));
    error
}

pub(super) fn feed_error(kind: &str) -> RpcError {
    let mut error = RpcError::new(wire::FEED_ERROR, "feed could not continue");
    error.data = Some(json!({"kind":kind}));
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_stop_at_last_delivered_and_do_not_skip_oversized_records() {
        let scope = Scope::Event(EventScope { project_id: None });
        let state = HistoryState {
            lineage: "lineage".into(),
            high: 11,
            pruned: 0,
        };
        let fits = json!({"sequence":"2","test":"x".repeat(40000)});
        let withheld = json!({"sequence":"5","test":"x".repeat(40000)});
        let too_large = json!({"sequence":"9","test":"x".repeat(wire::MAX_FRAME)});
        for frame in [
            Frame::Poll,
            Frame::Push {
                id: uuid::Uuid::nil(),
                phase: Phase::Live,
                method: "event.update",
            },
        ] {
            let pack = |rows, previous| {
                scope.pack(
                    Scan {
                        state: state.clone(),
                        rows,
                    },
                    previous,
                    11,
                    None,
                    frame,
                )
            };
            let page = pack(vec![fits.clone(), withheld.clone(), too_large.clone()], 1).unwrap();
            assert_eq!(page.after, 2);
            assert_eq!(page.page.items[0].sequence, "2");
            let page = pack(vec![withheld.clone(), too_large.clone()], page.after).unwrap();
            assert_eq!(page.after, 5);
            assert_eq!(page.page.items[0].sequence, "5");
            let error = pack(vec![too_large.clone()], page.after).err().unwrap();
            assert_eq!(error.data.unwrap()["kind"], "record_too_large");
            let empty = pack(vec![], 9).unwrap();
            assert_eq!(empty.after, 11);
            let error = scope
                .pack(
                    Scan {
                        state: state.clone(),
                        rows: Vec::new(),
                    },
                    9,
                    12,
                    Some(12),
                    frame,
                )
                .err()
                .unwrap();
            assert_eq!(error.data.unwrap()["kind"], "cursor_lineage_changed");
        }
    }
}
