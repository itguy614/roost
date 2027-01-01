use std::time::Instant;

use roost_core::{
    CodeRestartPolicy, ConfigOwner, DesiredState, Project, ProjectId, Revision, WorkerProfile,
    WorkerProfileId,
    worker_runtime::{
        LaunchIntent, MAX_GRACEFUL_STOP_SECONDS, MAX_PROFILE_INSTANCES, ProjectIntent,
        WorkerLeaseState,
    },
};
use roost_ipc::{
    Mutation, RpcError,
    workers::{
        AutostartParams, CreateWorkerParams, EditWorkerParams, Intent, LaunchParams, ProjectParams,
        RestartProfileParams, RestartWorkerParams, ScaleWorkerParams, StopParams,
        UpdateWorkerParams, WorkerSettings,
    },
};
use roost_store::{Error as StoreError, Store};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    DaemonService, decode, encode, internal_error, request_key, rpc, store_error, supervisor,
};

pub enum WorkerCall {
    Create(CreateWorkerParams),
    Update(UpdateWorkerParams),
    Edit(EditWorkerParams),
    RestartWorker(RestartWorkerParams),
    RestartProfile(RestartProfileParams),
    Scale(ScaleWorkerParams),
    ListProfiles(ProjectParams),
    ListProcesses(ProjectParams),
    Status(ProjectParams),
    Logs(ProjectParams),
    Crashes(ProjectParams),
    Autostart(AutostartParams),
    Launch(LaunchParams, bool),
    Stop(StopParams),
}

impl WorkerCall {
    pub fn decode(method: &str, params: Value) -> Result<Self, RpcError> {
        match method {
            "worker.profile.create" => Ok(Self::Create(decode(params)?)),
            "worker.profile.restart" => Ok(Self::RestartProfile(decode(params)?)),
            "process.restart" => Ok(Self::RestartWorker(decode(params)?)),
            "worker.profile.edit" => Ok(Self::Edit(decode(params)?)),
            "worker.profile.update" => Ok(Self::Update(decode(params)?)),
            "worker.profile.scale" => Ok(Self::Scale(decode(params)?)),
            "worker.profile.list" => Ok(Self::ListProfiles(decode(params)?)),
            "worker.project.status" => Ok(Self::Status(decode(params)?)),
            "process.list" => Ok(Self::ListProcesses(decode(params)?)),
            "worker.crashes" => Ok(Self::Crashes(decode(params)?)),
            "project.setAutostart" => Ok(Self::Autostart(decode(params)?)),
            "log.tail" => Ok(Self::Logs(decode(params)?)),
            "project.start" => Ok(Self::Launch(decode(params)?, false)),
            "project.restart" => Ok(Self::Launch(decode(params)?, true)),
            "project.stop" => Ok(Self::Stop(decode(params)?)),
            _ => Err(RpcError::new(rpc::METHOD_NOT_FOUND, "method not available")),
        }
    }

