//! Dedicated, versioned durable feeds carried over negotiated IPC v1.
use std::{io, path::Path, time::Duration};

use roost_core::ProjectId;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    Client, ClientError, IO_TIMEOUT, METHOD_NOT_FOUND, RpcError, metrics::Resolution, read_frame,
    write_frame,
};

pub const STREAM_VERSION: u32 = 1;
pub const MAX_ITEMS: usize = 64;
pub const MAX_FRAME: usize = 64 * 1024;
pub const HEARTBEAT: Duration = Duration::from_secs(15);
pub const SILENCE: Duration = Duration::from_secs(45);
pub const CURSOR_ERROR: i32 = -32020;
pub const FEED_ERROR: i32 = -32022;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventScope {
    pub project_id: Option<ProjectId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetricScope {
    Process {
        project_id: ProjectId,
        profile_id: Option<Uuid>,
        resolution: Resolution,
    },
    Queue {
        project_id: ProjectId,
        connection: Option<String>,
        queue: Option<String>,
        resolution: Resolution,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Position {
    Latest,
    Retained,
    Recent,
    Resume { cursor: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscribe<S> {
    pub stream_version: u32,
    pub scope: S,
    pub position: Position,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unsubscribe {
    pub subscription_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledgement {
    pub stream_version: u32,
    pub subscription_id: Uuid,
    pub lineage: String,
    pub replay_through: String,
    pub pruned_through: String,
    pub next_cursor: String,
    pub checkpoint_through: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_through: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub sequence: String,
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page<T = Record> {
    pub items: Vec<T>,
    pub next_cursor: String,
    pub checkpoint_through: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_through: Option<String>,
    pub has_more: bool,
    pub lineage: String,
    pub pruned_through: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_through: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Replay,
    Live,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FeedMessage {
    Data {
        phase: Phase,
        items: Vec<Record>,
        next_cursor: String,
        checkpoint_through: String,
    },
    Heartbeat,
    Terminal {
        error: RpcError,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub subscription_id: Uuid,
    pub message: FeedMessage,
}

#[derive(Clone, Copy)]
pub(crate) enum Family {
    Event,
    Metric,
    Log,
}

impl Family {
    fn limits(self) -> (usize, usize) {
        if matches!(self, Self::Log) {
            (crate::logs::MAX_ITEMS, crate::logs::MAX_FRAME)
        } else {
            (MAX_ITEMS, MAX_FRAME)
        }
    }
    fn subscribe(self) -> &'static str {
        match self {
            Self::Event => "event.subscribe",
            Self::Metric => "metrics.subscribe",
            Self::Log => "log.subscribe",
        }
    }
    fn update(self) -> &'static str {
        match self {
            Self::Event => "event.update",
            Self::Metric => "metrics.update",
            Self::Log => "log.update",
        }
    }
    fn unsubscribe(self) -> &'static str {
        match self {
            Self::Event => "event.unsubscribe",
            Self::Metric => "metrics.unsubscribe",
            Self::Log => "log.unsubscribe",
        }
    }
}

// Wire watermarks use the SQLite sequence domain. Cursors are opaque.
pub(crate) fn sequence(value: &str) -> Result<u64, ClientError> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ClientError::Response);
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(ClientError::Response)
}

/// Latest and recent can intentionally omit backlog. A retained or resumed
/// response must account for the interval it was asked to read.
pub(crate) fn omission_boundary(
    position: &Position,
    skipped: Option<&str>,
    pruned: u64,
    through: u64,
    head: u64,
) -> Result<Option<u64>, ClientError> {
    let Some(skipped) = skipped else {
        return Ok(None);
    };
    let skipped = sequence(skipped)?;
    if skipped <= pruned
        || skipped > through
        || !matches!(position, Position::Latest | Position::Recent)
        || matches!(position, Position::Latest) && skipped != head
        || matches!(position, Position::Recent) && skipped >= head
    {
        return Err(ClientError::Response);
    }
    Ok(Some(skipped))
}

struct Progress {
    through: u64,
    replay_through: Option<u64>,
}

impl Progress {
    fn from_ack(ack: &Acknowledgement, position: &Position) -> Result<Self, ClientError> {
        let pruned = sequence(&ack.pruned_through)?;
        let through = sequence(&ack.checkpoint_through)?;
        let replay = sequence(&ack.replay_through)?;
        let omission = omission_boundary(
            position,
            ack.skipped_through.as_deref(),
            pruned,
            through,
            replay,
        )?;
        if ack.stream_version != STREAM_VERSION
            || ack.lineage.is_empty()
            || ack.next_cursor.is_empty()
            || !(pruned..=replay).contains(&through)
            || omission.is_some_and(|skipped| skipped != through)
            || matches!(position, Position::Latest) && through != replay
            || matches!(position, Position::Retained | Position::Recent)
                && through != omission.unwrap_or(pruned)
        {
            return Err(ClientError::Response);
        }
        Ok(Self {
            through,
            replay_through: Some(replay),
        })
    }

    fn accept(&mut self, message: &FeedMessage, max_items: usize) -> Result<(), ClientError> {
        let FeedMessage::Data {
            phase,
            items,
            next_cursor,
            checkpoint_through,
        } = message
        else {
            return Ok(());
        };
        let through = sequence(checkpoint_through)?;
        if next_cursor.is_empty() || items.len() > max_items {
            return Err(ClientError::Response);
        }
        match (self.replay_through, phase) {
            (Some(replay), Phase::Live)
                if self.through == replay && through == replay && items.is_empty() =>
            {
                self.replay_through = None;
                return Ok(());
            }
            (Some(replay), Phase::Replay) if through <= replay => {}
            (None, Phase::Live) => {}
            _ => return Err(ClientError::Response),
        }
        if through <= self.through {
            return Err(ClientError::Response);
        }
        let mut previous = self.through;
        for item in items {
            let current = sequence(&item.sequence)?;
            if current <= previous || current > through {
                return Err(ClientError::Response);
            }
            previous = current;
        }
        self.through = through;
        Ok(())
    }
}

/// Owns an explicitly upgraded socket. Dropping it cancels the feed.
/// Persist the cursor only after applying the associated records.
pub struct Subscription {
    client: Option<Client>,
    progress: Progress,
    family: Family,
    acknowledgement: Acknowledgement,
}

impl Subscription {
    pub async fn events(
        dir: &Path,
        scope: EventScope,
        position: Position,
    ) -> Result<Self, ClientError> {
        Self::open(dir, Family::Event, scope, position).await
    }

    pub async fn metrics(
        dir: &Path,
        scope: MetricScope,
        position: Position,
    ) -> Result<Self, ClientError> {
        Self::open(dir, Family::Metric, scope, position).await
    }

    pub(crate) async fn open<S: Serialize>(
        dir: &Path,
        family: Family,
        scope: S,
        position: Position,
    ) -> Result<Self, ClientError> {
        Self::subscribe(Client::connect(dir).await?, family, scope, position).await
    }

    async fn subscribe<S: Serialize>(
        mut client: Client,
        family: Family,
        scope: S,
        position: Position,
    ) -> Result<Self, ClientError> {
        if !client.supports(family.subscribe()) || !client.supports(family.unsubscribe()) {
            return Err(RpcError::new(METHOD_NOT_FOUND, "subscription unavailable").into());
        }
        let params = Subscribe {
            stream_version: STREAM_VERSION,
            scope,
            position,
        };
        let acknowledgement: Acknowledgement = client
            .request_with_response_limit(family.subscribe(), &params, family.limits().1)
            .await?;
        let progress = Progress::from_ack(&acknowledgement, &params.position)?;
        Ok(Self {
            client: Some(client),
            progress,
            family,
            acknowledgement,
        })
    }

    pub fn acknowledgement(&self) -> &Acknowledgement {
        &self.acknowledgement
    }

    /// Once polled, cancellation or a failed read closes the socket. Resume on
    /// a fresh connection with your last fully applied cursor.
    pub async fn next(&mut self) -> Result<FeedMessage, ClientError> {
        // Own the transport across the await so dropping this future closes
        // it, including when a partial frame has already been consumed.
        let mut client = self.take_client()?;
        let value = timeout(
            SILENCE,
            Self::read_client_frame(&mut client, self.family.limits().1),
        )
        .await??;
        let message = self.decode_update(value)?;
        if !matches!(message, FeedMessage::Terminal { .. }) {
            self.client = Some(client);
        }
        Ok(message)
    }

    fn take_client(&mut self) -> Result<Client, ClientError> {
        self.client.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "subscription transport closed").into()
        })
    }

    pub(crate) fn close(&mut self) {
        self.client = None;
    }

    async fn read_client_frame(
        client: &mut Client,
        max_frame: usize,
    ) -> Result<Value, ClientError> {
        let bytes = read_frame(&mut client.stream, max_frame)
            .await?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "daemon closed feed"))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn decode_update(&mut self, value: Value) -> Result<FeedMessage, ClientError> {
        if value["jsonrpc"] != "2.0"
            || value["method"] != self.family.update()
            || value.get("id").is_some()
        {
            return Err(ClientError::Response);
        }
        let update: Update = serde_json::from_value(value["params"].clone())?;
        if update.subscription_id != self.acknowledgement.subscription_id {
            return Err(ClientError::Response);
        }
        self.progress
            .accept(&update.message, self.family.limits().0)?;
        Ok(update.message)
    }

    /// Ignore the bounded in-flight updates ahead of the unsubscribe ACK.
    /// A timeout drops the socket and leaves the caller's checkpoint untouched.
    pub async fn unsubscribe(mut self) -> Result<(), ClientError> {
        let mut client = self.take_client()?;
        timeout(IO_TIMEOUT, async {
            let id = client.next_id;
            let subscription_id = self.acknowledgement.subscription_id;
            let request = serde_json::json!({"jsonrpc":"2.0","id":id,"method":self.family.unsubscribe(),
                "params": Unsubscribe { subscription_id }});
            write_frame(client.stream.get_mut(), &serde_json::to_vec(&request)?).await?;
            loop {
                let value = Self::read_client_frame(&mut client, self.family.limits().1).await?;
                if value["id"] == id {
                    if value["jsonrpc"] != "2.0" || value.get("error").is_some() || value["result"]["subscription_id"] != subscription_id.to_string() {
                        return Err(ClientError::Response);
                    }
                    return Ok(());
                }
                if let FeedMessage::Terminal { error } = self.decode_update(value)? {
                    return Err(error.into());
                }
            }
        }).await?
    }
}

impl Client {
    pub async fn metric_feed_history(
        &mut self,
        scope: MetricScope,
        position: Position,
    ) -> Result<Page, ClientError> {
        self.request(
            "metrics.feed.history",
            &Subscribe {
                stream_version: STREAM_VERSION,
                scope,
                position,
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests;
