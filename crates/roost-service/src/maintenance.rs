//! Shared service-operation lock and crash-recoverable operation metadata.
//!
//! These primitives do not perform a service operation. Callers must hold a
//! `MaintenanceLease` while observing, changing, and recording service state.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::LoginStateRecord;

const LOCK_FILE: &str = "service-maintenance.lock";
const OPERATION_FILE: &str = "service-operation.json";
const OWNER_FILE: &str = "daemon-owner.json";
const REGISTRATION_FILE: &str = "daemon-registration.json";
const LOGIN_STATE_FILE: &str = "login_state.json";
const INSTALL_FILE: &str = "disposable-install.json";
const EXECUTOR_FILE: &str = "service-operation-executor.lock";
const MAX_RECORD_BYTES: u64 = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ControllerError {
    #[error("another service operation or daemon startup is in progress")]
    Busy,
    #[error("another disposable service operation or reconciliation is in progress")]
    OperationInFlight,
    #[error("service state path is not a private directory owned by this user")]
    UntrustedDirectory,
    #[error("service state file is not a private regular file owned by this user")]
    UntrustedFile,
    #[error("service operation metadata is malformed or too large")]
    InvalidRecord,
    #[error("an earlier service operation still needs reconciliation")]
    ReconciliationRequired,
    #[error("the previous daemon owner record still matches a live process")]
    ActiveOwner,
    #[error("native daemon identity could not be confirmed")]
    IdentityUnavailable,
    #[error("login preflight could not complete {stage}")]
    PreflightStage { stage: &'static str },
    #[error("this disposable service operation is supported only on macOS")]
    UnsupportedPlatform,
    #[error("explicit consent is required for this service operation")]
    ConsentRequired,
    #[error("macOS requires approval for this login item; approve it in System Settings")]
    ApprovalRequired,
    #[error(
        "login registration mutations are deferred to a separately reviewed isolated native slice"
    )]
    LoginMutationsDeferred,
    #[error("a prior Service Management call is still running")]
    NativeCallBusy,
    #[error(
        "Service Management did not return before its bounded deadline; reconcile the operation"
    )]
    NativeCallTimedOut,
    #[error("disposable daemon exited before publishing its owner record (status {0:?})")]
    DaemonExited(Option<i32>),
    #[error("service operation phase transition is not valid")]
    InvalidTransition,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationAction {
    Install,
    StartSession,
    StopNow,
    EnableLogin,
    DisableLogin,
    Uninstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationPhase {
    Prepared,
    Staging,
    Staged,
    PlacementRequested,
    Placed,
    SessionStartRequested,
    SessionLaunchRequested,
    SessionLaunchSubmitted,
    SessionObserved,
    SessionStopRequested,
    SessionStopped,
    CleanupConfirmed,
    RegistrationRequested,
    RegistrationObserved,
    UnregistrationRequested,
    UnregistrationObserved,
    RemovalRequested,
    Reconciled,
    OutcomeUncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    pub schema_version: u32,
    pub operation_id: Uuid,
    pub action: OperationAction,
    pub phase: OperationPhase,
    pub created_at_unix_ms: u64,
    pub updated_at_unix_ms: u64,
    /// Consent is recorded before invoking Service Management. It is never
    /// inferred from an enabled registration or a launchd observation.
    pub explicit_consent: bool,
    pub source_build_sha256: Option<String>,
    /// Disposable operation target for crash reconciliation. It is present
    /// only for install/uninstall operations and is not an authority token.
    #[serde(default)]
    pub target_path: Option<PathBuf>,
    /// Device/inode of the private parent directory observed before an
    /// install/removal operation. Recovery refuses a replacement directory.
    #[serde(default)]
    pub target_parent_device: Option<u64>,
    #[serde(default)]
    pub target_parent_inode: Option<u64>,
    /// True when teardown must be confirmed by the daemon after guardian and
    /// child cleanup, rather than inferred from PID/socket disappearance.
    #[serde(default)]
    pub cleanup_required: bool,
}

/// Validate the authoritative login snapshot against the legacy operation and
/// registration files. Non-login operation records may follow a completed
/// login operation, but an active login transition always requires its exact
/// consent, UUID, phase, build pin, and registration mirror.
pub(crate) fn validate_login_records(
    login: Option<&LoginStateRecord>,
    registration: Option<&RegistrationRecord>,
    operation: Option<&OperationRecord>,
) -> Result<(), ControllerError> {
    let is_login_action = |record: &OperationRecord| {
        matches!(
            record.action,
            OperationAction::EnableLogin | OperationAction::DisableLogin
        )
    };
    let Some(login) = login else {
        if operation.is_some_and(is_login_action)
            || registration.is_some_and(|record| {
                matches!(
                    record.provenance,
                    RegistrationProvenance::RegistrationPending
                        | RegistrationProvenance::UnregistrationPending
                )
            })
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        return Ok(());
    };
    login
        .validate()
        .map_err(|_| ControllerError::InvalidRecord)?;
    let registration = registration.ok_or(ControllerError::ReconciliationRequired)?;
    if registration.schema_version != 1 {
        return Err(ControllerError::ReconciliationRequired);
    }

    if let Some(active) = &login.active_operation {
        let expected_action = match active.action {
            crate::LoginOperationAction::Enable => OperationAction::EnableLogin,
            crate::LoginOperationAction::Disable => OperationAction::DisableLogin,
        };
        let expected_phase = match (active.action, active.phase) {
            (_, crate::LoginOperationPhase::Prepared) => OperationPhase::Prepared,
            (crate::LoginOperationAction::Enable, crate::LoginOperationPhase::EffectRequested) => {
                OperationPhase::RegistrationRequested
            }
            (crate::LoginOperationAction::Disable, crate::LoginOperationPhase::EffectRequested) => {
                OperationPhase::UnregistrationRequested
            }
            (_, crate::LoginOperationPhase::OutcomeUncertain) => OperationPhase::OutcomeUncertain,
        };
        let expected_registration = match active.action {
            crate::LoginOperationAction::Enable => RegistrationProvenance::RegistrationPending,
            crate::LoginOperationAction::Disable => RegistrationProvenance::UnregistrationPending,
        };
        let Some(operation) = operation else {
            return Err(ControllerError::ReconciliationRequired);
        };
        if !matches!(
            (active.action, login.intent),
            (
                crate::LoginOperationAction::Enable,
                crate::DaemonLoginIntent::Enabled
            ) | (
                crate::LoginOperationAction::Disable,
                crate::DaemonLoginIntent::Disabled
            )
        ) || registration.provenance != expected_registration
            || registration.operation_id != Some(active.operation_id)
            || operation.operation_id != active.operation_id
            || operation.schema_version != 1
            || operation.action != expected_action
            || operation.phase != expected_phase
            || !operation.explicit_consent
            || operation.source_build_sha256.as_deref() != Some(active.bundle_fingerprint.as_str())
            || operation.target_path.is_some()
            || operation.target_parent_device.is_some()
            || operation.target_parent_inode.is_some()
            || operation.cleanup_required
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        return Ok(());
    }

    if let Some(terminal) = &login.last_terminal_operation {
        let expected_action = match terminal.action {
            crate::LoginOperationAction::Enable => OperationAction::EnableLogin,
            crate::LoginOperationAction::Disable => OperationAction::DisableLogin,
        };
        let expected_registration = match terminal.outcome {
            crate::LoginTerminalOutcome::Enabled => RegistrationProvenance::Enabled,
            crate::LoginTerminalOutcome::AwaitingApproval
            | crate::LoginTerminalOutcome::RevokedOrReapprovalRequired => {
                RegistrationProvenance::RequiresApproval
            }
            crate::LoginTerminalOutcome::Denied | crate::LoginTerminalOutcome::Disabled => {
                RegistrationProvenance::Disabled
            }
        };
        if registration.provenance != expected_registration
            || registration.operation_id != Some(terminal.operation_id)
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        let Some(operation) = operation else {
            return Err(ControllerError::ReconciliationRequired);
        };
        if is_login_action(operation) {
            if operation.operation_id != terminal.operation_id
                || operation.schema_version != 1
                || operation.action != expected_action
                || operation.phase != OperationPhase::Reconciled
                || !operation.explicit_consent
                || operation.source_build_sha256.as_deref()
                    != Some(terminal.bundle_fingerprint.as_str())
                || operation.target_path.is_some()
                || operation.target_parent_device.is_some()
                || operation.target_parent_inode.is_some()
                || operation.cleanup_required
            {
                return Err(ControllerError::ReconciliationRequired);
            }
        } else if operation.action != OperationAction::StopNow && operation.needs_reconciliation() {
            return Err(ControllerError::ReconciliationRequired);
        }
        return Ok(());
    }

    if login.intent != crate::DaemonLoginIntent::NeverRequested
        || registration.provenance != RegistrationProvenance::NeverRequested
        || registration.operation_id.is_some()
        || operation.is_some_and(is_login_action)
    {
        return Err(ControllerError::ReconciliationRequired);
    }
    Ok(())
}

impl OperationRecord {
    pub fn begin(
        action: OperationAction,
        explicit_consent: bool,
        source_build_sha256: Option<String>,
    ) -> Self {
        let now = now_unix_ms();
        Self {
            schema_version: 1,
            operation_id: Uuid::new_v4(),
            action,
            phase: OperationPhase::Prepared,
            created_at_unix_ms: now,
            updated_at_unix_ms: now,
            explicit_consent,
            source_build_sha256,
            target_path: None,
            target_parent_device: None,
            target_parent_inode: None,
            cleanup_required: false,
        }
    }

    pub fn for_target(
        action: OperationAction,
        explicit_consent: bool,
        source_build_sha256: Option<String>,
        target_path: PathBuf,
    ) -> Self {
        let mut record = Self::begin(action, explicit_consent, source_build_sha256);
        record.target_path = Some(target_path);
        record
    }

    pub fn advance(&mut self, next: OperationPhase) -> Result<(), ControllerError> {
        if self.phase == OperationPhase::Reconciled
            || !allowed_transition(self.action, self.phase, next)
        {
            return Err(ControllerError::InvalidTransition);
        }
        self.phase = next;
        self.updated_at_unix_ms = now_unix_ms();
        Ok(())
    }

    pub fn needs_reconciliation(&self) -> bool {
        self.phase != OperationPhase::Reconciled
    }
}

fn allowed_transition(action: OperationAction, from: OperationPhase, to: OperationPhase) -> bool {
    use OperationAction as A;
    use OperationPhase as P;
    if to == P::OutcomeUncertain {
        return from != P::Reconciled;
    }
    // A durable Prepared record precedes every external effect. Reconciliation
    // may close it as a no-op after verifying that the effect never began.
    if to == P::Reconciled {
        return true;
    }
    matches!(
        (action, from, to),
        (A::Install, P::Prepared, P::Staging)
            | (A::Install, P::Staging, P::Staged)
            | (A::Install, P::Staged, P::PlacementRequested)
            | (A::Install, P::PlacementRequested, P::Placed)
            | (A::StartSession, P::Prepared, P::SessionStartRequested)
            | (
                A::StartSession,
                P::SessionStartRequested,
                P::SessionLaunchRequested
            )
            | (
                A::StartSession,
                P::SessionLaunchRequested,
                P::SessionLaunchSubmitted
            )
            | (
                A::StartSession,
                P::SessionLaunchSubmitted,
                P::SessionObserved
            )
            | (A::StopNow, P::Prepared, P::SessionStopRequested)
            | (A::StopNow, P::SessionStopRequested, P::SessionStopped)
            | (A::StopNow, P::SessionStopRequested, P::CleanupConfirmed)
            | (A::StopNow, P::OutcomeUncertain, P::CleanupConfirmed)
            | (A::StopNow, P::CleanupConfirmed, P::SessionStopped)
            | (A::EnableLogin, P::Prepared, P::SessionStopRequested)
            | (A::EnableLogin, P::SessionStopRequested, P::SessionStopped)
            | (A::EnableLogin, P::Prepared, P::RegistrationRequested)
            | (A::EnableLogin, P::SessionStopped, P::RegistrationRequested)
            | (
                A::EnableLogin,
                P::RegistrationRequested,
                P::RegistrationObserved
            )
            | (A::DisableLogin, P::Prepared, P::UnregistrationRequested)
            | (
                A::DisableLogin,
                P::UnregistrationRequested,
                P::UnregistrationObserved
            )
            | (
                A::DisableLogin,
                P::UnregistrationRequested,
                P::CleanupConfirmed
            )
            | (A::DisableLogin, P::OutcomeUncertain, P::CleanupConfirmed)
            | (
                A::DisableLogin,
                P::CleanupConfirmed,
                P::UnregistrationObserved
            )
            | (A::Uninstall, P::Prepared, P::UnregistrationRequested)
            | (
                A::Uninstall,
                P::UnregistrationRequested,
                P::UnregistrationObserved
            )
            | (A::Uninstall, P::Prepared, P::RemovalRequested)
            | (A::Uninstall, P::UnregistrationObserved, P::RemovalRequested)
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationProvenance {
    NeverRequested,
    RegistrationPending,
    UnregistrationPending,
    Enabled,
    RequiresApproval,
    Disabled,
    NotFound,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistrationRecord {
    pub schema_version: u32,
    pub provenance: RegistrationProvenance,
    pub operation_id: Option<Uuid>,
    pub updated_at_unix_ms: u64,
}

/// Durable authority pin created only by the disposable installer. It binds
/// later service operations to one installed bundle, state root, service label
/// and content fingerprint rather than to a manifest re-derived from whatever
/// path the caller supplied on each invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisposableInstallRecord {
    pub schema_version: u32,
    pub bundle_path: PathBuf,
    pub state_directory: PathBuf,
    pub state_device: u64,
    pub state_inode: u64,
    pub bundle_identifier: String,
    pub service_label: String,
    pub manifest_fingerprint: String,
    pub bundle_device: u64,
    pub bundle_inode: u64,
    #[serde(default)]
    pub bundle_parent_device: u64,
    #[serde(default)]
    pub bundle_parent_inode: u64,
    pub install_operation_id: Uuid,
    pub installed_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonOwnerRecord {
    pub schema_version: u32,
    pub process: roost_core::worker_runtime::ProcessIdentity,
    pub executable_path: PathBuf,
    pub executable_device: u64,
    pub executable_inode: u64,
    pub daemon_instance_id: Uuid,
    pub singleton_lock_device: u64,
    pub singleton_lock_inode: u64,
    pub startup_operation_id: Option<Uuid>,
    pub startup_source: StartupSource,
    pub written_at_unix_ms: u64,
}

impl DaemonOwnerRecord {
    /// Capture the current process and executable identity. This is evidence
    /// only; callers must still hold the singleton daemon lock and maintenance
    /// lease while publishing the record.
    pub fn current(
        daemon_instance_id: Uuid,
        singleton_lock: &File,
        startup_operation_id: Option<Uuid>,
        startup_source: StartupSource,
    ) -> Result<Self, ControllerError> {
        let process = match super::inspect::inspect_native_process(std::process::id()) {
            crate::Observation::Present(process)
                if process.identity.uid == unsafe { libc::geteuid() } =>
            {
                process
            }
            _ => return Err(ControllerError::IdentityUnavailable),
        };
        let executable_path = fs::canonicalize(std::env::current_exe()?)?;
        let executable_meta = fs::symlink_metadata(&executable_path)?;
        if executable_meta.file_type().is_symlink()
            || !executable_meta.is_file()
            || executable_meta.uid() != process.identity.uid
        {
            return Err(ControllerError::UntrustedFile);
        }
        let lock_meta = singleton_lock.metadata()?;
        if !lock_meta.is_file()
            || lock_meta.uid() != process.identity.uid
            || lock_meta.mode() & 0o777 != 0o600
            || lock_meta.nlink() != 1
        {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(Self {
            schema_version: 1,
            process: process.identity,
            executable_path,
            executable_device: executable_meta.dev(),
            executable_inode: executable_meta.ino(),
            daemon_instance_id,
            singleton_lock_device: lock_meta.dev(),
            singleton_lock_inode: lock_meta.ino(),
            startup_operation_id,
            startup_source,
            written_at_unix_ms: now_unix_ms(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupSource {
    SessionController,
    LoginAgent,
    StandaloneCli,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonStartRequest {
    pub source: StartupSource,
    pub operation_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateFileIdentity {
    pub device: u64,
    pub inode: u64,
    pub owner_uid: u32,
    pub mode: u32,
}

#[derive(Debug)]
pub struct MaintenanceLease {
    state_dir: PathBuf,
    lock_file: File,
    lock_identity: StateFileIdentity,
}

/// Cross-process owner for a disposable controller action while its external
/// effect is in flight. Unlike the daemon maintenance lock, this lock is not
/// acquired by the daemon. A reconciler/action cannot overlap a launch/stop
/// executor, while the launchd child remains free to acquire MaintenanceLease.
#[derive(Debug)]
pub struct OperationExecutorLease {
    state_dir: PathBuf,
    lock_file: File,
    identity: StateFileIdentity,
}

impl OperationExecutorLease {
    pub(crate) fn state_directory(&self) -> &Path {
        &self.state_dir
    }

    pub fn acquire(state_dir: &Path) -> Result<Self, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        let path = state_dir.join(EXECUTOR_FILE);
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        let identity = validate_private_file(&lock_file)?;
        // SAFETY: the descriptor remains open for the executor lease lifetime.
        if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::WouldBlock {
                Err(ControllerError::OperationInFlight)
            } else {
                Err(ControllerError::Io(error))
            };
        }
        let named = fs::symlink_metadata(&path)?;
        if named.file_type().is_symlink()
            || named.dev() != identity.device
            || named.ino() != identity.inode
        {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(Self {
            state_dir,
            lock_file,
            identity,
        })
    }

    pub fn ensure_current(&self) -> Result<(), ControllerError> {
        let named = fs::symlink_metadata(self.state_dir.join(EXECUTOR_FILE))?;
        let open = self.lock_file.metadata()?;
        if named.file_type().is_symlink()
            || named.dev() != self.identity.device
            || named.ino() != self.identity.inode
            || open.dev() != self.identity.device
            || open.ino() != self.identity.inode
        {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(())
    }

    /// The descriptor may be inherited by the exact bounded child process
    /// performing an external operation. Its flock then remains held if the
    /// controller is interrupted while that child is still running.
    pub fn inherited_fd(&self) -> i32 {
        self.lock_file.as_raw_fd()
    }
}

impl MaintenanceLease {
    /// Read an atomically published owner snapshot without creating or
    /// acquiring the maintenance lock. Callers must acquire a lease and
    /// revalidate this record before committing any transition.
    pub fn read_daemon_owner_record_at(
        state_dir: &Path,
    ) -> Result<Option<DaemonOwnerRecord>, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        read_private_json(&state_dir.join(OWNER_FILE))
    }

    /// Read an operation snapshot without contending with a daemon which is
    /// publishing its owner during an operation-bound launch handoff.
    pub fn read_operation_record_at(
        state_dir: &Path,
    ) -> Result<Option<OperationRecord>, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        read_private_json(&state_dir.join(OPERATION_FILE))
    }

    pub fn read_registration_record_at(
        state_dir: &Path,
    ) -> Result<Option<RegistrationRecord>, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        read_private_json(&state_dir.join(REGISTRATION_FILE))
    }

    /// When a disposable install pin exists, only the exact installed daemon
    /// executable may consume a managed session-start operation. Ordinary
    /// pre-controller state has no pin and keeps its historical behavior.
    pub fn verify_managed_start_executable_at(
        state_dir: &Path,
        executable: &Path,
    ) -> Result<(), ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        let Some(install) = Self::read_disposable_install_record_at(&state_dir)? else {
            return Ok(());
        };
        let expected = install.bundle_path.join("Contents/Helpers/roost-daemon");
        let executable = fs::canonicalize(executable)?;
        if executable != expected || install.state_directory != state_dir {
            return Err(ControllerError::ReconciliationRequired);
        }
        Ok(())
    }

    /// Read the install pin without creating or acquiring the maintenance
    /// lock. This is for inspection only; mutations must reread it while
    /// holding a live lease.
    pub fn read_disposable_install_record_at(
        state_dir: &Path,
    ) -> Result<Option<DisposableInstallRecord>, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        read_private_json(&state_dir.join(INSTALL_FILE))
    }

    /// Acquire the one cross-process fence shared by service operations and
    /// daemon startup. The lock inode is never removed or replaced by this API.
    pub fn acquire(state_dir: &Path) -> Result<Self, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        let path = state_dir.join(LOCK_FILE);
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let lock_identity = validate_private_file(&lock_file)?;
        // SAFETY: lock_file remains open for the entire lease lifetime.
        if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::WouldBlock {
                Err(ControllerError::Busy)
            } else {
                Err(ControllerError::Io(error))
            };
        }
        // Re-read the name after locking. A replace/race must not make an
        // operation believe it owns the state's canonical lock inode.
        let named = fs::symlink_metadata(state_dir.join(LOCK_FILE))?;
        if named.dev() != lock_identity.device || named.ino() != lock_identity.inode {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(Self {
            state_dir,
            lock_file,
            lock_identity,
        })
    }

    pub fn lock_identity(&self) -> StateFileIdentity {
        self.lock_identity
    }

    pub fn state_directory(&self) -> &Path {
        &self.state_dir
    }

    fn ensure_current(&self) -> Result<(), ControllerError> {
        let named = fs::symlink_metadata(self.state_dir.join(LOCK_FILE))?;
        if named.file_type().is_symlink()
            || !named.is_file()
            || named.uid() != self.lock_identity.owner_uid
            || named.mode() & 0o777 != 0o600
            || named.nlink() != 1
            || named.dev() != self.lock_identity.device
            || named.ino() != self.lock_identity.inode
        {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(())
    }

    pub fn read_operation(&self) -> Result<Option<OperationRecord>, ControllerError> {
        self.ensure_current()?;
        read_private_json(&self.state_dir.join(OPERATION_FILE))
    }

    /// Match a daemon launch against the durable intent before it can bind
    /// IPC. A launch following a controller mutation must carry that exact
    /// operation UUID; an arbitrary competing process cannot consume it.
    pub fn authorize_daemon_start(
        &self,
        request: DaemonStartRequest,
    ) -> Result<Option<Uuid>, ControllerError> {
        let managed_install = self.disposable_install_record()?.is_some();
        if managed_install
            && !matches!(
                request.source,
                StartupSource::SessionController | StartupSource::LoginAgent
            )
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        if managed_install
            && ((request.source == StartupSource::SessionController
                && request.operation_id.is_none())
                || (request.source == StartupSource::LoginAgent && request.operation_id.is_some()))
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        let operation = self.read_operation()?;
        let login = self.login_state()?;
        let registration = self.registration_record()?;
        validate_login_records(login.as_ref(), registration.as_ref(), operation.as_ref())?;

        // Durable login intent must agree before any legacy startup path is
        // considered. A pending transition may authorize only its exact
        // LoginAgent Enable handoff; a completed Enabled intent may authorize
        // LoginAgent startup only when every mirror agrees. Other non-never
        // intent must never fall back to SessionController startup.
        if let Some(login) = &login {
            let active_handoff = login.active_operation.as_ref().is_some_and(|active| {
                request.source == StartupSource::LoginAgent
                    && active.action == crate::LoginOperationAction::Enable
                    && active.phase == crate::LoginOperationPhase::EffectRequested
            });
            let completed_login_agent = login.active_operation.is_none()
                && request.source == StartupSource::LoginAgent
                && login.intent == crate::DaemonLoginIntent::Enabled
                && login
                    .last_terminal_operation
                    .as_ref()
                    .is_some_and(|terminal| {
                        terminal.action == crate::LoginOperationAction::Enable
                            && terminal.outcome == crate::LoginTerminalOutcome::Enabled
                    });
            if login.active_operation.is_some() && !active_handoff
                || login.intent != crate::DaemonLoginIntent::NeverRequested
                    && !active_handoff
                    && !completed_login_agent
            {
                return Err(ControllerError::ReconciliationRequired);
            }
        }

        // A login operation is authorized only by the atomic login snapshot.
        // The legacy operation and registration records are mirrors, not
        // independent permission to start the daemon.
        if let Some(record) = operation.as_ref().filter(|record| {
            matches!(
                record.action,
                OperationAction::EnableLogin | OperationAction::DisableLogin
            )
        }) {
            let login = login
                .as_ref()
                .ok_or(ControllerError::ReconciliationRequired)?;
            if let Some(active) = &login.active_operation {
                let expected_phase = match active.phase {
                    crate::LoginOperationPhase::Prepared => OperationPhase::Prepared,
                    crate::LoginOperationPhase::EffectRequested => {
                        OperationPhase::RegistrationRequested
                    }
                    crate::LoginOperationPhase::OutcomeUncertain => {
                        OperationPhase::OutcomeUncertain
                    }
                };
                if active.action != crate::LoginOperationAction::Enable
                    || login.intent != crate::DaemonLoginIntent::Enabled
                    || record.operation_id != active.operation_id
                    || record.action != OperationAction::EnableLogin
                    || record.phase != expected_phase
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
            } else if record.needs_reconciliation() {
                // A terminal atomic snapshot paired with a still-pending
                // operation mirror cannot release that original UUID.
                return Err(ControllerError::ReconciliationRequired);
            } else if request.source == StartupSource::LoginAgent {
                let terminal = login
                    .last_terminal_operation
                    .as_ref()
                    .ok_or(ControllerError::ReconciliationRequired)?;
                let registration = registration
                    .as_ref()
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if login.intent != crate::DaemonLoginIntent::Enabled
                    || terminal.action != crate::LoginOperationAction::Enable
                    || terminal.outcome != crate::LoginTerminalOutcome::Enabled
                    || terminal.operation_id != record.operation_id
                    || record.phase != OperationPhase::Reconciled
                    || !record.explicit_consent
                    || record.source_build_sha256.as_deref()
                        != Some(terminal.bundle_fingerprint.as_str())
                    || registration.schema_version != 1
                    || registration.provenance != RegistrationProvenance::Enabled
                    || registration.operation_id != Some(terminal.operation_id)
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                return Ok(Some(terminal.operation_id));
            }
        }

        if managed_install {
            if let Some(login) = login.as_ref() {
                let login_agent_handoff = request.source == StartupSource::LoginAgent
                    && login.active_operation.as_ref().is_some_and(|active| {
                        active.action == crate::LoginOperationAction::Enable
                            && active.phase == crate::LoginOperationPhase::EffectRequested
                    });
                if (login.active_operation.is_some() && !login_agent_handoff)
                    || (request.source == StartupSource::SessionController
                        && login.intent == crate::DaemonLoginIntent::Enabled)
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
            } else {
                // Older disposable session installs have no login snapshot.
                // Permit only their exact durable Session Start operation
                // with installer-owned never-requested provenance; legacy
                // login-operation mirrors alone never authorize startup.
                let record = operation
                    .as_ref()
                    .ok_or(ControllerError::ReconciliationRequired)?;
                let registration = registration
                    .as_ref()
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if request.source != StartupSource::SessionController
                    || record.action != OperationAction::StartSession
                    || !record.needs_reconciliation()
                    || registration.schema_version != 1
                    || registration.provenance != RegistrationProvenance::NeverRequested
                    || registration.operation_id.is_some()
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
            }
        }
        let Some(record) = operation.filter(OperationRecord::needs_reconciliation) else {
            if managed_install {
                return Err(ControllerError::ReconciliationRequired);
            }
            if request.source == StartupSource::LoginAgent && request.operation_id.is_none() {
                let registration = self
                    .registration_record()?
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if registration.schema_version == 1
                    && matches!(registration.provenance, RegistrationProvenance::Enabled)
                {
                    return Ok(registration.operation_id);
                }
                return Err(ControllerError::ReconciliationRequired);
            }
            return if request.operation_id.is_none() {
                Ok(None)
            } else {
                Err(ControllerError::ReconciliationRequired)
            };
        };
        let allowed = matches!(
            (record.action, record.phase, request.source),
            (
                OperationAction::StartSession,
                OperationPhase::SessionLaunchRequested
                    | OperationPhase::SessionLaunchSubmitted
                    | OperationPhase::OutcomeUncertain,
                StartupSource::SessionController
            ) | (
                OperationAction::EnableLogin,
                OperationPhase::RegistrationRequested,
                StartupSource::LoginAgent
            )
        );
        let exact_session_request = request.operation_id == Some(record.operation_id);
        // LoginAgent cannot receive a per-launch UUID from launchd. The
        // daemon entry point separately verifies launchd's native parent PID;
        // the durable registration operation supplies the provenance here.
        let verified_login_transition = request.source == StartupSource::LoginAgent
            && request.operation_id.is_none()
            && record.action == OperationAction::EnableLogin
            && record.phase == OperationPhase::RegistrationRequested;
        if allowed && (exact_session_request || verified_login_transition) {
            Ok(Some(record.operation_id))
        } else {
            Err(ControllerError::ReconciliationRequired)
        }
    }

    /// Installation must explicitly create this record. Missing/corrupt
    /// provenance after installation is not interpreted as never requested.
    pub fn initialize_registration_provenance(
        &self,
    ) -> Result<RegistrationRecord, ControllerError> {
        self.ensure_current()?;
        if self.registration_record()?.is_some() {
            return Err(ControllerError::ReconciliationRequired);
        }
        let record = RegistrationRecord {
            schema_version: 1,
            provenance: RegistrationProvenance::NeverRequested,
            operation_id: None,
            updated_at_unix_ms: now_unix_ms(),
        };
        write_private_json(&self.state_dir.join(REGISTRATION_FILE), &record)?;
        Ok(record)
    }

    pub fn registration_record(&self) -> Result<Option<RegistrationRecord>, ControllerError> {
        self.ensure_current()?;
        read_private_json(&self.state_dir.join(REGISTRATION_FILE))
    }

    /// Read the single atomic daemon-login intent/operation snapshot. This
    /// state is descriptive and crash-consistent; persisting it does not call
    /// Service Management or authorize a native effect.
    pub fn login_state(&self) -> Result<Option<LoginStateRecord>, ControllerError> {
        self.ensure_current()?;
        read_login_state(&self.state_dir.join(LOGIN_STATE_FILE))
    }

    /// Validate authoritative login intent together with its compatibility
    /// mirrors while this maintenance lease is held. Existing disposable
    /// session and uninstall routes are narrower: they are admitted only
    /// under installer-owned never-requested provenance.
    pub(crate) fn require_never_requested_login_authority(&self) -> Result<(), ControllerError> {
        self.ensure_current()?;
        let login = self.login_state()?;
        let registration = self.registration_record()?;
        let operation = self.read_operation()?;
        validate_login_records(login.as_ref(), registration.as_ref(), operation.as_ref())?;
        if login.as_ref().is_some_and(|state| {
            state.intent != crate::DaemonLoginIntent::NeverRequested
                || state.active_operation.is_some()
                || state.last_terminal_operation.is_some()
        }) || registration.as_ref().is_none_or(|record| {
            record.schema_version != 1
                || record.provenance != RegistrationProvenance::NeverRequested
                || record.operation_id.is_some()
        }) || operation
            .as_ref()
            .is_some_and(OperationRecord::needs_reconciliation)
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        Ok(())
    }

    /// Persist the next complete login snapshot with compare-by-revision
    /// semantics. Intent and operation phase share one atomic replacement.
    pub fn write_login_state(&self, state: &LoginStateRecord) -> Result<(), ControllerError> {
        self.ensure_current()?;
        state
            .validate()
            .map_err(|_| ControllerError::InvalidRecord)?;
        let install = self
            .disposable_install_record()?
            .ok_or(ControllerError::ReconciliationRequired)?;
        if install.manifest_fingerprint != state.pinned_identity.bundle_fingerprint {
            return Err(ControllerError::IdentityUnavailable);
        }
        let current = self.login_state()?;
        if current.is_none() {
            let provenance = self
                .registration_record()?
                .ok_or(ControllerError::ReconciliationRequired)?;
            if provenance.schema_version != 1
                || provenance.provenance != RegistrationProvenance::NeverRequested
                || provenance.operation_id.is_some()
                || state.intent != crate::DaemonLoginIntent::NeverRequested
                || state.installer_provenance != provenance.provenance
            {
                return Err(ControllerError::ReconciliationRequired);
            }
        }
        let expected_revision = match current.as_ref() {
            Some(record) => record
                .revision
                .checked_add(1)
                .ok_or(ControllerError::InvalidRecord)?,
            None => 1,
        };
        if state.revision != expected_revision {
            return Err(ControllerError::ReconciliationRequired);
        }
        state
            .validate_successor_of(current.as_ref())
            .map_err(|_| ControllerError::InvalidTransition)?;
        write_private_json(&self.state_dir.join(LOGIN_STATE_FILE), state)
    }

    /// Read a complete atomic login snapshot without taking the maintenance
    /// lock. Any writer must acquire the lease and compare revisions.
    pub fn read_login_state_at(
        state_dir: &Path,
    ) -> Result<Option<LoginStateRecord>, ControllerError> {
        let state_dir = validate_state_directory(state_dir)?;
        read_login_state(&state_dir.join(LOGIN_STATE_FILE))
    }

    pub fn disposable_install_record(
        &self,
    ) -> Result<Option<DisposableInstallRecord>, ControllerError> {
        self.ensure_current()?;
        read_private_json(&self.state_dir.join(INSTALL_FILE))
    }

    pub fn write_disposable_install_record(
        &self,
        record: &DisposableInstallRecord,
    ) -> Result<(), ControllerError> {
        self.ensure_current()?;
        let bundle_metadata = fs::symlink_metadata(&record.bundle_path)?;
        let fingerprint_is_sha256 = record.manifest_fingerprint.len() == 64
            && record
                .manifest_fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
        let service_matches_bundle = record
            .bundle_identifier
            .strip_prefix("dev.roost.m6.disposable.")
            .is_some_and(|suffix| {
                record.service_label == format!("dev.roost.m6.disposable.{suffix}.daemon")
            });
        if record.schema_version != 1
            || record.state_directory != self.state_dir
            || record.bundle_path.as_os_str().is_empty()
            || !service_matches_bundle
            || !fingerprint_is_sha256
            || record.bundle_inode == 0
            || !bundle_metadata.is_dir()
            || bundle_metadata.file_type().is_symlink()
            || bundle_metadata.uid() != unsafe { libc::geteuid() }
            || bundle_metadata.dev() != record.bundle_device
            || bundle_metadata.ino() != record.bundle_inode
            || self.disposable_install_record()?.is_some()
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        write_private_json(&self.state_dir.join(INSTALL_FILE), record)
    }

    pub fn remove_disposable_install_record(
        &self,
        expected: &DisposableInstallRecord,
    ) -> Result<bool, ControllerError> {
        self.ensure_current()?;
        let path = self.state_dir.join(INSTALL_FILE);
        if self.disposable_install_record()?.as_ref() != Some(expected) {
            return Ok(false);
        }
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o777 != 0o600
            || meta.nlink() != 1
        {
            return Err(ControllerError::UntrustedFile);
        }
        fs::remove_file(path)?;
        sync_directory(&self.state_dir)?;
        Ok(true)
    }

    pub fn mark_registration_pending(
        &self,
        operation_id: Uuid,
        explicit_consent: bool,
    ) -> Result<RegistrationRecord, ControllerError> {
        self.ensure_current()?;
        if !explicit_consent {
            return Err(ControllerError::ConsentRequired);
        }
        let current = self
            .registration_record()?
            .ok_or(ControllerError::ReconciliationRequired)?;
        if current.schema_version != 1
            || !matches!(
                current.provenance,
                RegistrationProvenance::NeverRequested | RegistrationProvenance::Disabled
            )
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        let record = RegistrationRecord {
            schema_version: 1,
            provenance: RegistrationProvenance::RegistrationPending,
            operation_id: Some(operation_id),
            updated_at_unix_ms: now_unix_ms(),
        };
        write_private_json(&self.state_dir.join(REGISTRATION_FILE), &record)?;
        Ok(record)
    }

    pub fn mark_unregistration_pending(
        &self,
        operation_id: Uuid,
        explicit_consent: bool,
    ) -> Result<RegistrationRecord, ControllerError> {
        self.ensure_current()?;
        if !explicit_consent {
            return Err(ControllerError::ConsentRequired);
        }
        let current = self
            .registration_record()?
            .ok_or(ControllerError::ReconciliationRequired)?;
        if current.schema_version != 1
            || !matches!(
                current.provenance,
                RegistrationProvenance::Enabled
                    | RegistrationProvenance::RequiresApproval
                    | RegistrationProvenance::Unknown
            )
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        let record = RegistrationRecord {
            schema_version: 1,
            provenance: RegistrationProvenance::UnregistrationPending,
            operation_id: Some(operation_id),
            updated_at_unix_ms: now_unix_ms(),
        };
        write_private_json(&self.state_dir.join(REGISTRATION_FILE), &record)?;
        Ok(record)
    }

    pub fn reconcile_registration(
        &self,
        operation_id: Uuid,
        observed: RegistrationProvenance,
    ) -> Result<RegistrationRecord, ControllerError> {
        self.ensure_current()?;
        let current = self
            .registration_record()?
            .ok_or(ControllerError::ReconciliationRequired)?;
        let valid = match current.provenance {
            RegistrationProvenance::RegistrationPending => matches!(
                observed,
                RegistrationProvenance::Enabled
                    | RegistrationProvenance::RequiresApproval
                    | RegistrationProvenance::Disabled
                    | RegistrationProvenance::Unknown
            ),
            RegistrationProvenance::UnregistrationPending => {
                matches!(
                    observed,
                    RegistrationProvenance::Disabled | RegistrationProvenance::Unknown
                )
            }
            _ => false,
        };
        if current.operation_id != Some(operation_id) || !valid {
            return Err(ControllerError::ReconciliationRequired);
        }
        let record = RegistrationRecord {
            schema_version: 1,
            provenance: observed,
            operation_id: Some(operation_id),
            updated_at_unix_ms: now_unix_ms(),
        };
        write_private_json(&self.state_dir.join(REGISTRATION_FILE), &record)?;
        Ok(record)
    }

    pub fn begin_operation(&self, record: OperationRecord) -> Result<(), ControllerError> {
        self.ensure_current()?;
        if record.phase != OperationPhase::Prepared || record.schema_version != 1 {
            return Err(ControllerError::InvalidRecord);
        }
        let current_operation = self.read_operation()?;
        let login = self.login_state()?;
        let registration = self.registration_record()?;
        validate_login_records(
            login.as_ref(),
            registration.as_ref(),
            current_operation.as_ref(),
        )?;
        let is_login_action = matches!(
            record.action,
            OperationAction::EnableLogin | OperationAction::DisableLogin
        );
        let stop_preserves_terminal_login = record.action == OperationAction::StopNow
            && login
                .as_ref()
                .is_some_and(|state| state.last_terminal_operation.is_some());
        if is_login_action && login.is_none()
            || !is_login_action
                && login.as_ref().is_some_and(|state| {
                    state.intent != crate::DaemonLoginIntent::NeverRequested
                        || state.active_operation.is_some()
                        || state.last_terminal_operation.is_some()
                })
                && !stop_preserves_terminal_login
            || current_operation
                .as_ref()
                .is_some_and(OperationRecord::needs_reconciliation)
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        write_private_json(&self.state_dir.join(OPERATION_FILE), &record)
    }

    pub fn advance_operation(
        &self,
        operation_id: Uuid,
        phase: OperationPhase,
    ) -> Result<OperationRecord, ControllerError> {
        self.ensure_current()?;
        let mut record = self
            .read_operation()?
            .ok_or(ControllerError::InvalidRecord)?;
        if record.operation_id != operation_id {
            return Err(ControllerError::ReconciliationRequired);
        }
        record.advance(phase)?;
        write_private_json(&self.state_dir.join(OPERATION_FILE), &record)?;
        Ok(record)
    }

    pub fn write_owner_record(&self, record: &DaemonOwnerRecord) -> Result<(), ControllerError> {
        self.ensure_current()?;
        if record.schema_version != 1
            || record.process.uid != unsafe { libc::geteuid() }
            || record.singleton_lock_device != self.lock_identity.device
            || record.singleton_lock_inode == 0
        {
            return Err(ControllerError::InvalidRecord);
        }
        let current = match super::inspect::inspect_native_process(record.process.pid) {
            crate::Observation::Present(current) => current,
            _ => return Err(ControllerError::IdentityUnavailable),
        };
        if current.identity != record.process || current.executable != record.executable_path {
            return Err(ControllerError::IdentityUnavailable);
        }
        let executable_meta = fs::symlink_metadata(&record.executable_path)?;
        if executable_meta.file_type().is_symlink()
            || !executable_meta.is_file()
            || executable_meta.dev() != record.executable_device
            || executable_meta.ino() != record.executable_inode
        {
            return Err(ControllerError::UntrustedFile);
        }
        let singleton_path = self.state_dir.join("daemon.lock");
        let singleton = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(singleton_path)?;
        let singleton_meta = singleton.metadata()?;
        if !singleton_meta.is_file()
            || singleton_meta.uid() != record.process.uid
            || singleton_meta.dev() != record.singleton_lock_device
            || singleton_meta.ino() != record.singleton_lock_inode
            || singleton_meta.mode() & 0o777 != 0o600
            || singleton_meta.nlink() != 1
        {
            return Err(ControllerError::UntrustedFile);
        }
        // A separate open file description must fail to acquire an exclusive
        // flock while the daemon's singleton descriptor remains held.
        if unsafe { libc::flock(singleton.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            let _ = unsafe { libc::flock(singleton.as_raw_fd(), libc::LOCK_UN) };
            return Err(ControllerError::InvalidRecord);
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock {
            return Err(ControllerError::IdentityUnavailable);
        }
        write_private_json(&self.state_dir.join(OWNER_FILE), record)
    }

    pub fn owner_record(&self) -> Result<Option<DaemonOwnerRecord>, ControllerError> {
        self.ensure_current()?;
        read_private_json(&self.state_dir.join(OWNER_FILE))
    }

    /// A stale PID is not a live owner. Compare the complete native identity
    /// and executable path before permitting a fresh daemon to replace the
    /// durable record.
    pub fn ensure_previous_owner_inactive(&self) -> Result<(), ControllerError> {
        let Some(previous) = self.owner_record()? else {
            return Ok(());
        };
        match super::inspect::inspect_native_process(previous.process.pid) {
            crate::Observation::Present(current)
                if current.identity == previous.process
                    && current.executable == previous.executable_path =>
            {
                Err(ControllerError::ActiveOwner)
            }
            crate::Observation::Present(_) | crate::Observation::Absent => {
                if self.disposable_install_record()?.is_some() {
                    // A stopped-looking managed owner is still unresolved
                    // custody evidence. Preserve it for explicit recovery.
                    Err(ControllerError::ReconciliationRequired)
                } else {
                    Ok(())
                }
            }
            crate::Observation::Unavailable { .. } => Err(ControllerError::IdentityUnavailable),
        }
    }

    pub fn remove_owner_record_if_matches(
        &self,
        record: &DaemonOwnerRecord,
    ) -> Result<bool, ControllerError> {
        self.ensure_current()?;
        let path = self.state_dir.join(OWNER_FILE);
        let Some(current) = self.owner_record()? else {
            return Ok(false);
        };
        if &current != record {
            return Ok(false);
        }
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || !meta.is_file() || meta.uid() != record.process.uid {
            return Err(ControllerError::UntrustedFile);
        }
        fs::remove_file(path)?;
        sync_directory(&self.state_dir)?;
        Ok(true)
    }
}

impl Drop for MaintenanceLease {
    fn drop(&mut self) {
        let _ = self.lock_file.sync_data();
    }
}

fn validate_state_directory(path: &Path) -> Result<PathBuf, ControllerError> {
    let resolved = roost_ipc::endpoint::private_directory(path, false)
        .map_err(|_| ControllerError::UntrustedDirectory)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o777 != 0o700
    {
        return Err(ControllerError::UntrustedDirectory);
    }
    Ok(resolved)
}

fn validate_private_file(file: &File) -> Result<StateFileIdentity, ControllerError> {
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o777 != 0o600
    {
        return Err(ControllerError::UntrustedFile);
    }
    Ok(StateFileIdentity {
        device: meta.dev(),
        inode: meta.ino(),
        owner_uid: meta.uid(),
        mode: meta.mode() & 0o777,
    })
}

fn read_private_json<T: for<'de> Deserialize<'de>>(
    path: &Path,
) -> Result<Option<T>, ControllerError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o777 != 0o600
        || meta.len() > MAX_RECORD_BYTES
    {
        return Err(ControllerError::UntrustedFile);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(ControllerError::InvalidRecord);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| ControllerError::InvalidRecord)
}

fn read_login_state(path: &Path) -> Result<Option<LoginStateRecord>, ControllerError> {
    let Some(state): Option<LoginStateRecord> = read_private_json(path)? else {
        return Ok(None);
    };
    state
        .validate()
        .map_err(|_| ControllerError::InvalidRecord)?;
    Ok(Some(state))
}

fn write_private_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ControllerError> {
    let parent = path.parent().ok_or(ControllerError::UntrustedDirectory)?;
    validate_state_directory(parent)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o777 != 0o600)
    {
        return Err(ControllerError::UntrustedFile);
    }
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(ControllerError::InvalidRecord);
    }
    let temp = parent.join(format!(".service-tmp-{}.json", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&temp)?;
    let result = (|| -> Result<(), ControllerError> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o777 != 0o600
        {
            return Err(ControllerError::UntrustedFile);
        }
        fs::rename(&temp, path)?;
        sync_directory(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn sync_directory(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?
        .sync_all()
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use tempfile::tempdir;

    fn lease() -> (tempfile::TempDir, MaintenanceLease) {
        let dir = tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let lease = MaintenanceLease::acquire(dir.path()).unwrap();
        (dir, lease)
    }

    fn disposable_pin(lease: &MaintenanceLease, dir: &Path) -> DisposableInstallRecord {
        let bundle = dir.join("Roost.app");
        fs::create_dir_all(&bundle).unwrap();
        let bundle_metadata = fs::symlink_metadata(&bundle).unwrap();
        let parent_metadata = fs::symlink_metadata(dir).unwrap();
        let state_metadata = fs::symlink_metadata(lease.state_directory()).unwrap();
        let record = DisposableInstallRecord {
            schema_version: 1,
            bundle_path: fs::canonicalize(bundle).unwrap(),
            state_directory: lease.state_directory().to_path_buf(),
            state_device: state_metadata.dev(),
            state_inode: state_metadata.ino(),
            bundle_identifier: "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000"
                .into(),
            service_label: "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000.daemon"
                .into(),
            manifest_fingerprint: "a".repeat(64),
            bundle_device: bundle_metadata.dev(),
            bundle_inode: bundle_metadata.ino(),
            bundle_parent_device: parent_metadata.dev(),
            bundle_parent_inode: parent_metadata.ino(),
            install_operation_id: Uuid::new_v4(),
            installed_at_unix_ms: now_unix_ms(),
        };
        lease.write_disposable_install_record(&record).unwrap();
        record
    }

    #[test]
    fn maintenance_lock_is_cross_open_exclusive_and_preserves_inode() {
        let (dir, first) = lease();
        let identity = first.lock_identity();
        assert!(matches!(
            MaintenanceLease::acquire(dir.path()),
            Err(ControllerError::Busy)
        ));
        drop(first);
        let second = MaintenanceLease::acquire(dir.path()).unwrap();
        assert_eq!(second.lock_identity(), identity);
    }

    #[test]
    fn operation_executor_lock_excludes_overlapping_actions_and_releases_on_drop() {
        let (dir, maintenance) = lease();
        drop(maintenance);
        let first = OperationExecutorLease::acquire(dir.path()).unwrap();
        // The daemon's maintenance lock remains independently available while
        // the controller executor fences an external launch/stop operation.
        let handoff = MaintenanceLease::acquire(dir.path()).unwrap();
        drop(handoff);
        assert!(matches!(
            OperationExecutorLease::acquire(dir.path()),
            Err(ControllerError::OperationInFlight)
        ));
        first.ensure_current().unwrap();
        drop(first);
        OperationExecutorLease::acquire(dir.path())
            .unwrap()
            .ensure_current()
            .unwrap();
    }

    #[test]
    fn inherited_executor_lock_remains_held_until_external_child_exits() {
        use std::os::unix::process::CommandExt;

        let (dir, _maintenance) = lease();
        let executor = OperationExecutorLease::acquire(dir.path()).unwrap();
        let inherited_fd = executor.inherited_fd();
        let mut command = Command::new("/bin/sleep");
        command.arg("0.25");
        // SAFETY: only clear close-on-exec for the executor descriptor so the
        // bounded child keeps the flock while the parent controller is gone.
        unsafe {
            command.pre_exec(move || {
                let flags = libc::fcntl(inherited_fd, libc::F_GETFD);
                if flags == -1
                    || libc::fcntl(inherited_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        drop(executor);
        assert!(matches!(
            OperationExecutorLease::acquire(dir.path()),
            Err(ControllerError::OperationInFlight)
        ));
        assert!(child.wait().unwrap().success());
        OperationExecutorLease::acquire(dir.path())
            .unwrap()
            .ensure_current()
            .unwrap();
    }

    #[test]
    fn maintenance_lock_is_exclusive_across_processes() {
        let dir = tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let _lease = MaintenanceLease::acquire(dir.path()).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "maintenance::tests::maintenance_lock_child_sees_parent_process",
                "--nocapture",
            ])
            .env("ROOST_TEST_MAINTENANCE_STATE_DIR", dir.path())
            .status()
            .unwrap();
        assert!(result.success());
    }

    #[test]
    fn maintenance_lock_child_sees_parent_process() {
        let Some(path) = std::env::var_os("ROOST_TEST_MAINTENANCE_STATE_DIR") else {
            return;
        };
        assert!(matches!(
            MaintenanceLease::acquire(Path::new(&path)),
            Err(ControllerError::Busy)
        ));
    }

    #[test]
    fn lock_symlink_is_rejected_without_following_target() {
        let dir = tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let target = dir.path().join("victim");
        fs::write(&target, b"keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(LOCK_FILE)).unwrap();
        assert!(matches!(
            MaintenanceLease::acquire(dir.path()),
            Err(ControllerError::Io(_)) | Err(ControllerError::UntrustedFile)
        ));
        assert_eq!(fs::read(target).unwrap(), b"keep");
    }

    #[test]
    fn operation_phases_are_durable_ordered_and_require_reconciliation() {
        let (_dir, lease) = lease();
        let record = OperationRecord::begin(OperationAction::Install, false, Some("a".repeat(64)));
        let id = record.operation_id;
        lease.begin_operation(record).unwrap();
        assert!(matches!(
            lease.begin_operation(OperationRecord::begin(
                OperationAction::Install,
                false,
                None
            )),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert!(matches!(
            lease.advance_operation(id, OperationPhase::Placed),
            Err(ControllerError::InvalidTransition)
        ));
        lease
            .advance_operation(id, OperationPhase::Staging)
            .unwrap();
        lease.advance_operation(id, OperationPhase::Staged).unwrap();
        lease
            .advance_operation(id, OperationPhase::PlacementRequested)
            .unwrap();
        lease.advance_operation(id, OperationPhase::Placed).unwrap();
        lease
            .advance_operation(id, OperationPhase::Reconciled)
            .unwrap();
        assert!(
            !lease
                .read_operation()
                .unwrap()
                .unwrap()
                .needs_reconciliation()
        );
        lease
            .begin_operation(OperationRecord::begin(
                OperationAction::StartSession,
                false,
                None,
            ))
            .unwrap();
    }

    #[test]
    fn stop_operation_requires_daemon_cleanup_confirmation_before_completion() {
        let operation = OperationRecord::begin(OperationAction::StopNow, true, None);
        let mut operation = operation;
        operation.cleanup_required = true;
        let id = operation.operation_id;
        operation
            .advance(OperationPhase::SessionStopRequested)
            .unwrap();
        assert!(operation.needs_reconciliation());
        operation.advance(OperationPhase::CleanupConfirmed).unwrap();
        operation.advance(OperationPhase::SessionStopped).unwrap();
        operation.advance(OperationPhase::Reconciled).unwrap();
        assert!(!operation.needs_reconciliation());
        assert_eq!(operation.operation_id, id);
    }

    #[test]
    fn uncertain_stop_can_be_completed_only_by_later_daemon_cleanup_confirmation() {
        let mut operation = OperationRecord::begin(OperationAction::StopNow, true, None);
        operation.cleanup_required = true;
        operation
            .advance(OperationPhase::SessionStopRequested)
            .unwrap();
        operation.advance(OperationPhase::OutcomeUncertain).unwrap();
        operation.advance(OperationPhase::CleanupConfirmed).unwrap();
        operation.advance(OperationPhase::SessionStopped).unwrap();
        operation.advance(OperationPhase::Reconciled).unwrap();
    }

    #[test]
    fn disposable_install_pin_is_exact_and_cannot_be_replaced() {
        let (dir, lease) = lease();
        let bundle = dir.path().join("Roost.app");
        fs::create_dir(&bundle).unwrap();
        let metadata = fs::symlink_metadata(&bundle).unwrap();
        let parent_metadata = fs::symlink_metadata(dir.path()).unwrap();
        let state_metadata = fs::symlink_metadata(lease.state_directory()).unwrap();
        let install = DisposableInstallRecord {
            schema_version: 1,
            bundle_path: fs::canonicalize(bundle).unwrap(),
            state_directory: lease.state_directory().to_path_buf(),
            state_device: state_metadata.dev(),
            state_inode: state_metadata.ino(),
            bundle_identifier: "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000"
                .into(),
            service_label: "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000.daemon"
                .into(),
            manifest_fingerprint: "a".repeat(64),
            bundle_device: metadata.dev(),
            bundle_inode: metadata.ino(),
            bundle_parent_device: parent_metadata.dev(),
            bundle_parent_inode: parent_metadata.ino(),
            install_operation_id: Uuid::new_v4(),
            installed_at_unix_ms: now_unix_ms(),
        };
        lease.write_disposable_install_record(&install).unwrap();
        assert_eq!(
            MaintenanceLease::read_disposable_install_record_at(dir.path()).unwrap(),
            Some(install.clone())
        );
        let mut replacement = install.clone();
        replacement.bundle_identifier = "dev.roost.m6.disposable.other".into();
        assert!(matches!(
            lease.write_disposable_install_record(&replacement),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert!(lease.remove_disposable_install_record(&install).unwrap());
        assert_eq!(lease.disposable_install_record().unwrap(), None);
    }

    #[test]
    fn operation_record_mismatch_and_corruption_fail_closed() {
        let (_dir, lease) = lease();
        let record = OperationRecord::begin(OperationAction::StartSession, false, None);
        lease.begin_operation(record).unwrap();
        assert!(matches!(
            lease.advance_operation(Uuid::new_v4(), OperationPhase::SessionStartRequested),
            Err(ControllerError::ReconciliationRequired)
        ));
        fs::write(lease.state_directory().join(OPERATION_FILE), b"{").unwrap();
        assert!(matches!(
            lease.read_operation(),
            Err(ControllerError::InvalidRecord)
        ));
    }

    #[test]
    fn owner_operation_and_registration_snapshots_read_without_the_maintenance_lock() {
        let (dir, lease) = lease();
        let operation = OperationRecord::begin(OperationAction::StartSession, false, None);
        lease.begin_operation(operation.clone()).unwrap();
        let registration = lease.initialize_registration_provenance().unwrap();
        assert_eq!(
            MaintenanceLease::read_operation_record_at(dir.path()).unwrap(),
            Some(operation)
        );
        assert_eq!(
            MaintenanceLease::read_registration_record_at(dir.path()).unwrap(),
            Some(registration)
        );
        assert_eq!(
            MaintenanceLease::read_daemon_owner_record_at(dir.path()).unwrap(),
            None
        );
        // The live lease above remains held, so these reads demonstrably did
        // not compete for the one-shot daemon startup lock.
        assert!(matches!(
            MaintenanceLease::acquire(dir.path()),
            Err(ControllerError::Busy)
        ));
    }

    #[test]
    fn login_intent_and_operation_share_one_revisioned_atomic_snapshot() {
        let (dir, lease) = lease();
        let bundle = dir.path().join("Roost.app");
        fs::create_dir(&bundle).unwrap();
        let bundle_metadata = fs::symlink_metadata(&bundle).unwrap();
        let state_metadata = fs::symlink_metadata(lease.state_directory()).unwrap();
        let parent_metadata = fs::symlink_metadata(dir.path()).unwrap();
        lease
            .write_disposable_install_record(&DisposableInstallRecord {
                schema_version: 1,
                bundle_path: fs::canonicalize(bundle).unwrap(),
                state_directory: lease.state_directory().to_path_buf(),
                state_device: state_metadata.dev(),
                state_inode: state_metadata.ino(),
                bundle_identifier: "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000"
                    .into(),
                service_label:
                    "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000.daemon".into(),
                manifest_fingerprint: "a".repeat(64),
                bundle_device: bundle_metadata.dev(),
                bundle_inode: bundle_metadata.ino(),
                bundle_parent_device: parent_metadata.dev(),
                bundle_parent_inode: parent_metadata.ino(),
                install_operation_id: Uuid::new_v4(),
                installed_at_unix_ms: 1,
            })
            .unwrap();
        let provenance = lease.initialize_registration_provenance().unwrap();
        let initial = LoginStateRecord::from_installer_provenance(
            &provenance,
            crate::LoginPinnedIdentity {
                bundle_fingerprint: "a".repeat(64),
                service_descriptor_fingerprint: "b".repeat(64),
            },
        )
        .unwrap();
        lease.write_login_state(&initial).unwrap();
        assert_eq!(
            MaintenanceLease::read_login_state_at(dir.path()).unwrap(),
            Some(initial.clone())
        );

        let operation_id = Uuid::new_v4();
        let prepared = initial
            .begin_enable(
                operation_id,
                true,
                "a".repeat(64),
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::NotFound,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::Absent,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 2,
                    },
                },
                2,
            )
            .unwrap();
        let mut invalid_prepared = prepared.clone();
        let invalid_observation = invalid_prepared.last_observation.as_mut().unwrap();
        invalid_observation.service = crate::LoginServiceObservation::Unknown;
        invalid_observation.approval = crate::LoginApprovalObservation::Unknown;
        invalid_observation.job = crate::LoginJobObservation::Unknown;
        invalid_observation.process = crate::LoginProcessObservation::Unknown;
        assert!(matches!(
            lease.write_login_state(&invalid_prepared),
            Err(ControllerError::InvalidRecord)
        ));
        assert_eq!(lease.login_state().unwrap(), Some(initial.clone()));
        lease.write_login_state(&prepared).unwrap();
        assert_eq!(lease.login_state().unwrap(), Some(prepared.clone()));
        assert_eq!(
            lease.registration_record().unwrap().unwrap().provenance,
            RegistrationProvenance::NeverRequested
        );
        let mut replacement = prepared.clone();
        replacement.revision += 1;
        replacement.active_operation.as_mut().unwrap().operation_id = Uuid::new_v4();
        assert!(replacement.validate().is_ok());
        assert!(matches!(
            lease.write_login_state(&replacement),
            Err(ControllerError::InvalidTransition)
        ));
        let mut skipped_to_terminal = prepared
            .mark_effect_requested(operation_id, 3)
            .unwrap()
            .reconcile(
                operation_id,
                crate::LoginTerminalOutcome::Enabled,
                crate::LoginEffectCompletion::NativeCallReturned,
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::Enabled,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::ExactRegistered,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 4,
                    },
                },
            )
            .unwrap();
        skipped_to_terminal.revision = prepared.revision + 1;
        assert!(matches!(
            lease.write_login_state(&skipped_to_terminal),
            Err(ControllerError::InvalidTransition)
        ));
        assert_eq!(lease.login_state().unwrap(), Some(prepared.clone()));
        assert!(matches!(
            lease.write_login_state(&prepared),
            Err(ControllerError::ReconciliationRequired)
        ));
        let expected_prepared = prepared.clone();
        let mut corrupt = prepared;
        corrupt.intent = crate::DaemonLoginIntent::Disabled;
        assert!(matches!(
            lease.write_login_state(&corrupt),
            Err(ControllerError::InvalidRecord)
        ));
        let confirmed = lease.login_state().unwrap().unwrap();
        assert_eq!(confirmed, expected_prepared);
        let effect_requested = confirmed.mark_effect_requested(operation_id, 3).unwrap();
        lease.write_login_state(&effect_requested).unwrap();
        let mut malformed_effect_requested = effect_requested.clone();
        let observation = malformed_effect_requested
            .last_observation
            .as_mut()
            .unwrap();
        observation.service = crate::LoginServiceObservation::Unknown;
        observation.approval = crate::LoginApprovalObservation::Unknown;
        observation.job = crate::LoginJobObservation::Unknown;
        observation.process = crate::LoginProcessObservation::Unknown;
        write_private_json(
            &lease.state_directory().join(LOGIN_STATE_FILE),
            &malformed_effect_requested,
        )
        .unwrap();
        assert!(matches!(
            MaintenanceLease::read_login_state_at(dir.path()),
            Err(ControllerError::InvalidRecord)
        ));
        assert!(matches!(
            malformed_effect_requested.authorize_login_agent_start(crate::LoginStartEvidence {
                source: StartupSource::LoginAgent,
                operation_id: None,
                app_pin: crate::LoginIdentityEvidence::Verified,
                service_descriptor: crate::LoginIdentityEvidence::Verified,
                bundle_fingerprint: "a".repeat(64),
                service_descriptor_fingerprint: "b".repeat(64),
                signed_code: crate::LoginIdentityEvidence::Verified,
                launchd_parent: crate::LoginIdentityEvidence::Verified,
                service: crate::LoginServiceObservation::Enabled,
                exact_job: crate::LoginJobObservation::ExactRunning,
                current_pid_matches_job: true,
                conflicting_owner: false,
            }),
            Err(crate::LoginStateError::InvalidState)
        ));
        write_private_json(
            &lease.state_directory().join(LOGIN_STATE_FILE),
            &effect_requested,
        )
        .unwrap();
        let mut stale_completion = effect_requested
            .reconcile(
                operation_id,
                crate::LoginTerminalOutcome::Enabled,
                crate::LoginEffectCompletion::NativeCallReturned,
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::Enabled,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::ExactRegistered,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 4,
                    },
                },
            )
            .unwrap();
        stale_completion
            .last_terminal_operation
            .as_mut()
            .unwrap()
            .observed_at_unix_ms = 3;
        stale_completion
            .last_observation
            .as_mut()
            .unwrap()
            .observed_at_unix_ms = 3;
        assert!(matches!(
            lease.write_login_state(&stale_completion),
            Err(ControllerError::InvalidRecord)
        ));
        assert_eq!(lease.login_state().unwrap(), Some(effect_requested.clone()));

        let mut incoherent_completion = effect_requested
            .reconcile(
                operation_id,
                crate::LoginTerminalOutcome::Enabled,
                crate::LoginEffectCompletion::NativeCallReturned,
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::Enabled,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::ExactRegistered,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 4,
                    },
                },
            )
            .unwrap();
        incoherent_completion
            .last_observation
            .as_mut()
            .unwrap()
            .approval = crate::LoginApprovalObservation::Unknown;
        incoherent_completion
            .last_observation
            .as_mut()
            .unwrap()
            .process = crate::LoginProcessObservation::Mismatch;
        assert!(matches!(
            lease.write_login_state(&incoherent_completion),
            Err(ControllerError::InvalidRecord)
        ));
        assert_eq!(lease.login_state().unwrap(), Some(effect_requested.clone()));

        let enabled = effect_requested
            .reconcile(
                operation_id,
                crate::LoginTerminalOutcome::Enabled,
                crate::LoginEffectCompletion::NativeCallReturned,
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::Enabled,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::ExactRegistered,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 4,
                    },
                },
            )
            .unwrap();
        lease.write_login_state(&enabled).unwrap();
        let mut stale_prepared = enabled
            .begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::Enabled,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::ExactRegistered,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 5,
                    },
                },
                5,
            )
            .unwrap();
        stale_prepared
            .last_observation
            .as_mut()
            .unwrap()
            .observed_at_unix_ms = 4;
        assert!(stale_prepared.validate().is_err());
        assert!(matches!(
            lease.write_login_state(&stale_prepared),
            Err(ControllerError::InvalidRecord)
        ));
        assert_eq!(lease.login_state().unwrap(), Some(enabled.clone()));

        let disable_id = Uuid::new_v4();
        let disable = enabled
            .begin_disable(
                disable_id,
                true,
                "a".repeat(64),
                crate::LoginMutationEvidence {
                    app_pin: crate::LoginIdentityEvidence::Verified,
                    service_descriptor: crate::LoginIdentityEvidence::Verified,
                    bundle_fingerprint: "a".repeat(64),
                    service_descriptor_fingerprint: "b".repeat(64),
                    custody: crate::LoginCustodyEvidence::StoppedConfirmed,
                    observation: crate::LoginNativeObservation {
                        service: crate::LoginServiceObservation::Enabled,
                        approval: crate::LoginApprovalObservation::NotApplicable,
                        job: crate::LoginJobObservation::ExactRegistered,
                        process: crate::LoginProcessObservation::Absent,
                        observed_at_unix_ms: 5,
                    },
                },
                5,
            )
            .unwrap();
        lease.write_login_state(&disable).unwrap();
        let persisted = MaintenanceLease::read_login_state_at(dir.path())
            .unwrap()
            .unwrap();
        assert_eq!(persisted.intent, crate::DaemonLoginIntent::Disabled);
        assert_eq!(
            persisted.active_operation.as_ref().unwrap().operation_id,
            disable_id
        );
    }

    #[test]
    fn corrupt_login_state_fails_closed_for_locked_and_read_only_reads() {
        let (dir, lease) = lease();
        let path = lease.state_directory().join(LOGIN_STATE_FILE);
        fs::write(&path, b"{").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            lease.login_state(),
            Err(ControllerError::InvalidRecord)
        ));
        assert!(matches!(
            MaintenanceLease::read_login_state_at(dir.path()),
            Err(ControllerError::InvalidRecord)
        ));
    }

    #[test]
    fn delayed_owner_publication_does_not_block_status_snapshots_or_steal_startup_lock() {
        let (dir, lease) = lease();
        let operation = OperationRecord::begin(OperationAction::StartSession, true, None);
        let operation_id = operation.operation_id;
        lease.begin_operation(operation.clone()).unwrap();
        let registration = lease.initialize_registration_provenance().unwrap();

        let (lease_held_tx, lease_held_rx) = std::sync::mpsc::channel();
        let (publish_tx, publish_rx) = std::sync::mpsc::channel();
        let (published_tx, published_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let state_dir = dir.path().to_path_buf();
        let publisher = std::thread::spawn(move || {
            let singleton = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(state_dir.join("daemon.lock"))
                .unwrap();
            assert_eq!(
                unsafe { libc::flock(singleton.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                0
            );
            let owner = DaemonOwnerRecord::current(
                Uuid::new_v4(),
                &singleton,
                Some(operation_id),
                StartupSource::SessionController,
            )
            .unwrap();
            lease_held_tx.send(()).unwrap();
            publish_rx.recv().unwrap();
            lease.write_owner_record(&owner).unwrap();
            drop(lease);
            published_tx.send(owner).unwrap();
            release_rx.recv().unwrap();
        });

        // The simulated daemon is delayed while holding the exact maintenance
        // lock used by startup. Controller status paths must remain read-only.
        lease_held_rx.recv().unwrap();
        assert_eq!(
            MaintenanceLease::read_daemon_owner_record_at(dir.path()).unwrap(),
            None
        );
        assert_eq!(
            MaintenanceLease::read_operation_record_at(dir.path()).unwrap(),
            Some(operation)
        );
        assert_eq!(
            MaintenanceLease::read_registration_record_at(dir.path()).unwrap(),
            Some(registration)
        );

        publish_tx.send(()).unwrap();
        let owner = published_rx.recv().unwrap();
        assert_eq!(owner.startup_operation_id, Some(operation_id));
        assert_eq!(
            MaintenanceLease::read_daemon_owner_record_at(dir.path()).unwrap(),
            Some(owner)
        );
        release_tx.send(()).unwrap();
        publisher.join().unwrap();
    }

    #[test]
    fn owner_record_removal_requires_exact_record_match() {
        let (dir, lease) = lease();
        let singleton_path = dir.path().join("daemon.lock");
        let singleton = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(singleton_path)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(singleton.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let record = DaemonOwnerRecord::current(
            Uuid::new_v4(),
            &singleton,
            Some(Uuid::new_v4()),
            StartupSource::SessionController,
        )
        .unwrap();
        lease.write_owner_record(&record).unwrap();
        assert!(matches!(
            lease.ensure_previous_owner_inactive(),
            Err(ControllerError::ActiveOwner)
        ));
        let mut other = record.clone();
        other.process.pid += 1;
        assert!(!lease.remove_owner_record_if_matches(&other).unwrap());
        assert_eq!(lease.owner_record().unwrap(), Some(record.clone()));
        assert!(lease.remove_owner_record_if_matches(&record).unwrap());
        assert_eq!(lease.owner_record().unwrap(), None);
    }

    #[test]
    fn daemon_start_requires_matching_durable_operation_and_source() {
        let (_dir, lease) = lease();
        let record = OperationRecord::begin(OperationAction::StartSession, false, None);
        let id = record.operation_id;
        lease.begin_operation(record).unwrap();
        lease
            .advance_operation(id, OperationPhase::SessionStartRequested)
            .unwrap();
        lease
            .advance_operation(id, OperationPhase::SessionLaunchRequested)
            .unwrap();
        assert_eq!(
            lease
                .authorize_daemon_start(DaemonStartRequest {
                    source: StartupSource::SessionController,
                    operation_id: Some(id),
                })
                .unwrap(),
            Some(id)
        );
        lease
            .advance_operation(id, OperationPhase::SessionLaunchSubmitted)
            .unwrap();
        assert!(matches!(
            lease.authorize_daemon_start(DaemonStartRequest {
                source: StartupSource::Unknown,
                operation_id: None
            }),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert!(matches!(
            lease.authorize_daemon_start(DaemonStartRequest {
                source: StartupSource::SessionController,
                operation_id: Some(Uuid::new_v4())
            }),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert_eq!(
            lease
                .authorize_daemon_start(DaemonStartRequest {
                    source: StartupSource::SessionController,
                    operation_id: Some(id)
                })
                .unwrap(),
            Some(id)
        );
    }

    #[test]
    fn pinned_managed_state_rejects_unknown_start_after_terminal_install_or_stop() {
        for action in [OperationAction::Install, OperationAction::StopNow] {
            let (dir, lease) = lease();
            disposable_pin(&lease, dir.path());
            let mut operation = OperationRecord::begin(action, true, Some("a".repeat(64)));
            if action == OperationAction::Install {
                operation.target_path = Some(dir.path().join("Roost.app"));
            }
            lease.begin_operation(operation.clone()).unwrap();
            lease
                .advance_operation(operation.operation_id, OperationPhase::Reconciled)
                .unwrap();
            for request in [
                DaemonStartRequest {
                    source: StartupSource::Unknown,
                    operation_id: None,
                },
                DaemonStartRequest {
                    source: StartupSource::StandaloneCli,
                    operation_id: None,
                },
            ] {
                assert!(matches!(
                    lease.authorize_daemon_start(request),
                    Err(ControllerError::ReconciliationRequired)
                ));
            }
        }
    }

    #[test]
    fn stale_owner_in_pinned_state_is_preserved_for_reconciliation() {
        let (dir, lease) = lease();
        let pin = disposable_pin(&lease, dir.path());
        let singleton_path = dir.path().join("daemon.lock");
        let singleton = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(singleton_path)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(singleton.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let mut owner = DaemonOwnerRecord::current(
            Uuid::new_v4(),
            &singleton,
            Some(Uuid::new_v4()),
            StartupSource::SessionController,
        )
        .unwrap();
        owner.process.started_microseconds = owner.process.started_microseconds.wrapping_add(1);
        write_private_json(&dir.path().join(OWNER_FILE), &owner).unwrap();
        drop(singleton);

        assert!(matches!(
            lease.ensure_previous_owner_inactive(),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert_eq!(lease.disposable_install_record().unwrap(), Some(pin));
        assert_eq!(lease.owner_record().unwrap(), Some(owner));
    }

    #[test]
    fn managed_start_accepts_only_the_pinned_daemon_executable() {
        let (dir, lease) = lease();
        let pin = disposable_pin(&lease, dir.path());
        let expected = pin.bundle_path.join("Contents/Helpers/roost-daemon");
        fs::create_dir_all(expected.parent().unwrap()).unwrap();
        fs::write(&expected, b"daemon").unwrap();
        MaintenanceLease::verify_managed_start_executable_at(dir.path(), &expected).unwrap();
        let wrong = dir.path().join("manual-roost-daemon");
        fs::write(&wrong, b"daemon").unwrap();
        assert!(matches!(
            MaintenanceLease::verify_managed_start_executable_at(dir.path(), &wrong),
            Err(ControllerError::ReconciliationRequired)
        ));
    }

    #[test]
    fn pinned_managed_state_accepts_only_its_exact_session_operation() {
        let (dir, lease) = lease();
        disposable_pin(&lease, dir.path());
        lease.initialize_registration_provenance().unwrap();
        let operation =
            OperationRecord::begin(OperationAction::StartSession, true, Some("a".repeat(64)));
        let id = operation.operation_id;
        lease.begin_operation(operation).unwrap();
        lease
            .advance_operation(id, OperationPhase::SessionStartRequested)
            .unwrap();
        lease
            .advance_operation(id, OperationPhase::SessionLaunchRequested)
            .unwrap();
        assert_eq!(
            lease
                .authorize_daemon_start(DaemonStartRequest {
                    source: StartupSource::SessionController,
                    operation_id: Some(id),
                })
                .unwrap(),
            Some(id)
        );
        assert!(matches!(
            lease.authorize_daemon_start(DaemonStartRequest {
                source: StartupSource::SessionController,
                operation_id: Some(Uuid::new_v4()),
            }),
            Err(ControllerError::ReconciliationRequired)
        ));
    }

    #[test]
    fn legacy_login_operation_without_authoritative_snapshot_is_rejected() {
        let (_dir, lease) = lease();
        let initial = lease.initialize_registration_provenance().unwrap();
        assert_eq!(initial.provenance, RegistrationProvenance::NeverRequested);
        let operation = OperationRecord::begin(OperationAction::EnableLogin, true, None);
        let id = operation.operation_id;
        assert!(matches!(
            lease.begin_operation(operation),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert!(matches!(
            lease.authorize_daemon_start(DaemonStartRequest {
                source: StartupSource::LoginAgent,
                operation_id: None,
            }),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert!(matches!(
            lease.reconcile_registration(id, RegistrationProvenance::Enabled),
            Err(ControllerError::ReconciliationRequired)
        ));
        assert_eq!(lease.registration_record().unwrap().unwrap(), initial);
        assert_eq!(lease.read_operation().unwrap(), None);
    }
}