    pub fn execute(self, service: &DaemonService) -> Result<Value, RpcError> {
        let mut supervisor = service.workers.lock().map_err(|_| internal_error())?;
        let status_stage = match &self {
            Self::ListProcesses(_) => Some("process_list"),
            Self::Status(_) => Some("worker_project_status"),
            _ => None,
        };
        let store_started = Instant::now();
        let store = if matches!(
            &self,
            Self::Stop(_)
                | Self::ListProcesses(_)
                | Self::Status(_)
                | Self::Update(_)
                | Self::Edit(_)
                | Self::RestartWorker(_)
                | Self::RestartProfile(_)
                | Self::Scale(_)
        ) {
            Store::open_for_metric_writes(&service.db)
        } else {
            Store::open(&service.db)
        }
        .map_err(|error| {
            if let Some(stage) = status_stage {
                let stage = if stage == "process_list" {
                    "process_list.connection_open"
                } else {
                    "worker_project_status.connection_open"
                };
                crate::database_diagnostics::report_busy(stage, &error, store_started);
            }
            store_error(error)
        })?
        .with_event_wake(service.feeds.event_wake.clone());
        match self {
            Self::Create(params) => {
                let key = request_key("worker.profile.create", &params)?;
                supervisor
                    .clean_previous(&store, params.project_id)
                    .map_err(worker_error)?;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        let project = store
                            .get_project(params.project_id)?
                            .ok_or(StoreError::NotFound)?;
                        if project.config_owner == ConfigOwner::File {
                            return Err(supervisor::Error::Conflict(
                                "worker profiles are owned by the portable project configuration",
                            ));
                        }
                        supervisor.validate_config_change(&store, params.project_id)?;
                        let options = params.options;
                        check_profile_limits(options.instances, options.graceful_stop_seconds)?;
                        let profile = WorkerProfile {
                            id: WorkerProfileId(Uuid::new_v4()),
                            project_id: params.project_id,
                            name: params.name,
                            connection: params.connection,
                            queues: options.queues,
                            desired_instances: options.instances,
                            sleep_seconds: options.sleep_seconds,
                            tries: options.tries,
                            timeout_seconds: options.timeout_seconds,
                            graceful_stop_seconds: options.graceful_stop_seconds,
                            crash_restart: options.crash_restart,
                            code_restart: CodeRestartPolicy::Never,
                            notifications: false,
                            enabled: true,
                            revision: Revision(1),
                        };
                        store.create_worker_profile(&profile)?;
                        Ok(profile)
                    })?;
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Update(params) => {
                let key = request_key("worker.profile.update", &params)?;
                if let Some(profile) = store.get_worker_profile(params.id).map_err(store_error)? {
                    supervisor
                        .clean_previous(&store, profile.project_id)
                        .map_err(worker_error)?;
                }
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        let (project, profile) =
                            editable_profile(&store, params.id, params.expected_revision)?;
                        supervisor.validate_config_change(&store, project.id)?;
                        if store.project_intent(project.id)?.desired() != DesiredState::Stopped {
                            return Err(supervisor::Error::Conflict(
                                "stop the project before editing worker settings",
                            ));
                        }
                        let profile = store
                            .update_worker_profile(with_settings(profile, params.settings)?)?;
                        if profile.enabled {
                            store.unretire_local_worker(project.id, profile.id)?;
                        }
                        Ok(profile)
                    })?;
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Edit(params) => {
                let key = request_key("worker.profile.edit", &params)?;
                let mut restart = None;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        supervisor.validate_mutation()?;
                        let (project, profile) =
                            editable_profile(&store, params.id, params.expected_revision)?;
                        if store
                            .project_leases::<WorkerProfileId>(project.id)?
                            .iter()
                            .any(|lease| {
                                lease.profile_id == params.id
                                    && matches!(
                                        lease.state,
                                        WorkerLeaseState::Reserved | WorkerLeaseState::Claimed
                                    )
                            })
                        {
                            return Err(supervisor::Error::Conflict(
                                "wait for this profile's workers to finish starting before editing",
                            ));
                        }
                        let profile = with_settings(profile, params.settings)?;
                        if params.restart {
                            restart = Some(
                                supervisor.prepare_profile_restart(&store, &project, &profile)?,
                            );
                        }
                        let profile = store.update_worker_profile(profile)?;
                        if profile.enabled {
                            store.unretire_local_worker(project.id, profile.id)?;
                        }
                        Ok(profile)
                    })?;
                if let Some(plan) = restart {
                    supervisor.apply_profile_restart(&result, plan);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::RestartProfile(params) => {
                let key = request_key("worker.profile.restart", &params)?;
                let mut restart = None;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        supervisor.validate_mutation()?;
                        let profile = store
                            .get_worker_profile(params.id)?
                            .filter(|profile| profile.project_id == params.project_id)
                            .ok_or(StoreError::NotFound)?;
                        if profile.revision != params.expected_revision {
                            return Err(StoreError::RevisionConflict.into());
                        }
                        if !profile.enabled || profile.desired_instances == 0 {
                            return Err(supervisor::Error::Conflict(
                                "the worker profile has no enabled instances",
                            ));
                        }
                        let project = store
                            .get_project(params.project_id)?
                            .ok_or(StoreError::NotFound)?;
                        let plan =
                            supervisor.prepare_profile_restart(&store, &project, &profile)?;
                        restart = Some((profile, plan));
                        Ok(Intent {
                            id: params.project_id,
                            desired_state: DesiredState::Running,
                        })
                    })?;
                if let Some((profile, plan)) = restart {
                    supervisor.apply_profile_restart(&profile, plan);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::RestartWorker(params) => {
                let key = request_key("process.restart", &params)?;
                let mut plan = None;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        plan = Some(supervisor.prepare_worker_restart(&store, &params)?);
                        Ok(Intent {
                            id: params.id,
                            desired_state: DesiredState::Running,
                        })
                    })?;
                if let Some((php, allow_horizon)) = plan {
                    supervisor.apply_worker_restart(&params, &php, allow_horizon);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Scale(params) => {
                let key = request_key("worker.profile.scale", &params)?;
                if let Some(profile) = store.get_worker_profile(params.id).map_err(store_error)? {
                    supervisor
                        .clean_previous(&store, profile.project_id)
                        .map_err(worker_error)?;
                }
                let mut plan = None;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        let (project, mut profile) =
                            editable_profile(&store, params.id, params.expected_revision)?;
                        supervisor.validate_mutation()?;
                        check_profile_limits(params.instances, profile.graceful_stop_seconds)?;
                        if profile.desired_instances == params.instances {
                            return Ok(profile);
                        }
                        profile.desired_instances = params.instances;
                        plan = supervisor.prepare_scale(&store, &project, &profile)?;
                        Ok(store.update_worker_profile(profile)?)
                    })?;
                if let Some(plan) = plan {
                    supervisor.apply_scale(plan);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::ListProfiles(params) => {
                require_project(&store, params.id).map_err(worker_error)?;
                encode(store.list_worker_profiles(params.id).map_err(store_error)?)
            }
            Self::Status(ref params) | Self::ListProcesses(ref params) => {
                let call_stage = if matches!(&self, Self::ListProcesses(_)) {
                    "process_list"
                } else {
                    "worker_project_status"
                };
                let project_started = Instant::now();
                require_project(&store, params.id).map_err(|error| {
                    if let supervisor::Error::Store(store_error) = &error {
                        crate::database_diagnostics::report_busy(
                            if call_stage == "process_list" {
                                "process_list.project_lookup"
                            } else {
                                "worker_project_status.project_lookup"
                            },
                            store_error,
                            project_started,
                        );
                    }
                    worker_error(error)
                })?;
                let status_started = Instant::now();
                let status = supervisor.status(&store, params.id).map_err(|error| {
                    if let supervisor::Error::Store(store_error) = &error {
                        crate::database_diagnostics::report_busy(
                            if call_stage == "process_list" {
                                "process_list.status_read"
                            } else {
                                "worker_project_status.status_read"
                            },
                            store_error,
                            status_started,
                        );
                    }
                    worker_error(error)
                })?;
                if matches!(self, Self::Status(_)) {
                    encode(status)
                } else {
                    encode(status.slots)
                }
            }
            Self::Logs(params) => {
                require_project(&store, params.id).map_err(worker_error)?;
                encode(supervisor.logs(params.id))
            }
            Self::Crashes(params) => {
                require_project(&store, params.id).map_err(worker_error)?;
                supervisor
                    .clean_previous(&store, params.id)
                    .map_err(worker_error)?;
                encode(store.recent_crashes(params.id).map_err(store_error)?)
            }
            Self::Autostart(params) => {
                let key = request_key("project.setAutostart", &params)?;
                let mut changed = false;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        supervisor.validate_mutation()?;
                        crate::mutation_rpc::validate_revision(
                            &store,
                            params.id,
                            params.expected_revision,
                        )?;
                        let mut project =
                            store.get_project(params.id)?.ok_or(StoreError::NotFound)?;
                        if project.autostart != params.enabled {
                            project.autostart = params.enabled;
                            project = store.update_project(project)?;
                        }
                        changed = true;
                        project.desired_state = store.project_intent(params.id)?.desired();
                        Ok(project)
                    })?;
                if changed && !params.enabled {
                    supervisor.cancel_recovery(params.id);
                    supervisor.cancel_scheduler_recovery(params.id);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Launch(params, restart) => {
                let method = if restart {
                    "project.restart"
                } else {
                    "project.start"
                };
                let key = request_key(method, &params)?;
                supervisor
                    .clean_previous(&store, params.id)
                    .map_err(worker_error)?;
                let mut plan = None;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        crate::mutation_rpc::validate_launch(
                            service,
                            &store,
                            params.id,
                            params.fence.as_ref(),
                        )?;
                        plan = supervisor.prepare(
                            &store,
                            params.id,
                            &params.php,
                            params.allow_horizon,
                            restart,
                        )?;
                        if let Some(plan) = &plan {
                            store.set_project_intent(
                                params.id,
                                &ProjectIntent::Running(LaunchIntent {
                                    php: plan.php().to_owned(),
                                    allow_horizon: params.allow_horizon,
                                }),
                            )?;
                        }
                        Ok(Intent {
                            id: params.id,
                            desired_state: DesiredState::Running,
                        })
                    })?;
                if let Some(plan) = plan {
                    supervisor.apply_start(params.id, plan);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Stop(params) => {
                let key = request_key("project.stop", &params)?;
                let mut apply = false;
                let (operation_id, result) =
                    worker_mutation(&store, params.idempotency_key, &key, || {
                        require_project(&store, params.id)?;
                        supervisor.validate_mutation()?;
                        store.set_project_intent(params.id, &ProjectIntent::Stopped)?;
                        apply = true;
                        Ok(Intent {
                            id: params.id,
                            desired_state: DesiredState::Stopped,
                        })
                    })?;
                if apply {
                    supervisor.apply_stop(params.id);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
        }
    }
}

