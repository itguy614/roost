#![cfg(target_os = "macos")]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use roost_core::{
    CodeRestartPolicy, ConfigOwner, CrashRestartPolicy, DesiredState, Group, PhpProvider,
    ProjectId, Revision, SharedWatchPath, WatchRules, WorkerProfileId,
    scheduler::{SchedulerIntent, SchedulerLease, SchedulerProcessStatus, SchedulerProfileId},
    worker_runtime::{
        DaemonStartup, LaunchFailure, LaunchIntent, ObservedState, ProcessIdentity, ProjectIntent,
        StopCause, WorkerLease, WorkerLeaseState, WorkerStatus,
    },
};
use roost_daemon::DaemonService;
use roost_ipc::{
    AddParams, CONFLICT, Client, ClientError, GetParams, INVALID_PARAMS, RemoveParams,
    discovery::ResolvePhpParams,
    events::{EventGetParams, EventHistoryParams},
    groups::{
        CreateGroupParams, DeleteGroupParams, GroupLaunchParams, GroupMembershipParams,
        GroupOptions, GroupOutcome, GroupParams, GroupProjectLaunch, GroupStopParams,
        UpdateGroupParams,
    },
    metrics::{HistoryParams, Resolution},
    mutations::ReceiptParams,
    projects::{CheckPhpParams, PhpConfiguration, UpdateProjectParams},
    scheduler::{ConfigureSchedulerParams, SchedulerLaunchParams, SchedulerOptions},
    watch::{CodeRestartParams, DisableWatchParams, EnableWatchParams, WatchState, WatchStatus},
    workers::{
        AutostartParams, CrashParams, CreateWorkerParams, EditWorkerParams, LaunchParams,
        ProjectParams, RestartProfileParams, RestartWorkerParams, ScaleWorkerParams, StopParams,
        UpdateWorkerParams, WorkerOptions, WorkerRuntimePhase, WorkerSettings,
    },
};
use roost_store::Store;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    task::JoinHandle,
};
use uuid::Uuid;

#[path = "support/portable_config.rs"]
mod portable_config;
#[path = "support/project_setup.rs"]
mod project_setup;

const GUARDIAN: &str = env!("CARGO_BIN_EXE_roost-daemon");
const TOTAL_WAIT: Duration = Duration::from_secs(12);

