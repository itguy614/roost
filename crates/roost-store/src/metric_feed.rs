use std::ffi::CStr;

use roost_core::ProjectId;

use crate::{
    Error, Store,
    metrics::{self, HistoryPage, HistoryState, Resolution},
    queue_metrics,
};

pub enum MetricFeedScope<'a> {
    Process {
        project: ProjectId,
        profile: Option<&'a str>,
    },
    Queue {
        project: ProjectId,
        connection: Option<&'a str>,
        queue: Option<&'a str>,
    },
}

pub struct MetricFeedQuery<'a> {
    pub scope: MetricFeedScope<'a>,
    pub resolution: Resolution,
    pub lineage: Option<&'a str>,
    pub after: u64,
    pub high: u64,
    pub limit: u32,
}

impl Store {
    /// Read the committed allocation head and the bounded sequence slice in
    /// one snapshot. Deletion cannot lower the head, and wall time is not a
    /// checkpoint. Only committed retention advances the prune boundary.
    pub fn metric_feed(&self, query: MetricFeedQuery<'_>) -> Result<HistoryPage, Error> {
        let (watermarks, table, rows) = match (&query.scope, query.resolution) {
            (MetricFeedScope::Process { .. }, Resolution::Raw) => {
                (PROCESS_RAW, "process_metric_raw", metrics::RAW_FEED)
            }
            (MetricFeedScope::Process { .. }, Resolution::FiveMinutes) => (
                PROCESS_ROLLUP,
                "process_metric_rollups",
                metrics::ROLLUP_FEED,
            ),
            (MetricFeedScope::Queue { .. }, Resolution::Raw) => {
                (QUEUE_RAW, "queue_metric_raw", queue_metrics::RAW_FEED)
            }
            (MetricFeedScope::Queue { .. }, Resolution::FiveMinutes) => (
                QUEUE_ROLLUP,
                "queue_metric_rollups",
                queue_metrics::ROLLUP_FEED,
            ),
        };
        self.transaction_with(c"BEGIN", |store| {
            let state: HistoryState = serde_json::from_str(
                &store
                    .0
                    .query(watermarks, &[Some(table)])?
                    .pop()
                    .ok_or(Error::Schema)?,
            )?;
            if let Some(lineage) = query.lineage {
                if lineage != state.lineage {
                    return Ok(HistoryPage::DifferentLineage);
                }
                if query.after < state.pruned {
                    return Ok(HistoryPage::Expired(state));
                }
            }
            let after = query.after.max(state.pruned);
            let high = state.high.min(query.high);
            let mut result = Vec::new();
            if query.limit != 0 && after < high {
                let after = after.to_string();
                let high = high.to_string();
                let limit = query.limit.to_string();
                let raw = match query.scope {
                    MetricFeedScope::Process { project, profile } => store.0.query(
                        rows,
                        &[
                            Some(&project.0.to_string()),
                            profile,
                            Some(&after),
                            Some(&high),
                            Some(&limit),
                            Some("0"),
                            Some(MAX_TIME),
                        ],
                    ),
                    MetricFeedScope::Queue {
                        project,
                        connection,
                        queue,
                    } => store.0.query(
                        rows,
                        &[
                            Some(&project.0.to_string()),
                            connection,
                            queue,
                            Some("0"),
                            Some(MAX_TIME),
                            Some(&after),
                            Some(&high),
                            Some(&limit),
                        ],
                    ),
                }?;
                result = raw
                    .iter()
                    .map(|row| serde_json::from_str(row))
                    .collect::<Result<_, _>>()?;
            }
            Ok(HistoryPage::Rows {
                state,
                rows: result,
            })
        })
    }
}

const MAX_TIME: &str = "9223372036854775807";
const PROCESS_RAW: &CStr = c"SELECT json_object('lineage',lineage,'pruned',raw_pruned,
    'high',max(raw_pruned,coalesce((SELECT seq FROM sqlite_sequence WHERE name=?1),0)))
    FROM process_metric_state WHERE id=1";
const PROCESS_ROLLUP: &CStr = c"SELECT json_object('lineage',lineage,'pruned',rollup_pruned,
    'high',max(rollup_pruned,coalesce((SELECT seq FROM sqlite_sequence WHERE name=?1),0)))
    FROM process_metric_state WHERE id=1";
const QUEUE_RAW: &CStr = c"SELECT json_object('lineage',lineage,'pruned',raw_pruned,
    'high',max(raw_pruned,coalesce((SELECT seq FROM sqlite_sequence WHERE name=?1),0)))
    FROM queue_metric_state";
const QUEUE_ROLLUP: &CStr = c"SELECT json_object('lineage',lineage,'pruned',rollup_pruned,
    'high',max(rollup_pruned,coalesce((SELECT seq FROM sqlite_sequence WHERE name=?1),0)))
    FROM queue_metric_state";

// Keep historical row serialization shared. The feed's sequence-first join
// prevents SQLite from scanning the time index or all project series before
// narrowing to the requested sequence window.
macro_rules! history_queries {
    ($history:ident, $feed:ident, $before:literal, $after:literal) => {
        const $history: &std::ffi::CStr =
            crate::metric_feed::sql(concat!($before, " JOIN", $after, "\0"));
        pub(super) const $feed: &std::ffi::CStr =
            crate::metric_feed::sql(concat!($before, " NOT INDEXED CROSS JOIN", $after, "\0"));
    };
}
pub(super) use history_queries;

pub(super) const fn sql(value: &str) -> &CStr {
    match CStr::from_bytes_with_nul(value.as_bytes()) {
        Ok(value) => value,
        Err(_) => panic!("invalid SQL literal"),
    }
}
