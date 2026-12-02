use roost_core::{
    ProjectId,
    alerts::{Evidence, Rule},
    metrics::{BUCKET_SECONDS, ProcessGeneration, ProcessKind, ROLLUP_SECONDS},
    queue_metrics::safe_identifier,
};
use roost_ipc::{
    Client, ClientError,
    alerts::AlertListParams,
    metrics::{HistoryParams, Resolution},
    queue_metrics::QueueHistoryParams,
    workers::ProjectParams,
};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::fault;
use crate::BridgeError;

const PAGE: u32 = 128;
const CURSOR_ERROR: i32 = -32020;
const CURSOR_BYTES: usize = 1024;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Read {
    ProcessCurrent,
    QueueCurrent,
    ProcessHistory {
        profile_id: Option<Uuid>,
        range: Range,
    },
    QueueHistory {
        connection: Option<String>,
        queue: Option<String>,
        range: Range,
    },
    Alerts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Range {
    resolution: Resolution,
    from: u64,
    to: u64,
}

impl Range {
    fn validate(&self) -> Result<(), BridgeError> {
        if self.from >= self.to || self.to - self.from > ROLLUP_SECONDS {
            return Err(BridgeError::InvalidResponse);
        }
        Ok(())
    }

    fn contains(&self, window: Window) -> bool {
        match (self.resolution, window) {
            (Resolution::Raw, Window::Raw { observed_at }) => {
                (self.from..self.to).contains(&observed_at)
            }
            (Resolution::FiveMinutes, Window::Bucket { from, to }) => {
                from >= self.from
                    && to <= self.to
                    && from.is_multiple_of(BUCKET_SECONDS)
                    && from.checked_add(BUCKET_SECONDS) == Some(to)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum GaugeState {
    Fresh,
    Unknown,
    Stale,
    Unsupported,
}

#[derive(Deserialize, Serialize)]
struct Gauge<T> {
    state: GaugeState,
    value: Option<T>,
    reason: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Observation<T> {
    value: T,
    #[serde(deserialize_with = "timestamp")]
    observed_at: u64,
}

#[derive(Deserialize, Serialize)]
struct QueueGauge {
    #[serde(flatten)]
    reading: Gauge<u64>,
    #[serde(default, deserialize_with = "optional_timestamp")]
    observed_at: Option<u64>,
    last_known: Option<Observation<u64>>,
}

#[derive(Deserialize, Serialize)]
struct ProcessRow {
    identity: ProcessGeneration,
    #[serde(default, deserialize_with = "optional_timestamp")]
    observed_at: Option<u64>,
    cpu_percent: Gauge<f64>,
    rss_bytes: Gauge<u64>,
    peak_rss_bytes: Gauge<u64>,
    uptime_seconds: Gauge<u64>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct ProcessCurrent {
    project_id: ProjectId,
    processes: Vec<ProcessRow>,
}

#[derive(Deserialize, Serialize)]
struct QueueRow {
    connection: String,
    queue: Option<String>,
    requested_queue: Option<String>,
    pending: QueueGauge,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Polling {
    Disabled,
    Ready,
    Degraded { cleanup: Cleanup },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Cleanup {
    Retrying,
    Blocked,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct QueueCurrent {
    project_id: ProjectId,
    enabled: bool,
    polling: Polling,
    queues: Vec<QueueRow>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(untagged)]
enum Window {
    Raw {
        #[serde(deserialize_with = "timestamp")]
        observed_at: u64,
    },
    Bucket {
        #[serde(deserialize_with = "timestamp")]
        from: u64,
        #[serde(deserialize_with = "timestamp")]
        to: u64,
    },
}

fn parse_timestamp(input: &str) -> Result<u64, &'static str> {
    let date = OffsetDateTime::parse(input, &Rfc3339).map_err(|_| "invalid metric timestamp")?;
    u64::try_from(date.unix_timestamp()).map_err(|_| "metric timestamp precedes Unix epoch")
}

fn timestamp<'de, D: Deserializer<'de>>(de: D) -> Result<u64, D::Error> {
    parse_timestamp(&String::deserialize(de)?).map_err(serde::de::Error::custom)
}

fn optional_timestamp<'de, D: Deserializer<'de>>(de: D) -> Result<Option<u64>, D::Error> {
    Option::<String>::deserialize(de)?
        .as_deref()
        .map(parse_timestamp)
        .transpose()
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize, Serialize)]
struct Aggregate {
    state: GaugeState,
    mean: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    samples: u32,
    expected_samples: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Metric {
    Aggregate(Aggregate),
    Raw(Gauge<f64>),
}

impl Metric {
    fn matches(&self, resolution: Resolution) -> bool {
        match (self, resolution) {
            (Self::Aggregate(coverage), Resolution::FiveMinutes) => {
                coverage.expected_samples == 150
            }
            (Self::Raw(_), Resolution::Raw) => true,
            _ => false,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct ProcessHistory {
    sequence: String,
    kind: ProcessKind,
    profile_id: Uuid,
    slot: u32,
    instance_id: Uuid,
    generation: u64,
    #[serde(flatten)]
    window: Window,
    cpu_percent: Metric,
    rss_bytes: Metric,
}

#[derive(Deserialize, Serialize)]
struct Coverage {
    periodic: bool,
    legacy: bool,
    initial: bool,
    availability_changed: bool,
    reason_changed: bool,
    identity_changed: bool,
}

#[derive(Deserialize, Serialize)]
struct QueueAggregate {
    #[serde(flatten)]
    metric: Aggregate,
    observations: u32,
    periodic_observations: Option<u32>,
    transition_observations: u32,
    legacy_observations: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Pending {
    Aggregate(QueueAggregate),
    Raw(Gauge<u64>),
}

#[derive(Deserialize, Serialize)]
pub(crate) struct QueueHistory {
    sequence: String,
    connection: String,
    queue: Option<String>,
    #[serde(flatten)]
    window: Window,
    pending: Pending,
    coverage: Option<Coverage>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct History<T> {
    resolution: Resolution,
    items: Vec<T>,
    next_cursor: String,
    has_more: bool,
    retention_floor: u64,
}

impl<T> History<T> {
    fn validate(
        &self,
        range: &Range,
        sequence: impl Fn(&T) -> &str,
        row: impl Fn(&T) -> bool,
    ) -> Result<(), BridgeError> {
        let mut previous = 0;
        if self.resolution != range.resolution
            || self.items.len() > PAGE as usize
            || !valid_cursor(&self.next_cursor)
            || (self.has_more && self.items.len() != PAGE as usize)
            || !self.items.iter().all(|item| {
                let Ok(next) = sequence(item).parse::<u64>() else {
                    return false;
                };
                let advances = next > previous;
                previous = next;
                advances && row(item)
            })
        {
            return Err(BridgeError::InvalidResponse);
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum EpisodeState {
    Active,
    Closed,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RestartDisposition {
    AttemptCharged,
    Off,
    Cooldown,
    AttemptLimit,
    OtherMetric,
}

#[derive(Deserialize, Serialize)]
struct Episode {
    id: Uuid,
    identity: ProcessGeneration,
    rule: Rule,
    rule_revision: u64,
    opened_at: u64,
    breach_observed_at: u64,
    breach_evidence: Evidence,
    closed_at: Option<u64>,
    closed_reason: Option<String>,
    state: EpisodeState,
    restart: RestartDisposition,
    evidence: Gauge<f64>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Alerts {
    alerts: Vec<Episode>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Snapshot {
    ProcessCurrent { result: ProcessCurrent },
    QueueCurrent { result: QueueCurrent },
    ProcessHistory { result: History<ProcessHistory> },
    QueueHistory { result: History<QueueHistory> },
    Alerts { result: Alerts },
}

impl Read {
    pub(crate) fn method(&self) -> &'static str {
        match self {
            Self::ProcessCurrent => "metrics.process.current",
            Self::QueueCurrent => "metrics.queue.current",
            Self::ProcessHistory { .. } => "metrics.process.history",
            Self::QueueHistory { .. } => "metrics.queue.history",
            Self::Alerts => "metrics.alerts.list",
        }
    }

    pub(crate) async fn fetch(
        self,
        client: &mut Client,
        project: ProjectId,
        cursor: Option<String>,
    ) -> Result<Snapshot, BridgeError> {
        if cursor
            .as_deref()
            .is_some_and(|cursor| !valid_cursor(cursor))
        {
            return Err(BridgeError::InvalidResponse);
        }
        let params = ProjectParams { id: project };
        match self {
            Self::ProcessCurrent => {
                let result: ProcessCurrent = decode(client.process_metrics(&params).await)?;
                if result.project_id != project
                    || result
                        .processes
                        .iter()
                        .any(|row| row.identity.project_id != project)
                {
                    return Err(BridgeError::InvalidResponse);
                }
                Ok(Snapshot::ProcessCurrent { result })
            }
            Self::QueueCurrent => {
                let result: QueueCurrent = decode(client.queue_metrics(&params).await)?;
                if result.project_id != project
                    || !result.queues.iter().all(|row| {
                        safe_identifier(&row.connection)
                            && valid_name(row.queue.as_deref())
                            && valid_name(row.requested_queue.as_deref())
                    })
                {
                    return Err(BridgeError::InvalidResponse);
                }
                Ok(Snapshot::QueueCurrent { result })
            }
            Self::ProcessHistory { profile_id, range } => {
                range.validate()?;
                let result: History<ProcessHistory> = decode(
                    client
                        .process_history(&HistoryParams {
                            project_id: project,
                            profile_id,
                            resolution: range.resolution,
                            from: range.from,
                            to: Some(range.to),
                            limit: Some(PAGE),
                            cursor,
                        })
                        .await,
                )?;
                result.validate(
                    &range,
                    |row| &row.sequence,
                    |row| {
                        range.contains(row.window)
                            && profile_id.is_none_or(|profile| row.profile_id == profile)
                            && row.cpu_percent.matches(range.resolution)
                            && row.rss_bytes.matches(range.resolution)
                    },
                )?;
                Ok(Snapshot::ProcessHistory { result })
            }
            Self::QueueHistory {
                connection,
                queue,
                range,
            } => {
                range.validate()?;
                if !valid_name(connection.as_deref()) || !valid_name(queue.as_deref()) {
                    return Err(BridgeError::InvalidResponse);
                }
                let result: History<QueueHistory> = decode(
                    client
                        .queue_history(&QueueHistoryParams {
                            project_id: project,
                            connection: connection.clone(),
                            queue: queue.clone(),
                            resolution: range.resolution,
                            from: range.from,
                            to: Some(range.to),
                            limit: Some(PAGE),
                            cursor,
                        })
                        .await,
                )?;
                result.validate(
                    &range,
                    |row| &row.sequence,
                    |row| {
                        let matches_resolution = match (&row.pending, range.resolution) {
                            (Pending::Aggregate(coverage), Resolution::FiveMinutes) => {
                                row.coverage.is_none()
                                    && coverage.metric.expected_samples
                                        == if coverage.periodic_observations.is_none() {
                                            30
                                        } else {
                                            10
                                        }
                            }
                            (Pending::Raw(_), Resolution::Raw) => row.coverage.is_some(),
                            _ => false,
                        };
                        range.contains(row.window)
                            && matches_resolution
                            && safe_identifier(&row.connection)
                            && valid_name(row.queue.as_deref())
                            && connection
                                .as_ref()
                                .is_none_or(|name| &row.connection == name)
                            && queue
                                .as_ref()
                                .is_none_or(|name| row.queue.as_ref() == Some(name))
                    },
                )?;
                Ok(Snapshot::QueueHistory { result })
            }
            Self::Alerts => {
                let result: Alerts = decode(
                    client
                        .list_alerts(&AlertListParams {
                            project_id: project,
                            limit: Some(32),
                            cursor,
                        })
                        .await,
                )?;
                if result.alerts.len() > 32
                    || result
                        .next_cursor
                        .as_deref()
                        .is_some_and(|next| !valid_cursor(next))
                    || result.alerts.iter().any(|alert| {
                        alert.identity.project_id != project
                            || alert.identity.kind != ProcessKind::Worker
                    })
                {
                    return Err(BridgeError::InvalidResponse);
                }
                Ok(Snapshot::Alerts { result })
            }
        }
    }
}

fn valid_name(name: Option<&str>) -> bool {
    name.is_none_or(safe_identifier)
}

fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= CURSOR_BYTES
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum HistoryBoundary {
    CursorExpired {
        retention_floor: u64,
        recovery_cursor: String,
    },
    CursorLineageChanged,
}

fn decode<T: DeserializeOwned>(response: Result<Value, ClientError>) -> Result<T, BridgeError> {
    match response {
        Ok(value) => serde_json::from_value(value).map_err(|_| BridgeError::InvalidResponse),
        Err(ClientError::Rpc(error)) if error.code == CURSOR_ERROR => {
            match error
                .data
                .and_then(|data| serde_json::from_value(data).ok())
            {
                Some(HistoryBoundary::CursorExpired {
                    retention_floor,
                    recovery_cursor,
                }) if valid_cursor(&recovery_cursor) => Err(BridgeError::HistoryExpired {
                    retention_floor,
                    recovery_cursor,
                }),
                Some(HistoryBoundary::CursorLineageChanged) => {
                    Err(BridgeError::HistoryLineageChanged)
                }
                _ => Err(BridgeError::InvalidResponse),
            }
        }
        Err(error) => Err(fault(error)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn raw_item(profile: Uuid, instance: Uuid, seq: u32, slot: u32, generation: u32) -> Value {
        json!({
            "sequence":seq.to_string(),"kind":"worker","profile_id":profile,"slot":slot,
            "instance_id":instance,"generation":generation,"observed_at":"2026-12-02T12:00:00Z",
            "cpu_percent":{"state":"fresh","value":124.5},"rss_bytes":{"state":"unknown","value":null}
        })
    }

    #[test]
    fn history_keeps_interleaved_full_generations_and_validates_pinned_range() {
        let profile = Uuid::new_v4();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let replacement = Uuid::new_v4();
        let at = parse_timestamp("2026-12-02T12:00:00Z").unwrap();
        let range = Range {
            resolution: Resolution::Raw,
            from: at,
            to: at + 1,
        };
        let history: History<ProcessHistory> = decode(Ok(json!({
            "resolution":"raw","items":[raw_item(profile,first,1,0,1),raw_item(profile,second,2,1,1),
                raw_item(profile,replacement,3,0,2)],
            "next_cursor":"opaque","has_more":false,"retention_floor":at
        }))).unwrap();
        let validate = |range: &Range, profile| {
            history.validate(
                range,
                |row| &row.sequence,
                |row| row.profile_id == profile && range.contains(row.window),
            )
        };
        assert!(validate(&range, profile).is_ok());
        assert_eq!(
            history
                .items
                .iter()
                .map(|row| (row.instance_id, row.generation))
                .collect::<Vec<_>>(),
            [(first, 1), (second, 1), (replacement, 2)]
        );
        assert!(validate(&range, Uuid::new_v4()).is_err());
        assert!(
            validate(
                &Range {
                    from: at - 1,
                    to: at,
                    ..range
                },
                profile
            )
            .is_err()
        );
    }

    #[test]
    fn history_preserves_cursor_failure_and_queue_coverage() {
        for (kind, expected) in [
            ("cursor_expired", "history_expired"),
            ("cursor_lineage_changed", "history_lineage_changed"),
        ] {
            let error = ClientError::Rpc(roost_ipc::RpcError {
                code: CURSOR_ERROR,
                message: "test".into(),
                data: Some(
                    json!({"kind":kind,"retention_floor":123,"recovery_cursor":"same scope"}),
                ),
            });
            let value = serde_json::to_value(decode::<Value>(Err(error)).unwrap_err()).unwrap();
            if expected == "history_expired" {
                assert_eq!(value[expected]["recovery_cursor"], "same scope");
                assert_eq!(value[expected]["retention_floor"], 123);
            } else {
                assert_eq!(value, expected);
            }
        }
        let queue: QueueHistory = decode(Ok(json!({
            "sequence":"6","connection":"database","queue":"primary",
            "from":"2026-12-02T12:00:00Z","to":"2026-12-02T12:05:00Z",
            "pending":{"state":"fresh","mean":0,"min":0,"max":0,"samples":9,"observations":12,
                "periodic_observations":10,"transition_observations":3,"legacy_observations":0,"expected_samples":10}
        }))).unwrap();
        let value = serde_json::to_value(queue).unwrap();
        assert_eq!(value["pending"]["mean"], 0.0);
        assert_eq!(value["pending"]["periodic_observations"], 10);
        assert_eq!(value["pending"]["transition_observations"], 3);
    }
}