#[tokio::test]
async fn project_provider_change_waits_for_both_services_and_fences_prepared_launches() {
    let h = Harness::new();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(
            &mut client,
            &h.app("app", "ignore"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let params = ProjectParams { id };
    let saved = {
        let group = group_members(&mut client, &h.root, &[id]).await;
        let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
        let mut project = store.get_project(id).unwrap().unwrap();
        assert_eq!(project.group_id, Some(group.id));
        project.autostart = true;
        project.watch_enabled = true;
        project.watch_rules.include = vec!["app/**/*.php".into()];
        store.update_project(project).unwrap()
    };
    let scheduler = client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap()
        .result;
    client.start_project(&h.launch(id)).await.unwrap();
    let workers = until_status(&mut client, id, all_in(ObservedState::Running, 1)).await;
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let live_scheduler =
        until_scheduler(&mut client, id, |slot| slot.state == ObservedState::Running).await;
    let named = client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: saved.revision,
            name: Some("New name".into()),
            php: None,
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap()
        .result;
    assert_eq!(named.name, "New name");
    assert_eq!(named.desired_state, DesiredState::Running);
    assert_eq!(
        workers[0].identity,
        client.list_processes(&params).await.unwrap()[0].identity
    );
    assert_eq!(
        live_scheduler.identity,
        client
            .scheduler_status(&params)
            .await
            .unwrap()
            .process
            .unwrap()
            .identity
    );

    let new_php = h.root.join("replacement-php");
    fs::copy(&h.php, &new_php).unwrap();
    let update = UpdateProjectParams {
        id,
        expected_revision: named.revision,
        name: None,
        php: Some(PhpConfiguration {
            provider: PhpProvider::System,
            php_override: Some(new_php.clone()),
        }),
        idempotency_key: Some(Uuid::new_v4()),
    };
    let denied = client.update_project(&update).await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("stop workers"))
    );
    client.restart_project(&h.launch(id)).await.unwrap();
    assert_eq!(
        client.project_worker_status(&params).await.unwrap().phase,
        WorkerRuntimePhase::Replacing
    );
    assert!(
        matches!(client.update_project(&update).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let draining = client.update_project(&update).await;
    assert!(
        matches!(draining, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("worker cleanup"))
    );
    until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    let denied = client.update_project(&update).await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("stop the scheduler"))
    );
    client
        .stop_scheduler(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    until_scheduler(&mut client, id, |slot| slot.state == ObservedState::Stopped).await;
    let mut prepared = h.launch(id);
    prepared.fence = Some(client.launch_fence(&params).await.unwrap());
    let (desktop, relay) = UnixStream::pair().unwrap();
    let socket = h.root.join("daemon").join(roost_ipc::endpoint::SOCKET_NAME);
    let relay = tokio::spawn(async move {
        let mut inbound = BufReader::new(relay);
        let mut daemon = BufReader::new(UnixStream::connect(socket).await.unwrap());
        let mut request = String::new();
        let mut reply = String::new();
        for frame in ["handshake", "mutation"] {
            request.clear();
            reply.clear();
            assert_ne!(inbound.read_line(&mut request).await.unwrap(), 0);
            daemon
                .get_mut()
                .write_all(request.as_bytes())
                .await
                .unwrap();
            assert_ne!(daemon.read_line(&mut reply).await.unwrap(), 0);
            if frame == "handshake" {
                inbound.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        }
        // The daemon committed the response. The client only sees disconnect.
        serde_json::from_str::<serde_json::Value>(&reply).unwrap()
    });
    let mut interrupted = Client::negotiate(desktop).await.unwrap();
    assert!(interrupted.update_project(&update).await.is_err());
    let operation_id = update.idempotency_key.unwrap();
    assert_eq!(
        relay.await.unwrap()["result"]["operation_id"],
        operation_id.to_string()
    );
    let recovered = client
        .mutation_receipt(&ReceiptParams {
            operation_id,
            method: "project.update".into(),
            params: serde_json::to_value(&update).unwrap(),
        })
        .await
        .unwrap()
        .unwrap();
    let updated = serde_json::from_value::<roost_core::Project>(recovered.result).unwrap();
    assert_eq!(
        updated,
        roost_core::Project {
            provider: PhpProvider::System,
            php_override: Some(new_php.clone()),
            desired_state: DesiredState::Stopped,
            revision: Revision(named.revision.0 + 1),
            ..named
        }
    );
    assert_eq!(
        client
            .scheduler_status(&params)
            .await
            .unwrap()
            .profile
            .unwrap()
            .id,
        scheduler.id
    );
    assert!(
        matches!(client.start_project(&prepared).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    assert_eq!(
        client.list_processes(&params).await.unwrap()[0].state,
        ObservedState::Stopped
    );

    let version = client
        .check_php(&CheckPhpParams {
            id,
            expected_revision: updated.revision,
            php: None,
            include_info: true,
        })
        .await
        .unwrap();
    assert_eq!(version.version, "8.4.14");
    assert_eq!(
        version.info.as_deref(),
        Some("PHP Version => 8.4.14\nmemory_limit => 128M")
    );
    assert_eq!(version.runtime.path, new_php);
    let override_path = client
        .resolve_php(&ResolvePhpParams {
            id,
            provider: None,
            php: Some(h.php.clone()),
        })
        .await
        .unwrap();
    assert_eq!(override_path.path, h.php);
    assert_eq!(
        client.get_project(&GetParams { id }).await.unwrap(),
        updated
    );
    client
        .start_project(&LaunchParams {
            php: version.runtime.path.clone(),
            ..h.launch(id)
        })
        .await
        .unwrap();
    until_status(&mut client, id, all_in(ObservedState::Running, 1)).await;
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    let ProjectIntent::Running(intent) = store.project_intent(id).unwrap() else {
        panic!("expected running intent")
    };
    assert_eq!(intent.php, version.runtime.path);
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn project_settings_recover_receipts_and_allow_saving_unavailable_php() {
    let h = Harness::new();
    let service = h.service();
    let (mut client, _task) = Harness::client(&service).await;
    let id = h
        .register(
            &mut client,
            &h.app("app", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let project = client.get_project(&GetParams { id }).await.unwrap();
    let key = Uuid::new_v4();
    let update = UpdateProjectParams {
        id,
        expected_revision: project.revision,
        name: None,
        php: Some(PhpConfiguration {
            provider: PhpProvider::System,
            php_override: Some(h.root.join("missing-php")),
        }),
        idempotency_key: Some(key),
    };
    let receipt = ReceiptParams {
        operation_id: key,
        method: "project.update".into(),
        params: serde_json::to_value(&update).unwrap(),
    };
    sqlite_command(&h.db, &format!(
        "CREATE TRIGGER fail_project_receipt BEFORE INSERT ON mutation_receipts WHEN NEW.id = '{key}'
         BEGIN SELECT RAISE(ABORT, 'fixture'); END"
    ));
    assert!(client.update_project(&update).await.is_err());
    assert_eq!(
        client.get_project(&GetParams { id }).await.unwrap(),
        project
    );
    assert!(client.mutation_receipt(&receipt).await.unwrap().is_none());
    sqlite_command(&h.db, "DROP TRIGGER fail_project_receipt;");
    let store = Store::open(&h.db).unwrap();
    let worker = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    let scheduler = client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap()
        .result;
    let worker = WorkerLease {
        id: Uuid::new_v4(),
        project_id: id,
        profile_id: worker.id,
        slot: 0,
        state: WorkerLeaseState::Reserved,
    };
    let scheduler = SchedulerLease {
        id: Uuid::new_v4(),
        project_id: id,
        profile_id: scheduler.id,
        slot: 0,
        state: WorkerLeaseState::Reserved,
    };
    store.reserve_process(&worker).unwrap();
    store.reserve_process(&scheduler).unwrap();
    let worker = store.claim_process(worker).unwrap();
    let scheduler = store.claim_process(scheduler).unwrap();
    store
        .record_process_state(
            worker.clone(),
            WorkerLeaseState::Uncertain { identity: None },
        )
        .unwrap();
    assert!(
        matches!(client.update_project(&update).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("worker cleanup"))
    );
    store
        .record_process_state(worker, WorkerLeaseState::LaunchFailed)
        .unwrap();
    assert!(
        matches!(client.update_project(&update).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("scheduler") && error.message.contains("cleanup"))
    );
    store
        .record_process_state(scheduler, WorkerLeaseState::LaunchFailed)
        .unwrap();
    let saved = client.update_project(&update).await.unwrap().result;
    assert!(
        store
            .project_leases::<SchedulerProfileId>(id)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .project_leases::<WorkerProfileId>(id)
            .unwrap()
            .is_empty()
    );
    let failed = client
        .check_php(&CheckPhpParams {
            id,
            expected_revision: saved.revision,
            php: None,
            include_info: false,
        })
        .await;
    assert!(
        matches!(failed, Err(ClientError::Rpc(error)) if error.data.as_ref().unwrap()["reason"] == "executable_unavailable")
    );
    let stale = client
        .update_project(&UpdateProjectParams {
            idempotency_key: None,
            ..update
        })
        .await;
    assert!(matches!(stale, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    let recovered = PhpConfiguration {
        provider: PhpProvider::System,
        php_override: Some(h.php.clone()),
    };
    let invalid = client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: saved.revision,
            name: None,
            php: Some(PhpConfiguration {
                php_override: Some("relative/php".into()),
                ..recovered.clone()
            }),
            idempotency_key: None,
        })
        .await;
    assert!(matches!(invalid, Err(ClientError::Rpc(error)) if error.code == INVALID_PARAMS));
    let mut current = client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: saved.revision,
            name: None,
            php: Some(recovered.clone()),
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    let no_op = client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: current.revision,
            name: Some(current.name.clone()),
            php: Some(recovered),
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap()
        .result;
    assert_eq!(no_op, current);
    assert_eq!(
        client
            .mutation_receipt(&receipt)
            .await
            .unwrap()
            .unwrap()
            .result,
        serde_json::to_value(saved).unwrap()
    );
    assert_eq!(
        client.get_project(&GetParams { id }).await.unwrap(),
        current
    );
    current.config_owner = ConfigOwner::File;
    let current = Store::open(&h.db).unwrap().update_project(current).unwrap();
    let denied = client
        .update_project(&UpdateProjectParams {
            id,
            expected_revision: current.revision,
            name: Some("Blocked".into()),
            php: None,
            idempotency_key: None,
        })
        .await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("portable"))
    );
}

struct Harness {
    root: PathBuf,
    db: PathBuf,
    php: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let root = Path::new("/private/tmp").join(format!("roost-m2-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let db = root.join("roost.sqlite3");
        Store::initialize(&db).unwrap();
        let php = root.join("php");
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        assert!(
            Command::new(rustc)
                .args(["--edition=2024", "tests/fixtures/queue_worker.rs", "-o"])
                .arg(&php)
                .status()
                .unwrap()
                .success()
        );
        Self { root, db, php }
    }

    fn app(&self, name: &str, mode: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("artisan"), mode).unwrap();
        path
    }

    fn service(&self) -> Arc<DaemonService> {
        Arc::new(DaemonService::new(self.db.clone(), PathBuf::from(GUARDIAN)).unwrap())
    }

    async fn client(service: &Arc<DaemonService>) -> (Client, JoinHandle<()>) {
        let (client, server) = UnixStream::pair().unwrap();
        let service = service.clone();
        let task = tokio::spawn(async move { service.serve_client(server).await });
        (Client::negotiate(client).await.unwrap(), task)
    }

    fn poll(service: &Arc<DaemonService>) -> JoinHandle<()> {
        let service = service.clone();
        tokio::spawn(async move { service.poll_workers().await })
    }

    async fn daemon(&self) -> (OwnedChild, Client) {
        self.daemon_with_stderr(Stdio::inherit()).await
    }

    async fn daemon_with_stderr(&self, stderr: Stdio) -> (OwnedChild, Client) {
        self.daemon_with_path(stderr, None).await
    }

    async fn daemon_with_path(&self, stderr: Stdio, path: Option<&Path>) -> (OwnedChild, Client) {
        let dir = self.root.join("daemon");
        let mut command = Command::new(GUARDIAN);
        command
            .arg("--state-dir")
            .arg(&dir)
            .stdout(Stdio::null())
            .stderr(stderr);
        if let Some(path) = path {
            command.env(
                "PATH",
                std::env::join_paths([path, Path::new("/usr/bin"), Path::new("/bin")]).unwrap(),
            );
        }
        let mut child = OwnedChild(command.spawn().unwrap());
        let limit = Instant::now() + TOTAL_WAIT;
        loop {
            if let Ok(mut client) = Client::connect(&dir).await
                && client
                    .status()
                    .await
                    .is_ok_and(|status| status.pid == child.0.id())
            {
                return (child, client);
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "daemon exited during startup"
            );
            assert!(Instant::now() < limit, "daemon socket did not become ready");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn register(
        &self,
        client: &mut Client,
        app: &Path,
        instances: u32,
        crash_restart: CrashRestartPolicy,
    ) -> ProjectId {
        let project = client
            .add_project(&AddParams {
                path: app.into(),
                idempotency_key: None,
            })
            .await
            .unwrap()
            .result;
        client
            .create_worker(&CreateWorkerParams {
                project_id: project.id,
                name: "Queue Worker".into(),
                connection: "database".into(),
                options: WorkerOptions {
                    queues: vec!["critical".into(), "default".into()],
                    instances,
                    graceful_stop_seconds: 1,
                    crash_restart,
                    ..WorkerOptions::default()
                },
                idempotency_key: None,
            })
            .await
            .unwrap();
        project.id
    }

    fn launch(&self, id: ProjectId) -> LaunchParams {
        LaunchParams {
            fence: None,
            id,
            php: self.php.clone(),
            allow_horizon: false,
            idempotency_key: Some(Uuid::new_v4()),
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

async fn until_status(
    client: &mut Client,
    id: ProjectId,
    matches: impl Fn(&[WorkerStatus]) -> bool,
) -> Vec<WorkerStatus> {
    let limit = Instant::now() + TOTAL_WAIT;
    loop {
        let statuses = client.list_processes(&ProjectParams { id }).await.unwrap();
        if matches(&statuses) {
            return statuses;
        }
        assert!(
            Instant::now() < limit,
            "unexpected worker status: {statuses:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RestartObservation {
    elapsed_ms: u128,
    generation: Option<u64>,
    state: Option<&'static str>,
    stop_cause: Option<&'static str>,
    status_identity_present: bool,
    status_identity_matches_original: bool,
}

fn observed_state_name(state: ObservedState) -> &'static str {
    match state {
        ObservedState::Stopped => "stopped",
        ObservedState::Starting => "starting",
        ObservedState::Running => "running",
        ObservedState::Stopping => "stopping",
        ObservedState::Backoff => "backoff",
        ObservedState::Failed => "failed",
    }
}

fn stop_cause_name(cause: StopCause) -> &'static str {
    match cause {
        StopCause::ProjectStop => "project_stop",
        StopCause::ProjectRestart => "project_restart",
        StopCause::ResourceThreshold => "resource_threshold",
        StopCause::DaemonShutdown => "daemon_shutdown",
        StopCause::DaemonDisconnected => "daemon_disconnected",
        StopCause::StartupTimeout => "startup_timeout",
        StopCause::StatePublicationFailed => "state_publication_failed",
        StopCause::GuardianWaitFailed => "guardian_wait_failed",
    }
}

fn restart_observation(
    statuses: &[WorkerStatus],
    started: Instant,
    original_identity: Option<ProcessIdentity>,
) -> RestartObservation {
    let status = statuses.first();
    RestartObservation {
        elapsed_ms: started.elapsed().as_millis(),
        generation: status.map(|status| status.generation),
        state: status.map(|status| observed_state_name(status.state)),
        stop_cause: status
            .and_then(|status| status.last_exit)
            .and_then(|exit| exit.stop_cause)
            .map(stop_cause_name),
        status_identity_present: status.is_some_and(|status| status.identity.is_some()),
        status_identity_matches_original: status.is_some_and(|status| {
            original_identity.is_some() && status.identity == original_identity
        }),
    }
}

#[derive(Debug)]
struct LeaseObservation {
    state: &'static str,
    identity_present: bool,
    identity_matches_original: bool,
}

fn lease_observation(
    lease: &WorkerLease,
    original_identity: Option<ProcessIdentity>,
) -> LeaseObservation {
    let identity = match &lease.state {
        WorkerLeaseState::Running { identity } => Some(*identity),
        WorkerLeaseState::Uncertain { identity } => *identity,
        _ => None,
    };
    LeaseObservation {
        state: match lease.state {
            WorkerLeaseState::Reserved => "reserved",
            WorkerLeaseState::Claimed => "claimed",
            WorkerLeaseState::Running { .. } => "running",
            WorkerLeaseState::Exited { .. } => "exited",
            WorkerLeaseState::LaunchFailed => "launch_failed",
            WorkerLeaseState::LaunchFailure { .. } => "launch_failure",
            WorkerLeaseState::Uncertain { .. } => "uncertain",
        },
        identity_present: identity.is_some(),
        identity_matches_original: original_identity.is_some() && identity == original_identity,
    }
}

async fn until_resource_restart(
    client: &mut Client,
    harness: &Harness,
    id: ProjectId,
    started: Instant,
    deadline: Instant,
    mut original_identity: Option<ProcessIdentity>,
) -> (Vec<WorkerStatus>, Option<ProcessIdentity>) {
    let mut transitions: Vec<RestartObservation> = Vec::new();
    let mut last_core = None;
    loop {
        let statuses = client.list_processes(&ProjectParams { id }).await.unwrap();
        if statuses
            .first()
            .is_some_and(|slot| slot.state == ObservedState::Running && slot.generation == 2)
        {
            return (statuses, original_identity);
        }
        if original_identity.is_none()
            && let Some(status) = statuses.first()
            && status.generation == 1
            && status.state == ObservedState::Running
        {
            original_identity = status.identity;
        }
        let observation = restart_observation(&statuses, started, original_identity);
        let core = (
            observation.generation,
            observation.state,
            observation.stop_cause,
            observation.status_identity_present,
            observation.status_identity_matches_original,
        );
        if last_core.as_ref() != Some(&core) {
            if transitions.len() < 64 {
                transitions.push(observation.clone());
            }
            last_core = Some(core);
        }
        if Instant::now() >= deadline {
            let leases = Store::open(&harness.db)
                .and_then(|store| store.project_leases::<roost_core::WorkerProfileId>(id))
                .map(|leases| {
                    leases
                        .iter()
                        .take(4)
                        .map(|lease| lease_observation(lease, original_identity))
                        .collect::<Vec<_>>()
                });
            let cleanup_confirmed = leases.as_ref().ok().and_then(|leases| {
                (!leases.is_empty()).then(|| {
                    leases.iter().all(|lease| {
                        matches!(lease.state, "exited" | "launch_failed" | "launch_failure")
                    })
                })
            });
            let lease_identity_present_count = leases
                .as_ref()
                .ok()
                .map(|leases| leases.iter().filter(|lease| lease.identity_present).count());
            let lease_identity_matches_original = leases
                .as_ref()
                .ok()
                .is_some_and(|leases| leases.iter().any(|lease| lease.identity_matches_original));
            panic!(
                "resource restart did not reach generation 2 Running before the original deadline; original_identity_captured={}; transitions={transitions:?}; latest={observation:?}; lease_read_failed={}; final_leases={:?}; lease_identity_present_count={lease_identity_present_count:?}; lease_identity_matches_original={lease_identity_matches_original}; cleanup_confirmed={cleanup_confirmed:?}",
                original_identity.is_some(),
                leases.is_err(),
                leases.ok()
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn eventually(mut test: impl FnMut() -> bool) {
    let limit = Instant::now() + TOTAL_WAIT;
    loop {
        if test() {
            return;
        }
        assert!(Instant::now() < limit, "condition did not become true");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn all_in(state: ObservedState, count: usize) -> impl Fn(&[WorkerStatus]) -> bool {
    move |workers| workers.len() == count && workers.iter().all(|worker| worker.state == state)
}

fn exists(pid: u32) -> bool {
    // SAFETY: signal 0 checks for existence without sending a signal.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[tokio::test]
async fn concurrent_start_restart_stop_and_redacted_output() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    let service = h.service();
    let poll = Harness::poll(&service);
    let (mut a, _) = Harness::client(&service).await;
    let (mut b, _) = Harness::client(&service).await;
    let id = h
        .register(&mut a, &app, 2, CrashRestartPolicy::Always)
        .await;
    let lp = h.launch(id);
    let (first, second) = tokio::join!(a.start_project(&lp), b.start_project(&lp));
    assert_eq!(first.unwrap().operation_id, second.unwrap().operation_id);
    assert_eq!(
        a.list_profiles(&ProjectParams { id }).await.unwrap().len(),
        1
    );
    let workers = until_status(&mut a, id, all_in(ObservedState::Running, 2)).await;
    let old_pids: Vec<_> = workers
        .iter()
        .map(|worker| worker.identity.unwrap().pid)
        .collect();
    let denied = a
        .remove_project(&RemoveParams {
            expected_revision: None,
            id,
            idempotency_key: None,
        })
        .await;
    assert!(matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT));

    let timeout = Instant::now() + TOTAL_WAIT;
    loop {
        let output = a.tail_logs(&ProjectParams { id }).await.unwrap();
        if output.iter().any(|line| line.text == "worker ready")
            && output
                .iter()
                .any(|line| line.text.contains("line redacted"))
        {
            let encoded = serde_json::to_string(&output).unwrap();
            assert!(!encoded.contains("secret-fixture-output"));
            assert!(encoded.contains("worker ready"));
            assert!(encoded.contains("line redacted"));
            assert!(
                output
                    .iter()
                    .all(|entry| entry.newlines > 0 && entry.bytes > 0)
            );
            break;
        }
        assert!(Instant::now() < timeout);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    a.restart_project(&h.launch(id)).await.unwrap();
    let current = until_status(&mut a, id, |workers| {
        all_in(ObservedState::Running, 2)(workers)
            && workers
                .iter()
                .all(|worker| !old_pids.contains(&worker.identity.unwrap().pid))
    })
    .await;
    assert!(old_pids.into_iter().all(|pid| !exists(pid)));
    b.stop_project(&StopParams {
        id,
        idempotency_key: None,
    })
    .await
    .unwrap();
    let stopped = until_status(&mut a, id, all_in(ObservedState::Stopped, 2)).await;
    assert!(
        stopped
            .iter()
            .all(|worker| worker.desired_state == DesiredState::Stopped && worker.restarts == 0)
    );
    assert!(
        current
            .into_iter()
            .all(|worker| !exists(worker.identity.unwrap().pid))
    );
    a.remove_project(&RemoveParams {
        expected_revision: None,
        id,
        idempotency_key: None,
    })
    .await
    .unwrap();
    poll.abort();
}

#[tokio::test]
async fn unexpected_failures_back_off_and_manual_stop_cancels_retry() {
    let h = Harness::new();
    let app = h.app("app", "fail");
    let service = h.service();
    let poll = Harness::poll(&service);
    let (mut client, _) = Harness::client(&service).await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::OnFailure)
        .await;
    client.start_project(&h.launch(id)).await.unwrap();
    let failed = until_status(&mut client, id, all_in(ObservedState::Backoff, 1)).await;
    assert_eq!(failed[0].last_exit.unwrap().code, Some(7));
    assert!(
        failed[0]
            .last_error
            .as_ref()
            .unwrap()
            .contains("without stderr")
    );
    let retried = until_status(&mut client, id, |workers| {
        all_in(ObservedState::Backoff, 1)(workers) && workers[0].generation == 2
    })
    .await;
    assert_eq!(retried[0].restarts, 1);
    assert_eq!(retried[0].rapid_failures, 2);
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2250)).await;
    let stopped = until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(stopped[0].generation, 2);
    poll.abort();
}

struct OwnedChild(Child);

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|status| status.is_none()) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

async fn worker_pid(client: &mut Client, id: ProjectId) -> u32 {
    until_status(client, id, all_in(ObservedState::Running, 1)).await[0]
        .identity
        .unwrap()
        .pid
}

async fn until_watch(
    client: &mut Client,
    id: ProjectId,
    condition: impl Fn(&WatchStatus) -> bool,
) -> WatchStatus {
    let limit = Instant::now() + TOTAL_WAIT;
    loop {
        let status = client.watch_status(&ProjectParams { id }).await.unwrap();
        if condition(&status) {
            return status;
        }
        assert!(
            Instant::now() < limit,
            "unexpected watch status: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn descendant_pid(app: &Path) -> u32 {
    let mut pid = None;
    eventually(|| {
        pid = fs::read_to_string(app.join("descendant.pid"))
            .ok()
            .and_then(|text| text.parse().ok());
        pid.is_some()
    })
    .await;
    pid.unwrap()
}

async fn terminate(daemon: &mut OwnedChild) {
    assert!(daemon.0.try_wait().unwrap().is_none());
    // SAFETY: daemon is our unreaped Child, and try_wait confirmed it was still running.
    assert_eq!(
        unsafe { libc::kill(daemon.0.id() as i32, libc::SIGTERM) },
        0
    );
    eventually(|| daemon.0.try_wait().unwrap().is_some()).await;
    assert!(daemon.0.wait().unwrap().success());
}

#[tokio::test]
async fn real_daemon_signals_recover_only_opted_in_intent_after_cleanup() {
    use std::os::unix::process::ExitStatusExt;

    let h = Harness::new();
    let app = h.app("app", "ignore");
    let other_app = h.app("other", "graceful");
    let mut bystander = OwnedChild(Command::new("/bin/sleep").arg("30").spawn().unwrap());
    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client.status().await.unwrap().startup,
        Some(DaemonStartup::FirstStart)
    );
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let other = h
        .register(&mut client, &other_app, 1, CrashRestartPolicy::Never)
        .await;

    client
        .set_autostart(&AutostartParams {
            expected_revision: None,
            id,
            enabled: true,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let launch = h.launch(id);
    client.start_project(&launch).await.unwrap();
    client.start_project(&h.launch(other)).await.unwrap();
    let first = worker_pid(&mut client, id).await;
    let first_descendant = descendant_pid(&app).await;
    let other_worker = worker_pid(&mut client, other).await;

    terminate(&mut daemon).await;
    assert!(!exists(first) && !exists(other_worker));
    eventually(|| !exists(first_descendant)).await;
    fs::remove_file(app.join("descendant.pid")).unwrap();

    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client.status().await.unwrap().startup,
        Some(DaemonStartup::AfterCleanShutdown)
    );
    let second = worker_pid(&mut client, id).await;
    let second_descendant = descendant_pid(&app).await;
    assert_ne!(first, second);
    let dormant = client
        .list_projects()
        .await
        .unwrap()
        .into_iter()
        .find(|project| project.id == other)
        .unwrap();
    assert_eq!(dormant.desired_state, DesiredState::Running);
    assert!(!dormant.autostart);
    assert!(
        client
            .list_processes(&ProjectParams { id: other })
            .await
            .unwrap()
            .is_empty()
    );
    fs::remove_file(app.join("descendant.pid")).unwrap();

    daemon.0.kill().unwrap();
    assert_eq!(daemon.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client.status().await.unwrap().startup,
        Some(DaemonStartup::AfterInterruptedShutdown)
    );
    let denied = client.start_project(&h.launch(id)).await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("cleanup"))
    );
    let third = worker_pid(&mut client, id).await;
    assert_ne!(second, third);
    assert!(!exists(second));
    eventually(|| !exists(second_descendant)).await;
    assert!(bystander.0.try_wait().unwrap().is_none());

    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let stopped = until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(
        stopped[0].last_exit.unwrap().stop_cause,
        Some(StopCause::ProjectStop)
    );
    terminate(&mut daemon).await;
    let (mut daemon, mut client) = h.daemon().await;
    // A successful, old start receipt acknowledges history and cannot re-apply intent.
    assert_eq!(
        client
            .start_project(&launch)
            .await
            .unwrap()
            .result
            .desired_state,
        DesiredState::Running
    );
    assert!(
        client
            .list_processes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );
    let stopped = client
        .list_projects()
        .await
        .unwrap()
        .into_iter()
        .find(|project| project.id == id)
        .unwrap();
    assert_eq!(stopped.desired_state, DesiredState::Stopped);
    assert!(stopped.autostart);
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn horizon_requires_explicit_confirmation_and_unconfirmed_lease_blocks_start() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    fs::write(
        app.join("composer.json"),
        r#"{"require":{"laravel/horizon":"* "}}"#,
    )
    .unwrap();
    let service = h.service();
    let (mut client, serve) = Harness::client(&service).await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Always)
        .await;
    let denied = client.start_project(&h.launch(id)).await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("Horizon"))
    );

    let store = Store::open(&h.db).unwrap();
    let profile = store.list_worker_profiles(id).unwrap().remove(0);
    let lease = roost_core::worker_runtime::WorkerLease {
        id: Uuid::new_v4(),
        project_id: id,
        profile_id: profile.id,
        slot: 0,
        state: WorkerLeaseState::Reserved,
    };
    store.reserve_process(&lease).unwrap();
    store
        .cancel_unclaimed_processes::<roost_core::WorkerProfileId>()
        .unwrap();
    assert!(store.claim_process(lease.clone()).is_err());
    store.reserve_process(&lease).unwrap();
    store.claim_process(lease.clone()).unwrap();
    assert!(store.claim_process(lease.clone()).is_err());
    store
        .cancel_unclaimed_processes::<roost_core::WorkerProfileId>()
        .unwrap();
    assert!(matches!(
        store
            .process_lease::<roost_core::WorkerProfileId>(lease.id)
            .unwrap()
            .unwrap()
            .state,
        WorkerLeaseState::Claimed
    ));
    let mut params = h.launch(id);
    params.allow_horizon = true;
    let denied = client.start_project(&params).await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("recovery"))
    );
    assert!(client.list_processes(&ProjectParams { id }).await.unwrap()[0].recovery_blocked);

    let scale = client
        .scale_worker(&ScaleWorkerParams {
            id: profile.id,
            expected_revision: profile.revision,
            instances: 2,
            idempotency_key: None,
        })
        .await;
    assert!(
        matches!(scale, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("recovery"))
    );
    assert_eq!(
        store
            .get_worker_profile(profile.id)
            .unwrap()
            .unwrap()
            .desired_instances,
        1
    );

    client
        .set_autostart(&AutostartParams {
            expected_revision: None,
            id,
            enabled: true,
            idempotency_key: None,
        })
        .await
        .unwrap();
    store
        .set_project_intent(
            id,
            &ProjectIntent::Running(LaunchIntent {
                php: h.php.clone(),
                allow_horizon: true,
            }),
        )
        .unwrap();
    drop(client);
    serve.await.unwrap();
    drop(service);
    let recovered = h.service();
    let poll = Harness::poll(&recovered);
    let (mut client, _) = Harness::client(&recovered).await;
    let blocked = until_status(&mut client, id, |workers| {
        workers.iter().any(|worker| worker.recovery_blocked)
    })
    .await;
    assert_eq!(blocked[0].desired_state, DesiredState::Running);
    assert!(blocked[0].identity.is_none());
    assert_eq!(
        store
            .project_leases::<roost_core::WorkerProfileId>(id)
            .unwrap()
            .len(),
        1
    );

    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(store.project_intent(id).unwrap(), ProjectIntent::Stopped);
    poll.abort();
}

#[tokio::test]
async fn invalid_executable_is_reported_without_a_shell_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let h = Harness::new();
    let app = h.app("app", "graceful");
    let invalid = h.root.join("invalid-php");
    fs::write(&invalid, "touch should-not-exist\n").unwrap();
    fs::set_permissions(&invalid, fs::Permissions::from_mode(0o700)).unwrap();
    let service = h.service();
    let poll = Harness::poll(&service);
    let (mut client, _) = Harness::client(&service).await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Always)
        .await;
    let mut launch = h.launch(id);
    launch.php = invalid;
    client.start_project(&launch).await.unwrap();
    let failed = until_status(&mut client, id, all_in(ObservedState::Failed, 1)).await;
    assert_eq!(failed[0].generation, 1);
    assert!(failed[0].last_exit.is_none());
    assert_eq!(failed[0].launch_failure, Some(LaunchFailure::SpawnRejected));
    assert!(!failed[0].recovery_blocked);
    assert!(!app.join("should-not-exist").exists());
    let history = client
        .event_history(&EventHistoryParams {
            project_id: Some(id),
            limit: None,
            cursor: None,
        })
        .await
        .unwrap();
    assert_eq!(history["items"].as_array().unwrap().len(), 1);
    assert_eq!(history["items"][0]["kind"], "permanent_recovery_failure");
    assert!(
        client
            .recent_crashes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );

    poll.abort();
}

#[tokio::test]
async fn keeps_useful_crash_output_across_reopen_and_explains_clean_exit() {
    let h = Harness::new();
    let trace = h.app("trace", "trace_fail");
    let clean = h.app("clean", "clean_exit");
    let service = h.service();
    let poll = Harness::poll(&service);
    let (mut client, serve) = Harness::client(&service).await;
    let crashed = h
        .register(&mut client, &trace, 1, CrashRestartPolicy::Never)
        .await;
    let finished = h
        .register(&mut client, &clean, 1, CrashRestartPolicy::OnFailure)
        .await;
    client.start_project(&h.launch(crashed)).await.unwrap();
    client.start_project(&h.launch(finished)).await.unwrap();

    let failed = until_status(&mut client, crashed, all_in(ObservedState::Failed, 1)).await;
    assert!(failed[0].reason.as_ref().unwrap().contains("status 7"));
    let scope = roost_ipc::logs::Scope {
        project_id: crashed,
        source: roost_ipc::logs::Source::Workers,
    };
    let journal = client
        .log_read(scope, roost_ipc::subscriptions::Position::Retained)
        .await
        .unwrap();
    let legacy = client
        .tail_logs(&ProjectParams { id: crashed })
        .await
        .unwrap();
    let tail = "#0 src/Queue.php(20): connect()";
    assert!(legacy.iter().any(|row| row.text == tail));
    let final_row = journal
        .items
        .iter()
        .find(|row| {
            matches!(&row.entry, roost_ipc::logs::Entry::Output { summary } if
            summary.text == tail && summary.instance_id == failed[0].id
            && summary.generation == failed[0].generation && summary.newlines == 0)
        })
        .expect("the journal retains the final sanitized partial line");
    assert_eq!(final_row.profile_id, failed[0].profile_id.0);
    assert_eq!(final_row.slot, failed[0].slot);
    assert!(
        !serde_json::to_string(&journal)
            .unwrap()
            .contains("secret-fixture-output")
    );

    let stopped = until_status(&mut client, finished, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(stopped[0].desired_state, DesiredState::Running);
    assert_eq!(stopped[0].last_exit.unwrap().code, Some(0));
    assert!(
        stopped[0]
            .reason
            .as_ref()
            .unwrap()
            .contains("exited cleanly")
    );
    assert!(
        stopped[0]
            .reason
            .as_ref()
            .unwrap()
            .contains("restart policy")
    );
    assert!(
        client
            .recent_crashes(&ProjectParams { id: finished })
            .await
            .unwrap()
            .is_empty()
    );

    poll.abort();
    let _ = poll.await;
    drop(client);
    serve.await.unwrap();
    drop(service);
    let service = h.service();
    let (mut client, _) = Harness::client(&service).await;
    let reports = client
        .recent_crashes(&ProjectParams { id: crashed })
        .await
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].exit.code, Some(7));
    let params = CrashParams { id: reports[0].id };
    let detail = client.worker_crash(&params).await.unwrap();
    assert_eq!(detail.report.id, reports[0].id);
    assert!(matches!(
        detail.output_state,
        roost_ipc::workers::CrashOutputState::Captured
    ));
    assert!(
        matches!(client.scheduler_crash(&params).await, Err(ClientError::Rpc(error)) if error.code == roost_ipc::NOT_FOUND)
    );
    let history = client
        .event_history(&EventHistoryParams {
            project_id: Some(crashed),
            limit: Some(1),
            cursor: None,
        })
        .await
        .unwrap();
    assert_eq!(history["items"][0]["kind"], "process_crash");
    assert_eq!(
        history["items"][0]["crash_id"],
        serde_json::json!(params.id)
    );
    assert!(history["items"][0].get("output").is_none());
    let cursor = history["next_cursor"].as_str().unwrap();
    let drained = client
        .event_history(&EventHistoryParams {
            project_id: Some(crashed),
            limit: Some(1),
            cursor: Some(cursor.into()),
        })
        .await
        .unwrap();
    assert_eq!(drained["items"], serde_json::json!([]));
    assert!(
        matches!(client.event_history(&EventHistoryParams { project_id: Some(finished), limit: Some(1), cursor: Some(cursor.into()) }).await, Err(ClientError::Rpc(error)) if error.code == -32020)
    );

    for (id, crashes) in [(crashed, 1), (finished, 0)] {
        let summary = client.project_metrics(&ProjectParams { id }).await.unwrap();
        assert_eq!(summary["lifecycle"]["crashes"], crashes);
    }
    let report = serde_json::to_string(&reports[0]).unwrap();
    assert!(report.contains("RuntimeException: queue connection unavailable"));
    assert!(report.contains("#0 src/Queue.php(20): connect()"));
    assert!(report.contains("line redacted"));
    assert!(!report.contains("secret-fixture-output"));
}

fn scheduler_config(id: ProjectId, policy: CrashRestartPolicy) -> ConfigureSchedulerParams {
    ConfigureSchedulerParams {
        id,
        expected_revision: None,
        options: SchedulerOptions {
            enabled: true,
            graceful_stop_seconds: 1,
            crash_restart: policy,
        },
        idempotency_key: Some(Uuid::new_v4()),
    }
}

fn scheduler_launch(h: &Harness, id: ProjectId) -> SchedulerLaunchParams {
    SchedulerLaunchParams {
        fence: None,
        id,
        php: h.php.clone(),
        idempotency_key: Some(Uuid::new_v4()),
    }
}

async fn until_scheduler(
    client: &mut Client,
    id: ProjectId,
    condition: impl Fn(&SchedulerProcessStatus) -> bool,
) -> SchedulerProcessStatus {
    let limit = Instant::now() + TOTAL_WAIT;
    loop {
        let process = client
            .scheduler_status(&ProjectParams { id })
            .await
            .unwrap()
            .process;
        if let Some(status) = process.as_ref().filter(|status| condition(status)) {
            return status.clone();
        }
        assert!(
            Instant::now() < limit,
            "unexpected scheduler status: {process:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn scheduler_ready(client: &mut Client, id: ProjectId, previous: Option<u32>) -> u32 {
    let status = until_scheduler(client, id, |process| {
        process.state == ObservedState::Running
            && process
                .identity
                .is_some_and(|identity| Some(identity.pid) != previous)
    })
    .await;
    let limit = Instant::now() + TOTAL_WAIT;
    loop {
        let lines = client.scheduler_logs(&ProjectParams { id }).await.unwrap();
        if lines
            .iter()
            .any(|line| line.instance_id == status.id && line.text == "scheduler ready")
        {
            return status.identity.unwrap().pid;
        }
        assert!(Instant::now() < limit, "scheduler did not emit readiness");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn concurrent_scheduler_requests_share_one_lease_and_queue_worker_intent_is_independent() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    let service = h.service();
    let _poll = Harness::poll(&service);
    let (mut a, _) = Harness::client(&service).await;
    let (mut b, _) = Harness::client(&service).await;
    let id = h.register(&mut a, &app, 1, CrashRestartPolicy::Never).await;
    let params = ProjectParams { id };
    let unconfigured = a.scheduler_status(&params).await.unwrap();
    assert!(unconfigured.profile.is_none());
    let denied = a.start_scheduler(&scheduler_launch(&h, id)).await;
    assert!(matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT));

    let config_a = scheduler_config(id, CrashRestartPolicy::Always);
    let config_b = scheduler_config(id, CrashRestartPolicy::Always);
    let (one, two) = tokio::join!(
        a.configure_scheduler(&config_a),
        b.configure_scheduler(&config_b)
    );
    let profile = match (one, two) {
        (Ok(result), Err(ClientError::Rpc(error))) | (Err(ClientError::Rpc(error)), Ok(result)) => {
            assert_eq!(error.code, CONFLICT);
            result.result
        }
        results => panic!("unexpected configure results: {results:?}"),
    };
    assert_eq!(profile.revision, Revision(1));
    assert!(a.scheduler_status(&params).await.unwrap().process.is_none());

    a.start_project(&h.launch(id)).await.unwrap();
    let worker = worker_pid(&mut a, id).await;
    let launch_a = scheduler_launch(&h, id);
    let launch_b = scheduler_launch(&h, id);
    let (one, two) = tokio::join!(a.start_scheduler(&launch_a), b.start_scheduler(&launch_b));
    let one = one.unwrap();
    assert_ne!(one.operation_id, two.unwrap().operation_id);
    assert_eq!(
        a.start_scheduler(&launch_a).await.unwrap().operation_id,
        one.operation_id
    );

    let first = scheduler_ready(&mut a, id, None).await;
    let store = Store::open(&h.db).unwrap();
    assert_eq!(
        store
            .project_leases::<SchedulerProfileId>(id)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .project_leases::<roost_core::WorkerProfileId>(id)
            .unwrap()
            .len(),
        1
    );

    let denied = a
        .configure_scheduler(&ConfigureSchedulerParams {
            expected_revision: Some(profile.revision),
            ..scheduler_config(id, CrashRestartPolicy::Never)
        })
        .await;
    assert!(matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT));

    a.restart_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let second = scheduler_ready(&mut a, id, Some(first)).await;
    assert!(!exists(first));
    assert!(app.join(format!("scheduler-stopped-{first}")).is_file());
    assert_eq!(worker_pid(&mut a, id).await, worker);

    a.stop_project(&StopParams {
        id,
        idempotency_key: None,
    })
    .await
    .unwrap();
    until_status(&mut a, id, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(scheduler_ready(&mut a, id, None).await, second);
    let denied = a
        .remove_project(&RemoveParams {
            expected_revision: None,
            id,
            idempotency_key: None,
        })
        .await;
    assert!(matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT));

    a.stop_scheduler(&StopParams {
        id,
        idempotency_key: None,
    })
    .await
    .unwrap();
    let stopped =
        until_scheduler(&mut a, id, |status| status.state == ObservedState::Stopped).await;
    let exit = stopped.last_exit.unwrap();
    assert_eq!(exit.code, Some(0));
    assert_eq!(exit.stop_cause, Some(StopCause::ProjectStop));
    assert!(!exit.forced && !exists(second));
    assert!(
        store
            .project_leases::<SchedulerProfileId>(id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.scheduler_intent(id).unwrap(),
        SchedulerIntent::Stopped
    );
    assert!(a.scheduler_crashes(&params).await.unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        a.scheduler_status(&params)
            .await
            .unwrap()
            .process
            .unwrap()
            .state,
        ObservedState::Stopped
    );

    let disabled = a
        .configure_scheduler(&ConfigureSchedulerParams {
            expected_revision: Some(profile.revision),
            options: SchedulerOptions {
                enabled: false,
                ..SchedulerOptions::default()
            },
            ..scheduler_config(id, CrashRestartPolicy::Never)
        })
        .await
        .unwrap()
        .result;
    assert_eq!(disabled.id, profile.id);
    assert_eq!(disabled.revision, Revision(2));
    let denied = a.start_scheduler(&scheduler_launch(&h, id)).await;
    assert!(matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    let mut project = store.get_project(id).unwrap().unwrap();
    project.config_owner = roost_core::ConfigOwner::File;
    store.update_project(project).unwrap();
    let denied = a
        .configure_scheduler(&ConfigureSchedulerParams {
            expected_revision: Some(disabled.revision),
            ..scheduler_config(id, CrashRestartPolicy::Never)
        })
        .await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("file-owned"))
    );
}

#[tokio::test]
async fn real_daemon_recovery_waits_for_scheduler_group_and_honors_saved_stop() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    fs::write(app.join("scheduler-mode"), "ignore").unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Always))
        .await
        .unwrap();
    client
        .set_autostart(&AutostartParams {
            expected_revision: None,
            id,
            enabled: true,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let launch = scheduler_launch(&h, id);
    client.start_scheduler(&launch).await.unwrap();
    let old = scheduler_ready(&mut client, id, None).await;
    let descendant = descendant_pid(&app).await;

    daemon.0.kill().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(daemon.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client.status().await.unwrap().startup,
        Some(DaemonStartup::AfterInterruptedShutdown)
    );
    let blocked = client.start_scheduler(&scheduler_launch(&h, id)).await;
    assert!(
        matches!(blocked, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("cleanup"))
    );
    let replacement = scheduler_ready(&mut client, id, Some(old)).await;
    assert!(!exists(old));
    eventually(|| !exists(descendant)).await;
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    assert_eq!(
        store
            .project_leases::<SchedulerProfileId>(id)
            .unwrap()
            .len(),
        1
    );
    assert!(client.list_processes(&params).await.unwrap().is_empty());

    client
        .stop_scheduler(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Stopped
    })
    .await;
    assert!(!exists(replacement));
    terminate(&mut daemon).await;
    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client
            .start_scheduler(&launch)
            .await
            .unwrap()
            .result
            .desired_state,
        DesiredState::Running
    );
    let dormant = client.scheduler_status(&params).await.unwrap();
    assert_eq!(dormant.desired_state, DesiredState::Stopped);
    assert!(dormant.process.is_none());
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn scheduler_restart_after_terminal_failure_waits_for_lease_confirmation() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    let mode = app.join("scheduler-mode");
    fs::write(&mode, "fail").unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    let profile = client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap()
        .result;
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let failed = until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Failed
    })
    .await;
    assert_eq!(failed.last_exit.unwrap().code, Some(7));
    assert!(failed.identity.is_none());
    assert!(failed.retry_in_ms.is_none());
    assert!(!failed.recovery_blocked);
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    assert!(
        store
            .project_leases::<SchedulerProfileId>(id)
            .unwrap()
            .is_empty()
    );

    // Inject an outstanding guardian claim while the daemon retains the
    // terminal runtime. The claim has no child, so no process can leak.
    let lease = SchedulerLease {
        id: Uuid::new_v4(),
        project_id: id,
        profile_id: profile.id,
        slot: 0,
        state: WorkerLeaseState::Reserved,
    };
    store.reserve_process(&lease).unwrap();
    let pending = store.claim_process(lease).unwrap();
    fs::write(&mode, "graceful").unwrap();
    let restart = scheduler_launch(&h, id);
    let blocked = client.restart_scheduler(&restart).await;
    assert!(
        matches!(blocked, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("cleanup"))
    );
    let retained = client
        .scheduler_status(&params)
        .await
        .unwrap()
        .process
        .unwrap();
    assert_eq!(retained.id, failed.id);
    assert_eq!(retained.state, ObservedState::Failed);
    assert_eq!(retained.generation, failed.generation);
    assert_eq!(
        store.project_leases::<SchedulerProfileId>(id).unwrap(),
        vec![pending.clone()]
    );

    // Publish the terminal record a guardian would write after confirming
    // that it cancelled before spawning. Retry the exact rejected request.
    store
        .record_process_state(
            pending.clone(),
            WorkerLeaseState::LaunchFailure {
                failure: LaunchFailure::Cancelled,
            },
        )
        .unwrap();
    client.restart_scheduler(&restart).await.unwrap();
    let pid = scheduler_ready(&mut client, id, None).await;
    let status = client
        .scheduler_status(&params)
        .await
        .unwrap()
        .process
        .unwrap();
    assert_ne!(status.id, failed.id);
    assert_eq!(status.generation, 1);
    let [replacement] = store
        .project_leases::<SchedulerProfileId>(id)
        .unwrap()
        .try_into()
        .unwrap();
    assert_ne!(replacement.id, pending.id);
    assert_eq!(
        replacement.state,
        WorkerLeaseState::Running {
            identity: status.identity.unwrap(),
        }
    );
    assert_eq!(client.scheduler_crashes(&params).await.unwrap().len(), 1);
    terminate(&mut daemon).await;
    assert!(!exists(pid));
}

