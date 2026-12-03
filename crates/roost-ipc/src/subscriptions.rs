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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub sequence: String,
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub items: Vec<Record>,
    pub next_cursor: String,
    pub checkpoint_through: String,
    pub has_more: bool,
    pub lineage: String,
    pub pruned_through: String,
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
enum Family {
    Event,
    Metric,
}

impl Family {
    fn subscribe(self) -> &'static str {
        match self {
            Self::Event => "event.subscribe",
            Self::Metric => "metrics.subscribe",
        }
    }
    fn update(self) -> &'static str {
        match self {
            Self::Event => "event.update",
            Self::Metric => "metrics.update",
        }
    }
    fn unsubscribe(self) -> &'static str {
        match self {
            Self::Event => "event.unsubscribe",
            Self::Metric => "metrics.unsubscribe",
        }
    }
}

/// Owns an explicitly upgraded socket. Dropping it cancels the feed.
/// Persist the cursor only after applying the associated records.
pub struct Subscription {
    client: Client,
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

    async fn open<S: Serialize>(
        dir: &Path,
        family: Family,
        scope: S,
        position: Position,
    ) -> Result<Self, ClientError> {
        let mut client = Client::connect(dir).await?;
        if !client.supports(family.subscribe()) || !client.supports(family.unsubscribe()) {
            return Err(RpcError::new(METHOD_NOT_FOUND, "subscription unavailable").into());
        }
        let acknowledgement: Acknowledgement = client
            .request(
                family.subscribe(),
                &Subscribe {
                    stream_version: STREAM_VERSION,
                    scope,
                    position,
                },
            )
            .await?;
        if acknowledgement.stream_version != STREAM_VERSION {
            return Err(ClientError::Response);
        }
        Ok(Self {
            client,
            family,
            acknowledgement,
        })
    }

    pub fn acknowledgement(&self) -> &Acknowledgement {
        &self.acknowledgement
    }

    /// Drive this reader to completion or drop the subscription when cancelling.
    /// Cancelling a partial read requires dropping the socket.
    pub async fn next(&mut self) -> Result<FeedMessage, ClientError> {
        timeout(SILENCE, self.read_update()).await?
    }

    async fn read_client_frame(&mut self) -> Result<Value, ClientError> {
        let bytes = read_frame(&mut self.client.stream, MAX_FRAME)
            .await?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "daemon closed feed"))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn decode_update(&self, value: Value) -> Result<FeedMessage, ClientError> {
        if value["jsonrpc"] != "2.0"
            || value["method"] != self.family.update()
            || value.get("id").is_some()
        {
            return Err(ClientError::Response);
        }
        let update: Update = serde_json::from_value(value["params"].clone())?;
        if update.subscription_id != self.acknowledgement.subscription_id
            || matches!(&update.message, FeedMessage::Data { items, .. } if items.len() > MAX_ITEMS)
        {
            return Err(ClientError::Response);
        }
        Ok(update.message)
    }

    async fn read_update(&mut self) -> Result<FeedMessage, ClientError> {
        let value = self.read_client_frame().await?;
        self.decode_update(value)
    }

    /// Ignore the bounded in-flight updates ahead of the unsubscribe ACK.
    /// A timeout drops the socket and leaves the caller's checkpoint untouched.
    pub async fn unsubscribe(mut self) -> Result<(), ClientError> {
        timeout(IO_TIMEOUT, async {
            let id = self.client.next_id;
            let subscription_id = self.acknowledgement.subscription_id;
            let request = serde_json::json!({"jsonrpc":"2.0","id":id,"method":self.family.unsubscribe(),
                "params": Unsubscribe { subscription_id }});
            write_frame(self.client.stream.get_mut(), &serde_json::to_vec(&request)?).await?;
            loop {
                let value = self.read_client_frame().await?;
                if value["id"] == id {
                    if value["jsonrpc"] != "2.0" || value["result"]["subscription_id"] != subscription_id.to_string() {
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
