use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    CodeRestartPolicy, CrashRestartPolicy, PhpProvider, ProjectId, Revision, WatchRules,
    WorkerProfile, WorkerProfileId,
    scheduler::{SchedulerMode, SchedulerProfile, SchedulerProfileId},
};

pub const FILENAME: &str = ".roost.json";
pub const MAX_FILE_BYTES: usize = 32 * 1024;
pub const MAX_WORKERS: usize = 32;
pub const MAX_RETAINED_WORKERS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub php: Php,
    #[serde(default)]
    pub workers: Vec<Worker>,
    #[serde(default)]
    pub scheduler: Option<Scheduler>,
    #[serde(default)]
    pub watch: Watch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Php {
    pub provider: PhpProvider,
}

impl Default for Php {
    fn default() -> Self {
        Self {
            provider: PhpProvider::Herd,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub key: String,
    pub name: String,
    pub connection: String,
    #[serde(default)]
    pub queues: Vec<String>,
    #[serde(default = "one")]
    pub instances: u32,
    #[serde(default = "three")]
    pub sleep_seconds: u32,
    #[serde(default = "one")]
    pub tries: u32,
    #[serde(default = "sixty")]
    pub timeout_seconds: u32,
    #[serde(default = "fifteen")]
    pub graceful_stop_seconds: u32,
    #[serde(default = "on_failure")]
    pub crash_restart: CrashRestartPolicy,
    #[serde(default = "never")]
    pub code_restart: CodeRestartPolicy,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

const fn one() -> u32 {
    1
}
const fn three() -> u32 {
    3
}
const fn sixty() -> u32 {
    60
}
const fn fifteen() -> u32 {
    15
}
const fn enabled() -> bool {
    true
}
const fn on_failure() -> CrashRestartPolicy {
    CrashRestartPolicy::OnFailure
}
const fn never() -> CodeRestartPolicy {
    CodeRestartPolicy::Never
}

impl Worker {
    pub fn profile(
        &self,
        project_id: ProjectId,
        existing: Option<&WorkerProfile>,
    ) -> WorkerProfile {
        WorkerProfile {
            id: existing.map_or(WorkerProfileId(Uuid::nil()), |p| p.id),
            project_id,
            name: self.name.clone(),
            connection: self.connection.clone(),
            queues: self.queues.clone(),
            desired_instances: self.instances,
            sleep_seconds: self.sleep_seconds,
            tries: self.tries,
            timeout_seconds: self.timeout_seconds,
            graceful_stop_seconds: self.graceful_stop_seconds,
            crash_restart: self.crash_restart,
            code_restart: self.code_restart,
            notifications: existing.is_some_and(|p| p.notifications),
            enabled: self.enabled,
            revision: existing.map_or(Revision(1), |p| p.revision),
        }
    }

    pub fn from_profile(key: String, profile: WorkerProfile) -> Self {
        Self {
            key,
            name: profile.name,
            connection: profile.connection,
            queues: profile.queues,
            instances: profile.desired_instances,
            sleep_seconds: profile.sleep_seconds,
            tries: profile.tries,
            timeout_seconds: profile.timeout_seconds,
            graceful_stop_seconds: profile.graceful_stop_seconds,
            crash_restart: profile.crash_restart,
            code_restart: profile.code_restart,
            enabled: profile.enabled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scheduler {
    pub enabled: bool,
    pub crash_restart: CrashRestartPolicy,
    pub graceful_stop_seconds: u32,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            enabled: true,
            crash_restart: on_failure(),
            graceful_stop_seconds: fifteen(),
        }
    }
}

impl Scheduler {
    pub fn profile(
        &self,
        project_id: ProjectId,
        existing: Option<&SchedulerProfile>,
    ) -> SchedulerProfile {
        SchedulerProfile {
            id: existing.map_or(SchedulerProfileId(Uuid::nil()), |p| p.id),
            project_id,
            enabled: self.enabled,
            crash_restart: self.crash_restart,
            graceful_stop_seconds: self.graceful_stop_seconds,
            mode: SchedulerMode::ScheduleWork,
            revision: existing.map_or(Revision(1), |p| p.revision),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Watch {
    pub enabled: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl Watch {
    pub fn rules(&self) -> WatchRules {
        WatchRules {
            include: self.include.clone(),
            exclude: self.exclude.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub source_hash: Option<String>,
    pub workers: Vec<Binding>,
    pub scheduler_retired: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub id: WorkerProfileId,
    pub key: Option<String>,
    pub retired: bool,
}
