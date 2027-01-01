mod alert_rpc;
mod alerts;
mod alerts_clock;
mod backoff;
mod crash_rpc;
mod discovery_rpc;
mod event_rpc;
mod group_rpc;
pub mod guardian;
mod logs;
mod metrics;
mod metrics_rpc;
mod mutation_rpc;
mod notification_rpc;
mod portable_rpc;
mod queue_metrics;
mod queue_metrics_rpc;
mod scheduler_rpc;
mod subscriptions;
mod supervised;
mod supervisor;
mod watch;
mod watch_rpc;
mod worker_rpc;

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixListener as StdListener,
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use discovery_rpc::{DiscoveryCall, Snapshots};
use roost_core::{DesiredState, Project, ProjectId, Revision, worker_runtime::DaemonStartup};
use roost_ipc::{
    self as rpc, AddParams, GetParams, Hello, HelloParams, Mutation, RemoveParams, Removed,
    RpcError, Status, endpoint, projects::UpdateProjectParams,
};
use roost_store::{Error as StoreError, Store};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use supervisor::Supervisor;
use tokio::{
    io::BufReader,
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    time::timeout,
};

static LAST_DB_BUSY_LOG_UNIX: AtomicU64 = AtomicU64::new(0);

fn should_log_db_busy() -> bool {
    let now = roost_core::unix_timestamp();
    let mut previous = LAST_DB_BUSY_LOG_UNIX.load(Ordering::Relaxed);
    loop {
        if now < previous || now.saturating_sub(previous) < 5 {
            return false;
        }
        match LAST_DB_BUSY_LOG_UNIX.compare_exchange_weak(
            previous,
            now,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(actual) => previous = actual,
        }
    }
}
use worker_rpc::{WorkerCall, worker_error};

const MAX_CLIENTS: usize = 32;

pub struct Daemon {
    listener: UnixListener,
    _socket: SocketGuard,
    _lock: File,
    state_dir: PathBuf,
    owner_record: roost_service::DaemonOwnerRecord,
    shutdown_cleanup_confirmed: AtomicBool,
    service: Arc<DaemonService>,
}

impl Daemon {
    pub async fn bind(state_dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        Self::bind_with_start_request(
            state_dir,
            roost_service::DaemonStartRequest {
                source: roost_service::StartupSource::Unknown,
                operation_id: None,
            },
        )
        .await
    }

