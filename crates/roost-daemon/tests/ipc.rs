use std::{
    fs,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixListener,
    },
    path::PathBuf,
};

use roost_daemon::Daemon;
use roost_ipc::{Client, VERSION, endpoint::SOCKET_NAME};
use uuid::Uuid;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        // Keep the socket pathname within macOS's sun_path limit.
        let root = PathBuf::from(format!("/tmp/roost-ipc-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        Self(root)
    }

    fn state(&self) -> PathBuf {
        self.0.join("state")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn ordinary_startup_accepts_pre_controller_state_and_cleanly_releases_owner_record() {
    let fixture = Fixture::new();
    let state = fixture.state();
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    // Simulate an existing user state directory from before the service
    // controller records existed. Daemon startup remains the ordinary Unknown
    // source and does not require a disposable install pin or registration row.

    let daemon = Daemon::bind(&state).await.unwrap();
    let owner = roost_service::MaintenanceLease::acquire(&state)
        .unwrap()
        .owner_record()
        .unwrap()
        .expect("ordinary daemon publishes current custody evidence");
    assert_eq!(owner.startup_source, roost_service::StartupSource::Unknown);
    assert_eq!(owner.startup_operation_id, None);
    assert!(daemon.shutdown(true).await);
    drop(daemon);
    assert!(
        roost_service::MaintenanceLease::acquire(&state)
            .unwrap()
            .owner_record()
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn protects_private_endpoint_and_recovers_a_stale_socket() {
    let fixture = Fixture::new();
    let state = fixture.state();
    let socket = state.join(SOCKET_NAME);
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Daemon::bind(&state).await.is_err());
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&socket, "unrelated file").unwrap();
    assert!(Daemon::bind(&state).await.is_err());
    assert_eq!(fs::read_to_string(&socket).unwrap(), "unrelated file");
    fs::remove_file(&socket).unwrap();

    let live = UnixListener::bind(&socket).unwrap();
    assert!(Daemon::bind(&state).await.is_err());
    drop(live);
    let daemon = Daemon::bind(&state).await.unwrap();
    let maintenance = roost_service::MaintenanceLease::acquire(&state).unwrap();
    let owner = maintenance
        .owner_record()
        .unwrap()
        .expect("daemon publishes an owner record");
    let lock_meta = fs::symlink_metadata(state.join("daemon.lock")).unwrap();
    assert_eq!(owner.process.pid, std::process::id());
    assert_eq!(owner.singleton_lock_device, lock_meta.dev());
    assert_eq!(owner.singleton_lock_inode, lock_meta.ino());
    assert!(matches!(
        maintenance.ensure_previous_owner_inactive(),
        Err(roost_service::ControllerError::ActiveOwner)
    ));
    drop(maintenance);
    let task = tokio::spawn(async move { daemon.run().await });
    let mut client = Client::connect(&state).await.unwrap();
    assert_eq!(client.status().await.unwrap().protocol_version, VERSION);
    assert!(Daemon::bind(&state).await.is_err());
    for path in [
        &socket,
        &state.join("roost.sqlite3"),
        &state.join("daemon.lock"),
        &state.join("daemon-owner.json"),
    ] {
        assert_eq!(fs::symlink_metadata(path).unwrap().mode() & 0o777, 0o600);
    }
    drop(client);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!socket.exists());
    assert!(state.join("daemon-owner.json").exists());
}

#[tokio::test]
async fn daemon_start_consumes_only_the_matching_session_operation() {
    let fixture = Fixture::new();
    let state = fixture.state();
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let lease = roost_service::MaintenanceLease::acquire(&state).unwrap();
    let operation = roost_service::OperationRecord::begin(
        roost_service::OperationAction::StartSession,
        false,
        None,
    );
    let id = operation.operation_id;
    lease.begin_operation(operation).unwrap();
    lease
        .advance_operation(id, roost_service::OperationPhase::SessionStartRequested)
        .unwrap();
    lease
        .advance_operation(id, roost_service::OperationPhase::SessionLaunchRequested)
        .unwrap();
    lease
        .advance_operation(id, roost_service::OperationPhase::SessionLaunchSubmitted)
        .unwrap();
    drop(lease);

    assert!(Daemon::bind(&state).await.is_err());
    let daemon = Daemon::bind_with_start_request(
        &state,
        roost_service::DaemonStartRequest {
            source: roost_service::StartupSource::SessionController,
            operation_id: Some(id),
        },
    )
    .await
    .unwrap();
    drop(daemon);
    assert!(state.join("daemon-owner.json").exists());
}

#[tokio::test]
async fn daemon_confirms_worker_cleanup_before_stop_operation_reconciliation() {
    let fixture = Fixture::new();
    let state = fixture.state();
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let start = roost_service::OperationRecord::begin(
        roost_service::OperationAction::StartSession,
        false,
        None,
    );
    let start_id = start.operation_id;
    {
        let lease = roost_service::MaintenanceLease::acquire(&state).unwrap();
        lease.begin_operation(start).unwrap();
        lease
            .advance_operation(
                start_id,
                roost_service::OperationPhase::SessionStartRequested,
            )
            .unwrap();
        lease
            .advance_operation(
                start_id,
                roost_service::OperationPhase::SessionLaunchRequested,
            )
            .unwrap();
        lease
            .advance_operation(
                start_id,
                roost_service::OperationPhase::SessionLaunchSubmitted,
            )
            .unwrap();
    }
    let daemon = Daemon::bind_with_start_request(
        &state,
        roost_service::DaemonStartRequest {
            source: roost_service::StartupSource::SessionController,
            operation_id: Some(start_id),
        },
    )
    .await
    .unwrap();
    {
        let lease = roost_service::MaintenanceLease::acquire(&state).unwrap();
        lease
            .advance_operation(start_id, roost_service::OperationPhase::SessionObserved)
            .unwrap();
        lease
            .advance_operation(start_id, roost_service::OperationPhase::Reconciled)
            .unwrap();
        let mut stop = roost_service::OperationRecord::begin(
            roost_service::OperationAction::StopNow,
            true,
            None,
        );
        stop.cleanup_required = true;
        let stop_id = stop.operation_id;
        lease.begin_operation(stop).unwrap();
        lease
            .advance_operation(stop_id, roost_service::OperationPhase::SessionStopRequested)
            .unwrap();
        // The controller may time out and mark the action uncertain while
        // daemon-owned guardian cleanup is still in progress. Later confirmed
        // cleanup must be allowed to close that same operation.
        lease
            .advance_operation(stop_id, roost_service::OperationPhase::OutcomeUncertain)
            .unwrap();
    }
    assert!(daemon.shutdown(false).await);
    let lease = roost_service::MaintenanceLease::acquire(&state).unwrap();
    assert_eq!(
        lease.read_operation().unwrap().unwrap().phase,
        roost_service::OperationPhase::CleanupConfirmed
    );
    drop(lease);
    drop(daemon);
    assert!(!state.join("daemon-owner.json").exists());
}