fn with_settings(
    mut profile: WorkerProfile,
    settings: WorkerSettings,
) -> Result<WorkerProfile, supervisor::Error> {
    check_profile_limits(profile.desired_instances, settings.graceful_stop_seconds)?;
    profile.name = settings.name;
    profile.connection = settings.connection;
    profile.queues = settings.queues;
    profile.sleep_seconds = settings.sleep_seconds;
    profile.tries = settings.tries;
    profile.timeout_seconds = settings.timeout_seconds;
    profile.graceful_stop_seconds = settings.graceful_stop_seconds;
    profile.crash_restart = settings.crash_restart;
    profile.code_restart = settings.code_restart;
    profile.notifications = settings.notifications;
    profile.enabled = settings.enabled;
    Ok(profile)
}

fn check_profile_limits(
    instances: u32,
    graceful_stop_seconds: u32,
) -> Result<(), supervisor::Error> {
    if instances > MAX_PROFILE_INSTANCES || graceful_stop_seconds > MAX_GRACEFUL_STOP_SECONDS {
        return Err(supervisor::Error::Invalid(
            "worker profile exceeds supervision limits",
        ));
    }
    Ok(())
}

fn editable_profile(
    store: &Store,
    id: WorkerProfileId,
    expected_revision: Revision,
) -> Result<(Project, WorkerProfile), supervisor::Error> {
    let profile = store.get_worker_profile(id)?.ok_or(StoreError::NotFound)?;
    let project = store
        .get_project(profile.project_id)?
        .ok_or(StoreError::NotFound)?;
    if project.config_owner == ConfigOwner::File {
        return Err(supervisor::Error::Conflict(
            "worker profile is owned by the portable project configuration",
        ));
    }
    if profile.revision != expected_revision {
        return Err(StoreError::RevisionConflict.into());
    }
    Ok((project, profile))
}

pub(crate) fn require_project(store: &Store, id: ProjectId) -> Result<(), supervisor::Error> {
    store.get_project(id)?.ok_or(StoreError::NotFound)?;
    Ok(())
}

pub(crate) fn worker_mutation<T: serde::Serialize + serde::de::DeserializeOwned>(
    store: &Store,
    id: Option<Uuid>,
    key: &str,
    work: impl FnOnce() -> Result<T, supervisor::Error>,
) -> Result<(Uuid, T), RpcError> {
    store.try_mutate(id, key, |_| work()).map_err(worker_error)
}

pub fn worker_error(error: supervisor::Error) -> RpcError {
    match error {
        supervisor::Error::Store(error) => store_error(error),
        supervisor::Error::Invalid(message) => RpcError::new(rpc::INVALID_PARAMS, message),
        error @ (supervisor::Error::Conflict(_)
        | supervisor::Error::RecoveryBlocked
        | supervisor::Error::Capacity) => RpcError::new(rpc::CONFLICT, error.to_string()),
    }
}