    pub async fn bind_with_start_request(
        state_dir: &Path,
        start_request: roost_service::DaemonStartRequest,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        if endpoint::effective_uid() == 0 {
            return Err(io::Error::other("run Roost as a regular user").into());
        }
        let dir = endpoint::private_directory(state_dir, true)?;
        let managed_install =
            roost_service::MaintenanceLease::read_disposable_install_record_at(&dir)?.is_some();
        roost_service::MaintenanceLease::verify_managed_start_executable_at(
            &dir,
            &std::env::current_exe()?,
        )
        .map_err(io::Error::other)?;
        if managed_install && std::os::unix::process::parent_id() != 1 {
            return Err(
                io::Error::other("managed service startup did not originate from launchd").into(),
            );
        }
        // Service mutations and every daemon startup share this cross-process
        // fence. A service controller may release it only after writing an
        // operation phase that makes the next daemon transition explicit.
        let maintenance =
            roost_service::MaintenanceLease::acquire(&dir).map_err(io::Error::other)?;
        let startup_operation_id = maintenance
            .authorize_daemon_start(start_request)
            .map_err(io::Error::other)?;
        let lock = lock_instance(&dir.join("daemon.lock"))?;
        maintenance
            .ensure_previous_owner_inactive()
            .map_err(io::Error::other)?;
        let path = dir.join(endpoint::SOCKET_NAME);
        match endpoint::owned_socket(&path) {
            Ok(_) => match timeout(rpc::IO_TIMEOUT, UnixStream::connect(&path)).await? {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "IPC socket is already in use",
                    )
                    .into());
                }
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(&path)?
                }
                Err(error) => return Err(error.into()),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let db = dir.join("roost.sqlite3");
        drop(private_file(&db)?);
        Store::initialize(&db)?;
        let listener = StdListener::bind(&path)?;
        let metadata = endpoint::owned_socket(&path)?;
        let socket = SocketGuard {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        fs::set_permissions(&socket.path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let listener = UnixListener::from_std(listener)?;
        let daemon_id = uuid::Uuid::new_v4();
        let service = Arc::new(DaemonService::new_with_id(
            db,
            std::env::current_exe()?,
            daemon_id,
        )?);
        // Ordinary CLI and development starts still publish the owner record
        // consumed by existing status and custody inspection. The optional
        // operation UUID records whether a service controller authorized this
        // exact launch; it does not control whether daemon identity is exposed.
        let owner = roost_service::DaemonOwnerRecord::current(
            daemon_id,
            &lock,
            startup_operation_id,
            start_request.source,
        )
        .map_err(io::Error::other)?;
        maintenance
            .write_owner_record(&owner)
            .map_err(io::Error::other)?;
        Ok(Self {
            listener,
            _socket: socket,
            _lock: lock,
            state_dir: dir,
            owner_record: owner,
            shutdown_cleanup_confirmed: AtomicBool::new(false),
            service,
        })
    }

    pub async fn run(&self) -> io::Result<()> {
        tokio::select! {
            result = self.accept() => result,
            () = self.service.poll_workers() => unreachable!("worker polling does not terminate"),
            () = self.service.poll_watches() => unreachable!("watch polling does not terminate"),
            () = self.service.poll_queue_metrics() => unreachable!("queue polling does not terminate"),
            () = self.service.poll_metrics() => unreachable!("metric polling does not terminate"),
        }
    }

    pub async fn shutdown(&self, mark_clean: bool) -> bool {
        let service = self.service.clone();
        service.feeds.stop();
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(mut supervisor) = service.workers.lock() else {
                return;
            };
            supervisor.shutdown();
        })
        .await;
        let deadline = Instant::now() + Duration::from_secs(65);
        let mut cleanup_confirmed = false;
        while Instant::now() < deadline {
            let service = self.service.clone();
            let children = tokio::task::spawn_blocking(move || {
                let _ = service.tick_workers();
                let Ok(supervisor) = service.workers.lock() else {
                    return None;
                };
                Some(supervisor.has_children())
            })
            .await
            .unwrap_or(None);
            match children {
                Some(false) => {
                    cleanup_confirmed = true;
                    if mark_clean
                        && !Store::open(&self.service.db)
                            .and_then(|store| store.finish_daemon_run())
                            .unwrap_or(false)
                    {
                        tracing::warn!("daemon shutdown could not record clean run completion");
                    }
                    break;
                }
                None => break,
                Some(true) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        if let Ok(journal) = self.service.logs.lock() {
            journal.trace();
        }
        self.record_controller_cleanup(cleanup_confirmed);
        self.shutdown_cleanup_confirmed
            .store(cleanup_confirmed, Ordering::Release);
        cleanup_confirmed
    }

    fn record_controller_cleanup(&self, cleanup_confirmed: bool) {
        let Ok(maintenance) = roost_service::MaintenanceLease::acquire(&self.state_dir) else {
            return;
        };
        if maintenance.owner_record().ok().flatten().as_ref() != Some(&self.owner_record) {
            return;
        }
        let Ok(Some(operation)) = maintenance.read_operation() else {
            return;
        };
        let next = match (operation.action, operation.phase, cleanup_confirmed) {
            (
                roost_service::OperationAction::StopNow,
                roost_service::OperationPhase::SessionStopRequested,
                true,
            )
            | (
                roost_service::OperationAction::StopNow,
                roost_service::OperationPhase::OutcomeUncertain,
                true,
            )
            | (
                roost_service::OperationAction::DisableLogin,
                roost_service::OperationPhase::UnregistrationRequested,
                true,
            )
            | (
                roost_service::OperationAction::DisableLogin,
                roost_service::OperationPhase::OutcomeUncertain,
                true,
            ) => roost_service::OperationPhase::CleanupConfirmed,
            (
                roost_service::OperationAction::StopNow,
                roost_service::OperationPhase::SessionStopRequested
                | roost_service::OperationPhase::OutcomeUncertain,
                false,
            )
            | (
                roost_service::OperationAction::DisableLogin,
                roost_service::OperationPhase::UnregistrationRequested
                | roost_service::OperationPhase::OutcomeUncertain,
                false,
            ) => roost_service::OperationPhase::OutcomeUncertain,
            _ => return,
        };
        let _ = maintenance.advance_operation(operation.operation_id, next);
    }

    async fn accept(&self) -> io::Result<()> {
        let capacity = Arc::new(Semaphore::new(MAX_CLIENTS));
        loop {
            let permit = capacity
                .clone()
                .acquire_owned()
                .await
                .expect("semaphore remains open");
            let (stream, _) = match self.listener.accept().await {
                Ok(connection) => connection,
                Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => continue,
                Err(error) => return Err(error),
            };
            let service = self.service.clone();
            tokio::spawn(async move {
                let _permit = permit;
                service.serve_client(stream).await;
            });
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Keep owner evidence after an unconfirmed shutdown so a later service
        // operation cannot mistake disappeared PID/socket state for proven
        // child/guardian cleanup. Ordinary clean shutdown still removes the
        // exact owner record, preserving existing status behavior.
        if !self.shutdown_cleanup_confirmed.load(Ordering::Acquire) {
            return;
        }
        if let Ok(maintenance) = roost_service::MaintenanceLease::acquire(&self.state_dir) {
            let _ = maintenance.remove_owner_record_if_matches(&self.owner_record);
        }
    }
}

fn private_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != endpoint::effective_uid() || meta.mode() & 0o777 != 0o600 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "daemon state files must be private regular files",
        ));
    }
    Ok(file)
}

