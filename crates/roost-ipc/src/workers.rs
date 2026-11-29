use std::path::PathBuf;

use roost_core::{
    CodeRestartPolicy, CrashRestartPolicy, DesiredState, Project, ProjectId, Revision,
    WorkerProfile, WorkerProfileId,
    worker_runtime::{CrashReport, OutputSummary, ProcessCrash, WorkerStatus},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Client, ClientError, Mutation};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrashParams {
    pub id: Uuid,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrashOutputState {
    Captured,
    Unavailable,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CrashDetail<P> {
    #[serde(flatten)]
    pub report: ProcessCrash<P>,
    pub output_state: CrashOutputState,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectParams {
    pub id: ProjectId,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartWorkerParams {
    pub id: ProjectId,
    pub instance_id: Uuid,
    pub generation: u64,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartProfileParams {
    pub project_id: ProjectId,
    pub id: WorkerProfileId,
    pub expected_revision: Revision,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerRuntimePhase {
    Stopped,
    Dormant,
    Active,
    Replacing,
    Recovering,
    RecoveryFailed,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProjectWorkerStatus {
    pub phase: WorkerRuntimePhase,
    pub slots: Vec<WorkerStatus>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchParams {
    pub id: ProjectId,
    pub php: PathBuf,
    #[serde(default)]
    pub allow_horizon: bool,
    pub idempotency_key: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence: Option<crate::mutations::LaunchFence>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopParams {
    pub id: ProjectId,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Intent {
    pub id: ProjectId,
    pub desired_state: DesiredState,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWorkerParams {
    pub project_id: ProjectId,
    pub name: String,
    pub connection: String,
    #[serde(default)]
    pub options: WorkerOptions,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerOptions {
    pub queues: Vec<String>,
    pub instances: u32,
    pub sleep_seconds: u32,
    pub tries: u32,
    pub timeout_seconds: u32,
    pub graceful_stop_seconds: u32,
    pub crash_restart: CrashRestartPolicy,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            queues: Vec::new(),
            instances: 1,
            sleep_seconds: 3,
            tries: 1,
            timeout_seconds: 60,
            graceful_stop_seconds: 15,
            crash_restart: CrashRestartPolicy::OnFailure,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateWorkerParams {
    pub id: WorkerProfileId,
    pub expected_revision: Revision,
    pub settings: WorkerSettings,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditWorkerParams {
    pub id: WorkerProfileId,
    pub expected_revision: Revision,
    pub settings: WorkerSettings,
    pub restart: bool,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerSettings {
    pub name: String,
    pub connection: String,
    pub queues: Vec<String>,
    pub sleep_seconds: u32,
    pub tries: u32,
    pub timeout_seconds: u32,
    pub graceful_stop_seconds: u32,
    pub crash_restart: CrashRestartPolicy,
    pub code_restart: CodeRestartPolicy,
    pub notifications: bool,
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleWorkerParams {
    pub id: WorkerProfileId,
    pub expected_revision: Revision,
    pub instances: u32,
    pub idempotency_key: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutostartParams {
    pub id: ProjectId,
    pub enabled: bool,
    pub idempotency_key: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<roost_core::Revision>,
}

impl Client {
    pub async fn restart_profile(
        &mut self,
        params: &RestartProfileParams,
    ) -> Result<Mutation<Intent>, ClientError> {
        self.request("worker.profile.restart", params).await
    }

    pub async fn restart_worker(
        &mut self,
        params: &RestartWorkerParams,
    ) -> Result<Mutation<Intent>, ClientError> {
        self.request("process.restart", params).await
    }

    pub async fn edit_worker(
        &mut self,
        params: &EditWorkerParams,
    ) -> Result<Mutation<WorkerProfile>, ClientError> {
        self.request("worker.profile.edit", params).await
    }

    pub async fn set_autostart(
        &mut self,
        params: &AutostartParams,
    ) -> Result<Mutation<Project>, ClientError> {
        self.request("project.setAutostart", params).await
    }

    pub async fn worker_crash(
        &mut self,
        params: &CrashParams,
    ) -> Result<CrashDetail<roost_core::WorkerProfileId>, ClientError> {
        self.request("worker.crash.get", params).await
    }

    pub async fn recent_crashes(
        &mut self,
        params: &ProjectParams,
    ) -> Result<Vec<CrashReport>, ClientError> {
        self.request("worker.crashes", params).await
    }

    pub async fn create_worker(
        &mut self,
        params: &CreateWorkerParams,
    ) -> Result<Mutation<WorkerProfile>, ClientError> {
        self.request("worker.profile.create", params).await
    }

    pub async fn update_worker(
        &mut self,
        params: &UpdateWorkerParams,
    ) -> Result<Mutation<WorkerProfile>, ClientError> {
        self.request("worker.profile.update", params).await
    }

    pub async fn scale_worker(
        &mut self,
        params: &ScaleWorkerParams,
    ) -> Result<Mutation<WorkerProfile>, ClientError> {
        self.request("worker.profile.scale", params).await
    }

    pub async fn list_profiles(
        &mut self,
        params: &ProjectParams,
    ) -> Result<Vec<WorkerProfile>, ClientError> {
        self.request("worker.profile.list", params).await
    }

    pub async fn start_project(
        &mut self,
        params: &LaunchParams,
    ) -> Result<Mutation<Intent>, ClientError> {
        self.request("project.start", params).await
    }

    pub async fn restart_project(
        &mut self,
        params: &LaunchParams,
    ) -> Result<Mutation<Intent>, ClientError> {
        self.request("project.restart", params).await
    }

    pub async fn stop_project(
        &mut self,
        params: &StopParams,
    ) -> Result<Mutation<Intent>, ClientError> {
        self.request("project.stop", params).await
    }

    pub async fn project_worker_status(
        &mut self,
        params: &ProjectParams,
    ) -> Result<ProjectWorkerStatus, ClientError> {
        self.request("worker.project.status", params).await
    }

    pub async fn list_processes(
        &mut self,
        params: &ProjectParams,
    ) -> Result<Vec<WorkerStatus>, ClientError> {
        self.request("process.list", params).await
    }

    pub async fn tail_logs(
        &mut self,
        params: &ProjectParams,
    ) -> Result<Vec<OutputSummary>, ClientError> {
        self.request("log.tail", params).await
    }
}