#[tokio::test]
async fn real_daemon_recovers_scheduler_and_queue_worker_for_the_same_project() {
    use std::os::unix::process::ExitStatusExt;

    let h = Harness::new();
    let app = h.app("app", "graceful");
    fs::write(app.join("scheduler-mode"), "ignore").unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    client
        .set_autostart(&AutostartParams {
            expected_revision: None,
            id,
            enabled: true,
            idempotency_key: None,
        })
        .await
        .unwrap();
    client.start_project(&h.launch(id)).await.unwrap();
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let old_worker = worker_pid(&mut client, id).await;
    let old_scheduler = scheduler_ready(&mut client, id, None).await;
    let old_descendant = descendant_pid(&app).await;
    assert!(exists(old_worker) && exists(old_scheduler) && exists(old_descendant));
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    let [old_worker_lease] = store
        .project_leases::<WorkerProfileId>(id)
        .unwrap()
        .try_into()
        .unwrap();
    let [old_scheduler_lease] = store
        .project_leases::<SchedulerProfileId>(id)
        .unwrap()
        .try_into()
        .unwrap();
    let worker_intent = store.project_intent(id).unwrap();
    let scheduler_intent = store.scheduler_intent(id).unwrap();
    assert!(matches!(worker_intent, ProjectIntent::Running(_)));
    assert!(matches!(scheduler_intent, SchedulerIntent::Running { .. }));

    fs::remove_file(app.join("descendant.pid")).unwrap();
    daemon.0.kill().unwrap();
    assert_eq!(daemon.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client.status().await.unwrap().startup,
        Some(DaemonStartup::AfterInterruptedShutdown)
    );
    let worker = worker_pid(&mut client, id).await;
    let scheduler = scheduler_ready(&mut client, id, Some(old_scheduler)).await;
    let descendant = descendant_pid(&app).await;
    assert_ne!(worker, old_worker);
    assert_ne!(descendant, old_descendant);
    assert_ne!(worker, scheduler);
    assert!(!exists(old_worker) && !exists(old_scheduler));
    eventually(|| !exists(old_descendant)).await;
    assert!(exists(worker) && exists(scheduler) && exists(descendant));
    let [worker_lease] = store
        .project_leases::<WorkerProfileId>(id)
        .unwrap()
        .try_into()
        .unwrap();
    let [scheduler_lease] = store
        .project_leases::<SchedulerProfileId>(id)
        .unwrap()
        .try_into()
        .unwrap();
    assert_ne!(worker_lease.id, old_worker_lease.id);
    assert_ne!(scheduler_lease.id, old_scheduler_lease.id);
    for (state, pid) in [
        (worker_lease.state, worker),
        (scheduler_lease.state, scheduler),
    ] {
        assert!(matches!(state, WorkerLeaseState::Running { identity } if identity.pid == pid));
    }
    assert_eq!(store.project_intent(id).unwrap(), worker_intent);
    assert_eq!(store.scheduler_intent(id).unwrap(), scheduler_intent);

    terminate(&mut daemon).await;
    assert!(!exists(worker) && !exists(scheduler));
    eventually(|| !exists(descendant)).await;
}