fn lock_instance(path: &Path) -> io::Result<File> {
    let file = private_file(path)?;
    // SAFETY: the descriptor stays open via File for the lifetime of the daemon.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::WouldBlock {
            Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "Roost daemon already owns this state directory",
            ))
        } else {
            Err(error)
        };
    }
    Ok(file)
}

struct SocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if let Ok(meta) = endpoint::owned_socket(&self.path)
            && (meta.dev(), meta.ino()) == (self.device, self.inode)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Daemon application service shared by the listener and connected transports.
pub struct DaemonService {
    db: PathBuf,
    started: Instant,
    startup: DaemonStartup,
    daemon_id: uuid::Uuid,
    workers: Mutex<Supervisor>,
    process_metrics: Mutex<metrics::Current>,
    queue_metrics: Mutex<queue_metrics::Current>,
    watch_status: Mutex<HashMap<ProjectId, watch::RuntimeStatus>>,
    // Distinguishes a watch configuration change from unrelated project edits.
    watch_config_revisions: Mutex<HashMap<ProjectId, Revision>>,
    snapshots: Mutex<Snapshots>,
    discovery_capacity: Arc<Semaphore>,
    feeds: subscriptions::Feeds,
    log_stage: Mutex<logs::Stage>,
    logs: Arc<Mutex<logs::Journal>>,
}

impl DaemonService {
    /// Open the service after taking an exclusive state-directory lock and migrating SQLite.
    pub fn new(db: PathBuf, binary: PathBuf) -> Result<Self, StoreError> {
        Self::new_with_id(db, binary, uuid::Uuid::new_v4())
    }

    fn new_with_id(
        db: PathBuf,
        binary: PathBuf,
        daemon_id: uuid::Uuid,
    ) -> Result<Self, StoreError> {
        let store = Store::open(&db)?;
        store.cancel_unclaimed_processes::<roost_core::WorkerProfileId>()?;
        store.cancel_unclaimed_processes::<roost_core::scheduler::SchedulerProfileId>()?;
        store.recover_completed_processes::<roost_core::WorkerProfileId>()?;
        store.recover_completed_processes::<roost_core::scheduler::SchedulerProfileId>()?;
        let intents = store.autostart_intents()?;
        let schedulers = store.autostart_schedulers()?;
        let startup = store.begin_daemon_run()?;
        store.close_previous_alerts(roost_core::unix_timestamp())?;
        let feeds = subscriptions::Feeds::default();
        Ok(Self {
            workers: Mutex::new(
                Supervisor::new(binary, db.clone(), intents, schedulers)
                    .with_event_wake(feeds.event_wake.clone()),
            ),
            process_metrics: Mutex::default(),
            queue_metrics: Mutex::default(),
            watch_status: Mutex::default(),
            watch_config_revisions: Mutex::default(),
            snapshots: Mutex::default(),
            discovery_capacity: Arc::new(Semaphore::new(2)),
            feeds,
            log_stage: Mutex::default(),
            logs: Arc::new(Mutex::new(logs::Journal::new())),
            db,
            started: Instant::now(),
            daemon_id,
            startup,
        })
    }

