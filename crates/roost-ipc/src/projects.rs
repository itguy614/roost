use std::path::PathBuf;

use roost_core::{
    PhpProvider, Project, ProjectId, Revision, ValidationError, discovery::ResolvedPhp,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Client, ClientError, Mutation};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhpConfiguration {
    pub provider: PhpProvider,
    pub php_override: Option<PathBuf>,
}

impl PhpConfiguration {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if let Some(path) = &self.php_override
            && (!path.is_absolute()
                || path
                    .to_str()
                    .is_none_or(|path| path.chars().any(char::is_control)))
        {
            return Err(ValidationError(
                "PHP executable must be an absolute path without control characters",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateProjectParams {
    pub id: ProjectId,
    pub expected_revision: Revision,
    pub name: Option<String>,
    pub php: Option<PhpConfiguration>,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckPhpParams {
    pub id: ProjectId,
    pub expected_revision: Revision,
    pub php: Option<PhpConfiguration>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_info: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PhpCheck {
    pub runtime: ResolvedPhp,
    pub version: String,
    pub project_revision: Revision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<String>,
}

impl Client {
    pub async fn update_project(
        &mut self,
        params: &UpdateProjectParams,
    ) -> Result<Mutation<Project>, ClientError> {
        self.request("project.update", params).await
    }

    pub async fn check_php(&mut self, params: &CheckPhpParams) -> Result<PhpCheck, ClientError> {
        self.request("provider.checkPhp", params).await
    }
}
