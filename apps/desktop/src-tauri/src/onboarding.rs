use std::path::Path;

use roost_core::{DesiredState, worker_runtime::ObservedState};
use roost_ipc::{
    Client, ClientError, GetParams, Mutation,
    config::Effective,
    mutations::{LaunchFence, ReceiptParams},
    setup::{Candidate, Discover, Discovery, Draft, Finish, Inspect, METHODS, Preview},
    workers::{ProjectParams, WorkerRuntimePhase},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Bridge, BridgeError, Pending,
    project_ops::{self, Action, ActionError, Receipt, WireAction},
};

pub(crate) fn supported(client: &Client) -> bool {
    METHODS.iter().all(|method| client.supports(method)) && client.supports("mutation.receipt")
}

fn rejected(reason: &'static str) -> ActionError {
    ActionError::Rejected { reason }
}

fn connection(fault: BridgeError) -> ActionError {
    ActionError::Connection { fault }
}

async fn connect(bridge: &Bridge) -> Result<Client, ActionError> {
    let client = Client::connect(&bridge.state_dir)
        .await
        .map_err(project_ops::connection_error)?;
    if !supported(&client) {
        return Err(connection(BridgeError::Unsupported));
    }
    Ok(client)
}

fn setup_error(error: ClientError) -> ActionError {
    if let ClientError::Rpc(rpc) = &error {
        if rpc.code == roost_ipc::DISCOVERY_BUSY {
            return rejected("discovery_busy");
        }
        if let Some(reason) = rpc.data.as_ref().and_then(|data| data["reason"].as_str()) {
            let reason = match reason {
                "invalid_project_root" => "invalid_project_root",
                "root_changed" => "root_changed",
                "source_changed" | "source_unavailable" => "source_changed",
                "duplicate_root" => "duplicate_root",
                "shared_watch_root" => "shared_watch_root",
                "configuration_changed" | "stale_daemon" => "review_changed",
                "invalid_setting"
                | "invalid_watch_rules"
                | "unsafe_symbolic_identifier"
                | "profile_limit"
                | "project_capacity" => "validation",
                _ => return project_ops::action_error(error),
            };
            return rejected(reason);
        }
    }
    project_ops::action_error(error)
}

fn read_error(error: ClientError) -> ActionError {
    if matches!(error, ClientError::Rpc(_)) {
        setup_error(error)
    } else {
        project_ops::connection_error(error)
    }
}

#[tauri::command]
pub(crate) async fn inspect_project_setup(
    bridge: tauri::State<'_, Bridge>,
    params: Inspect,
) -> Result<Candidate, ActionError> {
    connect(&bridge)
        .await?
        .inspect_setup(&params)
        .await
        .map_err(read_error)
}

#[tauri::command]
pub(crate) async fn discover_project_setup(
    bridge: tauri::State<'_, Bridge>,
    params: Discover,
) -> Result<Discovery, ActionError> {
    connect(&bridge)
        .await?
        .discover_setup(&params)
        .await
        .map_err(read_error)
}

#[tauri::command]
pub(crate) async fn review_project_setup(
    bridge: tauri::State<'_, Bridge>,
    params: Draft,
) -> Result<Preview, ActionError> {
    connect(&bridge)
        .await?
        .review_setup(&params)
        .await
        .map_err(read_error)
}

pub(crate) struct SetupRequest(ReceiptParams);

impl SetupRequest {
    pub(crate) fn new(params: &Finish) -> Result<Self, ActionError> {
        Ok(Self(ReceiptParams {
            operation_id: params.idempotency_key,
            method: METHODS[3].into(),
            params: serde_json::to_value(params).map_err(|_| rejected("validation"))?,
        }))
    }

    pub(crate) fn key(&self) -> Uuid {
        self.0.operation_id
    }

    fn decode(
        &self,
        reply: Mutation<serde_json::Value>,
    ) -> Result<Mutation<Effective>, ActionError> {
        if reply.operation_id != self.key() {
            return Err(ActionError::Uncertain);
        }
        Ok(Mutation {
            operation_id: reply.operation_id,
            result: serde_json::from_value(reply.result).map_err(|_| ActionError::Uncertain)?,
        })
    }

    pub(crate) async fn submit(
        &self,
        client: &mut Client,
    ) -> Result<Mutation<Effective>, ActionError> {
        let reply = client
            .submit_mutation(&self.0.method, &self.0.params)
            .await
            .map_err(setup_error)?;
        self.decode(reply)
    }

    pub(crate) async fn recover(
        &self,
        state: &Path,
    ) -> Result<Option<Mutation<Effective>>, ActionError> {
        project_ops::recover(state, &self.0)
            .await?
            .map(|reply| self.decode(reply))
            .transpose()
    }
}

#[tauri::command]
pub(crate) async fn finish_project_setup(
    bridge: tauri::State<'_, Bridge>,
    params: Finish,
) -> Result<Mutation<Effective>, ActionError> {
    let mut ops = bridge
        .operation
        .try_lock()
        .map_err(|_| connection(BridgeError::Busy))?;
    let request = SetupRequest::new(&params)?;
    if ops
        .last
        .as_ref()
        .is_some_and(|last| last.key() == request.key())
    {
        return Err(ActionError::Uncertain);
    }
    let mut client = connect(&bridge).await?;
    let result = request.submit(&mut client).await;
    ops.last = Some(Pending::Setup(request));
    result
}