    pub async fn serve_client(self: &Arc<Self>, stream: UnixStream) {
        if let Err(error) = endpoint::verify_peer(&stream) {
            tracing::warn!(kind = ?error.kind(), "IPC peer rejected");
            return;
        }
        serve(stream, self.clone()).await;
    }

    fn tick_workers(&self) -> bool {
        self.capture_and_publish(|stage| {
            self.workers
                .lock()
                .is_ok_and(|mut workers| workers.tick(stage).is_ok())
        })
    }

    fn capture_and_publish(&self, capture: impl FnOnce(&mut logs::Stage) -> bool) -> bool {
        // Both the periodic worker and shutdown ticks enter here. Retain
        // the publication gate across supervisor unlock and journal commit.
        let Ok(mut stage) = self.log_stage.lock() else {
            return false;
        };
        let result = capture(&mut stage);
        if !stage.is_empty() {
            let Ok(mut journal) = self.logs.lock() else {
                return false;
            };
            journal.publish(&mut stage);
            drop(journal);
            subscriptions::wake(&self.feeds.logs);
        }
        result
    }

    pub async fn poll_workers(self: &Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut failed = false;
        loop {
            interval.tick().await;
            let service = self.clone();
            let result = tokio::task::spawn_blocking(move || service.tick_workers())
                .await
                .unwrap_or(false);
            if failed == result {
                if result {
                    tracing::info!("worker polling recovered");
                } else {
                    tracing::error!("worker polling could not complete");
                }
                failed = !result;
            }
        }
    }
}

async fn serve(stream: UnixStream, service: Arc<DaemonService>) {
    let mut reader = BufReader::new(stream);
    let mut negotiated = false;
    loop {
        let frame = timeout(
            rpc::IO_TIMEOUT,
            rpc::read_frame(&mut reader, rpc::MAX_REQUEST),
        )
        .await;
        let response = match frame {
            Ok(Ok(Some(frame))) => {
                let parsed = parse_request(&frame);
                if let Ok(request) = &parsed
                    && negotiated
                    && request["jsonrpc"] == "2.0"
                    && let Some(family) = request["method"]
                        .as_str()
                        .and_then(subscriptions::Family::for_subscribe)
                    && subscriptions::valid_id(&request["id"])
                {
                    subscriptions::serve(
                        reader,
                        &service,
                        request["id"].clone(),
                        family,
                        request.get("params").cloned().unwrap_or_else(|| json!({})),
                    )
                    .await;
                    return;
                }
                handle(parsed, &service, &mut negotiated).await
            }
            Ok(Err(rpc::FrameError::TooLarge)) => {
                let error = RpcError::new(rpc::FRAME_TOO_LARGE, "request exceeds 65536 bytes");
                let _ = send(&mut reader, error_response(Value::Null, error)).await;
                return;
            }
            Ok(Err(rpc::FrameError::Truncated)) => {
                let error = RpcError::new(rpc::PARSE_ERROR, "request is missing a newline");
                let _ = send(&mut reader, error_response(Value::Null, error)).await;
                return;
            }
            _ => return,
        };
        if let Some(response) = response
            && send(&mut reader, response).await.is_err()
        {
            return;
        }
    }
}

async fn send(reader: &mut BufReader<UnixStream>, response: Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(&response)?;
    let bytes = if bytes.len() > rpc::MAX_RESPONSE {
        serde_json::to_vec(&error_response(
            response["id"].clone(),
            RpcError::new(rpc::FRAME_TOO_LARGE, "response exceeds 4194304 bytes"),
        ))?
    } else {
        bytes
    };
    timeout(rpc::IO_TIMEOUT, rpc::write_frame(reader.get_mut(), &bytes)).await?
}

