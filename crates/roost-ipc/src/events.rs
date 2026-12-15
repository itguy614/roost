use roost_core::{ProjectId, event::EventKind, metrics::ProcessKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{Client, ClientError};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventHistoryParams {
    pub project_id: Option<ProjectId>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventGetParams {
    pub id: Uuid,
    pub lineage: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventSummary {
    pub id: Uuid,
    /// Decimal event-history sequence, encoded as a string like event.history.
    pub sequence: String,
    pub project_id: ProjectId,
    pub profile_id: Uuid,
    pub process_kind: ProcessKind,
    pub slot: u32,
    pub kind: EventKind,
    pub at: u64,
    pub crash_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventDisplay {
    pub project_name: Option<String>,
    pub profile_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventGetResponse {
    pub event: EventSummary,
    pub display: EventDisplay,
}

impl Client {
    pub async fn event_get(
        &mut self,
        params: &EventGetParams,
    ) -> Result<EventGetResponse, ClientError> {
        self.request("event.get", params).await
    }

    pub async fn event_history(
        &mut self,
        params: &EventHistoryParams,
    ) -> Result<Value, ClientError> {
        self.request("event.history", params).await
    }
}
