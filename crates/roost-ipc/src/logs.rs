//! Scoped, ephemeral log feeds. Their cursors survive worker replacement within a daemon.
use std::path::Path;

use roost_core::{
    ProjectId,
    worker_runtime::{OutputStream, OutputSummary},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Client, ClientError, subscriptions as wire};

pub const MAX_ITEMS: usize = 32;
pub const MAX_FRAME: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Workers,
    Scheduler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub project_id: ProjectId,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    IngressLimit,
    PipeReadInterrupted,
    ExitDrainInterrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    Output {
        #[serde(flatten)]
        summary: OutputSummary,
    },
    CaptureGap {
        instance_id: Uuid,
        generation: u64,
        at: u64,
        stream: OutputStream,
        reason: GapReason,
        omitted: Option<u32>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub sequence: String,
    pub project_id: ProjectId,
    pub source: Source,
    pub profile_id: Uuid,
    pub slot: u32,
    #[serde(flatten)]
    pub entry: Entry,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Page {
    pub items: Vec<Record>,
    pub next_cursor: String,
    pub checkpoint_through: String,
    pub has_more: bool,
    pub lineage: String,
    pub pruned_through: String,
    pub skipped_through: Option<String>,
    pub replay_through: String,
}

pub enum Message {
    Data {
        phase: wire::Phase,
        items: Vec<Record>,
        next_cursor: String,
        checkpoint_through: String,
    },
    Heartbeat,
    Terminal {
        error: crate::RpcError,
    },
}

pub struct Subscription {
    inner: wire::Subscription,
    scope: Scope,
}

fn validate_record(record: &Record, scope: Scope) -> Result<(), ClientError> {
    if record.project_id != scope.project_id || record.source != scope.source {
        return Err(ClientError::Response);
    }
    if let Entry::CaptureGap {
        reason, omitted, ..
    } = &record.entry
        && match reason {
            GapReason::IngressLimit => !omitted.is_some_and(|count| count > 0),
            GapReason::PipeReadInterrupted | GapReason::ExitDrainInterrupted => omitted.is_some(),
        }
    {
        return Err(ClientError::Response);
    }
    Ok(())
}

fn records(items: Vec<wire::Record>, scope: Scope) -> Result<Vec<Record>, ClientError> {
    items
        .into_iter()
        .map(|item| {
            let record = serde_json::from_value(serde_json::to_value(item)?)?;
            validate_record(&record, scope)?;
            Ok(record)
        })
        .collect()
}

impl Subscription {
    pub async fn open(
        dir: &Path,
        scope: Scope,
        position: wire::Position,
    ) -> Result<Self, ClientError> {
        Ok(Self {
            inner: wire::Subscription::open(dir, wire::Family::Log, scope, position).await?,
            scope,
        })
    }

    pub fn acknowledgement(&self) -> &wire::Acknowledgement {
        self.inner.acknowledgement()
    }

    pub async fn next(&mut self) -> Result<Message, ClientError> {
        Ok(match self.inner.next().await? {
            wire::FeedMessage::Data {
                phase,
                items,
                next_cursor,
                checkpoint_through,
            } => {
                let items = records(items, self.scope).inspect_err(|_| self.inner.close())?;
                Message::Data {
                    phase,
                    items,
                    next_cursor,
                    checkpoint_through,
                }
            }
            wire::FeedMessage::Heartbeat => Message::Heartbeat,
            wire::FeedMessage::Terminal { error } => Message::Terminal { error },
        })
    }

    pub async fn unsubscribe(self) -> Result<(), ClientError> {
        self.inner.unsubscribe().await
    }
}

impl Client {
    /// Reads a bounded page. A caller resuming an applied page must keep its
    /// numeric checkpoint and lineage with the opaque cursor to verify progress.
    pub async fn log_read(
        &mut self,
        scope: Scope,
        position: wire::Position,
    ) -> Result<Page, ClientError> {
        let params = wire::Subscribe {
            stream_version: wire::STREAM_VERSION,
            scope,
            position,
        };
        let page: wire::Page<Record> = self
            .request_with_response_limit("log.read", &params, MAX_FRAME)
            .await?;
        let watermark = page.replay_through.ok_or(ClientError::Response)?;
        let high = wire::sequence(&watermark)?;
        let through = wire::sequence(&page.checkpoint_through)?;
        let pruned = wire::sequence(&page.pruned_through)?;
        let start = wire::omission_boundary(
            &params.position,
            page.skipped_through.as_deref(),
            pruned,
            through,
            high,
        )?
        .unwrap_or(pruned);
        if page.items.len() > MAX_ITEMS
            || page.next_cursor.is_empty()
            || page.lineage.is_empty()
            || through < start
            || through > high
            || page.has_more != (through < high)
            || matches!(params.position, wire::Position::Latest)
                && (through != high || !page.items.is_empty())
        {
            return Err(ClientError::Response);
        }
        let mut previous = start;
        for item in &page.items {
            validate_record(item, scope)?;
            let sequence = wire::sequence(&item.sequence)?;
            if sequence <= previous || sequence > through {
                return Err(ClientError::Response);
            }
            previous = sequence;
        }
        Ok(Page {
            items: page.items,
            next_cursor: page.next_cursor,
            checkpoint_through: page.checkpoint_through,
            has_more: page.has_more,
            lineage: page.lineage,
            pruned_through: page.pruned_through,
            skipped_through: page.skipped_through,
            replay_through: watermark,
        })
    }
}