fn parse_request(frame: &[u8]) -> Result<Value, RpcError> {
    serde_json::from_slice(frame).map_err(|_| RpcError::new(rpc::PARSE_ERROR, "invalid JSON"))
}

async fn handle(
    request: Result<Value, RpcError>,
    service: &Arc<DaemonService>,
    negotiated: &mut bool,
) -> Option<Value> {
    let request = match request {
        Ok(request) => request,
        Err(error) => return Some(error_response(Value::Null, error)),
    };
    let id = request.get("id");
    let method = request.get("method").and_then(Value::as_str);
    let valid_id = id.is_none_or(|id| id.is_null() || id.is_string() || id.is_number());
    let Some(method) = method.filter(|_| request["jsonrpc"] == "2.0" && valid_id) else {
        return Some(error_response(
            Value::Null,
            RpcError::new(rpc::INVALID_REQUEST, "expected one JSON-RPC 2.0 request"),
        ));
    };
    if (matches!(method, "metrics.feed.history" | "log.read")
        || subscriptions::Family::for_subscribe(method).is_some())
        && !id.is_some_and(subscriptions::valid_id)
    {
        return id.map(|_| {
            error_response(
                Value::Null,
                RpcError::new(rpc::INVALID_REQUEST, "invalid feed request ID"),
            )
        });
    }
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = dispatch(service, negotiated, method, params).await;
    id.map(|id| match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => error_response(id.clone(), error),
    })
}

