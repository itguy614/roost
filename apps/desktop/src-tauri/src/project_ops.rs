use std::{
    fs::Metadata,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use roost_core::{
    DesiredState, PhpProvider, Project, ProjectId, Revision, WorkerProfile, WorkerProfileId,
    discovery::ResolvedPhp,
    worker_runtime::{ObservedState, ProcessProfileId, ProcessStatus},
};
use roost_ipc::{
    AddParams, CONFLICT, Client, ClientError, INVALID_PARAMS, NOT_FOUND, RemoveParams,
    discovery::ResolvePhpParams,
    mutations::{LaunchFence, ReceiptParams},
    projects::{CheckPhpParams, PhpCheck, PhpConfiguration, UpdateProjectParams},
    scheduler::{ConfigureSchedulerParams, SchedulerLaunchParams, SchedulerOptions},
    watch::{DisableWatchParams, EnableWatchParams, WatchStatus},
    workers::{
        AutostartParams, CreateWorkerParams, EditWorkerParams, LaunchParams, ProjectParams,
        RestartProfileParams, RestartWorkerParams, ScaleWorkerParams, StopParams,
        UpdateWorkerParams, WorkerOptions, WorkerRuntimePhase, WorkerSettings,
    },
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::BridgeError;

const ACTION_DEADLINE: Duration = Duration::from_secs(12);

#[derive(Serialize)]
pub(crate) struct Detail {
    provider: PhpProvider,
    php_override: Option<PathBuf>,
    revision: roost_core::Revision,
    autostart: bool,
    watch_enabled: bool,
    connections: Option<roost_core::discovery::ConnectionSnapshot>,
    config_owner: roost_core::ConfigOwner,
    profiles: Option<Vec<WorkerProfile>>,
    workers: Option<Vec<Slot>>,
    worker_phase: Option<WorkerRuntimePhase>,
    scheduler: Option<Scheduler>,
    watch: Option<WatchStatus>,
    capabilities: Vec<&'static str>,
}

#[derive(Serialize)]
struct Scheduler {
    configured: bool,
    revision: Option<Revision>,
    enabled: bool,
    desired_state: DesiredState,
    process: Option<Slot>,
}

#[derive(Serialize)]
struct Slot {
    id: Uuid,
    profile_id: Uuid,
    slot: u32,
    generation: u64,
    desired_state: DesiredState,
    state: ObservedState,
    recovery_blocked: bool,
}

impl<P: ProcessProfileId> From<ProcessStatus<P>> for Slot {
    fn from(process: ProcessStatus<P>) -> Self {
        Self {
            id: process.id,
            profile_id: process.profile_id.uuid(),
            slot: process.slot,
            generation: process.generation,
            desired_state: process.desired_state,
            state: process.state,
            recovery_blocked: process.recovery_blocked,
        }
    }
}

pub(crate) async fn detail(client: &mut Client, project: &Project) -> Result<Detail, ClientError> {
    let params = ProjectParams { id: project.id };
    let (workers, worker_phase) = if client.supports("worker.project.status") {
        let status = client.project_worker_status(&params).await?;
        (Some(status.slots), Some(status.phase))
    } else if client.supports("process.list") {
        (Some(client.list_processes(&params).await?), None)
    } else {
        (None, None)
    };
    Ok(Detail {
        provider: project.provider,
        php_override: project.php_override.clone(),
        revision: project.revision,
        autostart: project.autostart,
        watch_enabled: project.watch_enabled,
        connections: if client.supports("queue.connections") {
            client.queue_connections(&params).await?
        } else {
            None
        },
        config_owner: project.config_owner,
        profiles: if client.supports("worker.profile.list") {
            Some(client.list_profiles(&params).await?)
        } else {
            None
        },
        workers: workers.map(|slots| slots.into_iter().map(Slot::from).collect()),
        worker_phase,
        scheduler: if client.supports("scheduler.status") {
            let status = client.scheduler_status(&params).await?;
            Some(Scheduler {
                configured: status.profile.is_some(),
                revision: status.profile.as_ref().map(|profile| profile.revision),
                enabled: status.profile.is_some_and(|p| p.enabled),
                desired_state: status.desired_state,
                process: status.process.map(Slot::from),
            })
        } else {
            None
        },
        watch: if client.supports("watch.status") {
            Some(client.watch_status(&params).await?)
        } else {
            None
        },
        capabilities: [
            "project.remove",
            "log.tail",
            "log.subscribe",
            "log.unsubscribe",
            "log.read",
            "metrics.process.current",
            "metrics.process.history",
            "metrics.queue.current",
            "metrics.queue.history",
            "metrics.alerts.list",
            "scheduler.logs",
            "worker.crashes",
            "scheduler.crashes",
            "worker.crash.get",
            "scheduler.crash.get",
            "project.start",
            "project.stop",
            "project.restart",
            "project.setAutostart",
            "project.update",
            "config.get",
            "config.validate",
            "config.apply",
            "config.detach",
            "config.export",
            "mutation.receipt",
            "provider.checkPhp",
            "provider.resolvePhp",
            "worker.profile.create",
            "worker.profile.update",
            "worker.profile.edit",
            "process.restart",
            "worker.profile.restart",
            "worker.profile.scale",
            "worker.project.status",
            "scheduler.configure",
            "scheduler.start",
            "scheduler.stop",
            "scheduler.restart",
            "watch.enable",
            "watch.disable",
            "queue.discover",
            "queue.suggestions",
        ]
        .into_iter()
        .filter(|method| {
            if *method == "provider.resolvePhp" {
                client.supports(method) && client.supports("project.launchFence")
            } else {
                client.supports(method)
                    && (method.starts_with("queue.")
                        || matches!(
                            *method,
                            "log.tail"
                                | "log.subscribe"
                                | "log.unsubscribe"
                                | "log.read"
                                | "metrics.process.current"
                                | "metrics.process.history"
                                | "metrics.queue.current"
                                | "metrics.queue.history"
                                | "metrics.alerts.list"
                                | "scheduler.logs"
                                | "worker.crashes"
                                | "scheduler.crashes"
                                | "worker.crash.get"
                                | "scheduler.crash.get"
                                | "provider.checkPhp"
                                | "config.get"
                                | "config.validate"
                                | "config.export"
                        )
                        || client.supports("mutation.receipt"))
            }
        })
        .collect(),
    })
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Add {
        path: PathBuf,
    },
    Remove {
        id: ProjectId,
        revision: roost_core::Revision,
    },
    ApplyPortable {
        id: ProjectId,
        review: roost_ipc::config::Review,
    },
    DetachPortable {
        id: ProjectId,
        configuration_hash: String,
    },
    EditProject {
        id: ProjectId,
        revision: Revision,
        name: Option<String>,
        php: Option<PhpConfiguration>,
    },
    StartWorkers {
        id: ProjectId,
        ticket: Uuid,
        allow_horizon: bool,
    },
    RestartWorkers {
        id: ProjectId,
        ticket: Uuid,
        allow_horizon: bool,
    },
    StopWorkers {
        id: ProjectId,
    },
    ConfigureScheduler {
        id: ProjectId,
    },
    StartScheduler {
        id: ProjectId,
        ticket: Uuid,
    },
    RestartScheduler {
        id: ProjectId,
        ticket: Uuid,
    },
    StopScheduler {
        id: ProjectId,
    },
    SetAutostart {
        id: ProjectId,
        revision: roost_core::Revision,
        enabled: bool,
    },
    Watch {
        id: ProjectId,
        revision: roost_core::Revision,
        enabled: bool,
    },
    UpdateProfile {
        id: ProjectId,
        profile_id: WorkerProfileId,
        revision: Revision,
        settings: WorkerSettings,
    },
    EditProfile {
        id: ProjectId,
        profile_id: WorkerProfileId,
        revision: Revision,
        settings: WorkerSettings,
        restart: bool,
    },
    RestartProfile {
        id: ProjectId,
        profile_id: WorkerProfileId,
        revision: Revision,
    },
    RestartWorker {
        id: ProjectId,
        instance_id: Uuid,
        generation: u64,
    },
    ScaleProfile {
        id: ProjectId,
        profile_id: WorkerProfileId,
        revision: Revision,
        instances: u32,
    },
    CreateProfile {
        id: ProjectId,
        name: String,
        connection: String,
        queues: Vec<String>,
        instances: u32,
    },
}

impl Action {
    pub(crate) fn launch(&self) -> Option<(ProjectId, Uuid)> {
        match *self {
            Self::StartWorkers { id, ticket, .. }
            | Self::RestartWorkers { id, ticket, .. }
            | Self::StartScheduler { id, ticket }
            | Self::RestartScheduler { id, ticket } => Some((id, ticket)),
            _ => None,
        }
    }

    fn method(&self) -> &'static str {
        match self {
            Self::Add { .. } => "project.add",
            Self::Remove { .. } => "project.remove",
            Self::EditProject { .. } => "project.update",
            Self::ApplyPortable { .. } => "config.apply",
            Self::DetachPortable { .. } => "config.detach",
            Self::StartWorkers { .. } => "project.start",
            Self::RestartWorkers { .. } => "project.restart",
            Self::StopWorkers { .. } => "project.stop",
            Self::ConfigureScheduler { .. } => "scheduler.configure",
            Self::StartScheduler { .. } => "scheduler.start",
            Self::RestartScheduler { .. } => "scheduler.restart",
            Self::StopScheduler { .. } => "scheduler.stop",
            Self::SetAutostart { .. } => "project.setAutostart",
            Self::Watch { enabled: true, .. } => "watch.enable",
            Self::Watch { enabled: false, .. } => "watch.disable",
            Self::CreateProfile { .. } => "worker.profile.create",
            Self::UpdateProfile { .. } => "worker.profile.update",
            Self::EditProfile { .. } => "worker.profile.edit",
            Self::RestartProfile { .. } => "worker.profile.restart",
            Self::RestartWorker { .. } => "process.restart",
            Self::ScaleProfile { .. } => "worker.profile.scale",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ActionError {
    Connection {
        fault: BridgeError,
    },
    Rejected {
        reason: &'static str,
    },
    GroupPreparation {
        reason: &'static str,
        outcomes: Vec<crate::group_ops::PreparationOutcome>,
    },
    Uncertain,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    operation_id: Uuid,
    project_id: ProjectId,
    #[serde(skip_serializing_if = "Option::is_none")]
    portable_outcome: Option<roost_ipc::config::Outcome>,
}

pub(crate) fn action_error(error: ClientError) -> ActionError {
    match error {
        ClientError::Rpc(error) if error.code == CONFLICT => ActionError::Rejected {
            reason: match error.message.as_str() {
                "Horizon is listed in Composer metadata; explicit confirmation is required" => {
                    "horizon"
                }
                "worker recovery failed; start the project explicitly or stop it before scaling" => {
                    "worker_recovery_failed"
                }
                "wait for the retired worker slot to finish cleanup" => "worker_slot_draining",
                "wait for the project restart to finish" => "worker_replacing",
                _ => "conflict",
            },
        },
        ClientError::Rpc(error) if error.code == INVALID_PARAMS => ActionError::Rejected {
            reason: if error.message == "invalid fields for this method" {
                "incompatible_arguments"
            } else {
                "validation"
            },
        },
        ClientError::Rpc(error) if error.code == NOT_FOUND => ActionError::Rejected {
            reason: "not_found",
        },
        ClientError::RequestTooLarge => ActionError::Rejected {
            reason: "validation",
        },
        _ => ActionError::Uncertain,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ExecutableStamp {
    device: u64,
    inode: u64,
    bytes: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

impl From<Metadata> for ExecutableStamp {
    fn from(meta: Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            bytes: meta.len(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            modified: (meta.mtime(), meta.mtime_nsec()),
        }
    }
}

pub(crate) struct PreparedLaunch {
    fence: LaunchFence,
    ticket: Uuid,
    php: PathBuf,
    stamp: ExecutableStamp,
    prepared: Instant,
}

impl PreparedLaunch {
    pub(crate) fn ticket(&self) -> Uuid {
        self.ticket
    }

    pub(crate) fn runtime(
        &self,
        id: ProjectId,
        ticket: Uuid,
    ) -> Result<(&Path, &LaunchFence), ActionError> {
        if self.fence.project_id == id
            && self.ticket == ticket
            && self.prepared.elapsed() < Duration::from_secs(60)
            && std::fs::metadata(&self.php)
                .ok()
                .is_some_and(|meta| ExecutableStamp::from(meta) == self.stamp)
        {
            Ok((&self.php, &self.fence))
        } else {
            Err(ActionError::Rejected {
                reason: "expired_launch",
            })
        }
    }
}

pub(crate) enum PreparationError {
    Member(&'static str),
    Batch(&'static str),
}

impl PreparationError {
    fn rpc(error: ClientError) -> Self {
        use roost_ipc::{CONFLICT, DISCOVERY_BUSY, METHOD_NOT_FOUND, VERSION_MISMATCH};
        Self::Batch(match &error {
            ClientError::Rpc(error) => match error.code {
                VERSION_MISMATCH | METHOD_NOT_FOUND => "group_compatibility",
                NOT_FOUND | CONFLICT => "configuration_changed",
                DISCOVERY_BUSY => "preparation_busy",
                INVALID_PARAMS if error.message == "invalid fields for this method" => {
                    "group_compatibility"
                }
                _ => "preparation_unavailable",
            },
            ClientError::Frame(roost_ipc::FrameError::Io(error))
                if error.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                "preparation_access_denied"
            }
            _ => match BridgeError::from(error) {
                BridgeError::InvalidResponse => "preparation_invalid_response",
                BridgeError::AccessDenied => "preparation_access_denied",
                BridgeError::Incompatible | BridgeError::Unsupported => "group_compatibility",
                BridgeError::Timeout => "group_preparation_timeout",
                BridgeError::Disconnected | BridgeError::Offline => "preparation_disconnected",
                _ => "preparation_unavailable",
            },
        })
    }

    fn resolve(error: ClientError) -> Self {
        use roost_ipc::{DISCOVERY_OUTPUT_LIMIT, DISCOVERY_TIMEOUT, DISCOVERY_UNAVAILABLE};
        if let ClientError::Rpc(rpc) = &error {
            let reason = match rpc.code {
                DISCOVERY_UNAVAILABLE => "php_unavailable",
                DISCOVERY_TIMEOUT => "php_resolution_timeout",
                DISCOVERY_OUTPUT_LIMIT => "php_output_limit",
                INVALID_PARAMS if rpc.message != "invalid fields for this method" => {
                    "php_invalid_runtime"
                }
                _ => return Self::rpc(error),
            };
            return Self::Member(reason);
        }
        Self::rpc(error)
    }

    fn bridge(self) -> BridgeError {
        match self {
            Self::Batch("group_compatibility") => BridgeError::Unsupported,
            Self::Batch("group_preparation_timeout") => BridgeError::Timeout,
            Self::Batch("preparation_access_denied") => BridgeError::AccessDenied,
            Self::Batch("preparation_invalid_response") => BridgeError::InvalidResponse,
            Self::Batch("preparation_disconnected") => BridgeError::Disconnected,
            _ => BridgeError::Unavailable,
        }
    }
}

pub(crate) async fn prepare(
    state: &Path,
    id: ProjectId,
    provider: Option<PhpProvider>,
) -> Result<PreparedLaunch, BridgeError> {
    let mut client = Client::connect(state).await?;
    prepare_on(&mut client, id, provider)
        .await
        .map_err(PreparationError::bridge)
}

pub(crate) async fn prepare_on(
    client: &mut Client,
    id: ProjectId,
    provider: Option<PhpProvider>,
) -> Result<PreparedLaunch, PreparationError> {
    if !client.supports("provider.resolvePhp") || !client.supports("project.launchFence") {
        return Err(PreparationError::Batch("group_compatibility"));
    }
    let fence = client
        .launch_fence(&ProjectParams { id })
        .await
        .map_err(PreparationError::rpc)?;
    if fence.project_id != id {
        return Err(PreparationError::Batch("preparation_invalid_response"));
    }
    let resolved = match client
        .resolve_php(&ResolvePhpParams {
            id,
            provider,
            php: None,
        })
        .await
    {
        Ok(ResolvedPhp { path, .. }) => {
            let stamp = std::fs::metadata(&path)
                .map_err(|error| {
                    PreparationError::Batch(
                        if error.kind() == std::io::ErrorKind::PermissionDenied {
                            "preparation_access_denied"
                        } else {
                            "configuration_changed"
                        },
                    )
                })?
                .into();
            Ok((path, stamp))
        }
        Err(error) => match PreparationError::resolve(error) {
            PreparationError::Member(reason) => Err(PreparationError::Member(reason)),
            error => return Err(error),
        },
    };
    // Check the fence even after a provider error to avoid reporting an edit
    // during resolution as a member-specific PHP failure.
    let current = client
        .launch_fence(&ProjectParams { id })
        .await
        .map_err(PreparationError::rpc)?;
    if current.daemon_id != fence.daemon_id {
        return Err(PreparationError::Batch("preparation_daemon_changed"));
    }
    if current != fence {
        return Err(PreparationError::Batch("configuration_changed"));
    }
    let (path, stamp) = resolved?;
    Ok(PreparedLaunch {
        fence,
        ticket: Uuid::new_v4(),
        php: path,
        stamp,
        prepared: Instant::now(),
    })
}

#[derive(Serialize)]
pub(crate) struct Discovery {
    connections: roost_core::discovery::ConnectionSnapshot,
    suggestions: Option<roost_core::discovery::QueueSuggestions>,
}

pub(crate) async fn discover(
    state: &Path,
    id: ProjectId,
    provider: Option<PhpProvider>,
) -> Result<Discovery, BridgeError> {
    let mut client = Client::connect(state).await?;
    if !client.supports("queue.discover") {
        return Err(BridgeError::Unsupported);
    }
    let connections = client
        .discover_queues(&ResolvePhpParams {
            id,
            provider,
            php: None,
        })
        .await?;
    let suggestions = if client.supports("queue.suggestions") {
        Some(
            client
                .suggest_queues(&roost_ipc::discovery::SuggestQueueParams {
                    id,
                    explicit: vec![],
                })
                .await?,
        )
    } else {
        None
    };
    Ok(Discovery {
        connections,
        suggestions,
    })
}

pub(crate) async fn check_php(
    state: &Path,
    params: &CheckPhpParams,
) -> Result<PhpCheck, &'static str> {
    let mut client = Client::connect(state).await.map_err(|_| "disconnected")?;
    if !client.supports("provider.checkPhp") {
        return Err("unsupported");
    }
    client.check_php(params).await.map_err(|error| match error {
        ClientError::Rpc(error) if error.code == CONFLICT => "stale",
        ClientError::Rpc(error) if error.code == roost_ipc::DISCOVERY_BUSY => "busy",
        ClientError::Rpc(error) => {
            match error.data.as_ref().and_then(|data| data["reason"].as_str()) {
                Some("project_unavailable") => "project_unavailable",
                Some("executable_unavailable") => "executable_unavailable",
                Some("herd_unavailable") => "herd_unavailable",
                Some("herd_resolution_failed") => "herd_resolution_failed",
                Some("system_unavailable") => "system_unavailable",
                Some("timed_out") => "timed_out",
                Some("output_limit") => "output_limit",
                Some("version_unavailable") => "version_unavailable",
                _ if error.code == INVALID_PARAMS => "invalid_configuration",
                _ => "unavailable",
            }
        }
        _ => "disconnected",
    })
}

pub(crate) async fn submit(
    state: &Path,
    request: &ReceiptParams,
) -> Result<roost_ipc::Mutation<serde_json::Value>, ActionError> {
    let mut client = Client::connect(state).await.map_err(connection_error)?;
    submit_on(&mut client, request).await
}

pub(crate) async fn submit_on(
    client: &mut Client,
    request: &ReceiptParams,
) -> Result<roost_ipc::Mutation<serde_json::Value>, ActionError> {
    if !client.supports(&request.method) || !client.supports("mutation.receipt") {
        return Err(ActionError::Connection {
            fault: BridgeError::Unsupported,
        });
    }
    tokio::time::timeout(
        ACTION_DEADLINE,
        client.submit_mutation(&request.method, &request.params),
    )
    .await
    .map_err(|_| ActionError::Uncertain)?
    .map_err(|error| {
        if request.method == "project.update"
            && let ClientError::Rpc(rpc) = &error
            && rpc.code == CONFLICT
        {
            let reason = match rpc.message.as_str() {
                "stop workers before changing saved PHP"
                | "stop the scheduler before changing saved PHP"
                | "stop the project and wait for worker cleanup first"
                | "stop the scheduler and wait for cleanup first" => "project_php_in_use",
                "config revision changed" => "project_settings_stale",
                "project settings are owned by the portable project configuration" => {
                    "project_settings_file_owned"
                }
                _ => "conflict",
            };
            return ActionError::Rejected { reason };
        }
        if request.method.starts_with("config.")
            && let ClientError::Rpc(rpc) = &error
            && rpc.code == CONFLICT
        {
            let reason = match rpc.data.as_ref().and_then(|data| data["reason"].as_str()) {
                Some(
                    "source_changed"
                    | "source_unavailable"
                    | "configuration_changed"
                    | "stale_daemon",
                ) => "portable_stale",
                Some(
                    "workers_running_intent"
                    | "scheduler_running_intent"
                    | "worker_cleanup_pending"
                    | "scheduler_cleanup_pending",
                ) => "portable_custody",
                _ => "conflict",
            };
            return ActionError::Rejected { reason };
        }
        action_error(error)
    })
}

pub(crate) fn connection_error(error: ClientError) -> ActionError {
    ActionError::Connection {
        fault: error.into(),
    }
}

pub(crate) async fn recover(
    state: &Path,
    request: &ReceiptParams,
) -> Result<Option<roost_ipc::Mutation<serde_json::Value>>, ActionError> {
    let mut client = Client::connect(state).await.map_err(connection_error)?;
    if !client.supports("mutation.receipt") {
        return Err(ActionError::Connection {
            fault: BridgeError::Unsupported,
        });
    }
    client.mutation_receipt(request).await.map_err(action_error)
}

pub(crate) struct WireAction {
    request: ReceiptParams,
    project: Option<ProjectId>,
}

impl WireAction {
    pub(crate) fn key(&self) -> Uuid {
        self.request.operation_id
    }

    pub(crate) fn new(
        action: Action,
        key: Uuid,
        prepared: Option<&PreparedLaunch>,
    ) -> Result<Self, ActionError> {
        let method = action.method();
        let runtime = action
            .launch()
            .map(|(id, ticket)| {
                prepared
                    .ok_or(ActionError::Rejected {
                        reason: "expired_launch",
                    })?
                    .runtime(id, ticket)
            })
            .transpose()?;
        let idempotency_key = Some(key);
        let (project, params) = match action {
            Action::Add { path } => (
                None,
                serde_json::to_value(AddParams {
                    path,
                    idempotency_key,
                }),
            ),
            Action::Remove { id, revision } => (
                Some(id),
                serde_json::to_value(RemoveParams {
                    id,
                    idempotency_key,
                    expected_revision: Some(revision),
                }),
            ),
            Action::ApplyPortable { id, review } => (
                Some(id),
                serde_json::to_value(roost_ipc::config::Apply {
                    id,
                    review,
                    idempotency_key: key,
                }),
            ),
            Action::DetachPortable {
                id,
                configuration_hash,
            } => (
                Some(id),
                serde_json::to_value(roost_ipc::config::Detach {
                    id,
                    configuration_hash,
                    idempotency_key: key,
                }),
            ),
            Action::EditProject {
                id,
                revision,
                name,
                php,
            } => (
                Some(id),
                serde_json::to_value(UpdateProjectParams {
                    id,
                    expected_revision: revision,
                    name,
                    php,
                    idempotency_key,
                }),
            ),
            Action::StartWorkers {
                id, allow_horizon, ..
            }
            | Action::RestartWorkers {
                id, allow_horizon, ..
            } => {
                let (php, fence) = runtime.expect("worker launch resolved above");
                (
                    Some(id),
                    serde_json::to_value(LaunchParams {
                        id,
                        php: php.to_owned(),
                        allow_horizon,
                        idempotency_key,
                        fence: Some(fence.clone()),
                    }),
                )
            }
            Action::StopWorkers { id } | Action::StopScheduler { id } => (
                Some(id),
                serde_json::to_value(StopParams {
                    id,
                    idempotency_key,
                }),
            ),
            Action::ConfigureScheduler { id } => (
                Some(id),
                serde_json::to_value(ConfigureSchedulerParams {
                    id,
                    expected_revision: None,
                    options: SchedulerOptions::default(),
                    idempotency_key,
                }),
            ),
            Action::StartScheduler { id, .. } | Action::RestartScheduler { id, .. } => {
                let (php, fence) = runtime.expect("scheduler launch resolved above");
                (
                    Some(id),
                    serde_json::to_value(SchedulerLaunchParams {
                        id,
                        php: php.to_owned(),
                        idempotency_key,
                        fence: Some(fence.clone()),
                    }),
                )
            }
            Action::SetAutostart {
                id,
                revision,
                enabled,
            } => (
                Some(id),
                serde_json::to_value(AutostartParams {
                    id,
                    enabled,
                    idempotency_key,
                    expected_revision: Some(revision),
                }),
            ),
            Action::Watch {
                id,
                revision,
                enabled: true,
            } => (
                Some(id),
                serde_json::to_value(EnableWatchParams {
                    id,
                    expected_revision: revision,
                    rules: None,
                    idempotency_key,
                }),
            ),
            Action::Watch {
                id,
                revision,
                enabled: false,
            } => (
                Some(id),
                serde_json::to_value(DisableWatchParams {
                    id,
                    expected_revision: revision,
                    idempotency_key,
                }),
            ),
            Action::UpdateProfile {
                id,
                profile_id,
                revision,
                settings,
            } => (
                Some(id),
                serde_json::to_value(UpdateWorkerParams {
                    id: profile_id,
                    expected_revision: revision,
                    settings,
                    idempotency_key,
                }),
            ),
            Action::EditProfile {
                id,
                profile_id,
                revision,
                settings,
                restart,
            } => (
                Some(id),
                serde_json::to_value(EditWorkerParams {
                    id: profile_id,
                    expected_revision: revision,
                    settings,
                    restart,
                    idempotency_key,
                }),
            ),
            Action::RestartProfile {
                id,
                profile_id,
                revision,
            } => (
                Some(id),
                serde_json::to_value(RestartProfileParams {
                    project_id: id,
                    id: profile_id,
                    expected_revision: revision,
                    idempotency_key,
                }),
            ),
            Action::RestartWorker {
                id,
                instance_id,
                generation,
            } => (
                Some(id),
                serde_json::to_value(RestartWorkerParams {
                    id,
                    instance_id,
                    generation,
                    idempotency_key,
                }),
            ),
            Action::ScaleProfile {
                id,
                profile_id,
                revision,
                instances,
            } => (
                Some(id),
                serde_json::to_value(ScaleWorkerParams {
                    id: profile_id,
                    expected_revision: revision,
                    instances,
                    idempotency_key,
                }),
            ),
            Action::CreateProfile {
                id,
                name,
                connection,
                queues,
                instances,
            } => (
                Some(id),
                serde_json::to_value(CreateWorkerParams {
                    project_id: id,
                    name,
                    connection,
                    idempotency_key,
                    options: WorkerOptions {
                        queues,
                        instances,
                        ..WorkerOptions::default()
                    },
                }),
            ),
        };
        Ok(Self {
            request: ReceiptParams {
                operation_id: key,
                method: method.into(),
                params: params.map_err(|_| ActionError::Rejected {
                    reason: "validation",
                })?,
            },
            project,
        })
    }

    pub(crate) async fn submit(&self, state: &Path) -> Result<Receipt, ActionError> {
        self.decode_receipt(submit(state, &self.request).await?)
    }

    pub(crate) async fn submit_on(&self, client: &mut Client) -> Result<Receipt, ActionError> {
        self.decode_receipt(submit_on(client, &self.request).await?)
    }

    pub(crate) async fn recover(&self, state: &Path) -> Result<Option<Receipt>, ActionError> {
        recover(state, &self.request)
            .await?
            .map(|reply| self.decode_receipt(reply))
            .transpose()
    }

    fn decode_receipt(
        &self,
        reply: roost_ipc::Mutation<serde_json::Value>,
    ) -> Result<Receipt, ActionError> {
        if reply.operation_id != self.request.operation_id {
            return Err(ActionError::Uncertain);
        }
        let project_id = match self.project {
            Some(id) => id,
            None => serde_json::from_value(reply.result["id"].clone())
                .map_err(|_| ActionError::Uncertain)?,
        };
        let portable_outcome = if self.request.method.starts_with("config.") {
            let applied: roost_ipc::config::Applied =
                serde_json::from_value(reply.result).map_err(|_| ActionError::Uncertain)?;
            if applied.effective.project.id != project_id
                || (self.request.method == "config.detach")
                    != (applied.outcome == roost_ipc::config::Outcome::Detached)
            {
                return Err(ActionError::Uncertain);
            }
            Some(applied.outcome)
        } else {
            None
        };
        Ok(Receipt {
            operation_id: reply.operation_id,
            project_id,
            portable_outcome,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        process::{Child, Command, Stdio},
    };

    use super::*;

    async fn execute(
        state: &Path,
        action: Action,
        key: Uuid,
        prepared: Option<&PreparedLaunch>,
    ) -> Result<Receipt, ActionError> {
        WireAction::new(action, key, prepared)?.submit(state).await
    }

    struct Daemon(Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            // Send SIGTERM to this test's owned daemon. It will perform guardian cleanup.
            let _ = Command::new("/bin/kill")
                .args(["-TERM", &self.0.id().to_string()])
                .status();
            let _ = self.0.wait();
        }
    }

    fn start_daemon(state: &Path, bin: &Path) -> Daemon {
        Daemon(
            Command::new(std::env::var_os("ROOST_SMOKE_DAEMON").unwrap())
                .arg("--state-dir")
                .arg(state)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    async fn committed_reply_relay(
        state: &Path,
    ) -> (PathBuf, tokio::task::JoinHandle<serde_json::Value>) {
        use roost_ipc::{
            MAX_REQUEST, MAX_RESPONSE, endpoint::SOCKET_NAME, read_frame, write_frame,
        };
        use tokio::{
            io::BufReader,
            net::{UnixListener, UnixStream},
        };

        let proxy = state.with_extension("proxy");
        fs::create_dir(&proxy).unwrap();
        fs::set_permissions(&proxy, fs::Permissions::from_mode(0o700)).unwrap();
        let socket = proxy.join(SOCKET_NAME);
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let daemon_socket = state.join(SOCKET_NAME);
        let relay = tokio::spawn(async move {
            let (outbound, _) = listener.accept().await.unwrap();
            let mut outbound = BufReader::new(outbound);
            let mut daemon = BufReader::new(UnixStream::connect(daemon_socket).await.unwrap());
            let mut response = Vec::new();
            for forward_to_client in [true, false] {
                let frame = read_frame(&mut outbound, MAX_REQUEST)
                    .await
                    .unwrap()
                    .unwrap();
                write_frame(daemon.get_mut(), &frame).await.unwrap();
                response = read_frame(&mut daemon, MAX_RESPONSE)
                    .await
                    .unwrap()
                    .unwrap();
                if forward_to_client {
                    write_frame(outbound.get_mut(), &response).await.unwrap();
                }
            }
            // The real daemon's receipt has arrived at the relay. Close the
            // desktop connection before delivering any of the mutation reply.
            serde_json::from_slice::<serde_json::Value>(&response).unwrap()
        });
        (proxy, relay)
    }

    async fn drop_committed_reply(state: &Path, request: &WireAction) {
        let (proxy, relay) = committed_reply_relay(state).await;
        assert!(matches!(
            request.submit(&proxy).await,
            Err(ActionError::Uncertain)
        ));
        assert_eq!(
            relay.await.unwrap()["result"]["operation_id"],
            request.key().to_string()
        );
    }

    #[tokio::test]
    #[ignore = "requires ROOST_SMOKE_DAEMON and ROOST_SMOKE_WORKER"]
    async fn real_daemon_setup_bridge_recovers_commit_and_starts_each_service_deliberately() {
        use crate::onboarding::{Service, SetupRequest, StartService, services, start_service};
        use roost_ipc::setup::{Draft, Finish, Inspect, Settings, SourceObservation};

        let fixture = tempfile::Builder::new()
            .prefix("roost-desk-setup-")
            .tempdir_in("/private/tmp")
            .unwrap();
        let state = fixture.path().join("state");
        let path = fixture.path().join("App With Spaces");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), "graceful").unwrap();
        fs::write(
            path.join("composer.json"),
            r#"{"require":{"laravel/horizon":"*"}}"#,
        )
        .unwrap();
        let source = path.join(".roost.json");
        fs::write(
            &source,
            r#"{"version":1,"name":"Dispatch","php":{"provider":"system"},"workers":[{"key":"reports","name":"Reports","connection":"database"}],"scheduler":{}}"#,
        ).unwrap();
        let php = fixture.path().join("php");
        fs::copy(std::env::var_os("ROOST_SMOKE_WORKER").unwrap(), &php).unwrap();
        fs::set_permissions(&php, fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = start_daemon(&state, fixture.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;

        let mut cli = Client::connect(&state).await.unwrap();
        assert!(crate::onboarding::supported(&cli));
        let candidate = cli
            .inspect_setup(&Inspect { path: path.clone() })
            .await
            .unwrap();
        let preview = cli
            .review_setup(&Draft {
                root: candidate.root,
                source: SourceObservation::from(&candidate.source),
                settings: Settings::Portable,
            })
            .await
            .unwrap();
        let key = Uuid::new_v4();
        let request = SetupRequest::new(&Finish {
            reviewed: preview.reviewed,
            idempotency_key: key,
        })
        .unwrap();
        let (proxy, relay) = committed_reply_relay(&state).await;
        let mut desktop = Client::connect(&proxy).await.unwrap();
        assert!(matches!(
            request.submit(&mut desktop).await,
            Err(ActionError::Uncertain)
        ));
        assert_eq!(
            relay.await.unwrap()["result"]["operation_id"],
            key.to_string()
        );

        // Receipt recovery stays read-only and succeeds even after the source is gone
        // and the daemon instance that originally committed the request has restarted.
        drop(daemon);
        fs::remove_file(&source).unwrap();
        let _daemon = start_daemon(&state, fixture.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        let receipt = request.recover(&state).await.unwrap().unwrap();
        let project = receipt.result.project;
        assert_eq!(receipt.operation_id, key);
        assert_eq!(project.path, path);
        assert_eq!(project.desired_state, DesiredState::Stopped);
        assert!(!project.autostart);
        let mut cli = Client::connect(&state).await.unwrap();
        assert_eq!(cli.list_projects().await.unwrap().len(), 1);
        let params = ProjectParams { id: project.id };
        assert!(cli.list_processes(&params).await.unwrap().is_empty());
        assert!(
            cli.scheduler_status(&params)
                .await
                .unwrap()
                .process
                .is_none()
        );
        let completion = services(&mut cli, &params).await.unwrap();
        let bridge = crate::Bridge {
            state_dir: state,
            active: Default::default(),
            diagnostics: Default::default(),
            feeds: Default::default(),
            operation: Default::default(),
        };
        let launch = |service, allow_horizon| StartService {
            fence: completion.fence.clone(),
            service,
            allow_horizon,
            key: Uuid::new_v4(),
        };
        assert!(matches!(
            start_service(&bridge, launch(Service::Workers, false)).await,
            Err(ActionError::Rejected { reason: "horizon" })
        ));
        start_service(&bridge, launch(Service::Scheduler, false))
            .await
            .unwrap();
        assert!(cli.list_processes(&params).await.unwrap().is_empty());
        assert_eq!(
            cli.scheduler_status(&params).await.unwrap().desired_state,
            DesiredState::Running
        );
        start_service(&bridge, launch(Service::Workers, true))
            .await
            .unwrap();
        assert_eq!(
            cli.get_project(&roost_ipc::GetParams { id: project.id })
                .await
                .unwrap()
                .desired_state,
            DesiredState::Running
        );
    }

    #[tokio::test]
    #[ignore = "requires ROOST_SMOKE_DAEMON"]
    async fn real_daemon_portable_bridge_fences_source_and_recovers_exact_receipt() {
        use roost_ipc::config::{Outcome, Target};

        let root = tempfile::Builder::new()
            .prefix("roost-desk-portable-")
            .tempdir_in("/private/tmp")
            .unwrap();
        let state = root.path().join("state");
        let path = root.path().join("Dispatch");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), "fixture").unwrap();
        let source = path.join(".roost.json");
        let first = r#"{"version":1,"name":"First"}"#;
        let second = r#"{"version":1,"name":"Second"}"#;
        fs::write(&source, first).unwrap();
        let daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        let id = execute(&state, Action::Add { path }, Uuid::new_v4(), None)
            .await
            .unwrap()
            .project_id;
        let mut cli = Client::connect(&state).await.unwrap();
        let target = Target::Project { id };
        let first_review = cli
            .validate_portable(&target)
            .await
            .unwrap()
            .review
            .unwrap();
        fs::write(&source, second).unwrap();
        assert!(matches!(
            execute(
                &state,
                Action::ApplyPortable {
                    id,
                    review: first_review
                },
                Uuid::new_v4(),
                None
            )
            .await,
            Err(ActionError::Rejected {
                reason: "portable_stale"
            })
        ));
        let review = cli
            .validate_portable(&target)
            .await
            .unwrap()
            .review
            .unwrap();
        let key = Uuid::new_v4();
        let request = WireAction::new(
            Action::ApplyPortable {
                id,
                review: review.clone(),
            },
            key,
            None,
        )
        .unwrap();
        assert_eq!(
            request.request.params["review"],
            serde_json::to_value(review).unwrap()
        );
        assert_eq!(request.request.params["idempotency_key"], key.to_string());
        drop_committed_reply(&state, &request).await;

        fs::remove_file(&source).unwrap();
        drop(daemon);
        let _daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        let receipt = request.recover(&state).await.unwrap().unwrap();
        assert_eq!(receipt.operation_id, key);
        assert_eq!(receipt.portable_outcome, Some(Outcome::Applied));
        let mut cli = Client::connect(&state).await.unwrap();
        let status = cli.portable_config(id).await.unwrap();
        assert_eq!(status.effective.project.name, "Second");
        assert_eq!(status.source, roost_ipc::config::Source::Missing);
        let detached = execute(
            &state,
            Action::DetachPortable {
                id,
                configuration_hash: status.effective.configuration_hash,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(detached.portable_outcome, Some(Outcome::Detached));
        assert!(
            cli.list_processes(&ProjectParams { id })
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    #[ignore = "requires the built daemon alongside ROOST_SMOKE_WORKER"]
    async fn real_daemon_worker_profile_bridge_recovers_original_scale_and_rejects_stale_edit() {
        let root = tempfile::Builder::new()
            .prefix("roost-desk-profile-")
            .tempdir_in("/private/tmp")
            .unwrap();
        let state = root.path().join("state");
        let path = root.path().join("Dispatch");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), "graceful").unwrap();
        let _daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        let id = execute(&state, Action::Add { path }, Uuid::new_v4(), None)
            .await
            .unwrap()
            .project_id;
        execute(
            &state,
            Action::CreateProfile {
                id,
                name: "Jobs".into(),
                connection: "database".into(),
                queues: vec![],
                instances: 1,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        let mut cli = Client::connect(&state).await.unwrap();
        let params = ProjectParams { id };
        let profile = cli.list_profiles(&params).await.unwrap().remove(0);
        let key = Uuid::new_v4();
        let scale = |revision, instances| Action::ScaleProfile {
            id,
            profile_id: profile.id,
            revision,
            instances,
        };
        let request = WireAction::new(scale(profile.revision, 2), key, None).unwrap();
        drop_committed_reply(&state, &request).await;
        let updated = cli.list_profiles(&params).await.unwrap().remove(0);
        assert_eq!(updated.desired_instances, 2);
        execute(&state, scale(updated.revision, 3), Uuid::new_v4(), None)
            .await
            .unwrap();
        assert_eq!(
            request.recover(&state).await.unwrap().unwrap().operation_id,
            key
        );
        assert_eq!(
            cli.list_profiles(&params).await.unwrap()[0].desired_instances,
            3
        );
        let edit = |revision| Action::UpdateProfile {
            id,
            profile_id: profile.id,
            revision,
            settings: WorkerSettings {
                name: "Renamed jobs".into(),
                connection: profile.connection.clone(),
                queues: profile.queues.clone(),
                sleep_seconds: profile.sleep_seconds,
                tries: profile.tries,
                timeout_seconds: profile.timeout_seconds,
                graceful_stop_seconds: profile.graceful_stop_seconds,
                crash_restart: profile.crash_restart,
                code_restart: profile.code_restart,
                notifications: profile.notifications,
                enabled: profile.enabled,
            },
        };
        assert!(matches!(
            execute(&state, edit(profile.revision), Uuid::new_v4(), None).await,
            Err(ActionError::Rejected { reason: "conflict" })
        ));
        let current = cli.list_profiles(&params).await.unwrap().remove(0);
        execute(&state, edit(current.revision), Uuid::new_v4(), None)
            .await
            .unwrap();
        let saved = cli.list_profiles(&params).await.unwrap().remove(0);
        assert_eq!(saved.name, "Renamed jobs");
        assert_eq!(saved.desired_instances, 3);
        let project = cli.get_project(&roost_ipc::GetParams { id }).await.unwrap();
        let snapshot = detail(&mut cli, &project).await.unwrap();
        assert_eq!(
            snapshot.capabilities.contains(&"log.read"),
            cli.supports("log.read")
        );
        assert_eq!(
            snapshot.capabilities.contains(&"log.subscribe"),
            cli.supports("log.subscribe")
        );
        assert_eq!(snapshot.worker_phase, Some(WorkerRuntimePhase::Stopped));
        assert!(snapshot.workers.unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "requires the built daemon alongside ROOST_SMOKE_WORKER"]
    async fn real_daemon_group_bridge_recovers_committed_stop_and_rejects_stale_membership() {
        use crate::group_ops::{Action as GroupAction, Operation, Request};
        use roost_ipc::groups::{GroupMembershipParams, GroupParams};

        let root = tempfile::Builder::new()
            .prefix("roost-desk-group-")
            .tempdir_in("/private/tmp")
            .unwrap();
        let state = root.path().join("state");
        let path = root.path().join("Dispatch");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), "graceful").unwrap();
        let php = root.path().join("php");
        fs::copy(std::env::var_os("ROOST_SMOKE_WORKER").unwrap(), &php).unwrap();
        let daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;

        let project = execute(&state, Action::Add { path }, Uuid::new_v4(), None)
            .await
            .unwrap()
            .project_id;
        let mut create = Request::prepare(
            &state,
            GroupAction::Create {
                name: "Fleet".into(),
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap();
        let group = create.submit(&state).await.unwrap().group_id;
        let mut cli = Client::connect(&state).await.unwrap();
        let old = cli.get_group(&GroupParams { id: group }).await.unwrap();
        let attached = cli
            .add_project_to_group(&GroupMembershipParams {
                id: group,
                project_id: project,
                expected_revision: old.group.revision,
                idempotency_key: None,
            })
            .await
            .unwrap()
            .result;
        cli.configure_scheduler(&ConfigureSchedulerParams {
            id: project,
            expected_revision: None,
            options: SchedulerOptions {
                enabled: false,
                ..SchedulerOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap();
        let configured = cli.get_group(&GroupParams { id: group }).await.unwrap();
        let launchable = configured.members[0].launchable.unwrap();
        assert!(!launchable.workers && !launchable.scheduler);
        assert_eq!(
            configured.members[0].scheduler_desired_state,
            Some(DesiredState::Stopped)
        );
        let action = GroupAction::Lifecycle {
            id: group,
            revision: attached.group.revision,
            members: vec![project],
            operation: Operation::Start,
            horizon: vec![],
        };
        assert!(matches!(
            Request::prepare(&state, action, Uuid::new_v4()).await,
            Err(ActionError::GroupPreparation {
                reason: "nothing_prepared",
                ..
            })
        ));
        let stop = |revision, members| GroupAction::Lifecycle {
            id: group,
            revision,
            members,
            operation: Operation::Stop,
            horizon: vec![],
        };
        for action in [
            stop(old.group.revision, vec![project]),
            stop(attached.group.revision, vec![]),
        ] {
            assert!(matches!(
                Request::prepare(&state, action, Uuid::new_v4()).await,
                Err(ActionError::Rejected { reason: "conflict" })
            ));
        }

        let mut request = Request::prepare(
            &state,
            stop(attached.group.revision, vec![project]),
            Uuid::new_v4(),
        )
        .await
        .unwrap();
        let (proxy, relay) = committed_reply_relay(&state).await;
        assert!(matches!(
            request.submit(&proxy).await,
            Err(ActionError::Uncertain)
        ));
        assert_eq!(
            relay.await.unwrap()["result"]["operation_id"],
            request.key().to_string()
        );
        drop(daemon);

        let _daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        let receipt =
            serde_json::to_value(request.recover(&state).await.unwrap().unwrap()).unwrap();
        assert_eq!(receipt["operation_id"], request.key().to_string());
        assert_eq!(receipt["outcomes"][0]["id"], project.0.to_string());
        assert_eq!(receipt["outcomes"][0]["status"], "accepted");

        let mut cli = Client::connect(&state).await.unwrap();
        let revision = cli
            .get_group(&GroupParams { id: group })
            .await
            .unwrap()
            .group
            .revision;
        let mut rename = Request::prepare(
            &state,
            GroupAction::Rename {
                id: group,
                revision,
                name: "Renamed".into(),
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap();
        assert_eq!(rename.submit(&state).await.unwrap().group_id, group);
        let current = cli.get_group(&GroupParams { id: group }).await.unwrap();
        assert_eq!(current.group.name, "Renamed");
        assert_eq!(current.members[0].project.id, project);

        for attach in [false, true, false] {
            let revision = cli
                .get_group(&GroupParams { id: group })
                .await
                .unwrap()
                .group
                .revision;
            let mut membership = Request::prepare(
                &state,
                GroupAction::Membership {
                    id: group,
                    revision,
                    project_id: project,
                    attach,
                },
                Uuid::new_v4(),
            )
            .await
            .unwrap();
            assert_eq!(membership.submit(&state).await.unwrap().group_id, group);
            let current = cli.get_group(&GroupParams { id: group }).await.unwrap();
            assert_eq!(current.members.len(), usize::from(attach));
        }
        let revision = cli
            .get_group(&GroupParams { id: group })
            .await
            .unwrap()
            .group
            .revision;
        let mut deleted = Request::prepare(
            &state,
            GroupAction::Delete {
                id: group,
                revision,
            },
            Uuid::new_v4(),
        )
        .await
        .unwrap();
        assert_eq!(deleted.submit(&state).await.unwrap().group_id, group);
        assert!(cli.list_groups().await.unwrap().is_empty());
        assert_eq!(cli.list_projects().await.unwrap()[0].id, project);
    }

    #[test]
    fn launch_payload_rejects_renderer_supplied_php() {
        let project = Uuid::new_v4();
        let ticket = Uuid::new_v4();
        let action: Action = serde_json::from_value(serde_json::json!({
            "kind":"restart_workers","id":project,"ticket":ticket,"allow_horizon":false
        }))
        .unwrap();
        assert_eq!(action.method(), "project.restart");
        assert_eq!(action.launch(), Some((ProjectId(project), ticket)));
        assert!(
            serde_json::from_value::<Action>(serde_json::json!({
                "kind":"start_scheduler","id":project,"ticket":ticket,"php":"/untrusted"
            }))
            .is_err()
        );
    }

    async fn wait_for<F, Fut>(mut ready: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !ready().await {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("fixture condition did not settle");
    }

    #[tokio::test]
    #[ignore = "requires ROOST_SMOKE_DAEMON and ROOST_SMOKE_WORKER executables"]
    async fn real_daemon_registration_replay_and_independent_worker_scheduler_intents() {
        let root = tempfile::Builder::new()
            .prefix("roost-desk-")
            .tempdir_in("/private/tmp")
            .unwrap();
        let state = root.path().join("state");
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let php = bin.join("php");
        fs::copy(std::env::var_os("ROOST_SMOKE_WORKER").unwrap(), &php).unwrap();
        fs::set_permissions(&php, fs::Permissions::from_mode(0o700)).unwrap();
        let _daemon = start_daemon(&state, &bin);

        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        let path = root.path().join("Dispatch");
        fs::create_dir(&path).unwrap();
        let invalid = execute(
            &state,
            Action::Add { path: path.clone() },
            Uuid::new_v4(),
            None,
        )
        .await;
        assert!(matches!(
            invalid,
            Err(ActionError::Rejected {
                reason: "validation"
            })
        ));
        fs::write(path.join("artisan"), "graceful").unwrap();
        let registration_key = Uuid::new_v4();
        let first = execute(
            &state,
            Action::Add { path: path.clone() },
            registration_key,
            None,
        )
        .await
        .unwrap();
        let replayed = execute(&state, Action::Add { path }, registration_key, None)
            .await
            .unwrap();
        let id = first.project_id;
        assert_eq!(replayed.operation_id, registration_key);
        assert_eq!(replayed.project_id, id);

        execute(
            &state,
            Action::CreateProfile {
                id,
                name: "Default".into(),
                connection: "database".into(),
                queues: vec!["critical".into(), "default".into()],
                instances: 1,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        execute(
            &state,
            Action::ConfigureScheduler { id },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        let resolved = prepare(&state, id, Some(PhpProvider::System))
            .await
            .unwrap();
        assert_eq!(resolved.php, php);
        execute(
            &state,
            Action::StartWorkers {
                id,
                ticket: resolved.ticket(),
                allow_horizon: false,
            },
            Uuid::new_v4(),
            Some(&resolved),
        )
        .await
        .unwrap();
        execute(
            &state,
            Action::StartScheduler {
                id,
                ticket: resolved.ticket(),
            },
            Uuid::new_v4(),
            Some(&resolved),
        )
        .await
        .unwrap();
        wait_for(|| async {
            let mut client = Client::connect(&state).await.unwrap();
            let params = ProjectParams { id };
            client
                .list_processes(&params)
                .await
                .unwrap()
                .iter()
                .any(|slot| slot.state == ObservedState::Running)
                && client
                    .scheduler_status(&params)
                    .await
                    .unwrap()
                    .process
                    .is_some_and(|slot| slot.state == ObservedState::Running)
        })
        .await;
        let mut cli = Client::connect(&state).await.unwrap();
        let params = ProjectParams { id };
        let old_scheduler = cli
            .scheduler_status(&params)
            .await
            .unwrap()
            .process
            .unwrap()
            .identity
            .unwrap()
            .pid;
        let old_worker = cli.list_processes(&params).await.unwrap()[0]
            .identity
            .unwrap()
            .pid;
        execute(
            &state,
            Action::RestartWorkers {
                id,
                ticket: resolved.ticket(),
                allow_horizon: false,
            },
            Uuid::new_v4(),
            Some(&resolved),
        )
        .await
        .unwrap();
        wait_for(|| async {
            Client::connect(&state)
                .await
                .unwrap()
                .list_processes(&ProjectParams { id })
                .await
                .unwrap()
                .iter()
                .any(|p| {
                    p.state == ObservedState::Running
                        && p.identity.is_some_and(|p| p.pid != old_worker)
                })
        })
        .await;
        execute(&state, Action::StopWorkers { id }, Uuid::new_v4(), None)
            .await
            .unwrap();
        assert_eq!(
            cli.get_project(&roost_ipc::GetParams { id })
                .await
                .unwrap()
                .desired_state,
            DesiredState::Stopped
        );
        let scheduler = cli.scheduler_status(&params).await.unwrap();
        assert_eq!(scheduler.desired_state, DesiredState::Running);
        assert_eq!(
            scheduler.process.unwrap().identity.unwrap().pid,
            old_scheduler
        );
        execute(&state, Action::StopScheduler { id }, Uuid::new_v4(), None)
            .await
            .unwrap();
        wait_for(|| async {
            let mut client = Client::connect(&state).await.unwrap();
            client
                .list_processes(&ProjectParams { id })
                .await
                .unwrap()
                .iter()
                .all(|p| p.state == ObservedState::Stopped)
                && client
                    .scheduler_status(&ProjectParams { id })
                    .await
                    .unwrap()
                    .process
                    .is_none_or(|p| p.state == ObservedState::Stopped)
        })
        .await;
        let original = cli.get_project(&roost_ipc::GetParams { id }).await.unwrap();
        execute(
            &state,
            Action::Watch {
                id,
                revision: original.revision,
                enabled: true,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        let stale = execute(
            &state,
            Action::Watch {
                id,
                revision: original.revision,
                enabled: false,
            },
            Uuid::new_v4(),
            None,
        )
        .await;
        assert!(matches!(
            stale,
            Err(ActionError::Rejected { reason: "conflict" })
        ));
        let current = cli.get_project(&roost_ipc::GetParams { id }).await.unwrap();
        assert!(current.watch_enabled);
        execute(
            &state,
            Action::Watch {
                id,
                revision: current.revision,
                enabled: false,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        let latest = cli.get_project(&roost_ipc::GetParams { id }).await.unwrap();
        execute(
            &state,
            Action::Remove {
                id,
                revision: latest.revision,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        assert!(cli.list_projects().await.unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "requires the built daemon and CLI alongside ROOST_SMOKE_WORKER"]
    async fn real_daemon_recovers_lost_reply_and_fences_unaccepted_mutations() {
        let root = tempfile::Builder::new()
            .prefix("roost-desk-receipt-")
            .tempdir_in("/private/tmp")
            .unwrap();
        let state = root.path().join("state");
        let path = root.path().join("Dispatch Team");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), "graceful").unwrap();
        let php = root.path().join("php");
        fs::copy(std::env::var_os("ROOST_SMOKE_WORKER").unwrap(), &php).unwrap();
        let daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;

        let id = execute(&state, Action::Add { path }, Uuid::new_v4(), None)
            .await
            .unwrap()
            .project_id;
        let mut cli = Client::connect(&state).await.unwrap();
        let cli_path =
            PathBuf::from(std::env::var_os("ROOST_SMOKE_DAEMON").unwrap()).with_file_name("roost");
        let cli_state = state.clone();
        let configure_cli = tokio::task::spawn_blocking(move || {
            Command::new(cli_path)
                .arg("--state-dir")
                .arg(cli_state)
                .args([
                    "scheduler",
                    "configure",
                    &id.0.to_string(),
                    "--options-json",
                    r#"{"graceful_stop_seconds":27}"#,
                ])
                .output()
                .unwrap()
        });
        // The real CLI races a prepared desktop create with different options.
        let (cli_result, desktop_result) = tokio::join!(
            configure_cli,
            execute(
                &state,
                Action::ConfigureScheduler { id },
                Uuid::new_v4(),
                None
            ),
        );
        let cli_result = cli_result.unwrap();
        let cli_won = cli_result.status.success();
        assert_ne!(cli_won, desktop_result.is_ok(), "{cli_result:?}");
        if !cli_won {
            assert!(
                String::from_utf8_lossy(&cli_result.stderr).contains("revision"),
                "{cli_result:?}"
            );
        }
        let configured = cli
            .scheduler_status(&ProjectParams { id })
            .await
            .unwrap()
            .profile
            .unwrap();
        assert_eq!(
            configured.graceful_stop_seconds,
            if cli_won { 27 } else { 15 }
        );
        assert!(matches!(
            execute(
                &state,
                Action::ConfigureScheduler { id },
                Uuid::new_v4(),
                None
            )
            .await,
            Err(ActionError::Rejected { reason: "conflict" })
        ));
        assert_eq!(
            cli.scheduler_status(&ProjectParams { id })
                .await
                .unwrap()
                .profile
                .unwrap()
                .revision,
            configured.revision
        );

        cli.configure_scheduler(&ConfigureSchedulerParams {
            id,
            expected_revision: Some(configured.revision),
            options: SchedulerOptions {
                graceful_stop_seconds: 31,
                ..Default::default()
            },
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap();
        assert!(matches!(
            execute(
                &state,
                Action::ConfigureScheduler { id },
                Uuid::new_v4(),
                None
            )
            .await,
            Err(ActionError::Rejected { reason: "conflict" })
        ));
        assert_eq!(
            cli.scheduler_status(&ProjectParams { id })
                .await
                .unwrap()
                .profile
                .unwrap()
                .graceful_stop_seconds,
            31
        );

        let mut expired = prepare(&state, id, Some(PhpProvider::System))
            .await
            .unwrap();
        expired.prepared -= Duration::from_secs(61);
        assert!(matches!(
            WireAction::new(
                Action::StartScheduler {
                    id,
                    ticket: expired.ticket()
                },
                Uuid::new_v4(),
                Some(&expired)
            ),
            Err(ActionError::Rejected {
                reason: "expired_launch"
            })
        ));

        let prepared = prepare(&state, id, Some(PhpProvider::System))
            .await
            .unwrap();
        let launch = || Action::StartScheduler {
            id,
            ticket: prepared.ticket(),
        };
        let accepted = WireAction::new(launch(), Uuid::new_v4(), Some(&prepared)).unwrap();
        let unaccepted = WireAction::new(launch(), Uuid::new_v4(), Some(&prepared)).unwrap();
        drop_committed_reply(&state, &accepted).await;
        wait_for(|| async { accepted.recover(&state).await.unwrap().is_some() }).await;
        let receipt = accepted.recover(&state).await.unwrap().unwrap();
        assert_eq!(receipt.project_id, id);
        assert_eq!(receipt.operation_id, accepted.key());
        assert!(unaccepted.recover(&state).await.unwrap().is_none());
        let wrong_payload =
            WireAction::new(Action::StopScheduler { id }, accepted.key(), None).unwrap();
        assert!(matches!(
            wrong_payload.recover(&state).await,
            Err(ActionError::Rejected { reason: "conflict" })
        ));

        let revision = cli
            .get_project(&roost_ipc::GetParams { id })
            .await
            .unwrap()
            .revision;
        execute(
            &state,
            Action::SetAutostart {
                id,
                revision,
                enabled: true,
            },
            Uuid::new_v4(),
            None,
        )
        .await
        .unwrap();
        for action in [
            Action::SetAutostart {
                id,
                revision,
                enabled: false,
            },
            Action::Remove { id, revision },
        ] {
            assert!(matches!(
                execute(&state, action, Uuid::new_v4(), None).await,
                Err(ActionError::Rejected { reason: "conflict" })
            ));
        }
        assert!(
            cli.get_project(&roost_ipc::GetParams { id })
                .await
                .unwrap()
                .autostart
        );
        assert!(matches!(
            unaccepted.submit(&state).await,
            Err(ActionError::Rejected { reason: "conflict" })
        ));
        assert!(accepted.recover(&state).await.unwrap().is_some());

        execute(&state, Action::StopScheduler { id }, Uuid::new_v4(), None)
            .await
            .unwrap();
        let before_restart = prepare(&state, id, Some(PhpProvider::System))
            .await
            .unwrap();
        let prior_daemon = WireAction::new(
            Action::StartScheduler {
                id,
                ticket: before_restart.ticket(),
            },
            Uuid::new_v4(),
            Some(&before_restart),
        )
        .unwrap();
        fs::write(&php, "replaced runtime").unwrap();
        assert!(matches!(
            WireAction::new(
                Action::StartScheduler {
                    id,
                    ticket: before_restart.ticket()
                },
                Uuid::new_v4(),
                Some(&before_restart)
            ),
            Err(ActionError::Rejected {
                reason: "expired_launch"
            })
        ));
        drop(daemon);
        let _daemon = start_daemon(&state, root.path());
        wait_for(|| async { Client::connect(&state).await.is_ok() }).await;
        assert!(accepted.recover(&state).await.unwrap().is_some());
        assert!(prior_daemon.recover(&state).await.unwrap().is_none());
        assert!(matches!(
            prior_daemon.submit(&state).await,
            Err(ActionError::Rejected { reason: "conflict" })
        ));
        assert_eq!(
            Client::connect(&state)
                .await
                .unwrap()
                .scheduler_status(&ProjectParams { id })
                .await
                .unwrap()
                .desired_state,
            DesiredState::Stopped
        );
    }
}