#[tauri::command]
pub(crate) async fn reconcile_project_setup(
    bridge: tauri::State<'_, Bridge>,
    key: Uuid,
) -> Result<Option<Mutation<Effective>>, ActionError> {
    let ops = bridge
        .operation
        .try_lock()
        .map_err(|_| connection(BridgeError::Busy))?;
    let Some(Pending::Setup(request)) = ops.last.as_ref().filter(|last| last.key() == key) else {
        return Ok(None);
    };
    request.recover(&bridge.state_dir).await
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Service {
    Workers,
    Scheduler,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Eligibility {
    Ready,
    NotConfigured,
    AlreadyRequested,
    CleanupPending,
    Unsupported,
}

#[derive(Serialize)]
pub(crate) struct Services {
    pub(crate) fence: LaunchFence,
    workers: Eligibility,
    scheduler: Eligibility,
}

pub(crate) async fn services(
    client: &mut Client,
    params: &ProjectParams,
) -> Result<Services, ActionError> {
    for method in ["project.launchFence", "provider.resolvePhp"] {
        if !client.supports(method) {
            return Err(connection(BridgeError::Unsupported));
        }
    }
    let fence = client.launch_fence(params).await.map_err(read_error)?;
    let workers = if [
        "project.start",
        "worker.project.status",
        "worker.profile.list",
    ]
    .iter()
    .all(|method| client.supports(method))
    {
        let project = client
            .get_project(&GetParams { id: params.id })
            .await
            .map_err(read_error)?;
        let profiles = client.list_profiles(params).await.map_err(read_error)?;
        let status = client
            .project_worker_status(params)
            .await
            .map_err(read_error)?;
        if !profiles
            .iter()
            .any(|profile| profile.enabled && profile.desired_instances > 0)
        {
            Eligibility::NotConfigured
        } else if matches!(
            status.phase,
            WorkerRuntimePhase::Replacing
                | WorkerRuntimePhase::Recovering
                | WorkerRuntimePhase::RecoveryFailed
        ) || status.slots.iter().any(|slot| slot.recovery_blocked)
        {
            Eligibility::CleanupPending
        } else if project.desired_state == DesiredState::Running {
            Eligibility::AlreadyRequested
        } else if status.slots.iter().any(|slot| {
            slot.identity.is_some()
                || matches!(
                    slot.state,
                    ObservedState::Starting | ObservedState::Running | ObservedState::Stopping
                )
        }) {
            Eligibility::CleanupPending
        } else {
            Eligibility::Ready
        }
    } else {
        Eligibility::Unsupported
    };
    let scheduler = if client.supports("scheduler.start") && client.supports("scheduler.status") {
        let status = client.scheduler_status(params).await.map_err(read_error)?;
        if !status.profile.is_some_and(|profile| profile.enabled) {
            Eligibility::NotConfigured
        } else if status
            .process
            .as_ref()
            .is_some_and(|process| process.recovery_blocked)
        {
            Eligibility::CleanupPending
        } else if status.desired_state == DesiredState::Running {
            Eligibility::AlreadyRequested
        } else if status.process.is_some_and(|process| {
            process.identity.is_some()
                || matches!(
                    process.state,
                    ObservedState::Starting | ObservedState::Running | ObservedState::Stopping
                )
        }) {
            Eligibility::CleanupPending
        } else {
            Eligibility::Ready
        }
    } else {
        Eligibility::Unsupported
    };
    if client.launch_fence(params).await.map_err(read_error)? != fence {
        return Err(rejected("configuration_changed"));
    }
    Ok(Services {
        fence,
        workers,
        scheduler,
    })
}

#[tauri::command]
pub(crate) async fn project_setup_services(
    bridge: tauri::State<'_, Bridge>,
    params: ProjectParams,
) -> Result<Services, ActionError> {
    services(&mut connect(&bridge).await?, &params).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartService {
    pub(crate) fence: LaunchFence,
    pub(crate) service: Service,
    pub(crate) allow_horizon: bool,
    pub(crate) key: Uuid,
}

#[tauri::command]
pub(crate) async fn start_project_setup_service(
    bridge: tauri::State<'_, Bridge>,
    params: StartService,
) -> Result<Receipt, ActionError> {
    start_service(&bridge, params).await
}

pub(crate) async fn start_service(
    bridge: &Bridge,
    params: StartService,
) -> Result<Receipt, ActionError> {
    let mut ops = bridge
        .operation
        .try_lock()
        .map_err(|_| connection(BridgeError::Busy))?;
    if ops
        .last
        .as_ref()
        .is_some_and(|last| last.key() == params.key)
    {
        return Err(ActionError::Uncertain);
    }
    let mut client = connect(bridge).await?;
    let id = params.fence.project_id;
    let prepared = project_ops::prepare_on(&mut client, id, None)
        .await
        .map_err(|error| match error {
            project_ops::PreparationError::Member(reason) => rejected(reason),
            project_ops::PreparationError::Batch(reason) => rejected(reason),
        })?;
    let ticket = prepared.ticket();
    let (_, prepared_fence) = prepared.runtime(id, ticket)?;
    if *prepared_fence != params.fence {
        return Err(rejected("configuration_changed"));
    }
    let current = services(&mut client, &ProjectParams { id }).await?;
    if current.fence != params.fence {
        return Err(rejected("configuration_changed"));
    }
    let action = match params.service {
        Service::Workers if current.workers == Eligibility::Ready => Action::StartWorkers {
            id,
            ticket,
            allow_horizon: params.allow_horizon,
        },
        Service::Scheduler if current.scheduler == Eligibility::Ready => {
            Action::StartScheduler { id, ticket }
        }
        _ => return Err(rejected("service_unavailable")),
    };
    let request = WireAction::new(action, params.key, Some(&prepared))?;
    let result = request.submit_on(&mut client).await;
    ops.last = Some(Pending::Project(request));
    result
}