async fn dispatch(
    service: &Arc<DaemonService>,
    negotiated: &mut bool,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    if method == "daemon.hello" {
        *negotiated = false;
        let params: HelloParams = decode(params)?;
        if params.protocol_version != rpc::VERSION {
            let mut error = RpcError::new(rpc::VERSION_MISMATCH, "unsupported protocol version");
            error.data = Some(json!({"supported": [rpc::VERSION]}));
            return Err(error);
        }
        *negotiated = true;
        return encode(Hello {
            protocol_version: rpc::VERSION,
            capabilities: rpc::METHODS
                .iter()
                .map(|method| (*method).to_owned())
                .collect(),
        });
    }
    if !*negotiated {
        return Err(RpcError::new(
            rpc::HANDSHAKE_REQUIRED,
            "call daemon.hello first",
        ));
    }
    if method == "daemon.status" {
        decode::<Empty>(params)?;
        return encode(Status {
            startup: Some(service.startup),
            pid: std::process::id(),
            uptime_seconds: service.started.elapsed().as_secs(),
            protocol_version: rpc::VERSION,
            daemon_instance_id: Some(service.daemon_id),
        });
    }
    if method == "log.read" {
        return subscriptions::poll_logs(service, params).await;
    }
    if method == "metrics.feed.history" {
        return subscriptions::poll(service, params).await;
    }
    let service = service.clone();
    let methods = [
        "project.list",
        "project.get",
        "project.update",
        "project.add",
        "project.remove",
    ];
    let job = if methods.contains(&method) {
        let call = ProjectCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else if method.starts_with("project.setup.") {
        let started = Instant::now();
        let call = portable_rpc::setup::Call::decode(method, params)?;
        let probe = call.needs_probe();
        let permit = probe
            .then(|| service.discovery_capacity.clone().try_acquire_owned())
            .transpose()
            .map_err(|_| {
                RpcError::new(
                    rpc::DISCOVERY_BUSY,
                    "project discovery is busy; retry shortly",
                )
            })?;
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            call.execute(&service, started)
        });
        if probe {
            let deadline = tokio::time::Instant::from_std(started + Duration::from_millis(4750));
            return tokio::time::timeout_at(deadline, job)
                .await
                .map_err(|_| RpcError::new(rpc::DISCOVERY_TIMEOUT, "project discovery timed out"))?
                .map_err(|_| internal_error())?;
        }
        job
    } else if method.starts_with("config.") {
        let call = portable_rpc::Call::decode(method, params)?;
        let permit = service
            .discovery_capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                RpcError::new(
                    rpc::DISCOVERY_BUSY,
                    "configuration inspection is busy; retry shortly",
                )
            })?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            call.execute(&service)
        })
    } else if method == "mutation.receipt" {
        let params = decode(params)?;
        tokio::task::spawn_blocking(move || mutation_rpc::receipt(&service, params))
    } else if method == "project.launchFence" {
        let params: rpc::workers::ProjectParams = decode(params)?;
        tokio::task::spawn_blocking(move || mutation_rpc::fence(&service, params.id))
    } else if method.starts_with("provider.") || method.starts_with("queue.") {
        let call = DiscoveryCall::decode(method, params)?;
        let permit = call
            .needs_permit()
            .then(|| service.discovery_capacity.clone().try_acquire_owned())
            .transpose()
            .map_err(|_| RpcError::new(rpc::DISCOVERY_BUSY, "discovery is busy; retry shortly"))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            call.execute(&service)
        })
    } else if method == "notifications.event.policy" {
        let params = decode(params)?;
        tokio::task::spawn_blocking(move || notification_rpc::policy(&service, params))
    } else if method == "notifications.helper.status" {
        let _: Empty = decode(params)?;
        tokio::task::spawn_blocking(move || notification_rpc::status(&service))
    } else if method == "event.get" {
        let params = decode(params)?;
        tokio::task::spawn_blocking(move || event_rpc::get(&service, params))
    } else if method == "event.history" {
        let params = decode(params)?;
        tokio::task::spawn_blocking(move || event_rpc::history(&service, params))
    } else if method.starts_with("metrics.queue.") {
        let call = queue_metrics_rpc::QueueCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else if method.starts_with("metrics.alerts.") || method.starts_with("metrics.thresholds.") {
        let call = alert_rpc::Call::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else if method.starts_with("metrics.") {
        let call = metrics_rpc::MetricsCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else if matches!(method, "worker.crash.get" | "scheduler.crash.get") {
        let scheduler = method == "scheduler.crash.get";
        let params = decode(params)?;
        tokio::task::spawn_blocking(move || crash_rpc::get(&service, scheduler, params))
    } else if method.starts_with("scheduler.") {
        let call = scheduler_rpc::SchedulerCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else if method.starts_with("group.") {
        let call = group_rpc::GroupCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else if method.starts_with("watch.") || method == "worker.profile.setCodeRestart" {
        let call = watch_rpc::WatchCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    } else {
        let call = WorkerCall::decode(method, params)?;
        tokio::task::spawn_blocking(move || call.execute(&service))
    };
    let result = job.await.map_err(|_| {
        tracing::error!("IPC task did not complete");
        internal_error()
    })?;
    if let Err(error) = &result
        && error.message == "database is busy; retry the request"
        && should_log_db_busy()
    {
        tracing::warn!(
            method,
            rpc_code = error.code,
            "IPC operation was rejected because SQLite was busy"
        );
    }
    result
}

fn shared_watch_root(store: &Store, path: &std::path::Path) -> Result<bool, StoreError> {
    Ok(store.list_groups()?.iter().any(|group| {
        group.root_path.as_ref().is_some_and(|root| {
            group
                .shared_paths
                .iter()
                .any(|mapping| root.join(&mapping.path) == path)
        })
    }))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

enum ProjectCall {
    List,
    Get(GetParams),
    Add(AddParams),
    Update(UpdateProjectParams),
    Remove(RemoveParams),
}

impl ProjectCall {
    fn decode(method: &str, params: Value) -> Result<Self, RpcError> {
        match method {
            "project.list" => {
                decode::<Empty>(params)?;
                Ok(Self::List)
            }
            "project.get" => Ok(Self::Get(decode(params)?)),
            "project.add" => Ok(Self::Add(decode(params)?)),
            "project.update" => Ok(Self::Update(decode(params)?)),
            "project.remove" => Ok(Self::Remove(decode(params)?)),
            _ => Err(RpcError::new(rpc::METHOD_NOT_FOUND, "method not available")),
        }
    }

    fn execute(self, service: &DaemonService) -> Result<Value, RpcError> {
        let store = if matches!(self, Self::Update(_)) {
            Store::open_for_metric_writes(&service.db)
        } else {
            Store::open(&service.db)
        }
        .map_err(store_error)?
        .with_event_wake(service.feeds.event_wake.clone());
        match self {
            Self::List => {
                let _workers = service.workers.lock().map_err(|_| internal_error())?;
                let mut projects = store.list_projects().map_err(store_error)?;
                for project in &mut projects {
                    project.desired_state = store
                        .project_intent(project.id)
                        .map_err(store_error)?
                        .desired();
                }
                encode(projects)
            }
            Self::Get(params) => {
                let _workers = service.workers.lock().map_err(|_| internal_error())?;
                let mut project = store
                    .get_project(params.id)
                    .map_err(store_error)?
                    .ok_or_else(|| store_error(StoreError::NotFound))?;
                project.desired_state = store
                    .project_intent(project.id)
                    .map_err(store_error)?
                    .desired();
                encode(project)
            }
            Self::Add(params) => {
                if !params.path.is_absolute() {
                    return Err(RpcError::new(
                        rpc::INVALID_PARAMS,
                        "project path must be absolute",
                    ));
                }
                let request = request_key("project.add", &params)?;
                let _workers = service.workers.lock().map_err(|_| internal_error())?;
                let (operation_id, result) = store
                    .try_mutate::<_, supervisor::Error>(params.idempotency_key, &request, |store| {
                        let project = Project::register(&params.path).map_err(StoreError::from)?;
                        if shared_watch_root(store, &project.path)? {
                            return Err(supervisor::Error::Conflict(
                                "the directory is already a shared watch root",
                            ));
                        }
                        store.create_project(&project)?;
                        Ok(project)
                    })
                    .map_err(worker_error)?;
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Update(params) => {
                let request = request_key("project.update", &params)?;
                let workers = service.workers.lock().map_err(|_| internal_error())?;
                if let Some(php) = &params.php
                    && let Some(project) = store.get_project(params.id).map_err(store_error)?
                    && project.revision == params.expected_revision
                    && editable_project_settings(&store, &project, &params).map_err(store_error)?
                    && (project.provider != php.provider
                        || project.php_override != php.php_override)
                {
                    php.validate().map_err(|error| store_error(error.into()))?;
                    // Previous guardians can confirm cleanup after the startup scan.
                    // Each completed-lease cleanup opens its own transaction.
                    workers
                        .clean_previous(&store, params.id)
                        .map_err(worker_error)?;
                    workers
                        .clean_previous_scheduler(&store, params.id)
                        .map_err(worker_error)?;
                }
                let mut php_changed = false;
                let (operation_id, result) = store
                    .try_mutate::<_, supervisor::Error>(params.idempotency_key, &request, |store| {
                        workers.validate_mutation()?;
                        let mut project =
                            store.get_project(params.id)?.ok_or(StoreError::NotFound)?;
                        if project.revision != params.expected_revision {
                            return Err(StoreError::RevisionConflict.into());
                        }
                        if !editable_project_settings(store, &project, &params)? {
                            return Err(supervisor::Error::Conflict(
                                "project settings are owned by the portable project configuration",
                            ));
                        }
                        project.desired_state = store.project_intent(project.id)?.desired();
                        let mut changed = false;
                        if let Some(name) = params.name {
                            changed = project.name != name;
                            project.name = name;
                        }
                        if let Some(php) = params.php {
                            php.validate().map_err(StoreError::from)?;
                            php_changed = project.provider != php.provider
                                || project.php_override != php.php_override;
                            if php_changed {
                                if project.desired_state == DesiredState::Running {
                                    return Err(supervisor::Error::Conflict(
                                        "stop workers before changing saved PHP",
                                    ));
                                }
                                workers.validate_config_change(store, project.id)?;
                                if store.scheduler_intent(project.id)?.desired()
                                    == DesiredState::Running
                                {
                                    return Err(supervisor::Error::Conflict(
                                        "stop the scheduler before changing saved PHP",
                                    ));
                                }
                                workers.scheduler_clear_for_change(store, project.id)?;
                                project.provider = php.provider;
                                project.php_override = php.php_override;
                            }
                        }
                        if changed || php_changed {
                            Ok(store.update_project(project)?)
                        } else {
                            Ok(project)
                        }
                    })
                    .map_err(worker_error)?;
                if php_changed {
                    service
                        .snapshots
                        .lock()
                        .map_err(|_| internal_error())?
                        .invalidate(result.id);
                    service
                        .queue_metrics
                        .lock()
                        .map_err(|_| internal_error())?
                        .invalidate(result.id);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
            Self::Remove(params) => {
                let request = request_key("project.remove", &params)?;
                let mut workers = service.workers.lock().map_err(|_| internal_error())?;
                workers
                    .clean_previous(&store, params.id)
                    .map_err(worker_error)?;
                workers
                    .clean_previous_scheduler(&store, params.id)
                    .map_err(worker_error)?;
                let mut apply = false;
                let (operation_id, result) = store
                    .try_mutate::<_, supervisor::Error>(params.idempotency_key, &request, |store| {
                        mutation_rpc::validate_revision(
                            store,
                            params.id,
                            params.expected_revision,
                        )?;
                        workers.validate_config_change(store, params.id)?;
                        workers.scheduler_clear_for_change(store, params.id)?;
                        if store
                            .get_project(params.id)?
                            .is_some_and(|project| project.group_id.is_some())
                        {
                            return Err(supervisor::Error::Conflict(
                                "remove the project from its group first",
                            ));
                        }
                        store.delete_project(params.id)?;
                        apply = true;
                        Ok(Removed { id: params.id })
                    })
                    .map_err(worker_error)?;
                if apply {
                    workers.remove(params.id);
                    workers.remove_scheduler_runtime(params.id);
                    service.feeds.log_project_removed();
                    service
                        .watch_config_revisions
                        .lock()
                        .map_err(|_| internal_error())?
                        .remove(&params.id);
                }
                encode(Mutation {
                    operation_id,
                    result,
                })
            }
        }
    }
}

fn editable_project_settings(
    store: &Store,
    project: &Project,
    params: &UpdateProjectParams,
) -> Result<bool, StoreError> {
    Ok(project.config_owner == roost_core::ConfigOwner::Local
        || params
            .name
            .as_ref()
            .is_none_or(|name| *name == project.name)
            && params
                .php
                .as_ref()
                .is_some_and(|php| php.provider == project.provider)
            && store.portable_attachment(project.id)?.source_hash.is_some())
}

fn request_key(method: &str, params: &impl Serialize) -> Result<String, RpcError> {
    serde_json::to_string(&(method, params)).map_err(|_| internal_error())
}

fn decode<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    if !params.is_object() {
        return Err(RpcError::new(
            rpc::INVALID_PARAMS,
            "params must be an object",
        ));
    }
    serde_json::from_value(params)
        .map_err(|_| RpcError::new(rpc::INVALID_PARAMS, "invalid fields for this method"))
}

fn encode(result: impl Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(result).map_err(|_| internal_error())
}

fn error_response(id: Value, error: RpcError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn internal_error() -> RpcError {
    RpcError::new(rpc::INTERNAL_ERROR, "daemon could not complete the request")
}

fn store_error(error: StoreError) -> RpcError {
    match error {
        StoreError::Validation(error) => RpcError::new(rpc::INVALID_PARAMS, error.to_string()),
        StoreError::NotFound => RpcError::new(rpc::NOT_FOUND, "record not found"),
        StoreError::ConfigurationSnapshotLimit => {
            portable_rpc::conflict("configuration_snapshot_limit")
        }
        StoreError::Duplicate => {
            RpcError::new(rpc::CONFLICT, "project directory is already registered")
        }
        StoreError::IdempotencyConflict | StoreError::RevisionConflict | StoreError::Reference => {
            RpcError::new(rpc::CONFLICT, error.to_string())
        }
        StoreError::Sql(ref error) if error.code & 0xff == 5 || error.code & 0xff == 6 => {
            tracing::debug!(
                sqlite_extended_code = error.code,
                "database operation encountered SQLite lock contention"
            );
            RpcError::new(rpc::INTERNAL_ERROR, "database is busy; retry the request")
        }
        _ => {
            tracing::error!("database operation failed");
            internal_error()
        }
    }
}

#[cfg(test)]
mod tests;