#[tokio::test]
async fn scheduler_crash_backoff_and_diagnostics_do_not_enter_worker_history() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    fs::write(app.join("scheduler-mode"), "trace_fail").unwrap();
    let service = h.service();
    let _poll = Harness::poll(&service);
    let (mut client, _) = Harness::client(&service).await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::OnFailure))
        .await
        .unwrap();
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let crashed = until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Backoff && status.generation == 2
    })
    .await;
    assert_eq!(crashed.last_exit.unwrap().code, Some(7));
    let reports = client.scheduler_crashes(&params).await.unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(
        client
            .scheduler_crash(&CrashParams { id: reports[0].id })
            .await
            .unwrap()
            .report
            .id,
        reports[0].id
    );

    assert!(
        reports[0]
            .output
            .iter()
            .any(|line| line.text.contains("#0 src/Queue.php"))
    );
    assert!(
        !serde_json::to_string(&reports)
            .unwrap()
            .contains("secret-fixture-output")
    );
    assert!(client.recent_crashes(&params).await.unwrap().is_empty());
    client
        .stop_scheduler(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let stopped = until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Stopped
    })
    .await;
    assert_eq!(stopped.generation, 2);
}

#[tokio::test]
async fn atomic_saves_and_deletions_restart_only_opted_in_workers_in_the_owning_project() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    let nested = h.app("app/nested", "graceful");
    let file = app.join("Example.php");
    let nested_file = nested.join("Example.php");
    fs::write(&file, "parent original").unwrap();
    fs::write(&nested_file, "child original").unwrap();
    fs::create_dir(app.join("vendor")).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let child = h
        .register(&mut client, &nested, 1, CrashRestartPolicy::Never)
        .await;
    let pinned = client
        .create_worker(&CreateWorkerParams {
            project_id: id,
            name: "Pinned worker".into(),
            connection: "database".into(),
            options: WorkerOptions {
                queues: vec!["critical".into(), "default".into()],
                graceful_stop_seconds: 1,
                crash_restart: CrashRestartPolicy::Never,
                ..WorkerOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    let mut watched = Vec::new();
    for project in [id, child] {
        let profile = client
            .list_profiles(&ProjectParams { id: project })
            .await
            .unwrap()
            .into_iter()
            .find(|profile| profile.name == "Queue Worker")
            .unwrap();
        client
            .set_code_restart(&CodeRestartParams {
                id: profile.id,
                expected_revision: profile.revision,
                policy: CodeRestartPolicy::OnChange,
                idempotency_key: None,
            })
            .await
            .unwrap();
        watched.push(profile.id);
        let status = client
            .watch_status(&ProjectParams { id: project })
            .await
            .unwrap();
        client
            .enable_watch(&EnableWatchParams {
                id: project,
                expected_revision: status.revision,
                rules: None,
                idempotency_key: None,
            })
            .await
            .unwrap();
        until_watch(&mut client, project, |status| {
            status.state == WatchState::Watching
        })
        .await;
        client.start_project(&h.launch(project)).await.unwrap();
    }
    let opted = watched[0];
    let old = until_status(&mut client, id, all_in(ObservedState::Running, 2)).await;
    let old_pid = |profile| {
        old.iter()
            .find(|s| s.profile_id == profile)
            .unwrap()
            .identity
            .unwrap()
            .pid
    };
    let child_pid = worker_pid(&mut client, child).await;
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let scheduler = scheduler_ready(&mut client, id, None).await;
    fs::write(app.join("vendor/excluded.php"), "ignored").unwrap();
    let temporary = app.join("editor.tmp");
    fs::write(&temporary, "atomically replaced PHP").unwrap();
    fs::rename(temporary, &file).unwrap();
    let running_after_save = until_status(&mut client, id, |workers| {
        all_in(ObservedState::Running, 2)(workers)
            && workers
                .iter()
                .any(|worker| worker.profile_id == opted && worker.generation == 2)
    })
    .await;
    let replacement = running_after_save
        .iter()
        .find(|s| s.profile_id == opted)
        .unwrap()
        .identity
        .unwrap()
        .pid;
    assert_ne!(replacement, old_pid(opted));
    assert!(!exists(old_pid(opted)));
    assert!(
        running_after_save
            .iter()
            .any(|s| s.profile_id == pinned.id && s.identity.unwrap().pid == old_pid(pinned.id))
    );
    assert_eq!(worker_pid(&mut client, child).await, child_pid);
    assert_eq!(scheduler_ready(&mut client, id, None).await, scheduler);

    fs::remove_file(nested_file).unwrap();
    let nested_replacement = until_status(&mut client, child, |workers| {
        all_in(ObservedState::Running, 1)(workers) && workers[0].generation == 2
    })
    .await[0]
        .identity
        .unwrap()
        .pid;
    assert_ne!(nested_replacement, child_pid);
    assert!(!exists(child_pid));
    let parent = client.list_processes(&ProjectParams { id }).await.unwrap();
    assert!(
        parent
            .iter()
            .any(|s| s.profile_id == opted && s.identity.unwrap().pid == replacement)
    );

    fs::write(&file, "pending manual stop").unwrap();
    until_watch(&mut client, id, |status| status.pending).await;
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    until_status(&mut client, id, all_in(ObservedState::Stopped, 2)).await;
    until_watch(&mut client, id, |status| !status.pending).await;
    let statuses = client.list_processes(&ProjectParams { id }).await.unwrap();
    assert!(all_in(ObservedState::Stopped, 2)(&statuses));
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    assert_eq!(store.project_intent(id).unwrap(), ProjectIntent::Stopped);
    assert!(
        store
            .project_leases::<WorkerProfileId>(id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(scheduler_ready(&mut client, id, None).await, scheduler);
    terminate(&mut daemon).await;
}

fn profile_settings(name: &str) -> WorkerSettings {
    WorkerSettings {
        name: name.into(),
        connection: "database".into(),
        queues: vec!["critical".into(), "default".into()],
        sleep_seconds: 3,
        tries: 1,
        timeout_seconds: 60,
        graceful_stop_seconds: 1,
        crash_restart: CrashRestartPolicy::Never,
        code_restart: CodeRestartPolicy::Never,
        notifications: false,
        enabled: true,
    }
}

#[tokio::test]
async fn restart_one_worker_checks_generation_and_preserves_sibling_and_receipt() {
    let h = Harness::new();
    let app = h.app("individual-restart", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 2, CrashRestartPolicy::Never)
        .await;
    client.start_project(&h.launch(id)).await.unwrap();
    let original = until_status(&mut client, id, all_in(ObservedState::Running, 2)).await;
    let (target, sibling) = (&original[1], &original[0]);
    let request = RestartWorkerParams {
        id,
        instance_id: target.id,
        generation: target.generation,
        idempotency_key: Some(Uuid::new_v4()),
    };
    let wrong_generation = RestartWorkerParams {
        generation: target.generation + 1,
        ..request
    };
    assert!(
        matches!(client.restart_worker(&wrong_generation).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    let accepted = client.restart_worker(&request).await.unwrap();
    let updated = until_status(&mut client, id, |slots| {
        slots.iter().any(|slot| {
            slot.id == target.id
                && slot.generation == target.generation + 1
                && slot.state == ObservedState::Running
        })
    })
    .await;
    let untouched = updated.iter().find(|slot| slot.id == sibling.id).unwrap();
    assert_eq!(untouched.identity, sibling.identity);
    assert_eq!(untouched.generation, sibling.generation);
    assert_eq!(
        client.restart_worker(&request).await.unwrap().operation_id,
        accepted.operation_id
    );
    let stale = RestartWorkerParams {
        idempotency_key: Some(Uuid::new_v4()),
        ..request
    };
    assert!(
        matches!(client.restart_worker(&stale).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn live_profile_edit_waits_for_guardian_startup_before_changing_revision() {
    let h = Harness::new();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(
            &mut client,
            &h.app("startup-edit", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let profile = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    let lease = WorkerLease {
        id: Uuid::new_v4(),
        project_id: id,
        profile_id: profile.id,
        slot: 0,
        state: WorkerLeaseState::Reserved,
    };
    store.reserve_process(&lease).unwrap();
    let edit = EditWorkerParams {
        id: profile.id,
        expected_revision: profile.revision,
        settings: profile_settings("After startup"),
        restart: false,
        idempotency_key: Some(Uuid::new_v4()),
    };
    assert!(matches!(client.edit_worker(&edit).await,
        Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("finish starting")));
    let lease = store.claim_process(lease).unwrap();
    assert!(matches!(client.edit_worker(&edit).await,
        Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("finish starting")));
    assert_eq!(store.get_worker_profile(profile.id).unwrap(), Some(profile));
    store
        .record_process_state(lease, WorkerLeaseState::LaunchFailed)
        .unwrap();
    assert_eq!(
        client.edit_worker(&edit).await.unwrap().result.name,
        "After startup"
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn live_profile_edit_saves_or_restarts_only_its_workers() {
    let h = Harness::new();
    let app = h.app("live-edit", "graceful");
    let db = h.root.join("daemon/roost.sqlite3");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    let profile = client.list_profiles(&params).await.unwrap().remove(0);
    let sibling = client
        .create_worker(&CreateWorkerParams {
            project_id: id,
            name: "Sibling".into(),
            connection: "database".into(),
            options: WorkerOptions {
                queues: vec!["critical".into(), "default".into()],
                ..WorkerOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    client.start_project(&h.launch(id)).await.unwrap();
    let original = until_status(&mut client, id, all_in(ObservedState::Running, 2)).await;
    let slot = |profile_id| {
        original
            .iter()
            .find(|slot| slot.profile_id == profile_id)
            .unwrap()
    };
    let identity = |slot: &WorkerStatus| (slot.id, slot.generation, slot.identity, slot.state);
    let identities = |slots: &[WorkerStatus]| slots.iter().map(identity).collect::<Vec<_>>();
    let first = slot(profile.id);
    let untouched = slot(sibling.id);

    let saved = client
        .edit_worker(&EditWorkerParams {
            id: profile.id,
            expected_revision: profile.revision,
            settings: profile_settings("Saved while running"),
            restart: false,
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap()
        .result;
    assert_eq!(saved.name, "Saved while running");
    assert_eq!(
        identities(&client.list_processes(&params).await.unwrap()),
        identities(&original)
    );

    let key = Uuid::new_v4();
    let restart = EditWorkerParams {
        id: profile.id,
        expected_revision: saved.revision,
        settings: profile_settings("Saved and restarted"),
        restart: true,
        idempotency_key: Some(key),
    };
    sqlite_command(
        &db,
        &format!(
        "CREATE TRIGGER fail_edit_receipt BEFORE INSERT ON mutation_receipts WHEN NEW.id = '{key}'
         BEGIN SELECT RAISE(ABORT, 'fixture'); END"
    ),
    );
    assert!(client.edit_worker(&restart).await.is_err());
    assert_eq!(
        identities(&client.list_processes(&params).await.unwrap()),
        identities(&original)
    );
    assert_eq!(
        Store::open(&db)
            .unwrap()
            .get_worker_profile(profile.id)
            .unwrap(),
        Some(saved)
    );
    sqlite_command(&db, "DROP TRIGGER fail_edit_receipt;");
    let committed = client.edit_worker(&restart).await.unwrap();
    let running = until_status(&mut client, id, |slots| {
        slots.len() == 2
            && slots
                .iter()
                .all(|slot| slot.state == ObservedState::Running)
            && slots
                .iter()
                .any(|slot| slot.id == first.id && slot.generation == first.generation + 1)
    })
    .await;
    let replacement = running.iter().find(|slot| slot.id == first.id).unwrap();
    assert_ne!(replacement.identity, first.identity);
    assert_eq!(
        identity(running.iter().find(|slot| slot.id == untouched.id).unwrap()),
        identity(untouched)
    );
    assert_eq!(
        client.edit_worker(&restart).await.unwrap().operation_id,
        committed.operation_id
    );
    assert_eq!(
        identities(&client.list_processes(&params).await.unwrap()),
        identities(&running)
    );
    let restart_only = RestartProfileParams {
        project_id: id,
        id: profile.id,
        expected_revision: committed.result.revision,
        idempotency_key: Some(Uuid::new_v4()),
    };
    let stale_restart = RestartProfileParams {
        expected_revision: profile.revision,
        ..restart_only
    };
    assert!(matches!(client.restart_profile(&stale_restart).await,
        Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    let receipt = client.restart_profile(&restart_only).await.unwrap();
    let restarted = until_status(&mut client, id, |slots| {
        slots.iter().any(|slot| {
            slot.id == first.id
                && slot.generation == first.generation + 2
                && slot.state == ObservedState::Running
        })
    })
    .await;
    assert_eq!(
        identity(
            restarted
                .iter()
                .find(|slot| slot.id == untouched.id)
                .unwrap()
        ),
        identity(untouched)
    );
    assert_eq!(
        Store::open(&db)
            .unwrap()
            .get_worker_profile(profile.id)
            .unwrap(),
        Some(committed.result)
    );
    assert_eq!(
        client
            .restart_profile(&restart_only)
            .await
            .unwrap()
            .operation_id,
        receipt.operation_id
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn live_profile_scaling_preserves_retained_workers_and_retires_only_surplus() {
    let h = Harness::new();
    let app = h.app("app", "ignore");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    let profile = client.list_profiles(&params).await.unwrap().remove(0);
    let sibling = client
        .create_worker(&CreateWorkerParams {
            project_id: id,
            name: "Sibling".into(),
            connection: "database".into(),
            options: WorkerOptions {
                queues: vec!["critical".into(), "default".into()],
                graceful_stop_seconds: 1,
                crash_restart: CrashRestartPolicy::Never,
                ..WorkerOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    client
        .start_scheduler(&SchedulerLaunchParams {
            id,
            php: h.php.clone(),
            idempotency_key: None,
            fence: None,
        })
        .await
        .unwrap();
    let scheduler = scheduler_ready(&mut client, id, None).await;
    client.start_project(&h.launch(id)).await.unwrap();

    let retained = |slots: &[WorkerStatus]| {
        [profile.id, sibling.id].map(|profile_id| {
            let status = slots
                .iter()
                .find(|slot| slot.profile_id == profile_id && slot.slot == 0)
                .unwrap();
            (status.id, status.identity.unwrap(), status.generation)
        })
    };
    let before = retained(&until_status(&mut client, id, all_in(ObservedState::Running, 2)).await);
    let up = ScaleWorkerParams {
        id: profile.id,
        expected_revision: profile.revision,
        instances: 3,
        idempotency_key: Some(Uuid::new_v4()),
    };
    fs::write(
        app.join("composer.json"),
        r#"{"require":{"laravel/horizon":"*"}}"#,
    )
    .unwrap();
    assert!(
        matches!(client.scale_worker(&up).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("Horizon"))
    );
    fs::remove_file(app.join("composer.json")).unwrap();
    let grown = client.scale_worker(&up).await.unwrap();
    let running = until_status(&mut client, id, all_in(ObservedState::Running, 4)).await;
    assert_eq!(retained(&running), before);
    let removed: Vec<_> = running
        .iter()
        .filter(|slot| slot.profile_id == profile.id && slot.slot > 0)
        .map(|slot| slot.identity.unwrap().pid)
        .collect();

    let down = ScaleWorkerParams {
        id: profile.id,
        expected_revision: grown.result.revision,
        instances: 1,
        idempotency_key: None,
    };
    let shrunk = client.scale_worker(&down).await.unwrap().result;
    let regrow = ScaleWorkerParams {
        id: profile.id,
        expected_revision: shrunk.revision,
        instances: 3,
        idempotency_key: None,
    };
    let draining = client.scale_worker(&regrow).await;
    assert!(
        matches!(draining, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("retired"))
    );
    let settled = until_status(&mut client, id, |slots| {
        slots.iter().filter(|slot| slot.slot > 0).count() == 2
            && slots
                .iter()
                .filter(|slot| slot.slot > 0)
                .all(|slot| slot.state == ObservedState::Stopped)
    })
    .await;
    assert_eq!(retained(&settled), before);
    assert!(removed.into_iter().all(|pid| !exists(pid)));
    assert_eq!(scheduler_ready(&mut client, id, None).await, scheduler);

    let historical = client.scale_worker(&up).await.unwrap();
    assert_eq!(historical.operation_id, grown.operation_id);
    assert_eq!(historical.result.desired_instances, 3);
    let current = client
        .list_profiles(&params)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == profile.id)
        .unwrap();
    assert_eq!(current.desired_instances, 1);
    let stale = ScaleWorkerParams {
        idempotency_key: None,
        ..up
    };
    assert!(
        matches!(client.scale_worker(&stale).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    assert!(client.recent_crashes(&params).await.unwrap().is_empty());

    let zero = client
        .scale_worker(&ScaleWorkerParams {
            id: profile.id,
            expected_revision: current.revision,
            instances: 0,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    let settled = until_status(&mut client, id, |slots| {
        slots
            .iter()
            .filter(|slot| slot.profile_id == profile.id)
            .all(|slot| slot.state == ObservedState::Stopped)
    })
    .await;
    let untouched = settled
        .iter()
        .find(|slot| slot.profile_id == sibling.id)
        .unwrap();
    assert_eq!(untouched.identity, Some(before[1].1));
    assert_eq!(
        client
            .get_project(&roost_ipc::GetParams { id })
            .await
            .unwrap()
            .desired_state,
        DesiredState::Running
    );
    client
        .scale_worker(&ScaleWorkerParams {
            id: profile.id,
            expected_revision: zero.revision,
            instances: 1,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let regrown = until_status(&mut client, id, |slots| {
        slots
            .iter()
            .filter(|slot| slot.state == ObservedState::Running)
            .count()
            == 2
    })
    .await;
    assert_eq!(retained(&regrown)[1], before[1]);
    assert_ne!(retained(&regrown)[0].0, before[0].0);

    client
        .set_autostart(&AutostartParams {
            id,
            expected_revision: None,
            enabled: true,
            idempotency_key: None,
        })
        .await
        .unwrap();
    terminate(&mut daemon).await;
    let (mut daemon, mut client) = h.daemon().await;
    let recovered = until_status(&mut client, id, all_in(ObservedState::Running, 2)).await;
    assert!(recovered.iter().all(|slot| slot.slot == 0));
    assert_eq!(
        recovered
            .iter()
            .filter(|slot| slot.profile_id == profile.id)
            .count(),
        1
    );
    assert_eq!(
        client
            .mutation_receipt(&ReceiptParams {
                operation_id: grown.operation_id,
                method: "worker.profile.scale".into(),
                params: serde_json::to_value(&ScaleWorkerParams {
                    idempotency_key: Some(grown.operation_id),
                    ..stale
                })
                .unwrap(),
            })
            .await
            .unwrap()
            .unwrap()
            .result["desired_instances"],
        3
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn single_profile_scales_to_zero_and_regrows_without_a_project_start() {
    let h = Harness::new();
    let app = h.app("single-profile", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    let profile = client.list_profiles(&params).await.unwrap().remove(0);
    let group = group_members(&mut client, &h.root, &[id]).await;
    let group_params = GroupParams { id: group.id };
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    let member = client
        .get_group(&group_params)
        .await
        .unwrap()
        .members
        .remove(0);
    let launchable = member.launchable.unwrap();
    assert!(launchable.workers && launchable.scheduler);
    client.start_project(&h.launch(id)).await.unwrap();
    let original = until_status(&mut client, id, all_in(ObservedState::Running, 1))
        .await
        .remove(0);

    let zero = client
        .scale_worker(&ScaleWorkerParams {
            id: profile.id,
            expected_revision: profile.revision,
            instances: 0,
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap()
        .result;
    let retired = until_status(&mut client, id, all_in(ObservedState::Stopped, 1))
        .await
        .remove(0);
    assert_eq!(retired.id, original.id);
    assert_eq!(retired.desired_state, DesiredState::Stopped);
    assert!(
        retired
            .last_exit
            .is_some_and(|exit| exit.requested_stop && !exit.forced)
    );
    assert!(retired.identity.is_none());
    assert!(!exists(original.identity.unwrap().pid));
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    assert!(
        store
            .project_leases::<WorkerProfileId>(id)
            .unwrap()
            .is_empty()
    );
    let project = roost_ipc::GetParams { id };
    assert_eq!(
        client.get_project(&project).await.unwrap().desired_state,
        DesiredState::Running
    );
    assert_eq!(zero.desired_instances, 0);
    assert!(zero.enabled);
    let member = client
        .get_group(&group_params)
        .await
        .unwrap()
        .members
        .remove(0);
    let launchable = member.launchable.unwrap();
    assert!(!launchable.workers && launchable.scheduler);
    assert_eq!(member.scheduler_desired_state, Some(DesiredState::Stopped));
    let status = client.project_worker_status(&params).await.unwrap();
    assert_eq!(status.phase, WorkerRuntimePhase::Active);
    assert_eq!(status.slots[0].state, ObservedState::Stopped);

    client
        .scale_worker(&ScaleWorkerParams {
            id: profile.id,
            expected_revision: zero.revision,
            instances: 1,
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap();
    let regrown = until_status(&mut client, id, all_in(ObservedState::Running, 1))
        .await
        .remove(0);
    assert_eq!(regrown.profile_id, profile.id);
    assert_eq!(regrown.slot, original.slot);
    assert_ne!(regrown.id, original.id);
    assert!(regrown.identity.is_some());
    let member = client
        .get_group(&group_params)
        .await
        .unwrap()
        .members
        .remove(0);
    assert!(member.launchable.unwrap().workers);
    assert_eq!(
        client.get_project(&project).await.unwrap().desired_state,
        DesiredState::Running
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn scale_distinguishes_failed_autostart_from_intentionally_dormant_intent() {
    let h = Harness::new();
    let (mut daemon, mut client) = h.daemon().await;
    let recovering = h
        .register(
            &mut client,
            &h.app("recovering", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let dormant = h
        .register(
            &mut client,
            &h.app("dormant", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    client
        .set_autostart(&AutostartParams {
            id: recovering,
            expected_revision: None,
            enabled: true,
            idempotency_key: None,
        })
        .await
        .unwrap();
    for id in [recovering, dormant] {
        client.start_project(&h.launch(id)).await.unwrap();
        worker_pid(&mut client, id).await;
    }
    terminate(&mut daemon).await;
    // The verified PHP executable disappears while the daemon is stopped.
    fs::rename(&h.php, h.root.join("retired-php")).unwrap();

    let (mut daemon, mut client) = h.daemon().await;
    let failed = until_status(&mut client, recovering, all_in(ObservedState::Failed, 1))
        .await
        .remove(0);
    assert_eq!(failed.desired_state, DesiredState::Running);
    assert!(failed.identity.is_none() && !failed.recovery_blocked);
    assert!(
        failed
            .last_error
            .as_deref()
            .is_some_and(|reason| reason.contains("failed validation"))
    );
    let params = ProjectParams { id: recovering };
    let status = client.project_worker_status(&params).await.unwrap();
    assert_eq!(status.phase, WorkerRuntimePhase::RecoveryFailed);
    assert_eq!(status.slots[0].state, ObservedState::Failed);
    let profile = client.list_profiles(&params).await.unwrap().remove(0);
    let rejected = ScaleWorkerParams {
        id: profile.id,
        expected_revision: profile.revision,
        instances: 2,
        idempotency_key: Some(Uuid::new_v4()),
    };
    assert!(
        matches!(client.scale_worker(&rejected).await, Err(ClientError::Rpc(error))
        if error.code == CONFLICT && error.message.contains("worker recovery failed"))
    );
    assert_eq!(client.list_profiles(&params).await.unwrap()[0], profile);
    assert_eq!(
        client.list_processes(&params).await.unwrap()[0].state,
        ObservedState::Failed
    );
    assert!(
        client
            .mutation_receipt(&ReceiptParams {
                operation_id: rejected.idempotency_key.unwrap(),
                method: "worker.profile.scale".into(),
                params: serde_json::to_value(&rejected).unwrap(),
            })
            .await
            .unwrap()
            .is_none()
    );
    let summary = client.project_metrics(&params).await.unwrap();
    assert_eq!(summary["workers"]["desired"], 1);
    assert_eq!(summary["workers"]["running"], 0);

    let dormant_params = ProjectParams { id: dormant };
    let status = client.project_worker_status(&dormant_params).await.unwrap();
    assert_eq!(status.phase, WorkerRuntimePhase::Dormant);
    assert!(status.slots.is_empty());
    let dormant_profile = client
        .list_profiles(&dormant_params)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        client
            .scale_worker(&ScaleWorkerParams {
                id: dormant_profile.id,
                expected_revision: dormant_profile.revision,
                instances: 2,
                idempotency_key: None,
            })
            .await
            .unwrap()
            .result
            .desired_instances,
        2
    );
    assert!(
        client
            .list_processes(&dormant_params)
            .await
            .unwrap()
            .is_empty()
    );
    let summary = client.project_metrics(&dormant_params).await.unwrap();
    assert_eq!(summary["workers"]["desired"], 2);
    assert_eq!(summary["workers"]["running"], 0);

    client
        .stop_project(&StopParams {
            id: recovering,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(
        client
            .scale_worker(&rejected)
            .await
            .unwrap()
            .result
            .desired_instances,
        2
    );
    assert!(client.list_processes(&params).await.unwrap().is_empty());
    assert_eq!(
        client
            .get_project(&roost_ipc::GetParams { id: recovering })
            .await
            .unwrap()
            .desired_state,
        DesiredState::Stopped
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn profile_mutations_enforce_capacity_revision_ownership_and_commit_before_runtime() {
    let h = Harness::new();
    let service = h.service();
    // No polling in this fixture. The real RPC exposes installed slots without
    // starting a guardian for every reserved worker.
    let (mut client, _task) = Harness::client(&service).await;
    let id = h
        .register(
            &mut client,
            &h.app("alpha", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let other = h
        .register(
            &mut client,
            &h.app("beta", "graceful"),
            16,
            CrashRestartPolicy::Never,
        )
        .await;
    let params = ProjectParams { id };
    let profile = client.list_profiles(&params).await.unwrap().remove(0);
    client
        .create_worker(&CreateWorkerParams {
            project_id: id,
            name: "Capacity".into(),
            connection: "database".into(),
            options: WorkerOptions {
                instances: 15,
                ..WorkerOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap();
    client.start_project(&h.launch(id)).await.unwrap();
    client.start_project(&h.launch(other)).await.unwrap();
    let key = Uuid::new_v4();
    let scale = ScaleWorkerParams {
        id: profile.id,
        expected_revision: profile.revision,
        instances: 2,
        idempotency_key: Some(key),
    };
    assert!(
        matches!(client.scale_worker(&scale).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("capacity"))
    );
    let update = UpdateWorkerParams {
        id: profile.id,
        expected_revision: profile.revision,
        settings: profile_settings("Changed"),
        idempotency_key: Some(Uuid::new_v4()),
    };
    assert!(
        matches!(client.update_worker(&update).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    client
        .stop_project(&StopParams {
            id: other,
            idempotency_key: None,
        })
        .await
        .unwrap();
    sqlite_command(&h.db, &format!(
        "CREATE TRIGGER fail_scale_receipt BEFORE INSERT ON mutation_receipts WHEN NEW.id = '{key}' AND
         (SELECT json_extract(data, '$.desired_instances') FROM worker_profiles WHERE id = '{}') = 2
         BEGIN SELECT RAISE(ABORT, 'fixture'); END", profile.id.0,
    ));
    assert!(client.scale_worker(&scale).await.is_err());
    let store = Store::open(&h.db).unwrap();
    assert_eq!(
        store
            .get_worker_profile(profile.id)
            .unwrap()
            .unwrap()
            .revision,
        profile.revision
    );
    assert_eq!(client.list_processes(&params).await.unwrap().len(), 16);
    assert!(
        client
            .mutation_receipt(&ReceiptParams {
                operation_id: key,
                method: "worker.profile.scale".into(),
                params: serde_json::to_value(&scale).unwrap(),
            })
            .await
            .unwrap()
            .is_none()
    );
    sqlite_command(&h.db, "DROP TRIGGER fail_scale_receipt;");
    let scaled = client.scale_worker(&scale).await.unwrap().result;
    assert_eq!(client.list_processes(&params).await.unwrap().len(), 17);

    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let edited = client
        .update_worker(&UpdateWorkerParams {
            expected_revision: scaled.revision,
            ..update
        })
        .await
        .unwrap()
        .result;
    assert_eq!(edited.name, "Changed");
    assert_eq!(edited.desired_instances, 2);
    let unchanged = client
        .scale_worker(&ScaleWorkerParams {
            id: edited.id,
            expected_revision: edited.revision,
            instances: 2,
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap()
        .result;
    assert_eq!(unchanged.revision, edited.revision);

    let mut project = store.get_project(id).unwrap().unwrap();
    project.config_owner = roost_core::ConfigOwner::File;
    store.update_project(project).unwrap();
    let denied_create = client
        .create_worker(&CreateWorkerParams {
            project_id: id,
            name: "Denied".into(),
            connection: "database".into(),
            options: WorkerOptions::default(),
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await;
    assert!(
        matches!(denied_create, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("portable"))
    );
    let denied_edit = client
        .update_worker(&UpdateWorkerParams {
            id: edited.id,
            expected_revision: edited.revision,
            settings: profile_settings("Denied"),
            idempotency_key: None,
        })
        .await;
    assert!(
        matches!(denied_edit, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("portable"))
    );
    let denied_scale = client
        .scale_worker(&ScaleWorkerParams {
            id: edited.id,
            expected_revision: edited.revision,
            instances: 0,
            idempotency_key: None,
        })
        .await;
    assert!(
        matches!(denied_scale, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("portable"))
    );
}

#[tokio::test]
async fn watch_configuration_is_revisioned_durable_and_file_ownership_is_enforced() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    let disabled = client.watch_status(&params).await.unwrap();
    assert_eq!(disabled.state, WatchState::Disabled);
    let invalid = client
        .enable_watch(&EnableWatchParams {
            id,
            expected_revision: disabled.revision,
            rules: Some(WatchRules {
                include: vec!["../*.php".into()],
                exclude: vec![],
            }),
            idempotency_key: None,
        })
        .await;
    assert!(matches!(invalid, Err(ClientError::Rpc(error)) if error.code == INVALID_PARAMS));
    let enable = EnableWatchParams {
        id,
        expected_revision: disabled.revision,
        rules: Some(WatchRules {
            include: vec!["config/**/*.php".into()],
            exclude: vec![],
        }),
        idempotency_key: Some(Uuid::new_v4()),
    };
    let receipt = client.enable_watch(&enable).await.unwrap();
    assert_eq!(
        client.enable_watch(&enable).await.unwrap().operation_id,
        receipt.operation_id
    );
    let stale = client
        .disable_watch(&DisableWatchParams {
            id,
            expected_revision: disabled.revision,
            idempotency_key: None,
        })
        .await;
    assert!(matches!(stale, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    terminate(&mut daemon).await;

    let (mut daemon, mut client) = h.daemon().await;
    let watching = until_watch(&mut client, id, |status| {
        status.state == WatchState::Watching
    })
    .await;
    assert_eq!(watching.revision, receipt.result.revision);
    assert_eq!(watching.rules, receipt.result.watch_rules);
    assert!(!watching.pending);
    assert!(client.list_processes(&params).await.unwrap().is_empty());
    let mut project = client
        .disable_watch(&DisableWatchParams {
            id,
            expected_revision: watching.revision,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    assert_eq!(
        client.watch_status(&params).await.unwrap().state,
        WatchState::Disabled
    );
    project.config_owner = roost_core::ConfigOwner::File;
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    let project = store.update_project(project).unwrap();
    let denied = client
        .enable_watch(&EnableWatchParams {
            id,
            expected_revision: project.revision,
            rules: None,
            idempotency_key: None,
        })
        .await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("file-owned"))
    );
    let profile = client.list_profiles(&params).await.unwrap().remove(0);
    let denied = client
        .set_code_restart(&CodeRestartParams {
            id: profile.id,
            expected_revision: profile.revision,
            policy: CodeRestartPolicy::OnChange,
            idempotency_key: None,
        })
        .await;
    assert!(
        matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("file-owned"))
    );
    terminate(&mut daemon).await;
}

async fn group_members(client: &mut Client, root: &Path, members: &[ProjectId]) -> Group {
    let mut group = client
        .create_group(&CreateGroupParams {
            name: "Apps".into(),
            options: GroupOptions {
                root_path: Some(root.into()),
                ..GroupOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    for &project_id in members {
        let params = GroupMembershipParams {
            id: group.id,
            project_id,
            expected_revision: group.revision,
            idempotency_key: Some(Uuid::new_v4()),
        };
        let added = client.add_project_to_group(&params).await.unwrap();
        let replay = client.add_project_to_group(&params).await.unwrap();
        assert_eq!(replay.operation_id, added.operation_id);
        group = added.result.group;
    }
    group
}

#[tokio::test]
async fn group_membership_and_shared_paths_are_revisioned_and_durable() {
    let h = Harness::new();
    let app = h.app("app", "graceful");
    let other_app = h.app("other", "graceful");
    let shared = h.root.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::create_dir(shared.join("nested")).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let other = h
        .register(&mut client, &other_app, 1, CrashRestartPolicy::Never)
        .await;
    let group = group_members(&mut client, &h.root, &[id]).await;
    let rival = group_members(&mut client, &h.root, &[]).await;
    let denied = client
        .add_project_to_group(&GroupMembershipParams {
            id: rival.id,
            project_id: id,
            expected_revision: rival.revision,
            idempotency_key: None,
        })
        .await;
    assert!(matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    let stale = client
        .add_project_to_group(&GroupMembershipParams {
            id: group.id,
            project_id: other,
            expected_revision: Revision(1),
            idempotency_key: None,
        })
        .await;
    assert!(matches!(stale, Err(ClientError::Rpc(error)) if error.code == CONFLICT));

    let update = |path: &str, projects: Vec<ProjectId>| UpdateGroupParams {
        id: group.id,
        name: "Monorepo".into(),
        expected_revision: group.revision,
        options: GroupOptions {
            root_path: group.root_path.clone(),
            shared_paths: vec![SharedWatchPath {
                path: path.into(),
                projects,
            }],
            ..GroupOptions::default()
        },
        idempotency_key: None,
    };
    let escapes = client.update_group(&update("../shared", vec![id])).await;
    assert!(matches!(escapes, Err(ClientError::Rpc(error)) if error.code == INVALID_PARAMS));
    std::os::unix::fs::symlink(&shared, h.root.join("link")).unwrap();
    let symlink = client.update_group(&update("link", vec![id])).await;
    assert!(matches!(symlink, Err(ClientError::Rpc(error)) if error.code == INVALID_PARAMS));
    let outside = client.update_group(&update("shared", vec![other])).await;
    assert!(matches!(outside, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    for (first, second) in [("shared", "shared/nested"), ("shared/nested", "shared")] {
        let mut overlap = update(first, vec![id]);
        overlap.options.shared_paths.push(SharedWatchPath {
            path: second.into(),
            projects: vec![id],
        });
        let denied = client.update_group(&overlap).await;
        assert!(
            matches!(denied, Err(ClientError::Rpc(error)) if error.code == CONFLICT && error.message.contains("overlap"))
        );
        assert_eq!(
            client
                .get_group(&GroupParams { id: group.id })
                .await
                .unwrap()
                .group,
            group
        );
    }
    let group = client
        .update_group(&update("shared", vec![id]))
        .await
        .unwrap()
        .result;
    let removal = GroupMembershipParams {
        id: group.id,
        project_id: id,
        expected_revision: group.revision,
        idempotency_key: None,
    };
    let referenced = client.remove_project_from_group(&removal).await;
    assert!(matches!(referenced, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    let nonempty = client
        .delete_group(&DeleteGroupParams {
            id: group.id,
            expected_revision: group.revision,
            idempotency_key: None,
        })
        .await;
    assert!(matches!(nonempty, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
    terminate(&mut daemon).await;

    let (mut daemon, mut client) = h.daemon().await;
    let details = client
        .get_group(&GroupParams { id: group.id })
        .await
        .unwrap();
    assert_eq!(details.group, group);
    assert_eq!(details.members.len(), 1);
    assert_eq!(details.members[0].project.id, id);
    let cleared = client
        .update_group(&UpdateGroupParams {
            id: group.id,
            name: group.name,
            expected_revision: group.revision,
            options: GroupOptions::default(),
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    let empty = client
        .remove_project_from_group(&GroupMembershipParams {
            expected_revision: cleared.revision,
            ..removal
        })
        .await
        .unwrap()
        .result;
    assert!(empty.members.is_empty());
    client
        .delete_group(&DeleteGroupParams {
            id: group.id,
            expected_revision: empty.group.revision,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(client.list_groups().await.unwrap(), [rival]);
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn guarded_group_actions_reject_stale_projects_and_membership() {
    let h = Harness::new();
    let (mut daemon, mut client) = h.daemon().await;
    let alpha = h
        .register(
            &mut client,
            &h.app("alpha", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let beta = h
        .register(
            &mut client,
            &h.app("beta", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let gamma = h
        .register(
            &mut client,
            &h.app("gamma", "graceful"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let group = group_members(&mut client, &h.root, &[alpha, beta]).await;

    let mut launches = Vec::new();
    for id in [alpha, beta] {
        launches.push(GroupProjectLaunch {
            id,
            php: h.php.clone(),
            allow_horizon: false,
            fence: Some(client.launch_fence(&ProjectParams { id }).await.unwrap()),
        });
    }
    let profile = client
        .list_profiles(&ProjectParams { id: alpha })
        .await
        .unwrap()
        .remove(0);
    client
        .set_code_restart(&CodeRestartParams {
            id: profile.id,
            expected_revision: profile.revision,
            policy: CodeRestartPolicy::OnChange,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let key = Uuid::new_v4();
    let mut launch = GroupLaunchParams {
        id: group.id,
        expected_revision: group.revision,
        launches,
        idempotency_key: Some(key),
    };
    let receipt = ReceiptParams {
        operation_id: key,
        method: "group.start".into(),
        params: serde_json::to_value(&launch).unwrap(),
    };
    let started = client.start_group(&launch).await.unwrap();
    assert!(started.result.projects.iter().any(|project| project.id == alpha
        && matches!(&project.outcome, GroupOutcome::Failed { error } if error.code == CONFLICT)));
    assert!(
        started
            .result
            .projects
            .iter()
            .any(|project| project.id == beta
                && matches!(
                    project.outcome,
                    GroupOutcome::Accepted {
                        workers: true,
                        scheduler: false
                    }
                ))
    );
    assert!(
        client
            .list_processes(&ProjectParams { id: alpha })
            .await
            .unwrap()
            .is_empty()
    );
    let beta_pid = worker_pid(&mut client, beta).await;

    let updated = client
        .add_project_to_group(&GroupMembershipParams {
            id: group.id,
            project_id: gamma,
            expected_revision: group.revision,
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    client.start_project(&h.launch(gamma)).await.unwrap();
    let gamma_pid = worker_pid(&mut client, gamma).await;
    let stop_key = Uuid::new_v4();
    let stale_stop = GroupStopParams {
        id: group.id,
        expected_revision: Some(group.revision),
        idempotency_key: Some(stop_key),
    };
    assert!(
        matches!(client.stop_group(&stale_stop).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    assert!(
        client
            .mutation_receipt(&ReceiptParams {
                operation_id: stop_key,
                method: "group.stop".into(),
                params: serde_json::to_value(&stale_stop).unwrap(),
            })
            .await
            .unwrap()
            .is_none()
    );
    for (id, pid) in [(beta, beta_pid), (gamma, gamma_pid)] {
        assert_eq!(worker_pid(&mut client, id).await, pid);
    }
    let stopped = client
        .stop_group(&GroupStopParams {
            id: group.id,
            expected_revision: Some(updated.group.revision),
            idempotency_key: Some(Uuid::new_v4()),
        })
        .await
        .unwrap()
        .result;
    assert_eq!(stopped.projects.len(), 3);
    for id in [beta, gamma] {
        until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    }

    launch.expected_revision = updated.group.revision;
    launch.idempotency_key = Some(Uuid::new_v4());
    launch.launches.clear();
    for id in [alpha, beta, gamma] {
        launch.launches.push(GroupProjectLaunch {
            id,
            php: h.php.clone(),
            allow_horizon: false,
            fence: Some(client.launch_fence(&ProjectParams { id }).await.unwrap()),
        });
    }
    terminate(&mut daemon).await;

    let (mut daemon, mut client) = h.daemon().await;
    let rejected = client.restart_group(&launch).await.unwrap();
    assert_eq!(rejected.result.projects.len(), 3);
    assert!(rejected.result.projects.iter().all(|project|
        matches!(&project.outcome, GroupOutcome::Failed { error } if error.code == CONFLICT)));
    assert_eq!(
        client
            .mutation_receipt(&receipt)
            .await
            .unwrap()
            .unwrap()
            .result,
        serde_json::to_value(started.result).unwrap()
    );
    assert!(
        client
            .get_group(&GroupParams { id: group.id })
            .await
            .unwrap()
            .members
            .iter()
            .all(|member| member.project.desired_state == DesiredState::Stopped)
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn group_lifecycle_reports_partial_failure_and_shared_edits_restart_only_mapped_workers() {
    let h = Harness::new();
    let app = h.app("alpha", "graceful");
    let other_app = h.app("beta", "graceful");
    let shared = other_app.join("shared");
    fs::create_dir(&shared).unwrap();
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let other = h
        .register(&mut client, &other_app, 1, CrashRestartPolicy::Never)
        .await;
    let group = group_members(&mut client, &h.root, &[id, other]).await;
    let group = client
        .update_group(&UpdateGroupParams {
            id: group.id,
            name: "Monorepo".into(),
            expected_revision: group.revision,
            options: GroupOptions {
                root_path: group.root_path.clone(),
                shared_paths: vec![SharedWatchPath {
                    path: "beta/shared".into(),
                    projects: vec![id],
                }],
                ..GroupOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap()
        .result;
    for project in [id, other] {
        let params = ProjectParams { id: project };
        let profile = client.list_profiles(&params).await.unwrap().remove(0);
        client
            .set_code_restart(&CodeRestartParams {
                id: profile.id,
                expected_revision: profile.revision,
                policy: CodeRestartPolicy::OnChange,
                idempotency_key: None,
            })
            .await
            .unwrap();
        let status = client.watch_status(&params).await.unwrap();
        client
            .enable_watch(&EnableWatchParams {
                id: project,
                expected_revision: status.revision,
                rules: None,
                idempotency_key: None,
            })
            .await
            .unwrap();
    }
    until_watch(&mut client, id, |status| {
        status.state == WatchState::Watching
            && status.shared.len() == 1
            && status.shared[0].state == WatchState::Watching
    })
    .await;
    assert!(
        until_watch(&mut client, other, |status| status.state
            == WatchState::Watching)
        .await
        .shared
        .is_empty()
    );
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    let configuration = client
        .get_group(&GroupParams { id: group.id })
        .await
        .unwrap();
    assert_eq!(configuration.members.len(), 2);
    for member in configuration.members {
        let launchable = member.launchable.unwrap();
        assert!(launchable.workers);
        assert_eq!(launchable.scheduler, member.project.id == id);
    }
    let plan = |other_php| GroupLaunchParams {
        id: group.id,
        expected_revision: group.revision,
        idempotency_key: Some(Uuid::new_v4()),
        launches: vec![
            GroupProjectLaunch {
                id,
                php: h.php.clone(),
                allow_horizon: false,
                fence: None,
            },
            GroupProjectLaunch {
                id: other,
                php: other_php,
                allow_horizon: false,
                fence: None,
            },
        ],
    };
    let partial = plan(h.root.join("missing-php"));
    let start = client.start_group(&partial).await.unwrap();
    assert!(matches!(
        start.result.projects[0].outcome,
        GroupOutcome::Accepted {
            workers: true,
            scheduler: true
        }
    ));
    assert!(matches!(
        start.result.projects[1].outcome,
        GroupOutcome::Failed { .. }
    ));
    assert_eq!(
        client.start_group(&partial).await.unwrap().operation_id,
        start.operation_id
    );
    assert!(
        client
            .list_processes(&ProjectParams { id: other })
            .await
            .unwrap()
            .is_empty()
    );
    let first = worker_pid(&mut client, id).await;
    let first_scheduler = scheduler_ready(&mut client, id, None).await;
    let restart = plan(h.php.clone());
    let restarted = client.restart_group(&restart).await.unwrap();
    assert!(
        restarted
            .result
            .projects
            .iter()
            .all(|entry| matches!(entry.outcome, GroupOutcome::Accepted { .. }))
    );
    let scheduler = scheduler_ready(&mut client, id, Some(first_scheduler)).await;
    let worker = worker_pid(&mut client, id).await;
    let other_worker = worker_pid(&mut client, other).await;
    assert_ne!(worker, first);
    assert!(!exists(first) && !exists(first_scheduler));

    let file = shared.join("Watched.php");
    fs::write(&file, "<?php // shared source").unwrap();
    let replacement = until_status(&mut client, id, |workers| {
        all_in(ObservedState::Running, 1)(workers) && workers[0].identity.unwrap().pid != worker
    })
    .await[0]
        .identity
        .unwrap()
        .pid;
    assert!(!exists(worker));
    assert_eq!(worker_pid(&mut client, other).await, other_worker);
    assert_eq!(scheduler_ready(&mut client, id, None).await, scheduler);

    let other_params = ProjectParams { id: other };
    let enabled = client.watch_status(&other_params).await.unwrap();
    client
        .disable_watch(&DisableWatchParams {
            id: other,
            expected_revision: enabled.revision,
            idempotency_key: None,
        })
        .await
        .unwrap();
    client
        .update_group(&UpdateGroupParams {
            id: group.id,
            name: group.name.clone(),
            expected_revision: group.revision,
            options: GroupOptions {
                root_path: group.root_path.clone(),
                shared_paths: vec![SharedWatchPath {
                    path: "beta/shared".into(),
                    projects: vec![id, other],
                }],
                ..GroupOptions::default()
            },
            idempotency_key: None,
        })
        .await
        .unwrap();
    let opted_out = client.watch_status(&other_params).await.unwrap();
    assert_eq!(opted_out.state, WatchState::Disabled);
    assert!(!opted_out.pending);
    assert_eq!(opted_out.shared.len(), 1);
    let mapping = &opted_out.shared[0];
    assert_eq!(mapping.group_id, group.id);
    assert_eq!(mapping.path, Path::new("beta/shared"));
    assert_eq!(mapping.state, WatchState::Disabled);
    assert!(!mapping.pending && mapping.problem.is_none());
    assert_eq!(
        client
            .watch_status(&ProjectParams { id })
            .await
            .unwrap()
            .shared[0]
            .state,
        WatchState::Watching
    );

    fs::write(&file, "<?php // another shared change").unwrap();
    until_watch(&mut client, id, |status| {
        status.shared.iter().any(|mapping| mapping.pending)
    })
    .await;
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    until_watch(&mut client, id, |status| {
        status.shared.iter().all(|mapping| !mapping.pending)
    })
    .await;
    assert!(all_in(ObservedState::Stopped, 1)(
        &client.list_processes(&ProjectParams { id }).await.unwrap()
    ));
    assert_eq!(worker_pid(&mut client, other).await, other_worker);
    client
        .stop_group(&GroupStopParams {
            id: group.id,
            idempotency_key: Some(Uuid::new_v4()),
            expected_revision: None,
        })
        .await
        .unwrap();
    until_status(&mut client, other, all_in(ObservedState::Stopped, 1)).await;
    until_scheduler(&mut client, id, |status| {
        status.state == ObservedState::Stopped
    })
    .await;
    assert!(!exists(replacement) && !exists(other_worker) && !exists(scheduler));
    assert_eq!(
        client.restart_group(&restart).await.unwrap().operation_id,
        restarted.operation_id
    );
    let details = client
        .get_group(&GroupParams { id: group.id })
        .await
        .unwrap();
    assert!(
        details
            .members
            .iter()
            .all(|member| member.project.desired_state == DesiredState::Stopped)
    );
    assert_eq!(
        details.members[0].scheduler_desired_state,
        Some(DesiredState::Stopped)
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn group_start_reserves_combined_capacity_before_applying_any_runtime_plan() {
    let h = Harness::new();
    let app = h.app("first", "graceful");
    let other_app = h.app("second", "graceful");
    let service = h.service();
    let (mut client, _task) = Harness::client(&service).await;
    // IPC is live, but without the polling loop no guardians are spawned.
    let id = h
        .register(&mut client, &app, 16, CrashRestartPolicy::Never)
        .await;
    let other = h
        .register(&mut client, &other_app, 16, CrashRestartPolicy::Never)
        .await;
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    let group = group_members(&mut client, &h.root, &[id, other]).await;
    let launch = GroupLaunchParams {
        id: group.id,
        expected_revision: group.revision,
        launches: [id, other]
            .into_iter()
            .map(|id| GroupProjectLaunch {
                id,
                php: h.php.clone(),
                allow_horizon: false,
                fence: None,
            })
            .collect(),
        idempotency_key: None,
    };
    let mut results = client
        .start_group(&launch)
        .await
        .unwrap()
        .result
        .projects
        .into_iter();
    assert!(matches!(
        results.next().unwrap().outcome,
        GroupOutcome::Accepted {
            workers: true,
            scheduler: true
        }
    ));
    assert!(
        matches!(results.next().unwrap().outcome, GroupOutcome::Failed { error } if error.code == CONFLICT && error.message.contains("capacity"))
    );
    let view = client
        .get_group(&GroupParams { id: group.id })
        .await
        .unwrap();
    assert_eq!(view.members[0].project.desired_state, DesiredState::Running);
    assert_eq!(
        view.members[0].scheduler_desired_state,
        Some(DesiredState::Running)
    );
    assert_eq!(view.members[1].project.desired_state, DesiredState::Stopped);
}

#[tokio::test]
async fn group_launch_rolls_back_all_intents_when_a_late_write_fails() {
    let h = Harness::new();
    let first = h.app("first", "graceful");
    let second = h.app("second", "graceful");
    let service = h.service();
    // Observe installed plans over IPC without starting guardians.
    let (mut client, _task) = Harness::client(&service).await;
    let first = h
        .register(&mut client, &first, 1, CrashRestartPolicy::Never)
        .await;
    let second = h
        .register(&mut client, &second, 1, CrashRestartPolicy::Never)
        .await;
    for id in [first, second] {
        client
            .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
            .await
            .unwrap();
    }
    let group = group_members(&mut client, &h.root, &[first, second]).await;
    let key = Uuid::new_v4();
    let launch = GroupLaunchParams {
        id: group.id,
        expected_revision: group.revision,
        launches: [first, second]
            .into_iter()
            .map(|id| GroupProjectLaunch {
                id,
                php: h.php.clone(),
                allow_horizon: false,
                fence: None,
            })
            .collect(),
        idempotency_key: Some(key),
    };
    let sql = |statement: &str| {
        let output = Command::new("/usr/bin/sqlite3")
            .arg(&h.db)
            .arg(statement)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    // Each trigger confirms the earlier writes are visible inside the transaction
    // before aborting the late scheduler write or the receipt write.
    for trigger in [
        format!(
            "CREATE TRIGGER test_late_write BEFORE INSERT ON scheduler_intents
                 WHEN NEW.project_id = '{}' AND
                     (SELECT count(*) FROM project_intents) = 2 AND
                     (SELECT count(*) FROM scheduler_intents) = 1
                 BEGIN SELECT RAISE(ABORT, 'test scheduler intent failure'); END;",
            second.0
        ),
        format!(
            "CREATE TRIGGER test_late_write BEFORE INSERT ON mutation_receipts
                 WHEN NEW.id = '{key}' AND
                     (SELECT count(*) FROM project_intents) = 2 AND
                     (SELECT count(*) FROM scheduler_intents) = 2
                 BEGIN SELECT RAISE(ABORT, 'test receipt failure'); END;"
        ),
    ] {
        sql(&trigger);
        let failed = client.start_group(&launch).await;
        assert!(matches!(failed, Err(ClientError::Rpc(error)) if error.code == CONFLICT));
        let store = Store::open(&h.db).unwrap();
        for id in [first, second] {
            assert_eq!(store.project_intent(id).unwrap(), ProjectIntent::Stopped);
            assert_eq!(
                store.scheduler_intent(id).unwrap(),
                SchedulerIntent::Stopped
            );
            let params = ProjectParams { id };
            assert!(client.list_processes(&params).await.unwrap().is_empty());
            assert!(
                client
                    .scheduler_status(&params)
                    .await
                    .unwrap()
                    .process
                    .is_none()
            );
        }
        sql("DROP TRIGGER test_late_write;");
    }
    let committed = client.start_group(&launch).await.unwrap();
    assert_eq!(committed.operation_id, key);
    assert_eq!(committed.result.projects.len(), 2);
    assert!(committed.result.projects.iter().all(|entry| matches!(
        entry.outcome,
        GroupOutcome::Accepted {
            workers: true,
            scheduler: true
        }
    )));
    let store = Store::open(&h.db).unwrap();
    for id in [first, second] {
        assert_eq!(
            store.project_intent(id).unwrap().desired(),
            DesiredState::Running
        );
        assert_eq!(
            store.scheduler_intent(id).unwrap().desired(),
            DesiredState::Running
        );
    }
    assert_eq!(client.start_group(&launch).await.unwrap().operation_id, key);
}

#[tokio::test]
async fn metrics_follow_owned_worker_and_scheduler_generations_and_page_history() {
    let h = Harness::new();
    let app = h.app("metrics", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let params = ProjectParams { id };
    let from = roost_core::unix_timestamp();
    client.start_project(&h.launch(id)).await.unwrap();
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let deadline = Instant::now() + TOTAL_WAIT;
    let previous = loop {
        let current = client.process_metrics(&params).await.unwrap();
        let processes = current["processes"].as_array().unwrap();
        if processes.len() == 2
            && processes.iter().all(|process| {
                process["cpu_percent"]["state"] == "fresh"
                    && process["rss_bytes"]["value"]
                        .as_u64()
                        .is_some_and(|rss| rss > 0)
                    && process["uptime_seconds"]["value"].as_u64().is_some()
            })
        {
            break processes
                .iter()
                .find(|p| p["identity"]["kind"] == "worker")
                .unwrap()["identity"]
                .clone();
        }
        assert!(
            Instant::now() < deadline,
            "metrics were not collected: {current}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let summary = client.project_metrics(&params).await.unwrap();
    assert_eq!(summary["workers"]["running"], 1);
    assert_eq!(summary["scheduler"]["running"], 1);
    assert_eq!(summary["lifecycle"]["restarts"], 0);

    let mut history = HistoryParams {
        project_id: id,
        profile_id: None,
        resolution: Resolution::Raw,
        from,
        to: None,
        limit: Some(1),
        cursor: None,
    };
    let first_page = client.process_history(&history).await.unwrap();
    assert_eq!(first_page["has_more"], true);
    history.cursor = first_page["next_cursor"].as_str().map(str::to_owned);
    let second_page = client.process_history(&history).await.unwrap();
    assert_ne!(
        second_page["items"][0]["sequence"],
        first_page["items"][0]["sequence"]
    );
    history.resolution = Resolution::FiveMinutes;
    assert!(
        matches!(client.process_history(&history).await, Err(ClientError::Rpc(error)) if error.data.as_ref().is_some_and(|data| data["kind"] == "cursor_scope_mismatch"))
    );

    client.restart_project(&h.launch(id)).await.unwrap();
    let deadline = Instant::now() + TOTAL_WAIT;
    loop {
        let current = client.process_metrics(&params).await.unwrap();
        if let Some(worker) = current["processes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["identity"]["kind"] == "worker" && p["identity"] != previous)
        {
            assert_eq!(worker["cpu_percent"]["state"], "unknown", "{worker}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker did not obtain a new generation"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let summary = client.project_metrics(&params).await.unwrap();
    assert_eq!(summary["lifecycle"]["restarts"], 1);
    assert_eq!(summary["lifecycle"]["crashes"], 0);
    terminate(&mut daemon).await;

    let (mut daemon, mut client) = h.daemon().await;
    history.resolution = Resolution::Raw;
    let resumed = client.process_history(&history).await.unwrap();
    assert_eq!(resumed["items"], second_page["items"]);
    assert_eq!(resumed["next_cursor"], second_page["next_cursor"]);
    assert_eq!(
        client.project_metrics(&params).await.unwrap()["lifecycle"]["restarts"],
        1
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn resource_episode_is_durable_and_manual_stop_cancels_further_restart() {
    use roost_core::alerts::Rule;
    use roost_ipc::alerts::{AlertListParams, ThresholdProfileParams, ThresholdUpdateParams};

    let h = Harness::new();
    let app = h.app("threshold", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let profile = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    let params = ThresholdProfileParams {
        profile_id: profile.id,
    };
    let mut update = ThresholdUpdateParams {
        profile_id: profile.id,
        expected_revision: profile.revision,
        rules: vec![Rule::RssBytes {
            clear_at: 0,
            breach_at: 1,
            restart: true,
        }],
        notifications: Some(true),
        idempotency_key: None,
    };
    let result = client.update_thresholds(&update).await.unwrap();
    assert!(result["result"]["notifications"].as_bool().unwrap());
    assert!(
        matches!(client.update_thresholds(&update).await, Err(ClientError::Rpc(error)) if error.code == CONFLICT)
    );
    update.expected_revision =
        serde_json::from_value(result["result"]["revision"].clone()).unwrap();
    assert_eq!(
        client.update_thresholds(&update).await.unwrap()["result"]["revision"],
        result["result"]["revision"]
    );
    client.start_project(&h.launch(id)).await.unwrap();
    let started = Instant::now();
    let deadline = started + TOTAL_WAIT;
    let (stopped_generation, original_identity) =
        until_resource_restart(&mut client, &h, id, started, deadline, None).await;
    assert_eq!(stopped_generation[0].generation, 2);
    if let Some(original_identity) = original_identity {
        assert_ne!(stopped_generation[0].identity, Some(original_identity));
    }
    assert_eq!(
        stopped_generation[0].last_exit.unwrap().stop_cause,
        Some(StopCause::ResourceThreshold)
    );
    let list = AlertListParams {
        project_id: id,
        cursor: None,
        limit: None,
    };
    let history = client.list_alerts(&list).await.unwrap();
    assert_eq!(history["alerts"][0]["restart_charged"], true);
    assert!(
        history["alerts"][0]["breach_evidence"]["value"]
            .as_u64()
            .is_some_and(|value| value > 0)
    );
    let history = client
        .event_history(&EventHistoryParams {
            project_id: Some(id),
            cursor: None,
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(history["items"][0]["kind"], "resource_threshold");
    let cursor = history["next_cursor"].as_str().unwrap().to_owned();
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let stopped = until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(stopped[0].generation, 2);
    assert!(stopped[0].identity.is_none());
    assert_eq!(
        stopped[0].last_exit.unwrap().stop_cause,
        Some(StopCause::ProjectStop)
    );
    drop(client);
    terminate(&mut daemon).await;
    let (mut daemon, mut client) = h.daemon().await;
    assert_eq!(
        client.thresholds(&params).await.unwrap()["revision"],
        result["result"]["revision"]
    );
    let history = client
        .event_history(&EventHistoryParams {
            project_id: Some(id),
            cursor: Some(cursor),
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(history["items"], serde_json::json!([]));
    assert!(
        client
            .list_processes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn manual_stop_during_threshold_cleanup_prevents_the_replacement() {
    use roost_core::alerts::Rule;
    use roost_ipc::alerts::ThresholdUpdateParams;

    let h = Harness::new();
    let app = h.app("threshold-race", "ignore");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Always)
        .await;
    let profile = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    client
        .update_thresholds(&ThresholdUpdateParams {
            profile_id: profile.id,
            expected_revision: profile.revision,
            rules: vec![Rule::RssBytes {
                clear_at: 0,
                breach_at: 1,
                restart: true,
            }],
            notifications: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    client.start_project(&h.launch(id)).await.unwrap();
    let cleanup = until_status(&mut client, id, all_in(ObservedState::Stopping, 1)).await;
    assert_eq!(cleanup[0].desired_state, DesiredState::Running);
    assert_eq!(cleanup[0].generation, 1);
    client
        .stop_project(&StopParams {
            id,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let stopped = until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(
        stopped[0].last_exit.unwrap().stop_cause,
        Some(StopCause::ResourceThreshold)
    );
    assert_eq!(stopped[0].desired_state, DesiredState::Stopped);
    assert_eq!(stopped[0].generation, 1);
    assert_eq!(stopped[0].restarts, 0);
    assert!(
        client
            .recent_crashes(&ProjectParams { id })
            .await
            .unwrap()
            .is_empty()
    );
    terminate(&mut daemon).await;
}

fn sqlite_command(db: &Path, sql: &str) -> String {
    let output = Command::new("/usr/bin/sqlite3")
        .arg(db)
        .arg(sql)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn block_alert_commits(db: &Path) -> OwnedChild {
    use std::io::{BufRead, BufReader, Write};
    let mut child = OwnedChild(
        Command::new("/usr/bin/sqlite3")
            .arg(db)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdout = BufReader::new(child.0.stdout.take().unwrap());
    // The read transaction keeps a shared lock. A staged episode and attempt
    // can execute SQL but its final COMMIT cannot acquire the exclusive lock.
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b".bail on\nBEGIN;\nSELECT count(*) FROM alert_episodes;\n")
        .unwrap();
    let mut ready = String::new();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "0");
    child
}

#[tokio::test]
async fn contended_alert_commit_keeps_lifecycle_responsive_and_rolls_back_charges() {
    use roost_core::alerts::Rule;
    use roost_ipc::alerts::{AlertListParams, ThresholdUpdateParams};

    let h = Harness::new();
    let app = h.app("threshold-blocked", "graceful");
    let (mut daemon, mut client) = h.daemon().await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    client
        .configure_scheduler(&scheduler_config(id, CrashRestartPolicy::Never))
        .await
        .unwrap();
    client
        .start_scheduler(&scheduler_launch(&h, id))
        .await
        .unwrap();
    let scheduler =
        until_scheduler(&mut client, id, |slot| slot.state == ObservedState::Running).await;
    client.start_project(&h.launch(id)).await.unwrap();
    let pid = worker_pid(&mut client, id).await;
    let profile = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    let rule = Rule::RssBytes {
        clear_at: 0,
        breach_at: 1,
        restart: true,
    };
    let mut update = ThresholdUpdateParams {
        profile_id: profile.id,
        expected_revision: profile.revision,
        rules: vec![rule],
        notifications: None,
        idempotency_key: Some(Uuid::new_v4()),
    };
    let result = client.update_thresholds(&update).await.unwrap();
    let db = h.root.join("daemon/roost.sqlite3");
    let mut blocker = block_alert_commits(&db);
    update.expected_revision =
        serde_json::from_value(result["result"]["revision"].clone()).unwrap();
    update.idempotency_key = Some(Uuid::new_v4());
    update.rules.clear();
    let stop = StopParams {
        id,
        idempotency_key: Some(Uuid::new_v4()),
    };
    let began = Instant::now();
    let mut worst_status = Duration::ZERO;
    while began.elapsed() < Duration::from_secs(8) {
        let started = Instant::now();
        let slots = client.list_processes(&ProjectParams { id }).await.unwrap();
        assert_eq!(slots[0].identity.unwrap().pid, pid);
        assert_eq!(
            client
                .scheduler_status(&ProjectParams { id })
                .await
                .unwrap()
                .process
                .unwrap()
                .identity,
            scheduler.identity
        );
        worst_status = worst_status.max(started.elapsed());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let started = Instant::now();
    assert!(
        matches!(client.stop_project(&stop).await, Err(ClientError::Rpc(error)) if error.message.contains("busy"))
    );
    let stop_latency = started.elapsed();
    let started = Instant::now();
    assert!(
        matches!(client.update_thresholds(&update).await, Err(ClientError::Rpc(error)) if error.message.contains("busy"))
    );
    let rule_latency = started.elapsed();
    assert!(
        worst_status < Duration::from_millis(250)
            && stop_latency < Duration::from_millis(250)
            && rule_latency < Duration::from_millis(250),
        "status={worst_status:?}, stop={stop_latency:?}, rules={rule_latency:?}"
    );
    assert_eq!(
        sqlite_command(&db, "SELECT count(*) FROM alert_restart_attempts"),
        "0\n"
    );
    assert_eq!(
        client
            .list_alerts(&AlertListParams {
                project_id: id,
                cursor: None,
                limit: None
            })
            .await
            .unwrap()["alerts"],
        serde_json::json!([])
    );
    assert!(exists(pid) && exists(scheduler.identity.unwrap().pid));
    use std::io::Write;
    blocker
        .0
        .stdin
        .take()
        .unwrap()
        .write_all(b"COMMIT;\n.quit\n")
        .unwrap();
    assert!(blocker.0.wait().unwrap().success());
    client.stop_project(&stop).await.unwrap();
    let stopped = until_status(&mut client, id, all_in(ObservedState::Stopped, 1)).await;
    assert_eq!(stopped[0].generation, 1);
    assert_eq!(
        stopped[0].last_exit.unwrap().stop_cause,
        Some(StopCause::ProjectStop)
    );
    assert!(!exists(pid));
    assert!(exists(scheduler.identity.unwrap().pid));
    client.update_thresholds(&update).await.unwrap();
    eprintln!(
        "blocked alert commit status={worst_status:?}, stop={stop_latency:?}, rule update={rule_latency:?}"
    );
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn simultaneous_breaches_record_both_and_charge_only_cpu() {
    dual_breach(false).await;
}

#[tokio::test]
async fn late_failure_keeps_committed_cpu_charge_but_cancels_dispatch_and_resets_rss() {
    dual_breach(true).await;
}

async fn dual_breach(fail_rss: bool) {
    use roost_core::alerts::Rule;
    use roost_ipc::alerts::{AlertListParams, ThresholdUpdateParams};
    let h = Harness::new();
    let app = h.app("dual-threshold", "loaded");
    let diagnostics = h.root.join("alert-daemon.log");
    let (mut daemon, mut client) = h
        .daemon_with_stderr(fs::File::create(&diagnostics).unwrap().into())
        .await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    client.start_project(&h.launch(id)).await.unwrap();
    let pid = worker_pid(&mut client, id).await;
    let deadline = Instant::now() + TOTAL_WAIT;
    while
        client.process_metrics(&ProjectParams { id }).await.unwrap()["processes"][0]["cpu_percent"]
            ["value"]
            .as_f64()
            .unwrap_or(0.0)
            < 1.0
    {
        assert!(Instant::now() < deadline, "CPU metrics never warmed up");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let db = h.root.join("daemon/roost.sqlite3");
    if fail_rss {
        sqlite_command(
            &db,
            "CREATE TRIGGER fail_rss BEFORE INSERT ON alert_episodes WHEN NEW.metric='rss_bytes' BEGIN SELECT RAISE(ABORT,'fixture'); END",
        );
    }
    let profile = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    client
        .update_thresholds(&ThresholdUpdateParams {
            profile_id: profile.id,
            expected_revision: profile.revision,
            rules: vec![
                Rule::CpuPercent {
                    clear_at: 0.5,
                    breach_at: 1.0,
                    restart: true,
                },
                Rule::RssBytes {
                    clear_at: 0,
                    breach_at: 1,
                    restart: !fail_rss,
                },
            ],
            notifications: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let query = AlertListParams {
        project_id: id,
        cursor: None,
        limit: None,
    };
    let deadline = Instant::now() + TOTAL_WAIT;
    let expected = if fail_rss { 1 } else { 2 };
    let alerts = loop {
        let result = client.list_alerts(&query).await.unwrap();
        if result["alerts"].as_array().unwrap().len() == expected {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected} alert rows, got {result}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let rows = alerts["alerts"].as_array().unwrap();
    assert_eq!(rows.last().unwrap()["rule"]["metric"], "cpu_percent");
    assert_eq!(rows.last().unwrap()["restart_charged"], true);
    assert_eq!(
        sqlite_command(&db, "SELECT count(*) FROM alert_restart_attempts"),
        "1\n"
    );
    if fail_rss {
        wait_for_alert_failure(&mut client, &diagnostics).await;
        assert_eq!(
            client.list_processes(&ProjectParams { id }).await.unwrap()[0]
                .identity
                .unwrap()
                .pid,
            pid
        );
        sqlite_command(&db, "DROP TRIGGER fail_rss");
        tokio::time::sleep(Duration::from_millis(2700)).await;
        let result = client.list_alerts(&query).await.unwrap();
        assert_eq!(
            result["alerts"].as_array().unwrap().len(),
            1,
            "a failed RSS streak carried across cycles"
        );
        let deadline = Instant::now() + TOTAL_WAIT;
        loop {
            let result = client.list_alerts(&query).await.unwrap();
            if result["alerts"].as_array().unwrap().len() == 2 {
                assert_eq!(result["alerts"][0]["rule"]["metric"], "rss_bytes");
                break;
            }
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(
            client.list_processes(&ProjectParams { id }).await.unwrap()[0]
                .identity
                .unwrap()
                .pid,
            pid
        );
    } else {
        assert_eq!(rows[0]["rule"]["metric"], "rss_bytes");
        assert_eq!(rows[0]["restart"], "other_metric");
        assert_eq!(rows[0]["breach_observed_at"], rows[1]["breach_observed_at"]);
        let slot = until_status(&mut client, id, |slots| {
            slots
                .first()
                .is_some_and(|s| s.state == ObservedState::Running && s.generation == 2)
        })
        .await;
        assert_eq!(slot[0].restarts, 1);
    }
    terminate(&mut daemon).await;
}

#[tokio::test]
async fn event_consumer_recovers_from_retention_with_a_timestamped_boundary() {
    use roost_core::{
        event::{Event, EventKind},
        metrics::ProcessKind,
    };
    let h = Harness::new();
    let service = h.service();
    let (mut client, _) = Harness::client(&service).await;
    let store = Store::open(&h.db).unwrap();
    let mut event = Event {
        id: Uuid::new_v4(),
        project_id: ProjectId(Uuid::new_v4()),
        profile_id: Uuid::new_v4(),
        slot: 0,
        process_kind: ProcessKind::Worker,
        kind: EventKind::PermanentRecoveryFailure,
        at: 1_800_000_000,
        crash_id: None,
        actions_suppressed: false,
    };
    store.record_recovery_failure(&event).unwrap();
    let mut query = EventHistoryParams {
        project_id: Some(event.project_id),
        limit: Some(1),
        cursor: None,
    };
    let first = client.event_history(&query).await.unwrap();
    query.cursor = Some(first["next_cursor"].as_str().unwrap().into());
    sqlite_command(&h.db,"WITH RECURSIVE ticks(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ticks WHERE n<2048)
        INSERT INTO daemon_events(id,project_id,kind,data) SELECT 'seed-'||n,'other','process_crash',json_object('at',1800000000+n) FROM ticks");
    event.id = Uuid::new_v4();
    event.at += 3000;
    store.record_recovery_failure(&event).unwrap();
    let Err(ClientError::Rpc(error)) = client.event_history(&query).await else {
        panic!("cursor should have expired")
    };
    assert_eq!(error.code, -32020);
    let data = error.data.unwrap();
    assert_eq!(
        data["earliest_retained"],
        serde_json::json!({"sequence":"3","at":1800000002})
    );
    assert_eq!(data["pruned_through"], "2");
    query.cursor = Some(data["recovery_cursor"].as_str().unwrap().into());
    let recovered = client.event_history(&query).await.unwrap();
    assert_eq!(recovered["items"][0]["id"], serde_json::json!(event.id));
}

#[tokio::test]
async fn failed_recovery_commit_requires_three_new_clear_samples() {
    use roost_core::alerts::Rule;
    use roost_ipc::alerts::{AlertListParams, ThresholdUpdateParams};
    let h = Harness::new();
    let app = h.app("recover-threshold", "controlled-cpu");
    let diagnostics = h.root.join("alert-daemon.log");
    let (mut daemon, mut client) = h
        .daemon_with_stderr(fs::File::create(&diagnostics).unwrap().into())
        .await;
    let id = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    client.start_project(&h.launch(id)).await.unwrap();
    let pid = worker_pid(&mut client, id).await;
    let marker = app.join("cpu-load-pid");
    fs::write(&marker, pid.to_string()).unwrap();
    let profile = client
        .list_profiles(&ProjectParams { id })
        .await
        .unwrap()
        .remove(0);
    client
        .update_thresholds(&ThresholdUpdateParams {
            profile_id: profile.id,
            expected_revision: profile.revision,
            rules: vec![Rule::CpuPercent {
                clear_at: 2.0,
                breach_at: 8.0,
                restart: false,
            }],
            notifications: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    let query = AlertListParams {
        project_id: id,
        limit: None,
        cursor: None,
    };
    let deadline = Instant::now() + TOTAL_WAIT;
    loop {
        let result = client.list_alerts(&query).await.unwrap();
        if result["alerts"][0]["state"] == "active" {
            break;
        }
        assert!(Instant::now() < deadline, "fixture CPU did not breach");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let db = h.root.join("daemon/roost.sqlite3");
    sqlite_command(
        &db,
        "CREATE TRIGGER fail_clear BEFORE UPDATE ON alert_episodes WHEN NEW.closed_reason='recovered' BEGIN SELECT RAISE(ABORT,'fixture'); END",
    );
    fs::remove_file(marker).unwrap();
    wait_for_alert_failure(&mut client, &diagnostics).await;
    let attempted = client.list_alerts(&query).await.unwrap();
    assert!(
        attempted["alerts"][0]["evidence"]["value"]
            .as_f64()
            .is_some_and(|cpu| cpu <= 2.0)
    );
    assert_eq!(attempted["alerts"][0]["state"], "active");
    sqlite_command(&db, "DROP TRIGGER fail_clear");
    tokio::time::sleep(Duration::from_millis(2700)).await;
    assert_eq!(
        client.list_alerts(&query).await.unwrap()["alerts"][0]["state"],
        "active"
    );
    let deadline = Instant::now() + TOTAL_WAIT;
    loop {
        let result = client.list_alerts(&query).await.unwrap();
        if result["alerts"][0]["closed_reason"] == "recovered" {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        client.list_processes(&ProjectParams { id }).await.unwrap()[0]
            .identity
            .unwrap()
            .pid,
        pid
    );
    terminate(&mut daemon).await;
}

async fn wait_for_alert_failure(client: &mut Client, diagnostics: &Path) {
    let deadline = Instant::now() + TOTAL_WAIT;
    while !fs::read_to_string(diagnostics)
        .unwrap()
        .contains("resource alert evaluation did not finish")
    {
        assert!(
            Instant::now() < deadline,
            "alert fault did not surface: {}",
            fs::read_to_string(diagnostics).unwrap()
        );
        client.status().await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[tokio::test]
async fn event_get_is_private_lineage_fenced_and_persistent_across_daemon_restart() {
    use roost_core::{
        event::{Event, EventKind},
        metrics::ProcessKind,
    };
    let h = Harness::new();
    let (mut daemon, mut client) = h.daemon().await;
    let project = h
        .register(
            &mut client,
            &h.app("event-get", "ignore"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let profile = client
        .list_profiles(&ProjectParams { id: project })
        .await
        .unwrap()
        .remove(0);
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    let worker = Event {
        id: Uuid::new_v4(),
        project_id: project,
        profile_id: profile.id.0,
        slot: 3,
        process_kind: ProcessKind::Worker,
        kind: EventKind::ProcessCrash,
        at: roost_core::unix_timestamp(),
        crash_id: Some(Uuid::new_v4()),
        actions_suppressed: true,
    };
    let scheduler = Event {
        id: Uuid::new_v4(),
        process_kind: ProcessKind::Scheduler,
        profile_id: Uuid::new_v4(),
        ..worker.clone()
    };
    store.record_recovery_failure(&worker).unwrap();
    store.record_recovery_failure(&scheduler).unwrap();
    let history = client
        .event_history(&EventHistoryParams {
            project_id: None,
            limit: Some(1),
            cursor: None,
        })
        .await
        .unwrap();
    let lineage = history["lineage"].as_str().unwrap().to_owned();
    assert!(client.supports("event.get"));
    let found = client
        .event_get(&EventGetParams {
            id: worker.id,
            lineage: lineage.clone(),
        })
        .await
        .unwrap();
    assert_eq!(found.event.project_id, project);
    assert_eq!(found.event.profile_id, profile.id.0);
    assert_eq!(found.event.process_kind, ProcessKind::Worker);
    assert_eq!(found.event.slot, 3);
    assert_eq!(found.display.project_name.as_deref(), Some("event-get"));
    assert_eq!(
        found.display.profile_name.as_deref(),
        Some(profile.name.as_str())
    );
    let encoded = serde_json::to_value(&found).unwrap();
    let encoded = encoded.to_string();
    assert!(!encoded.contains("must-not"));
    assert!(!encoded.contains("actions_suppressed"));
    assert!(!encoded.contains("queues"));
    assert!(!encoded.contains("path"));

    let scheduler_result = client
        .event_get(&EventGetParams {
            id: scheduler.id,
            lineage: lineage.clone(),
        })
        .await
        .unwrap();
    assert_eq!(scheduler_result.event.process_kind, ProcessKind::Scheduler);
    assert_eq!(scheduler_result.display.profile_name, None);
    let unknown = client
        .event_get(&EventGetParams {
            id: Uuid::new_v4(),
            lineage: lineage.clone(),
        })
        .await;
    assert!(
        matches!(unknown, Err(ClientError::Rpc(ref error)) if error.code == roost_ipc::NOT_FOUND && error.data.as_ref().is_some_and(|data| data["kind"] == "event_unavailable"))
    );
    let wrong_lineage = client
        .event_get(&EventGetParams {
            id: worker.id,
            lineage: "0".repeat(32),
        })
        .await;
    assert!(
        matches!(wrong_lineage, Err(ClientError::Rpc(ref error)) if error.code == -32020 && error.data.as_ref().is_some_and(|data| data["kind"] == "lineage_changed"))
    );
    let history_after_lookup = client
        .event_history(&EventHistoryParams {
            project_id: Some(project),
            limit: Some(10),
            cursor: None,
        })
        .await
        .unwrap();
    assert!(history_after_lookup["items"].as_array().unwrap().len() >= 2);

    drop(store);
    terminate(&mut daemon).await;
    let (_restarted_daemon, mut restarted_client) = h.daemon().await;
    let recovered = restarted_client
        .event_get(&EventGetParams {
            id: worker.id,
            lineage,
        })
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(recovered).unwrap(),
        serde_json::to_value(found).unwrap()
    );
}

#[tokio::test]
#[ignore = "manual local IPC latency screening"]
async fn benchmark_event_get_p95() {
    use roost_core::{
        event::{Event, EventKind},
        metrics::ProcessKind,
    };

    let h = Harness::new();
    let (_daemon, mut client) = h.daemon().await;
    let project = h
        .register(
            &mut client,
            &h.app("event-get-bench", "ignore"),
            1,
            CrashRestartPolicy::Never,
        )
        .await;
    let profile = client
        .list_profiles(&ProjectParams { id: project })
        .await
        .unwrap()
        .remove(0);
    let store = Store::open(&h.root.join("daemon/roost.sqlite3")).unwrap();
    let event = Event {
        id: Uuid::new_v4(),
        project_id: project,
        profile_id: profile.id.0,
        slot: 0,
        process_kind: ProcessKind::Worker,
        kind: EventKind::ProcessCrash,
        at: roost_core::unix_timestamp(),
        crash_id: None,
        actions_suppressed: false,
    };
    store.record_recovery_failure(&event).unwrap();
    let history = client
        .event_history(&EventHistoryParams {
            project_id: None,
            limit: Some(1),
            cursor: None,
        })
        .await
        .unwrap();
    let lineage = history["lineage"].as_str().unwrap().to_owned();
    let mut samples = Vec::with_capacity(500);
    for _ in 0..500 {
        let start = Instant::now();
        client
            .event_get(&EventGetParams {
                id: event.id,
                lineage: lineage.clone(),
            })
            .await
            .unwrap();
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
    println!(
        "event.get IPC latency: samples={}, p50={:?}, p95={:?}, max={:?}",
        samples.len(),
        samples[samples.len() / 2],
        p95,
        samples[samples.len() - 1]
    );
}

#[tokio::test]
async fn notification_policy_uses_committed_event_lineage_and_live_profile() {
    use roost_core::{
        event::{Event, EventKind},
        metrics::ProcessKind,
    };
    use roost_ipc::{alerts::ThresholdUpdateParams, notifications::EventPolicyParams};
    use serde_json::json;
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, symlink};
    let h = Harness::new();
    let service = h.service();
    let (mut client, _) = Harness::client(&service).await;
    let app = h.app("notification", "graceful");
    let project = h
        .register(&mut client, &app, 1, CrashRestartPolicy::Never)
        .await;
    let profile = client
        .list_profiles(&ProjectParams { id: project })
        .await
        .unwrap()
        .remove(0);
    let event = Event {
        id: Uuid::new_v4(),
        project_id: project,
        profile_id: profile.id.0,
        slot: 0,
        process_kind: ProcessKind::Worker,
        kind: EventKind::PermanentRecoveryFailure,
        at: roost_core::unix_timestamp(),
        crash_id: None,
        actions_suppressed: false,
    };
    let store = Store::open(&h.db).unwrap();
    store.record_recovery_failure(&event).unwrap();
    let history = client
        .event_history(&EventHistoryParams {
            project_id: None,
            limit: Some(1),
            cursor: None,
        })
        .await
        .unwrap();
    let lineage = history["lineage"].as_str().unwrap().to_owned();
    let mut params = EventPolicyParams {
        id: event.id,
        lineage: "foreign".into(),
    };
    let first: serde_json::Value = client.notification_policy(&params).await.unwrap();
    assert_eq!(first["policy"], "event_unavailable");
    params.lineage = lineage;
    let first: serde_json::Value = client.notification_policy(&params).await.unwrap();
    assert_eq!(first["policy"], "opted_out");
    let mut update = ThresholdUpdateParams {
        profile_id: profile.id,
        expected_revision: profile.revision,
        rules: Vec::new(),
        notifications: Some(true),
        idempotency_key: None,
    };
    let revision = client.update_thresholds(&update).await.unwrap()["result"]["revision"].clone();
    let eligible: serde_json::Value = client.notification_policy(&params).await.unwrap();
    assert_eq!(eligible["policy"], "eligible");
    for (process_kind, suppressed, expected) in [
        (ProcessKind::Worker, true, "suppressed"),
        (ProcessKind::Scheduler, false, "unsupported"),
    ] {
        let other = Event {
            id: Uuid::new_v4(),
            process_kind,
            actions_suppressed: suppressed,
            ..event.clone()
        };
        store.record_recovery_failure(&other).unwrap();
        params.id = other.id;
        let policy: serde_json::Value = client.notification_policy(&params).await.unwrap();
        assert_eq!(policy["policy"], expected);
    }
    update.expected_revision = serde_json::from_value(revision).unwrap();
    update.notifications = Some(false);
    client.update_thresholds(&update).await.unwrap();
    params.id = event.id;
    let revoked: serde_json::Value = client.notification_policy(&params).await.unwrap();
    assert_eq!(revoked["policy"], "opted_out");

    assert_eq!(
        client.notification_status().await.unwrap()["connection"],
        "unknown"
    );
    let status = h.root.join("notification-helper-status.json");
    let write = |at, delivery: Option<&str>| {
        let mut stream = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&status)
            .unwrap();
        let mut document = json!({"version":1,"pid":456,"updated_at":at,"connection":"connected",
            "permission":"authorized","last_received_event_id":event.id,
            "last_submission":{"event_id":event.id,"at":at,"state":"accepted"},"last_gap":null});
        if let Some(delivery) = delivery {
            document["delivery"] = json!(delivery);
        }
        write!(stream, "{document}").unwrap();
    };
    write(roost_core::unix_timestamp(), None);
    let fresh = client.notification_status().await.unwrap();
    assert_eq!(fresh["connection"], "connected");
    assert_eq!(fresh["last_submission"]["state"], "accepted");
    assert_eq!(fresh["presentation"], "unknown");
    assert_eq!(fresh["delivery"], "unknown");
    for state in [
        "operational",
        "waiting_for_authorization",
        "journal_uncertain",
    ] {
        write(roost_core::unix_timestamp(), Some(state));
        assert_eq!(
            client.notification_status().await.unwrap()["delivery"],
            state
        );
    }
    write(1, Some("waiting_for_authorization"));
    let stale = client.notification_status().await.unwrap();
    assert_eq!(stale["connection"], "stale");
    assert_eq!(stale["permission"], "unknown");
    assert_eq!(stale["delivery"], "unknown");
    fs::remove_file(&status).unwrap();
    symlink(&h.db, &status).unwrap();
    assert_eq!(
        client.notification_status().await.unwrap()["connection"],
        "unknown"
    );
}
