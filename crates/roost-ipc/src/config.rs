use std::path::PathBuf;

use roost_core::{
    Project, ProjectId, Revision, WorkerProfile, WorkerProfileId,
    portable::{Attachment, Manifest},
    scheduler::SchedulerProfile,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Client, ClientError, Mutation};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Project { id: ProjectId },
    Root { path: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub daemon_id: Uuid,
    pub revision: Revision,
    pub source_hash: String,
    pub configuration_hash: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Apply {
    pub id: ProjectId,
    pub review: Review,
    pub idempotency_key: Uuid,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Detach {
    pub id: ProjectId,
    pub configuration_hash: String,
    pub idempotency_key: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Source {
    Missing,
    Invalid {
        reason: String,
        field: Option<String>,
    },
    Unattached {
        hash: String,
    },
    Changed {
        hash: String,
    },
    Unchanged {
        hash: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effective {
    pub project: Project,
    pub workers: Vec<WorkerProfile>,
    pub scheduler: Option<SchedulerProfile>,
    pub attachment: Attachment,
    pub configuration_hash: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub effective: Effective,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Add,
    Adopt,
    Update,
    Retire,
    Restore,
    Keep,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerChange {
    pub effect: Effect,
    pub id: Option<WorkerProfileId>,
    pub key: Option<String>,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Preview {
    pub root: PathBuf,
    pub root_identity: Option<String>,
    pub source: Source,
    pub manifest: Option<Manifest>,
    pub effective: Option<Effective>,
    pub workers: Vec<WorkerChange>,
    pub review: Option<Review>,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    SourceAcknowledged,
    Unchanged,
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub outcome: Outcome,
    pub effective: Effective,
}

impl Client {
    pub async fn portable_config(&mut self, id: ProjectId) -> Result<Status, ClientError> {
        self.request("config.get", &crate::GetParams { id }).await
    }

    pub async fn validate_portable(&mut self, target: &Target) -> Result<Preview, ClientError> {
        self.request("config.validate", target).await
    }

    pub async fn apply_portable(
        &mut self,
        params: &Apply,
    ) -> Result<Mutation<Applied>, ClientError> {
        self.request("config.apply", params).await
    }

    pub async fn detach_portable(
        &mut self,
        params: &Detach,
    ) -> Result<Mutation<Applied>, ClientError> {
        self.request("config.detach", params).await
    }

    pub async fn export_portable(&mut self, id: ProjectId) -> Result<Manifest, ClientError> {
        self.request("config.export", &crate::GetParams { id })
            .await
    }
}
