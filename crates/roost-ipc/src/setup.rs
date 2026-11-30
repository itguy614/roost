use std::path::PathBuf;

use roost_core::{
    PhpProvider, ProjectId,
    discovery::{ConnectionSnapshot, QueueSuggestions, ResolvedPhp},
    portable::{Manifest, Worker},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Client, ClientError, Mutation,
    config::{Effective, Source},
};

pub const METHODS: [&str; 4] = [
    "project.setup.inspect",
    "project.setup.discover",
    "project.setup.review",
    "project.setup.finish",
];

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Inspect {
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    pub path: PathBuf,
    pub identity: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceObservation {
    Missing,
    Invalid,
    Valid { hash: String },
}

impl From<&Source> for SourceObservation {
    fn from(source: &Source) -> Self {
        match source {
            Source::Missing => Self::Missing,
            Source::Invalid { .. } => Self::Invalid,
            Source::Unchanged { hash } | Source::Changed { hash } | Source::Unattached { hash } => {
                Self::Valid { hash: hash.clone() }
            }
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Candidate {
    pub root: Root,
    pub name: String,
    pub preferred_provider: PhpProvider,
    pub providers: Vec<PhpProvider>,
    pub existing_project: Option<ProjectId>,
    pub blockers: Vec<String>,
    pub source: Source,
    pub portable: Option<Manifest>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Discover {
    pub root: Root,
    pub provider: PhpProvider,
    pub allow_bootstrap: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Horizon {
    Detected,
    NotDetected,
    Unknown,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Discovery {
    pub runtime: Option<ResolvedPhp>,
    pub php_version: Option<String>,
    pub laravel_version: Option<String>,
    pub connections: Option<ConnectionSnapshot>,
    pub default_queue: Option<String>,
    pub recommended_connection: Option<String>,
    pub suggestions: Option<QueueSuggestions>,
    pub horizon: Horizon,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "owner", rename_all = "snake_case", deny_unknown_fields)]
pub enum Settings {
    Local {
        name: String,
        provider: PhpProvider,
        worker: Option<Worker>,
        scheduler: bool,
        watching: bool,
    },
    Portable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub root: Root,
    pub source: SourceObservation,
    pub settings: Settings,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fence {
    pub daemon_id: Uuid,
    pub setup_hash: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reviewed {
    pub draft: Draft,
    pub fence: Fence,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewWarning {
    RuntimeUnverified,
    WorkerConnectionsUnverified,
    NoServicesConfigured,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Preview {
    pub effective: Manifest,
    pub reviewed: Reviewed,
    pub warnings: Vec<ReviewWarning>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    pub reviewed: Reviewed,
    pub idempotency_key: Uuid,
}

impl Client {
    pub async fn inspect_setup(&mut self, params: &Inspect) -> Result<Candidate, ClientError> {
        self.request(METHODS[0], params).await
    }
    pub async fn discover_setup(&mut self, params: &Discover) -> Result<Discovery, ClientError> {
        self.request(METHODS[1], params).await
    }
    pub async fn review_setup(&mut self, params: &Draft) -> Result<Preview, ClientError> {
        self.request(METHODS[2], params).await
    }
    pub async fn finish_setup(
        &mut self,
        params: &Finish,
    ) -> Result<Mutation<Effective>, ClientError> {
        self.request(METHODS[3], params).await
    }
}
