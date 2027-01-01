//! Disposable-only app identity and staged-copy support for Milestone 6 tests.
//!
//! This module is opt-in (`m6-disposable-controller`) and rejects the fixed
//! production bundle ID and service label. It is not an installer for users.

use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, OsString},
    fs,
    fs::{File, OpenOptions},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use plist::Value;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    ControllerError, DisposableInstallRecord, LoginTestUserContext, MaintenanceLease,
    OperationAction, OperationExecutorLease, OperationPhase, OperationRecord,
    RegistrationProvenance, StartupSource,
};

const COMMAND_BUDGET: Duration = Duration::from_secs(20);
const MAX_TOOL_OUTPUT: usize = 64 * 1024;
const MAX_BUNDLE_FILES: usize = 20_000;
const MAX_BUNDLE_ENTRIES: usize = 40_000;
const MAX_BUNDLE_DEPTH: usize = 64;
const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
const SERVICE_WAIT: Duration = Duration::from_secs(75);
const NATIVE_CALL_BUDGET: Duration = Duration::from_secs(2);

#[cfg(target_os = "macos")]
#[link(name = "System")]
unsafe extern "C" {
    fn issetugid() -> libc::c_int;
}

static NATIVE_CALL_ACTIVE: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// Holds the exact daemon singleton inode unlocked while a destructive
/// controller operation runs. If the file has never existed, the maintenance
/// lease prevents an authorized daemon from creating it until this guard and
/// the operation finish.
struct StoppedDaemonFence {
    state_directory: PathBuf,
    file: Option<File>,
    identity: Option<(u64, u64)>,
}

impl StoppedDaemonFence {
    fn acquire(state_directory: &Path) -> Result<Self, ControllerError> {
        let path = state_directory.join("daemon.lock");
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let identity = if let Some(file) = &file {
            let metadata = file.metadata()?;
            if !metadata.is_file()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o777 != 0o600
                || metadata.nlink() != 1
            {
                return Err(ControllerError::UntrustedFile);
            }
            // SAFETY: `file` is a validated private daemon lock and is retained
            // in this guard until the destructive operation has committed.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
                return if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
                    Err(ControllerError::ActiveOwner)
                } else {
                    Err(io::Error::last_os_error().into())
                };
            }
            Some((metadata.dev(), metadata.ino()))
        } else {
            None
        };
        let guard = Self {
            state_directory: state_directory.to_path_buf(),
            file,
            identity,
        };
        guard.ensure_current()?;
        Ok(guard)
    }

    fn ensure_current(&self) -> Result<(), ControllerError> {
        let path = self.state_directory.join("daemon.lock");
        match (&self.file, self.identity, fs::symlink_metadata(&path)) {
            (Some(file), Some((device, inode)), Ok(named))
                if !named.file_type().is_symlink()
                    && named.is_file()
                    && named.dev() == device
                    && named.ino() == inode
                    && file.metadata()?.dev() == device
                    && file.metadata()?.ino() == inode =>
            {
                Ok(())
            }
            (None, None, Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            (_, _, Err(error)) => Err(error.into()),
            _ => Err(ControllerError::UntrustedFile),
        }
    }

    fn matches_owner(&self, owner: &crate::DaemonOwnerRecord) -> bool {
        self.identity == Some((owner.singleton_lock_device, owner.singleton_lock_inode))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub bundle_identifier: String,
    pub service_label: String,
    pub files: BTreeMap<String, String>,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisposableBundle {
    pub path: PathBuf,
    pub state_directory: PathBuf,
    pub plist_name: String,
    pub manifest: BundleManifest,
    install_record: Option<DisposableInstallRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginFixturePreflight {
    pub context: LoginTestUserContext,
    pub macos_version: String,
    pub bundle_path: PathBuf,
    pub bundle_identifier: String,
    pub service_label: String,
    pub manifest_fingerprint: String,
    pub registration: RegistrationProvenance,
    pub registration_provenance: Option<RegistrationProvenance>,
    pub launchd_job: crate::Observation<crate::LaunchdJob>,
    pub daemon_owner_present: bool,
    pub daemon_lock_held: bool,
    pub ipc_endpoint_present: bool,
    pub process_custody_clear: bool,
    pub unresolved_operation: bool,
    pub login_state: Option<crate::LoginStateRecord>,
    pub observations_clear_for_first_test: bool,
}

impl DisposableBundle {
    /// Inspect one already-built disposable source or installed bundle.
    /// Every target must be under the OS temporary directory and use a unique
    /// M6 identifier; the production bundle/service constants are rejected.
    pub fn inspect(path: &Path, state_directory: &Path) -> Result<Self, ControllerError> {
        reject_symlink_components(path)?;
        reject_symlink_components(state_directory)?;
        let original_meta = fs::symlink_metadata(path)?;
        if original_meta.file_type().is_symlink()
            || !original_meta.is_dir()
            || original_meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        let path = fs::canonicalize(path)?;
        let temp = fs::canonicalize(std::env::temp_dir())?;
        let temp_metadata = fs::symlink_metadata(&temp)?;
        let bundle_parent = path.parent().ok_or(ControllerError::UntrustedDirectory)?;
        let bundle_parent_metadata = fs::symlink_metadata(bundle_parent)?;
        if !path.starts_with(&temp)
            || path == temp
            || path.extension().is_none_or(|ext| ext != "app")
            || !temp_metadata.is_dir()
            || temp_metadata.uid() != unsafe { libc::geteuid() }
            || temp_metadata.mode() & 0o777 != 0o700
            || !bundle_parent_metadata.is_dir()
            || bundle_parent_metadata.file_type().is_symlink()
            || bundle_parent_metadata.uid() != unsafe { libc::geteuid() }
            || bundle_parent_metadata.mode() & 0o777 != 0o700
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        let state_directory = fs::canonicalize(state_directory)?;
        if state_directory.parent() != Some(temp.as_path()) || state_directory == temp {
            return Err(ControllerError::UntrustedDirectory);
        }
        let state_meta = fs::symlink_metadata(&state_directory)?;
        if !state_meta.is_dir()
            || state_meta.file_type().is_symlink()
            || state_meta.uid() != unsafe { libc::geteuid() }
            || state_meta.mode() & 0o777 != 0o700
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        if path.starts_with(&state_directory) || state_directory.starts_with(&path) {
            return Err(ControllerError::UntrustedDirectory);
        }
        let info = path.join("Contents/Info.plist");
        let info_value = Value::from_file(&info).map_err(|_| ControllerError::InvalidRecord)?;
        let info_dict = info_value
            .as_dictionary()
            .ok_or(ControllerError::InvalidRecord)?;
        let bundle_identifier = info_dict
            .get("CFBundleIdentifier")
            .and_then(Value::as_string)
            .ok_or(ControllerError::InvalidRecord)?
            .to_owned();
        let suffix = bundle_identifier
            .strip_prefix("dev.roost.m6.disposable.")
            .ok_or(ControllerError::UntrustedFile)?;
        let id = Uuid::parse_str(suffix).map_err(|_| ControllerError::InvalidRecord)?;
        if bundle_identifier == crate::APP_BUNDLE_ID {
            return Err(ControllerError::UntrustedFile);
        }
        let service_label = format!("dev.roost.m6.disposable.{id}.daemon");
        let plist_name = format!("{service_label}.plist");
        let plist_path = path.join("Contents/Library/LaunchAgents").join(&plist_name);
        let plist = Value::from_file(&plist_path).map_err(|_| ControllerError::InvalidRecord)?;
        validate_disposable_descriptor(&plist, &service_label, &state_directory)?;
        for relative in [
            "Contents/MacOS/roost-desktop",
            "Contents/Helpers/roost",
            "Contents/Helpers/roost-daemon",
        ] {
            let file = path.join(relative);
            let meta = fs::symlink_metadata(file)?;
            if meta.file_type().is_symlink() || !meta.is_file() || meta.mode() & 0o111 == 0 {
                return Err(ControllerError::UntrustedFile);
            }
        }
        preflight_stage(
            verify_adhoc_signature(&path),
            "bundle signature verification",
        )?;
        let manifest = preflight_stage(
            build_manifest(&path, &bundle_identifier, &service_label),
            "bundle manifest validation",
        )?;
        let install_record = MaintenanceLease::read_disposable_install_record_at(&state_directory)?;
        Ok(Self {
            path,
            state_directory,
            plist_name,
            manifest,
            install_record,
        })
    }

    /// Install into a caller-owned, private disposable directory. The app is
    /// placed atomically with no-clobber semantics; state remains outside the
    /// bundle and registration is initialized as never requested.
    #[cfg(target_os = "macos")]
    pub fn install_only(
        source_path: &Path,
        state_directory: &Path,
        destination: &Path,
    ) -> Result<Self, ControllerError> {
        let source = Self::inspect(source_path, state_directory)?;
        if source.install_record.is_some() {
            return Err(ControllerError::ReconciliationRequired);
        }
        let destination =
            validate_install_destination(&source.path, &source.state_directory, destination)?;
        let mut operation = OperationRecord::for_target(
            OperationAction::Install,
            true,
            Some(source.manifest.fingerprint.clone()),
            destination.clone(),
        );
        let target_parent = fs::symlink_metadata(
            destination
                .parent()
                .ok_or(ControllerError::UntrustedDirectory)?,
        )?;
        if !target_parent.is_dir()
            || target_parent.file_type().is_symlink()
            || target_parent.uid() != unsafe { libc::geteuid() }
            || target_parent.mode() & 0o777 != 0o700
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        operation.target_parent_device = Some(target_parent.dev());
        operation.target_parent_inode = Some(target_parent.ino());
        let operation_id = operation.operation_id;
        let executor = OperationExecutorLease::acquire(&source.state_directory)?;
        let lease = MaintenanceLease::acquire(state_directory)?;
        let stopped_fence = StoppedDaemonFence::acquire(state_directory)?;
        lease.ensure_previous_owner_inactive()?;
        if lease.owner_record()?.is_some() || !daemon_endpoint_absent(state_directory)? {
            return Err(ControllerError::ActiveOwner);
        }
        require_no_process_custody(state_directory)?;
        stopped_fence.ensure_current()?;
        if !matches!(
            launchd_status_for_label(&source.manifest.service_label)?,
            crate::Observation::Absent
        ) {
            return Err(ControllerError::IdentityUnavailable);
        }
        if lease.disposable_install_record()?.is_some() {
            return Err(ControllerError::ReconciliationRequired);
        }
        lease.begin_operation(operation)?;
        lease.advance_operation(operation_id, OperationPhase::Staging)?;
        let installed = match Self::install_only_inner(
            &source,
            &destination,
            &lease,
            &executor,
            operation_id,
        ) {
            Ok(installed) => installed,
            Err(error) => {
                let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                return Err(error);
            }
        };
        stopped_fence.ensure_current()?;
        let installed_meta = fs::symlink_metadata(&installed.path)?;
        let state_meta = fs::symlink_metadata(&installed.state_directory)?;
        let bundle_parent = fs::symlink_metadata(
            installed
                .path
                .parent()
                .ok_or(ControllerError::UntrustedDirectory)?,
        )?;
        let install_record = DisposableInstallRecord {
            schema_version: 1,
            bundle_path: installed.path.clone(),
            state_directory: installed.state_directory.clone(),
            state_device: state_meta.dev(),
            state_inode: state_meta.ino(),
            bundle_identifier: installed.manifest.bundle_identifier.clone(),
            service_label: installed.manifest.service_label.clone(),
            manifest_fingerprint: installed.manifest.fingerprint.clone(),
            bundle_device: installed_meta.dev(),
            bundle_inode: installed_meta.ino(),
            bundle_parent_device: bundle_parent.dev(),
            bundle_parent_inode: bundle_parent.ino(),
            install_operation_id: operation_id,
            installed_at_unix_ms: crate::maintenance::now_unix_ms(),
        };
        lease.write_disposable_install_record(&install_record)?;
        lease.advance_operation(operation_id, OperationPhase::Placed)?;
        lease.initialize_registration_provenance()?;
        lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
        Self::inspect(&installed.path, &installed.state_directory)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn install_only(
        _source_path: &Path,
        _state_directory: &Path,
        _destination: &Path,
    ) -> Result<Self, ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    /// Install a verified disposable app into an absent fixed-layout target
    /// under the same private test root. The source artifact hash is pinned
    /// before copy and every approved file is rehashed after `ditto` completes.
    #[cfg(target_os = "macos")]
    fn install_only_inner(
        source: &Self,
        destination: &Path,
        lease: &MaintenanceLease,
        executor: &OperationExecutorLease,
        operation_id: Uuid,
    ) -> Result<Self, ControllerError> {
        let parent = destination
            .parent()
            .ok_or(ControllerError::UntrustedDirectory)?;
        let parent = fs::canonicalize(parent)?;
        let temp = fs::canonicalize(std::env::temp_dir())?;
        if !parent.starts_with(&temp) || parent == temp || parent.starts_with(&source.path) {
            return Err(ControllerError::UntrustedDirectory);
        }
        let parent_meta = fs::symlink_metadata(&parent)?;
        if !parent_meta.is_dir()
            || parent_meta.file_type().is_symlink()
            || parent_meta.uid() != unsafe { libc::geteuid() }
            || parent_meta.mode() & 0o777 != 0o700
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        let operation = lease
            .read_operation()?
            .ok_or(ControllerError::InvalidRecord)?;
        if operation.operation_id != operation_id
            || operation.target_path.as_deref() != Some(destination)
            || operation.target_parent_device != Some(parent_meta.dev())
            || operation.target_parent_inode != Some(parent_meta.ino())
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        let name = destination
            .file_name()
            .ok_or(ControllerError::UntrustedDirectory)?;
        let destination = parent.join(name);
        match fs::symlink_metadata(&destination) {
            Ok(_) => return Err(ControllerError::UntrustedDirectory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let staging = install_staging_path(&destination, operation_id)?;
        fs::create_dir(&staging)?;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
        let staging_metadata = fs::symlink_metadata(&staging)?;
        let staged_bundle = staging.join("Roost.app");
        let status = run_bounded_with_executor(
            "/usr/bin/ditto",
            &[
                source.path.as_os_str().to_owned(),
                staged_bundle.as_os_str().to_owned(),
            ],
            executor,
        )?;
        if !status {
            return Err(ControllerError::InvalidRecord);
        }
        let installed = Self::inspect(&staged_bundle, &source.state_directory)?;
        if installed.manifest != source.manifest {
            return Err(ControllerError::UntrustedFile);
        }
        lease.advance_operation(operation_id, OperationPhase::Staged)?;
        lease.advance_operation(operation_id, OperationPhase::PlacementRequested)?;
        rename_noreplace(
            &staged_bundle,
            &destination,
            (staging_metadata.dev(), staging_metadata.ino()),
            (parent_meta.dev(), parent_meta.ino()),
        )?;
        remove_empty_directory_nofollow(
            &staging,
            (staging_metadata.dev(), staging_metadata.ino()),
            (parent_meta.dev(), parent_meta.ino()),
        )?;
        let installed = Self::inspect(&destination, &source.state_directory)?;
        if installed.manifest != source.manifest {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(installed)
    }

    /// Login registration mutations are intentionally deferred to a separately
    /// reviewed isolated native slice. This method remains as an explicit
    /// fail-closed API for callers built against the earlier disposable CLI.
    pub fn enable_login(&self, _explicit_consent: bool) -> Result<(), ControllerError> {
        Err(ControllerError::LoginMutationsDeferred)
    }

    pub fn disable_login(&self, _explicit_consent: bool) -> Result<(), ControllerError> {
        Err(ControllerError::LoginMutationsDeferred)
    }

    /// Start the exact bundled daemon for this disposable service. The CLI
    /// must itself be running from this bundle. No worker/scheduler request is
    /// issued by this operation; the daemon resumes its persisted desired state.
    #[cfg(target_os = "macos")]
    pub fn start_session(&self) -> Result<u32, ControllerError> {
        self.require_bundle_cli()?;
        let executor = OperationExecutorLease::acquire(&self.state_directory)?;
        let operation = OperationRecord::begin(
            OperationAction::StartSession,
            true,
            Some(self.manifest.fingerprint.clone()),
        );
        let operation_id = operation.operation_id;
        let launch_plist = {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            lease.require_never_requested_login_authority()?;
            self.verify_install_pin(&lease)?;
            self.verify_bundle_manifest()?;
            let registration = lease
                .registration_record()?
                .ok_or(ControllerError::ReconciliationRequired)?;
            let service_status = smappservice_status(&self.plist_name)?
                .ok_or(ControllerError::IdentityUnavailable)?;
            match service_status {
                RegistrationProvenance::Disabled
                    if matches!(
                        registration.provenance,
                        RegistrationProvenance::NeverRequested | RegistrationProvenance::Disabled
                    ) => {}
                RegistrationProvenance::NotFound
                    if registration.provenance == RegistrationProvenance::NeverRequested => {}
                RegistrationProvenance::RequiresApproval => {
                    return Err(ControllerError::ApprovalRequired);
                }
                RegistrationProvenance::Enabled => {
                    return Err(ControllerError::ReconciliationRequired);
                }
                _ => return Err(ControllerError::IdentityUnavailable),
            }
            if !matches!(self.launchd_status()?, crate::Observation::Absent) {
                return Err(ControllerError::IdentityUnavailable);
            }
            lease.ensure_previous_owner_inactive()?;
            if lease.owner_record()?.is_some()
                || daemon_lock_is_held(&self.state_directory)?
                || !daemon_endpoint_absent(&self.state_directory)?
            {
                return Err(ControllerError::ActiveOwner);
            }
            lease.begin_operation(operation)?;
            let launch_plist = write_session_launch_plist(self, operation_id)?;
            lease.advance_operation(operation_id, OperationPhase::SessionStartRequested)?;
            lease.advance_operation(operation_id, OperationPhase::SessionLaunchRequested)?;
            launch_plist
        };
        // The daemon must be able to acquire this same maintenance lock as it
        // starts. Persist the exact operation fence before releasing the lock,
        // then bootstrap without holding it.
        let domain = launchd_user_domain();
        let bootstrap = run_bounded_with_executor(
            "/bin/launchctl",
            &[
                OsString::from("bootstrap"),
                OsString::from(domain),
                launch_plist.as_os_str().to_owned(),
            ],
            &executor,
        );
        match bootstrap {
            // Keep the durable phase at LaunchRequested until the daemon has
            // acquired the same maintenance fence and published its exact
            // owner. Reacquiring here could win a race with launchd and make
            // the child fail its one-shot startup lock acquisition.
            Ok(true) => {}
            Ok(false) | Err(_) => {
                if let Ok(lease) = MaintenanceLease::acquire(&self.state_directory) {
                    let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                }
                return Err(ControllerError::IdentityUnavailable);
            }
        }
        executor.ensure_current()?;
        let deadline = Instant::now() + COMMAND_BUDGET;
        loop {
            // Owner publication is atomic and privately permissioned. Poll it
            // without attempting the daemon's one-shot maintenance lock so a
            // status check cannot steal the child's startup handoff.
            let observed_owner =
                MaintenanceLease::read_daemon_owner_record_at(&self.state_directory)?;
            if let Some(owner) = observed_owner
                && owner.startup_operation_id == Some(operation_id)
                && owner.startup_source == StartupSource::SessionController
                && owner.executable_path == self.path.join("Contents/Helpers/roost-daemon")
                && self.session_owner_matches(&owner)?
            {
                let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
                if MaintenanceLease::read_daemon_owner_record_at(&self.state_directory)?.as_ref()
                    != Some(&owner)
                    || lease.owner_record()?.as_ref() != Some(&owner)
                    || lease.read_operation()?.is_none_or(|record| {
                        record.operation_id != operation_id
                            || !matches!(
                                record.phase,
                                OperationPhase::SessionLaunchRequested
                                    | OperationPhase::SessionLaunchSubmitted
                            )
                    })
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                if !self.session_owner_matches(&owner)? {
                    return Err(ControllerError::IdentityUnavailable);
                }
                if lease
                    .read_operation()?
                    .is_some_and(|record| record.phase == OperationPhase::SessionLaunchRequested)
                {
                    lease
                        .advance_operation(operation_id, OperationPhase::SessionLaunchSubmitted)?;
                }
                lease.advance_operation(operation_id, OperationPhase::SessionObserved)?;
                lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
                return Ok(owner.process.pid);
            }
            if Instant::now() >= deadline {
                if let Ok(lease) = MaintenanceLease::acquire(&self.state_directory) {
                    let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                }
                return Err(ControllerError::IdentityUnavailable);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Stop only an exact, freshly verified disposable daemon owner. The
    /// daemon handles guardian/worker cleanup on SIGTERM; this method waits
    /// for its native identity and singleton lock to disappear before success.
    #[cfg(target_os = "macos")]
    pub fn stop_now(&self) -> Result<(), ControllerError> {
        self.require_bundle_cli()?;
        let executor = OperationExecutorLease::acquire(&self.state_directory)?;
        let mut operation = OperationRecord::begin(
            OperationAction::StopNow,
            true,
            Some(self.manifest.fingerprint.clone()),
        );
        operation.cleanup_required = true;
        let operation_id = operation.operation_id;
        let owner = {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            self.verify_install_pin(&lease)?;
            self.verify_bundle_manifest()?;
            let owner = lease
                .owner_record()?
                .ok_or(ControllerError::IdentityUnavailable)?;
            if owner.executable_path != self.path.join("Contents/Helpers/roost-daemon")
                || !matches!(owner.startup_source, StartupSource::SessionController)
            {
                return Err(ControllerError::UntrustedFile);
            }
            match super::inspect::inspect_native_process(owner.process.pid) {
                crate::Observation::Present(current)
                    if current.identity == owner.process
                        && current.executable == owner.executable_path => {}
                _ => return Err(ControllerError::IdentityUnavailable),
            }
            if !daemon_lock_matches_owner(&self.state_directory, &owner, true)? {
                return Err(ControllerError::IdentityUnavailable);
            }
            if !matches!(
                self.launchd_status()?,
                crate::Observation::Present(ref job)
                    if job_matches_bundle(job, self)
                        && job.pid == Some(owner.process.pid)
            ) || !daemon_ipc_matches(&self.state_directory, &owner)
            {
                return Err(ControllerError::IdentityUnavailable);
            }
            lease.begin_operation(operation)?;
            lease.advance_operation(operation_id, OperationPhase::SessionStopRequested)?;
            owner
        };
        // Revalidate immediately before signaling. A reused PID or replaced
        // executable is never signaled; launchd and IPC must name the same
        // instance recorded by the daemon.
        match super::inspect::inspect_native_process(owner.process.pid) {
            crate::Observation::Present(current)
                if current.identity == owner.process
                    && current.executable == owner.executable_path => {}
            _ => return Err(ControllerError::IdentityUnavailable),
        }
        if !daemon_ipc_matches(&self.state_directory, &owner) {
            return Err(ControllerError::IdentityUnavailable);
        }
        if !matches!(
            launchd_status_for_label(&self.manifest.service_label)?,
            crate::Observation::Present(ref job)
                if job_matches_bundle(job, self)
                    && job.pid == Some(owner.process.pid)
        ) {
            return Err(ControllerError::IdentityUnavailable);
        }
        // SAFETY: the PID was just matched against the complete persisted
        // process start identity, executable, exact launchd job and IPC ID.
        if unsafe { libc::kill(owner.process.pid as i32, libc::SIGTERM) } == -1 {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
            return Err(io::Error::last_os_error().into());
        }
        let deadline = Instant::now() + SERVICE_WAIT;
        loop {
            let process_absent = matches!(
                super::inspect::inspect_native_process(owner.process.pid),
                crate::Observation::Absent
            );
            let lock_released = daemon_lock_matches_owner(&self.state_directory, &owner, false)?;
            let ipc_absent = daemon_endpoint_absent(&self.state_directory)?;
            // The owner-bound process identity plus its pinned singleton lock,
            // IPC endpoint, cleanup confirmation and exact launchd job are
            // the custody proof. A global executable-basename pgrep is not:
            // it can observe unrelated or transiently inaccessible daemons.
            if process_absent && lock_released && ipc_absent {
                let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
                let current_operation = lease
                    .read_operation()?
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if current_operation.operation_id != operation_id
                    || current_operation.phase != OperationPhase::CleanupConfirmed
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                executor.ensure_current()?;
                let job_observation = launchd_status_for_label(&self.manifest.service_label)?;
                let should_bootout = match &job_observation {
                    crate::Observation::Absent => false,
                    crate::Observation::Present(job)
                        if job_matches_bundle(job, self)
                            && job.pid.is_none_or(|pid| pid == owner.process.pid) =>
                    {
                        true
                    }
                    crate::Observation::Present(_) => {
                        return Err(ControllerError::IdentityUnavailable);
                    }
                    crate::Observation::Unavailable { .. } => {
                        drop(lease);
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                if should_bootout {
                    let domain = launchd_domain(&self.manifest.service_label);
                    let bootout = run_bounded_with_executor(
                        "/bin/launchctl",
                        &[OsString::from("bootout"), OsString::from(domain)],
                        &executor,
                    );
                    if !matches!(bootout, Ok(true)) {
                        let _ =
                            lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                        return Err(ControllerError::ReconciliationRequired);
                    }
                }
                if !matches!(
                    launchd_status_for_label(&self.manifest.service_label)?,
                    crate::Observation::Absent
                ) {
                    let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                    return Err(ControllerError::ReconciliationRequired);
                }
                lease.remove_owner_record_if_matches(&owner)?;
                if let Some(start_id) = owner.startup_operation_id {
                    let session_plist = self
                        .state_directory
                        .join(format!("session-{start_id}.plist"));
                    match fs::remove_file(session_plist) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                lease.advance_operation(operation_id, OperationPhase::SessionStopped)?;
                lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
                return Ok(());
            }
            if Instant::now() >= deadline {
                let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
                let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                return Err(ControllerError::ReconciliationRequired);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn start_session(&self) -> Result<u32, ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn stop_now(&self) -> Result<(), ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    fn require_bundle_cli(&self) -> Result<(), ControllerError> {
        let current = fs::canonicalize(std::env::current_exe()?)?;
        let expected = self.path.join("Contents/Helpers/roost");
        if current != expected || !current.starts_with(&self.path) {
            return Err(ControllerError::UntrustedFile);
        }
        let Some(record) = &self.install_record else {
            return Err(ControllerError::ReconciliationRequired);
        };
        self.verify_install_record(record)?;
        self.verify_bundle_manifest()
    }

    fn verify_install_pin(&self, lease: &MaintenanceLease) -> Result<(), ControllerError> {
        let Some(record) = lease.disposable_install_record()? else {
            return Err(ControllerError::ReconciliationRequired);
        };
        self.verify_install_record(&record)
    }

    fn verify_install_record(
        &self,
        record: &DisposableInstallRecord,
    ) -> Result<(), ControllerError> {
        let metadata = fs::symlink_metadata(&self.path)?;
        let bundle_parent = fs::symlink_metadata(
            self.path
                .parent()
                .ok_or(ControllerError::UntrustedDirectory)?,
        )?;
        let state_metadata = fs::symlink_metadata(&self.state_directory)?;
        if record.schema_version != 1
            || record.bundle_path != self.path
            || record.state_directory != self.state_directory
            || state_metadata.dev() != record.state_device
            || state_metadata.ino() != record.state_inode
            || record.bundle_identifier != self.manifest.bundle_identifier
            || record.service_label != self.manifest.service_label
            || record.manifest_fingerprint != self.manifest.fingerprint
            || metadata.dev() != record.bundle_device
            || metadata.ino() != record.bundle_inode
            || bundle_parent.dev() != record.bundle_parent_device
            || bundle_parent.ino() != record.bundle_parent_inode
            || metadata.file_type().is_symlink()
        {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(())
    }

    fn verify_bundle_manifest(&self) -> Result<(), ControllerError> {
        let fresh = Self::inspect(&self.path, &self.state_directory)?;
        if fresh.manifest != self.manifest {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn session_owner_matches(
        &self,
        owner: &crate::DaemonOwnerRecord,
    ) -> Result<bool, ControllerError> {
        if owner.startup_source != StartupSource::SessionController
            || owner.executable_path != self.path.join("Contents/Helpers/roost-daemon")
        {
            return Ok(false);
        }
        let job_matches = matches!(
            self.launchd_status()?,
            crate::Observation::Present(ref job)
                if job_matches_bundle(job, self) && job.pid == Some(owner.process.pid)
        );
        let process_matches = matches!(
            super::inspect::inspect_native_process(owner.process.pid),
            crate::Observation::Present(ref process)
                if process.identity == owner.process && process.executable == owner.executable_path
        );
        Ok(job_matches
            && process_matches
            && daemon_lock_matches_owner(&self.state_directory, owner, true)?
            && daemon_ipc_matches(&self.state_directory, owner))
    }

    #[cfg(target_os = "macos")]
    pub fn registration_status(&self) -> Result<RegistrationProvenance, ControllerError> {
        self.require_bundle_cli()?;
        smappservice_status(&self.plist_name)?.ok_or(ControllerError::IdentityUnavailable)
    }

    /// Read-only preflight for one exact disposable fixture in the current
    /// GUI account. It refuses root/elevated/mismatched execution before any
    /// bundle or service query, reports account admin membership separately,
    /// and never registers, unregisters, bootstraps, bootouts, or starts the
    /// daemon.
    #[cfg(target_os = "macos")]
    pub fn validate_login_fixture_context(
        expected_uid: u32,
        expected_home: &Path,
    ) -> Result<LoginTestUserContext, ControllerError> {
        let real_uid = unsafe { libc::getuid() };
        let effective_uid = unsafe { libc::geteuid() };
        let elevated = real_uid != effective_uid
            || unsafe { libc::getgid() } != unsafe { libc::getegid() }
            || unsafe { issetugid() } != 0;
        if real_uid == 0 || effective_uid == 0 || real_uid != expected_uid || elevated {
            return Err(ControllerError::PreflightStage {
                stage: "account identity and elevation validation",
            });
        }
        let (username, home) =
            preflight_stage(native_account_for_uid(real_uid), "account identity lookup")?;
        let effective_home = preflight_stage(fs::canonicalize(home), "account home validation")?;
        let expected_home =
            preflight_stage(fs::canonicalize(expected_home), "expected home validation")?;
        let home_metadata = preflight_stage(
            fs::metadata(&effective_home),
            "account home ownership validation",
        )?;
        if effective_home != expected_home
            || !home_metadata.is_dir()
            || home_metadata.uid() != real_uid
        {
            return Err(ControllerError::IdentityUnavailable);
        }
        let is_admin = preflight_stage(
            native_user_is_admin(&username),
            "account membership observation",
        )?;
        let gui_session_available = preflight_stage(
            native_gui_session_available(effective_uid),
            "GUI session availability observation",
        )?;
        if !gui_session_available {
            return Err(ControllerError::PreflightStage {
                stage: "GUI session unavailable",
            });
        }
        let context = LoginTestUserContext {
            real_uid,
            effective_uid,
            expected_uid,
            effective_home,
            expected_home,
            is_admin,
            elevated,
            gui_session_available,
        };
        preflight_stage(context.validate(), "account context validation")?;
        Ok(context)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn validate_login_fixture_context(
        _expected_uid: u32,
        _expected_home: &Path,
    ) -> Result<LoginTestUserContext, ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    #[cfg(target_os = "macos")]
    pub fn login_fixture_preflight(
        &self,
        expected_uid: u32,
        expected_home: &Path,
    ) -> Result<LoginFixturePreflight, ControllerError> {
        let context = Self::validate_login_fixture_context(expected_uid, expected_home)?;

        self.require_bundle_cli()?;
        let registration = preflight_stage(
            self.registration_status(),
            "exact Service Management registration observation",
        )?;
        let launchd_job =
            preflight_stage(self.launchd_status(), "exact-label launchd observation")?;
        let owner = preflight_stage(
            MaintenanceLease::read_daemon_owner_record_at(&self.state_directory),
            "fixture daemon-owner observation",
        )?;
        let daemon_lock_held =
            preflight_stage(self.daemon_lock_held(), "fixture daemon-lock observation")?;
        let ipc_endpoint_present = !preflight_stage(
            daemon_endpoint_absent(&self.state_directory),
            "fixture IPC-endpoint observation",
        )?;
        let operation = preflight_stage(self.operation_status(), "fixture operation observation")?;
        let unresolved_operation = operation
            .as_ref()
            .is_some_and(OperationRecord::needs_reconciliation);
        let process_custody_clear =
            match inspect_no_process_custody_read_only(&self.state_directory) {
                Ok(()) => true,
                Err(ControllerError::ActiveOwner) => false,
                Err(_) => {
                    return Err(ControllerError::PreflightStage {
                        stage: "fixture process-custody observation",
                    });
                }
            };
        let login_state = preflight_stage(
            MaintenanceLease::read_login_state_at(&self.state_directory),
            "fixture login-state observation",
        )?;
        let registration_record = preflight_stage(
            MaintenanceLease::read_registration_record_at(&self.state_directory),
            "fixture registration-record observation",
        )?;
        let registration_provenance = registration_record.as_ref().map(|record| record.provenance);
        let exact_job_absent = matches!(&launchd_job, crate::Observation::Absent);
        let registration_unrequested = matches!(
            registration,
            RegistrationProvenance::Disabled | RegistrationProvenance::NotFound
        ) && registration_record.as_ref().is_some_and(|record| {
            record.schema_version == 1
                && record.provenance == RegistrationProvenance::NeverRequested
                && record.operation_id.is_none()
        });

        let version = preflight_stage(
            run_captured_bounded("/usr/bin/sw_vers", &[OsString::from("-productVersion")]),
            "macOS version observation",
        )?;
        let macos_version = String::from_utf8(version.stdout)
            .map_err(|_| ControllerError::PreflightStage {
                stage: "macOS version parsing",
            })?
            .trim()
            .to_owned();
        if !version.status || macos_version.is_empty() {
            return Err(ControllerError::PreflightStage {
                stage: "macOS version observation",
            });
        }

        Ok(LoginFixturePreflight {
            context,
            macos_version,
            bundle_path: self.path.clone(),
            bundle_identifier: self.manifest.bundle_identifier.clone(),
            service_label: self.manifest.service_label.clone(),
            manifest_fingerprint: self.manifest.fingerprint.clone(),
            registration,
            registration_provenance,
            launchd_job,
            daemon_owner_present: owner.is_some(),
            daemon_lock_held,
            ipc_endpoint_present,
            process_custody_clear,
            unresolved_operation,
            login_state: login_state.clone(),
            observations_clear_for_first_test: registration_unrequested
                && exact_job_absent
                && owner.is_none()
                && !daemon_lock_held
                && !ipc_endpoint_present
                && process_custody_clear
                && !unresolved_operation
                && login_state.is_none(),
        })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn login_fixture_preflight(
        &self,
        _expected_uid: u32,
        _expected_home: &Path,
    ) -> Result<LoginFixturePreflight, ControllerError> {
        let _ = (expected_uid, expected_home);
        Err(ControllerError::UnsupportedPlatform)
    }

    #[cfg(target_os = "macos")]
    pub fn launchd_status(&self) -> Result<crate::Observation<crate::LaunchdJob>, ControllerError> {
        self.require_bundle_cli()?;
        let domain = format!(
            "gui/{}/{}",
            unsafe { libc::geteuid() },
            self.manifest.service_label
        );
        let captured = run_captured_bounded(
            "/bin/launchctl",
            &[OsString::from("print"), OsString::from(&domain)],
        )?;
        Ok(crate::inspect::classify_launchctl_for_label(
            captured.code,
            &captured.stdout,
            &captured.stderr,
            &domain,
            &self.manifest.service_label,
        ))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn launchd_status(&self) -> Result<crate::Observation<crate::LaunchdJob>, ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    pub fn daemon_lock_held(&self) -> Result<bool, ControllerError> {
        daemon_lock_is_held(&self.state_directory)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn registration_status(&self) -> Result<RegistrationProvenance, ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    pub fn operation_status(&self) -> Result<Option<OperationRecord>, ControllerError> {
        MaintenanceLease::read_operation_record_at(&self.state_directory)
    }

    pub fn registration_provenance(
        &self,
    ) -> Result<Option<crate::RegistrationRecord>, ControllerError> {
        MaintenanceLease::read_registration_record_at(&self.state_directory)
    }

    /// Reconcile an interrupted operation using current native/process
    /// observations. It never repeats the original mutation. Ambiguous or
    /// unavailable observations leave the operation pending.
    #[cfg(target_os = "macos")]
    pub fn reconcile(&self) -> Result<OperationRecord, ControllerError> {
        let executor = OperationExecutorLease::acquire(&self.state_directory)?;
        let lease = acquire_lease_until_available(&self.state_directory, COMMAND_BUDGET)?;
        executor.ensure_current()?;
        let Some(operation) = lease.read_operation()? else {
            return Err(ControllerError::ReconciliationRequired);
        };
        if !operation.needs_reconciliation() {
            return Ok(operation);
        }
        if !matches!(
            operation.action,
            OperationAction::Install | OperationAction::Uninstall
        ) {
            self.require_bundle_cli()?;
        }
        match operation.action {
            OperationAction::StartSession => {
                self.verify_install_pin(&lease)?;
                if operation.phase == OperationPhase::Prepared {
                    let stopped_fence = StoppedDaemonFence::acquire(&self.state_directory)?;
                    if lease.owner_record()?.is_some()
                        || !matches!(self.launchd_status()?, crate::Observation::Absent)
                    {
                        return Err(ControllerError::IdentityUnavailable);
                    }
                    require_no_process_custody(&self.state_directory)?;
                    stopped_fence.ensure_current()?;
                    remove_session_launch_plist(&self.state_directory, operation.operation_id)?;
                    lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
                    return lease
                        .read_operation()?
                        .ok_or(ControllerError::InvalidRecord);
                }
                if lease.owner_record()?.is_none()
                    && daemon_endpoint_absent(&self.state_directory)?
                    && matches!(self.launchd_status()?, crate::Observation::Absent)
                {
                    // The preflight phase remains durable if this process was
                    // interrupted before launchctl completed. Resolve it as a
                    // no-op only after the exact job, owner, IPC endpoint and
                    // any launchctl executor are all absent.
                    let stopped_fence = StoppedDaemonFence::acquire(&self.state_directory)?;
                    require_no_process_custody(&self.state_directory)?;
                    stopped_fence.ensure_current()?;
                    remove_session_launch_plist(&self.state_directory, operation.operation_id)?;
                    lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
                    return lease
                        .read_operation()?
                        .ok_or(ControllerError::InvalidRecord);
                }
                let owner = lease
                    .owner_record()?
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if owner.startup_operation_id != Some(operation.operation_id)
                    || !self.session_owner_matches(&owner)?
                {
                    return Err(ControllerError::IdentityUnavailable);
                }
                lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
            }
            OperationAction::StopNow => {
                if operation.phase == OperationPhase::Prepared {
                    lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
                    return lease
                        .read_operation()?
                        .ok_or(ControllerError::InvalidRecord);
                }
                if operation.cleanup_required && operation.phase != OperationPhase::CleanupConfirmed
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                let stopped_fence = StoppedDaemonFence::acquire(&self.state_directory)?;
                let owner = lease.owner_record()?;
                if let Some(owner) = owner.as_ref() {
                    if owner.executable_path != self.path.join("Contents/Helpers/roost-daemon")
                        || owner.startup_source != StartupSource::SessionController
                        || !stopped_fence.matches_owner(owner)
                    {
                        return Err(ControllerError::IdentityUnavailable);
                    }
                    match super::inspect::inspect_native_process(owner.process.pid) {
                        crate::Observation::Present(current)
                            if current.identity == owner.process
                                && current.executable == owner.executable_path =>
                        {
                            return Err(ControllerError::ActiveOwner);
                        }
                        crate::Observation::Unavailable { .. } => {
                            return Err(ControllerError::IdentityUnavailable);
                        }
                        crate::Observation::Absent | crate::Observation::Present(_) => {}
                    }
                }
                if !daemon_endpoint_absent(&self.state_directory)? {
                    return Err(ControllerError::IdentityUnavailable);
                }
                if !matches!(
                    launchd_status_for_label(&self.manifest.service_label)?,
                    crate::Observation::Absent
                ) {
                    return Err(ControllerError::IdentityUnavailable);
                }
                require_no_process_custody(&self.state_directory)?;
                stopped_fence.ensure_current()?;
                if let Some(owner) = owner {
                    lease.remove_owner_record_if_matches(&owner)?;
                }
                lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
            }
            OperationAction::EnableLogin | OperationAction::DisableLogin => {
                return Err(ControllerError::LoginMutationsDeferred);
            }
            OperationAction::Install => {
                let stopped_fence = StoppedDaemonFence::acquire(&self.state_directory)?;
                require_no_process_custody(&self.state_directory)?;
                let target = operation
                    .target_path
                    .as_deref()
                    .ok_or(ControllerError::InvalidRecord)?;
                if lease.owner_record()?.is_some()
                    || !daemon_endpoint_absent(&self.state_directory)?
                    || !matches!(
                        launchd_status_for_label(&self.manifest.service_label)?,
                        crate::Observation::Absent
                    )
                {
                    return Err(ControllerError::IdentityUnavailable);
                }
                match fs::symlink_metadata(target) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        if lease.disposable_install_record()?.is_some_and(|record| {
                            record.install_operation_id == operation.operation_id
                                || record.bundle_path == target
                        }) {
                            return Err(ControllerError::ReconciliationRequired);
                        }
                        remove_abandoned_install_staging(target, operation.operation_id)?;
                        lease.advance_operation(
                            operation.operation_id,
                            OperationPhase::Reconciled,
                        )?;
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => {
                        let installed = Self::inspect(target, &self.state_directory)?;
                        if operation.source_build_sha256.as_deref()
                            != Some(installed.manifest.fingerprint.as_str())
                            || installed.path != target
                            || installed.state_directory != self.state_directory
                        {
                            return Err(ControllerError::UntrustedFile);
                        }
                        if lease.owner_record()?.is_some()
                            || !daemon_endpoint_absent(&self.state_directory)?
                            || notification_helper_running(target)?
                            || !daemon_endpoint_absent(&self.state_directory)?
                            || !matches!(
                                launchd_status_for_label(&installed.manifest.service_label)?,
                                crate::Observation::Absent
                            )
                        {
                            return Err(ControllerError::IdentityUnavailable);
                        }
                        let metadata = fs::symlink_metadata(target)?;
                        let state_metadata = fs::symlink_metadata(&self.state_directory)?;
                        let parent = fs::symlink_metadata(
                            Path::new(target)
                                .parent()
                                .ok_or(ControllerError::UntrustedDirectory)?,
                        )?;
                        if operation.target_parent_device != Some(parent.dev())
                            || operation.target_parent_inode != Some(parent.ino())
                        {
                            return Err(ControllerError::UntrustedDirectory);
                        }
                        let recovered_pin = DisposableInstallRecord {
                            schema_version: 1,
                            bundle_path: installed.path.clone(),
                            state_directory: installed.state_directory.clone(),
                            state_device: state_metadata.dev(),
                            state_inode: state_metadata.ino(),
                            bundle_identifier: installed.manifest.bundle_identifier.clone(),
                            service_label: installed.manifest.service_label.clone(),
                            manifest_fingerprint: installed.manifest.fingerprint.clone(),
                            bundle_device: metadata.dev(),
                            bundle_inode: metadata.ino(),
                            bundle_parent_device: parent.dev(),
                            bundle_parent_inode: parent.ino(),
                            install_operation_id: operation.operation_id,
                            installed_at_unix_ms: crate::maintenance::now_unix_ms(),
                        };
                        match lease.disposable_install_record()? {
                            Some(existing)
                                if existing.schema_version == recovered_pin.schema_version
                                    && existing.bundle_path == recovered_pin.bundle_path
                                    && existing.state_directory
                                        == recovered_pin.state_directory
                                    && existing.state_device == recovered_pin.state_device
                                    && existing.state_inode == recovered_pin.state_inode
                                    && existing.bundle_identifier
                                        == recovered_pin.bundle_identifier
                                    && existing.service_label == recovered_pin.service_label
                                    && existing.manifest_fingerprint
                                        == recovered_pin.manifest_fingerprint
                                    && existing.bundle_device == recovered_pin.bundle_device
                                    && existing.bundle_inode == recovered_pin.bundle_inode
                                    && existing.bundle_parent_device
                                        == recovered_pin.bundle_parent_device
                                    && existing.bundle_parent_inode
                                        == recovered_pin.bundle_parent_inode
                                    && existing.install_operation_id
                                        == recovered_pin.install_operation_id => {}
                            Some(_) => return Err(ControllerError::ReconciliationRequired),
                            None => lease.write_disposable_install_record(&recovered_pin)?,
                        }
                        if lease.registration_record()?.is_none() {
                            lease.initialize_registration_provenance()?;
                        }
                        lease.advance_operation(
                            operation.operation_id,
                            OperationPhase::Reconciled,
                        )?;
                    }
                }
                stopped_fence.ensure_current()?;
            }
            OperationAction::Uninstall => {
                let stopped_fence = StoppedDaemonFence::acquire(&self.state_directory)?;
                require_no_process_custody(&self.state_directory)?;
                let target = operation
                    .target_path
                    .as_deref()
                    .ok_or(ControllerError::InvalidRecord)?;
                match fs::symlink_metadata(target) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        if lease.owner_record()?.is_some() {
                            return Err(ControllerError::ActiveOwner);
                        }
                        let registration = lease
                            .registration_record()?
                            .ok_or(ControllerError::ReconciliationRequired)?;
                        if !matches!(
                            registration.provenance,
                            RegistrationProvenance::NeverRequested
                                | RegistrationProvenance::Disabled
                        ) || !matches!(
                            smappservice_status(&self.plist_name)?,
                            Some(
                                RegistrationProvenance::NotFound | RegistrationProvenance::Disabled
                            )
                        ) || !matches!(
                            launchd_status_for_label(&self.manifest.service_label)?,
                            crate::Observation::Absent
                        ) {
                            return Err(ControllerError::ReconciliationRequired);
                        }
                        let quarantine = uninstall_quarantine_path(target, operation.operation_id)?;
                        match lease.disposable_install_record()? {
                            Some(pin) => {
                                if pin.bundle_path != target
                                    || pin.state_directory != self.state_directory
                                {
                                    return Err(ControllerError::UntrustedFile);
                                }
                                remove_quarantined_bundle(&quarantine, &pin)?;
                                lease.remove_disposable_install_record(&pin)?;
                            }
                            None if fs::symlink_metadata(&quarantine).is_ok() => {
                                return Err(ControllerError::UntrustedFile);
                            }
                            None => {}
                        }
                        lease.advance_operation(
                            operation.operation_id,
                            OperationPhase::Reconciled,
                        )?;
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) if operation.phase == OperationPhase::Prepared => {
                        let pin = lease
                            .disposable_install_record()?
                            .ok_or(ControllerError::ReconciliationRequired)?;
                        let installed = Self::inspect(target, &self.state_directory)?;
                        if pin.bundle_path != target
                            || pin.state_directory != self.state_directory
                            || pin.manifest_fingerprint != installed.manifest.fingerprint
                            || operation.source_build_sha256.as_deref()
                                != Some(installed.manifest.fingerprint.as_str())
                            || lease.owner_record()?.is_some()
                            || !daemon_endpoint_absent(&self.state_directory)?
                            || notification_helper_running(target)?
                            || !matches!(
                                launchd_status_for_label(&installed.manifest.service_label)?,
                                crate::Observation::Absent
                            )
                        {
                            return Err(ControllerError::ReconciliationRequired);
                        }
                        lease.advance_operation(
                            operation.operation_id,
                            OperationPhase::Reconciled,
                        )?;
                    }
                    Ok(_) => return Err(ControllerError::ReconciliationRequired),
                }
                stopped_fence.ensure_current()?;
            }
        }
        lease
            .read_operation()?
            .ok_or(ControllerError::InvalidRecord)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn reconcile(&self) -> Result<OperationRecord, ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    /// Remove only the verified disposable bundle after login registration is
    /// disabled and daemon custody is confirmed stopped. Mutable daemon state
    /// is retained outside the app bundle for inspection/recovery.
    #[cfg(target_os = "macos")]
    pub fn uninstall_app(&self) -> Result<(), ControllerError> {
        self.require_bundle_cli()?;
        let executor = OperationExecutorLease::acquire(&self.state_directory)?;
        let mut operation = OperationRecord::for_target(
            OperationAction::Uninstall,
            true,
            Some(self.manifest.fingerprint.clone()),
            self.path.clone(),
        );
        let operation_id = operation.operation_id;
        let lease = MaintenanceLease::acquire(&self.state_directory)?;
        lease.require_never_requested_login_authority()?;
        self.verify_install_pin(&lease)?;
        let stopped_fence = StoppedDaemonFence::acquire(&self.state_directory)?;
        if lease.registration_record()?.is_none_or(|record| {
            !matches!(
                record.provenance,
                RegistrationProvenance::NeverRequested | RegistrationProvenance::Disabled
            )
        }) {
            return Err(ControllerError::ReconciliationRequired);
        }
        if !matches!(
            smappservice_status(&self.plist_name)?,
            Some(RegistrationProvenance::Disabled | RegistrationProvenance::NotFound)
        ) {
            return Err(ControllerError::ReconciliationRequired);
        }
        if lease.owner_record()?.is_some()
            || !daemon_endpoint_absent(&self.state_directory)?
            || notification_helper_running(&self.path)?
        {
            return Err(ControllerError::ActiveOwner);
        }
        require_no_process_custody(&self.state_directory)?;
        stopped_fence.ensure_current()?;
        if !matches!(
            launchd_status_for_label(&self.manifest.service_label)?,
            crate::Observation::Absent
        ) {
            return Err(ControllerError::IdentityUnavailable);
        }
        let parent = self
            .path
            .parent()
            .ok_or(ControllerError::UntrustedDirectory)?;
        let parent = fs::canonicalize(parent)?;
        let parent_metadata = fs::symlink_metadata(&parent)?;
        if parent_metadata.uid() != unsafe { libc::geteuid() }
            || !parent_metadata.is_dir()
            || parent_metadata.file_type().is_symlink()
            || parent_metadata.mode() & 0o777 != 0o700
            || !self.path.starts_with(&parent)
            || Self::inspect(&self.path, &self.state_directory)?.manifest != self.manifest
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        let install_record = lease
            .disposable_install_record()?
            .ok_or(ControllerError::ReconciliationRequired)?;
        if parent_metadata.dev() != install_record.bundle_parent_device
            || parent_metadata.ino() != install_record.bundle_parent_inode
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        operation.target_parent_device = Some(parent_metadata.dev());
        operation.target_parent_inode = Some(parent_metadata.ino());
        lease.begin_operation(operation)?;
        lease.advance_operation(operation_id, OperationPhase::RemovalRequested)?;
        let quarantine = uninstall_quarantine_path(&self.path, operation_id)?;
        executor.ensure_current()?;
        let pinned_parent = (
            install_record.bundle_parent_device,
            install_record.bundle_parent_inode,
        );
        stopped_fence.ensure_current()?;
        rename_noreplace(&self.path, &quarantine, pinned_parent, pinned_parent)?;
        let moved = fs::symlink_metadata(&quarantine)?;
        if moved.file_type().is_symlink()
            || moved.dev() != install_record.bundle_device
            || moved.ino() != install_record.bundle_inode
        {
            let _ = rename_noreplace(&quarantine, &self.path, pinned_parent, pinned_parent);
            return Err(ControllerError::UntrustedFile);
        }
        if let Err(error) = remove_tree_nofollow(
            &quarantine,
            Some((install_record.bundle_device, install_record.bundle_inode)),
            pinned_parent,
        ) {
            if quarantine.exists() {
                let _ = rename_noreplace(&quarantine, &self.path, pinned_parent, pinned_parent);
            }
            return Err(error);
        }
        if !lease.remove_disposable_install_record(&install_record)? {
            return Err(ControllerError::ReconciliationRequired);
        }
        lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
        stopped_fence.ensure_current()?;
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn uninstall_app(&self) -> Result<(), ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }
}

#[cfg(target_os = "macos")]
fn smappservice_status(
    plist_name: &str,
) -> Result<Option<RegistrationProvenance>, ControllerError> {
    let plist_name = plist_name.to_owned();
    bounded_native_call(move || Ok(smappservice_status_unbounded(&plist_name))).map(Some)
}

#[cfg(target_os = "macos")]
fn smappservice_status_unbounded(plist_name: &str) -> RegistrationProvenance {
    use objc2_foundation::NSString;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};
    let name = NSString::from_str(plist_name);
    // SAFETY: caller validated the current executable is the exact app bundle
    // and `plist_name` came from its inspected unique disposable descriptor.
    let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
    match unsafe { service.status() } {
        SMAppServiceStatus::NotRegistered => RegistrationProvenance::Disabled,
        SMAppServiceStatus::Enabled => RegistrationProvenance::Enabled,
        SMAppServiceStatus::RequiresApproval => RegistrationProvenance::RequiresApproval,
        SMAppServiceStatus::NotFound => RegistrationProvenance::NotFound,
        _ => RegistrationProvenance::Unknown,
    }
}

#[cfg(target_os = "macos")]
fn native_account_for_uid(uid: u32) -> Result<(String, PathBuf), ControllerError> {
    let mut password = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = vec![0u8; 16 * 1024];
    // SAFETY: `password` and `buffer` are writable for the call, and result is
    // checked before the initialized passwd fields are read.
    let code = unsafe {
        libc::getpwuid_r(
            uid,
            password.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if code != 0 || result.is_null() {
        return Err(ControllerError::IdentityUnavailable);
    }
    // SAFETY: getpwuid_r returned a non-null pointer to the initialized output.
    let password = unsafe { password.assume_init() };
    if password.pw_dir.is_null() || password.pw_name.is_null() {
        return Err(ControllerError::IdentityUnavailable);
    }
    // SAFETY: passwd strings point into the live getpwuid_r buffer.
    let home = unsafe { CStr::from_ptr(password.pw_dir) };
    let username = unsafe { CStr::from_ptr(password.pw_name) }
        .to_str()
        .map_err(|_| ControllerError::IdentityUnavailable)?
        .to_owned();
    Ok((
        username,
        PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())),
    ))
}

#[cfg(target_os = "macos")]
fn native_user_is_admin(username: &str) -> Result<bool, ControllerError> {
    let result = run_captured_bounded(
        "/usr/bin/id",
        &[OsString::from("-Gn"), OsString::from(username)],
    )?;
    if !result.status {
        return Err(ControllerError::IdentityUnavailable);
    }
    let groups = String::from_utf8(result.stdout).map_err(|_| ControllerError::InvalidRecord)?;
    Ok(groups.split_whitespace().any(|group| group == "admin"))
}

#[cfg(target_os = "macos")]
fn native_gui_session_available(uid: u32) -> Result<bool, ControllerError> {
    let domain = format!("gui/{uid}");
    run_bounded(
        "/bin/launchctl",
        &[OsString::from("print"), OsString::from(domain)],
    )
}

fn preflight_stage<T, E>(result: Result<T, E>, stage: &'static str) -> Result<T, ControllerError> {
    result.map_err(|_| ControllerError::PreflightStage { stage })
}

fn bounded_native_call<T, F>(operation: F) -> Result<T, ControllerError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ControllerError> + Send + 'static,
{
    let active = NATIVE_CALL_ACTIVE
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone();
    if active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ControllerError::NativeCallBusy);
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new()
        .name("roost-smappservice".into())
        .spawn(move || {
            struct Release(Arc<AtomicBool>);
            impl Drop for Release {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _release = Release(active);
            let _ = sender.send(operation());
        });
    if let Err(error) = worker {
        NATIVE_CALL_ACTIVE
            .get()
            .expect("native call gate was initialized")
            .store(false, Ordering::Release);
        return Err(error.into());
    }
    match receiver.recv_timeout(NATIVE_CALL_BUDGET) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(ControllerError::NativeCallTimedOut),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(ControllerError::IdentityUnavailable),
    }
}

#[cfg(target_os = "macos")]
fn launchd_domain(label: &str) -> String {
    format!("gui/{}/{}", unsafe { libc::geteuid() }, label)
}

#[cfg(target_os = "macos")]
fn launchd_user_domain() -> String {
    format!("gui/{}", unsafe { libc::geteuid() })
}

#[cfg(target_os = "macos")]
fn job_matches_bundle(job: &crate::LaunchdJob, bundle: &DisposableBundle) -> bool {
    let relative = PathBuf::from("Contents/Helpers/roost-daemon");
    let executable = bundle.path.join(&relative);
    job.label == bundle.manifest.service_label
        && job.domain == launchd_domain(&bundle.manifest.service_label)
        && (job.absolute_program.as_ref() == Some(&executable)
            || job.program == crate::LaunchProgram::BundleRelative(relative))
}

#[cfg(target_os = "macos")]
fn launchd_status_for_label(
    label: &str,
) -> Result<crate::Observation<crate::LaunchdJob>, ControllerError> {
    let domain = launchd_domain(label);
    let captured = run_captured_bounded(
        "/bin/launchctl",
        &[OsString::from("print"), OsString::from(&domain)],
    )?;
    Ok(crate::inspect::classify_launchctl_for_label(
        captured.code,
        &captured.stdout,
        &captured.stderr,
        &domain,
        label,
    ))
}

#[cfg(target_os = "macos")]
fn write_session_launch_plist(
    bundle: &DisposableBundle,
    operation_id: Uuid,
) -> Result<PathBuf, ControllerError> {
    let executable = bundle.path.join("Contents/Helpers/roost-daemon");
    let path = bundle
        .state_directory
        .join(format!("session-{}.plist", operation_id));
    let mut dictionary = plist::Dictionary::new();
    dictionary.insert(
        "Label".into(),
        Value::String(bundle.manifest.service_label.clone()),
    );
    dictionary.insert(
        "Program".into(),
        Value::String(executable.to_string_lossy().into_owned()),
    );
    dictionary.insert(
        "ProgramArguments".into(),
        Value::Array(
            [
                executable.to_string_lossy().into_owned(),
                "--state-dir".to_owned(),
                bundle.state_directory.to_string_lossy().into_owned(),
                "--service-operation".to_owned(),
                operation_id.to_string(),
            ]
            .into_iter()
            .map(Value::String)
            .collect(),
        ),
    );
    dictionary.insert("RunAtLoad".into(), Value::Boolean(true));
    // Keep one operation-scoped launch diagnostic in the already-private
    // disposable state directory. The unique session job has no KeepAlive, so
    // this cannot become an unbounded logging sink or retry loop.
    dictionary.insert(
        "StandardErrorPath".into(),
        Value::String(
            bundle
                .state_directory
                .join(format!("session-{operation_id}.stderr"))
                .to_string_lossy()
                .into_owned(),
        ),
    );
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(&path)?;
    plist::to_writer_xml(&mut file, &Value::Dictionary(dictionary))
        .map_err(|_| ControllerError::InvalidRecord)?;
    file.sync_all()?;
    Ok(path)
}

#[cfg(target_os = "macos")]
fn remove_session_launch_plist(
    state_directory: &Path,
    operation_id: Uuid,
) -> Result<(), ControllerError> {
    let path = state_directory.join(format!("session-{operation_id}.plist"));
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(metadata)
            if metadata.is_file()
                && !metadata.file_type().is_symlink()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o777 == 0o600
                && metadata.nlink() == 1 =>
        {
            fs::remove_file(path)?;
            Ok(())
        }
        Ok(_) => Err(ControllerError::UntrustedFile),
    }
}

#[cfg(target_os = "macos")]
fn daemon_ipc_matches(state_directory: &Path, owner: &crate::DaemonOwnerRecord) -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    runtime.block_on(async {
        let Ok(mut client) = roost_ipc::Client::connect(state_directory).await else {
            return false;
        };
        let Ok(status) = client.status().await else {
            return false;
        };
        status.pid == owner.process.pid
            && status.daemon_instance_id == Some(owner.daemon_instance_id)
    })
}

fn acquire_lease_until_available(
    state_directory: &Path,
    timeout: Duration,
) -> Result<MaintenanceLease, ControllerError> {
    let deadline = Instant::now() + timeout;
    loop {
        match MaintenanceLease::acquire(state_directory) {
            Ok(lease) => return Ok(lease),
            Err(ControllerError::Busy) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error),
        }
    }
}

fn daemon_lock_is_held(state_dir: &Path) -> Result<bool, ControllerError> {
    let path = state_dir.join("daemon.lock");
    let file = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(ControllerError::UntrustedFile);
    }
    // SAFETY: the descriptor is a validated, private daemon lock file.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        Ok(false)
    } else if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
        Ok(true)
    } else {
        Err(io::Error::last_os_error().into())
    }
}

fn daemon_lock_matches_owner(
    state_dir: &Path,
    owner: &crate::DaemonOwnerRecord,
    expected_held: bool,
) -> Result<bool, ControllerError> {
    let path = state_dir.join("daemon.lock");
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
        || metadata.dev() != owner.singleton_lock_device
        || metadata.ino() != owner.singleton_lock_inode
    {
        return Ok(false);
    }
    // SAFETY: this is the private lock inode named by the exact daemon owner.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        Ok(!expected_held)
    } else if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
        Ok(expected_held)
    } else {
        Err(io::Error::last_os_error().into())
    }
}

fn daemon_endpoint_absent(state_dir: &Path) -> Result<bool, ControllerError> {
    let path = state_dir.join(roost_ipc::endpoint::SOCKET_NAME);
    match roost_ipc::endpoint::owned_socket(&path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// Fail closed when persisted worker/scheduler leases still claim process
/// custody, even if the daemon owner and IPC endpoint have disappeared.
fn require_no_process_custody(state_dir: &Path) -> Result<(), ControllerError> {
    let path = state_dir.join("roost.sqlite3");
    let before = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != unsafe { libc::geteuid() }
        || before.mode() & 0o777 != 0o600
        || before.nlink() != 1
    {
        return Err(ControllerError::UntrustedFile);
    }
    let store = roost_store::Store::open_without_busy_wait(&path)
        .map_err(|_| ControllerError::IdentityUnavailable)?;
    let unresolved = store
        .has_unresolved_process_leases()
        .map_err(|_| ControllerError::IdentityUnavailable)?;
    let after = fs::symlink_metadata(&path)?;
    if after.file_type().is_symlink() || after.dev() != before.dev() || after.ino() != before.ino()
    {
        return Err(ControllerError::UntrustedFile);
    }
    if unresolved {
        return Err(ControllerError::ActiveOwner);
    }
    Ok(())
}

/// Read existing process-custody rows without opening SQLite read-write,
/// applying migrations, recovering a journal, or allowing SQLite to create
/// sidecars. WAL/journal states are rejected because this preflight has no
/// authority to coordinate or recover them.
fn inspect_no_process_custody_read_only(state_dir: &Path) -> Result<(), ControllerError> {
    let state_metadata = fs::symlink_metadata(state_dir)?;
    if state_metadata.file_type().is_symlink()
        || !state_metadata.is_dir()
        || state_metadata.uid() != unsafe { libc::geteuid() }
        || state_metadata.mode() & 0o777 != 0o700
    {
        return Err(ControllerError::UntrustedDirectory);
    }
    let path = state_dir.join("roost.sqlite3");
    let before = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            for suffix in ["-journal", "-wal", "-shm"] {
                if fs::symlink_metadata(state_dir.join(format!("roost.sqlite3{suffix}"))).is_ok() {
                    return Err(ControllerError::UntrustedFile);
                }
            }
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != unsafe { libc::geteuid() }
        || before.mode() & 0o777 != 0o600
        || before.nlink() != 1
    {
        return Err(ControllerError::UntrustedFile);
    }
    for suffix in ["-journal", "-wal", "-shm"] {
        if fs::symlink_metadata(state_dir.join(format!("roost.sqlite3{suffix}"))).is_ok() {
            return Err(ControllerError::IdentityUnavailable);
        }
    }
    let mut header = [0u8; 20];
    File::open(&path)?.read_exact(&mut header)?;
    if &header[..16] != b"SQLite format 3\0" || header[18] != 1 || header[19] != 1 {
        return Err(ControllerError::IdentityUnavailable);
    }
    let entries_before = state_entry_names(state_dir)?;
    let store = roost_store::Store::open_read_only(&path)
        .map_err(|_| ControllerError::IdentityUnavailable)?;
    let unresolved = store
        .has_unresolved_process_leases()
        .map_err(|_| ControllerError::IdentityUnavailable)?;
    drop(store);
    let after = fs::symlink_metadata(&path)?;
    if after.file_type().is_symlink()
        || after.dev() != before.dev()
        || after.ino() != before.ino()
        || after.len() != before.len()
        || after.mtime() != before.mtime()
        || after.mtime_nsec() != before.mtime_nsec()
        || state_entry_names(state_dir)? != entries_before
    {
        return Err(ControllerError::UntrustedFile);
    }
    if unresolved {
        return Err(ControllerError::ActiveOwner);
    }
    Ok(())
}

fn state_entry_names(state_dir: &Path) -> Result<Vec<OsString>, ControllerError> {
    let mut names = fs::read_dir(state_dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    Ok(names)
}

#[cfg(target_os = "macos")]
fn notification_helper_running(bundle: &Path) -> Result<bool, ControllerError> {
    let output = run_captured_bounded(
        "/usr/bin/pgrep",
        &[
            OsString::from("-x"),
            OsString::from("RoostNotificationHelper"),
        ],
    )?;
    if output.code == Some(1) && output.stdout.is_empty() {
        return Ok(false);
    }
    if output.code != Some(0) {
        return Err(ControllerError::IdentityUnavailable);
    }
    let expected = bundle.join(
        "Contents/Library/LoginItems/Roost Notifications.app/Contents/MacOS/RoostNotificationHelper",
    );
    let text = std::str::from_utf8(&output.stdout).map_err(|_| ControllerError::InvalidRecord)?;
    for line in text.lines() {
        let pid = line
            .trim()
            .parse::<u32>()
            .map_err(|_| ControllerError::InvalidRecord)?;
        match super::inspect::inspect_native_process(pid) {
            crate::Observation::Present(process) if process.executable == expected => {
                return Ok(true);
            }
            crate::Observation::Present(_) | crate::Observation::Absent => {}
            crate::Observation::Unavailable { .. } => {
                return Err(ControllerError::IdentityUnavailable);
            }
        }
    }
    Ok(false)
}

fn validate_install_destination(
    source_bundle: &Path,
    state_directory: &Path,
    destination: &Path,
) -> Result<PathBuf, ControllerError> {
    let parent = destination
        .parent()
        .ok_or(ControllerError::UntrustedDirectory)?;
    let original_parent = fs::symlink_metadata(parent)?;
    if original_parent.file_type().is_symlink() || !original_parent.is_dir() {
        return Err(ControllerError::UntrustedDirectory);
    }
    let parent = fs::canonicalize(parent)?;
    let temp = fs::canonicalize(std::env::temp_dir())?;
    let metadata = fs::symlink_metadata(&parent)?;
    if state_directory.parent() != Some(temp.as_path())
        || !parent.starts_with(&temp)
        || parent == temp
        || parent.starts_with(source_bundle)
        || source_bundle.starts_with(&parent)
        || parent.starts_with(state_directory)
        || state_directory.starts_with(&parent)
        || !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o777 != 0o700
    {
        return Err(ControllerError::UntrustedDirectory);
    }
    if destination.file_name() != Some(std::ffi::OsStr::new("Roost.app")) {
        return Err(ControllerError::UntrustedDirectory);
    }
    let target = parent.join("Roost.app");
    match fs::symlink_metadata(&target) {
        Ok(_) => Err(ControllerError::UntrustedDirectory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(target),
        Err(error) => Err(error.into()),
    }
}

#[cfg(target_os = "macos")]
fn install_staging_path(target: &Path, operation_id: Uuid) -> Result<PathBuf, ControllerError> {
    let parent = target.parent().ok_or(ControllerError::UntrustedDirectory)?;
    let parent = fs::canonicalize(parent)?;
    Ok(parent.join(format!(".roost-install-{operation_id}")))
}

#[cfg(target_os = "macos")]
fn uninstall_quarantine_path(
    target: &Path,
    operation_id: Uuid,
) -> Result<PathBuf, ControllerError> {
    let parent = target.parent().ok_or(ControllerError::UntrustedDirectory)?;
    let parent = fs::canonicalize(parent)?;
    Ok(parent.join(format!(".roost-uninstall-{operation_id}")))
}

#[cfg(target_os = "macos")]
fn remove_quarantined_bundle(
    quarantine: &Path,
    install: &DisposableInstallRecord,
) -> Result<(), ControllerError> {
    match fs::symlink_metadata(quarantine) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(metadata)
            if metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.dev() == install.bundle_device
                && metadata.ino() == install.bundle_inode =>
        {
            remove_tree_nofollow(
                quarantine,
                Some((install.bundle_device, install.bundle_inode)),
                (install.bundle_parent_device, install.bundle_parent_inode),
            )
        }
        Ok(_) => Err(ControllerError::UntrustedFile),
    }
}

#[cfg(target_os = "macos")]
fn remove_abandoned_install_staging(
    target: &Path,
    operation_id: Uuid,
) -> Result<(), ControllerError> {
    let path = install_staging_path(target, operation_id)?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        // A leftover stage has no durable inode pin. Keep it for explicit
        // inspection instead of deleting an object whose ownership cannot be
        // tied to the interrupted operation.
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            let _ = metadata;
            Err(ControllerError::ReconciliationRequired)
        }
        Ok(_) => Err(ControllerError::UntrustedDirectory),
    }
}

fn reject_symlink_components(path: &Path) -> Result<(), ControllerError> {
    if !path.is_absolute() {
        return Err(ControllerError::UntrustedDirectory);
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::RootDir => current.push("/"),
            std::path::Component::Normal(part) => {
                current.push(part);
                let metadata = fs::symlink_metadata(&current)?;
                if metadata.file_type().is_symlink() {
                    return Err(ControllerError::UntrustedDirectory);
                }
            }
            std::path::Component::CurDir => {}
            _ => return Err(ControllerError::UntrustedDirectory),
        }
    }
    Ok(())
}

fn validate_disposable_descriptor(
    value: &Value,
    expected_label: &str,
    state_directory: &Path,
) -> Result<(), ControllerError> {
    let dict = value
        .as_dictionary()
        .ok_or(ControllerError::InvalidRecord)?;
    let allowed = ["Label", "BundleProgram", "ProgramArguments", "RunAtLoad"];
    if dict.keys().any(|key| !allowed.contains(&key.as_str()))
        || dict.len() != allowed.len()
        || dict.get("Label").and_then(Value::as_string) != Some(expected_label)
        || dict.get("BundleProgram").and_then(Value::as_string)
            != Some("Contents/Helpers/roost-daemon")
        || dict.get("RunAtLoad").and_then(Value::as_boolean) != Some(true)
    {
        return Err(ControllerError::InvalidRecord);
    }
    let args = dict
        .get("ProgramArguments")
        .and_then(Value::as_array)
        .ok_or(ControllerError::InvalidRecord)?;
    let expected = [
        "Contents/Helpers/roost-daemon".to_owned(),
        "--state-dir".to_owned(),
        state_directory.to_string_lossy().into_owned(),
        "--startup-source".to_owned(),
        "login-agent".to_owned(),
    ];
    if args.len() != expected.len()
        || args
            .iter()
            .zip(expected)
            .any(|(value, expected)| value.as_string() != Some(&expected))
    {
        return Err(ControllerError::InvalidRecord);
    }
    Ok(())
}

fn build_manifest(
    bundle: &Path,
    bundle_identifier: &str,
    service_label: &str,
) -> Result<BundleManifest, ControllerError> {
    let mut files = BTreeMap::new();
    let mut total_bytes = 0_u64;
    let mut entries = 0;
    hash_bundle_directory(
        bundle,
        bundle,
        &mut files,
        &mut total_bytes,
        &mut entries,
        0,
    )?;
    if files.is_empty() || files.len() > MAX_BUNDLE_FILES || total_bytes > MAX_BUNDLE_BYTES {
        return Err(ControllerError::InvalidRecord);
    }
    if !files.contains_key("Contents/Info.plist")
        || !files.contains_key("Contents/MacOS/roost-desktop")
        || !files.contains_key("Contents/Helpers/roost")
        || !files.contains_key("Contents/Helpers/roost-daemon")
        || !files.contains_key(&format!(
            "Contents/Library/LaunchAgents/{service_label}.plist"
        ))
    {
        return Err(ControllerError::InvalidRecord);
    }
    let mut hash = Sha256::new();
    hash.update(bundle_identifier.as_bytes());
    hash.update(service_label.as_bytes());
    for (path, digest) in &files {
        hash.update(path.as_bytes());
        hash.update(digest.as_bytes());
    }
    Ok(BundleManifest {
        bundle_identifier: bundle_identifier.to_owned(),
        service_label: service_label.to_owned(),
        files,
        fingerprint: format!("{:x}", hash.finalize()),
    })
}

fn hash_bundle_directory(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<String, String>,
    total_bytes: &mut u64,
    entries: &mut usize,
    depth: usize,
) -> Result<(), ControllerError> {
    if depth > MAX_BUNDLE_DEPTH {
        return Err(ControllerError::InvalidRecord);
    }
    for entry in fs::read_dir(directory)? {
        *entries += 1;
        if *entries > MAX_BUNDLE_ENTRIES {
            return Err(ControllerError::InvalidRecord);
        }
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(ControllerError::UntrustedFile);
        }
        if metadata.is_dir() {
            if metadata.uid() != unsafe { libc::geteuid() } {
                return Err(ControllerError::UntrustedDirectory);
            }
            hash_bundle_directory(root, &path, files, total_bytes, entries, depth + 1)?;
            continue;
        }
        if !metadata.is_file() || files.len() >= MAX_BUNDLE_FILES {
            return Err(ControllerError::InvalidRecord);
        }
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(ControllerError::UntrustedFile);
        }
        *total_bytes = total_bytes
            .checked_add(metadata.len())
            .filter(|bytes| *bytes <= MAX_BUNDLE_BYTES)
            .ok_or(ControllerError::InvalidRecord)?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| ControllerError::UntrustedFile)?
            .to_str()
            .ok_or(ControllerError::InvalidRecord)?
            .to_owned();
        files.insert(relative, sha256(&path)?);
    }
    Ok(())
}

fn sha256(path: &Path) -> Result<String, ControllerError> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn verify_adhoc_signature(bundle: &Path) -> Result<(), ControllerError> {
    let result = run_bounded(
        "/usr/bin/codesign",
        &[
            "--verify",
            "--strict",
            "--deep",
            bundle.to_str().ok_or(ControllerError::InvalidRecord)?,
        ]
        .into_iter()
        .map(OsString::from)
        .collect::<Vec<_>>(),
    )?;
    if !result {
        return Err(ControllerError::UntrustedFile);
    }
    // `codesign -dv` writes the signature classification to stderr.
    let detail = run_captured_bounded(
        "/usr/bin/codesign",
        &[
            "-dv",
            "--verbose=2",
            bundle.to_str().ok_or(ControllerError::InvalidRecord)?,
        ]
        .into_iter()
        .map(OsString::from)
        .collect::<Vec<_>>(),
    )?;
    let output = String::from_utf8_lossy(&detail.stderr);
    if !detail.status
        || !output.lines().any(|line| line == "Signature=adhoc")
        || !output.lines().any(|line| line == "TeamIdentifier=not set")
    {
        return Err(ControllerError::UntrustedFile);
    }
    Ok(())
}

fn run_bounded(program: &str, arguments: &[OsString]) -> Result<bool, ControllerError> {
    run_bounded_inner(program, arguments, None, COMMAND_BUDGET)
}

fn run_bounded_with_executor(
    program: &str,
    arguments: &[OsString],
    executor: &OperationExecutorLease,
) -> Result<bool, ControllerError> {
    run_bounded_inner(
        program,
        arguments,
        Some(executor.inherited_fd()),
        COMMAND_BUDGET,
    )
}

fn run_bounded_inner(
    program: &str,
    arguments: &[OsString],
    inherited_executor_fd: Option<i32>,
    budget: Duration,
) -> Result<bool, ControllerError> {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(fd) = inherited_executor_fd {
        // SAFETY: the child-side hook only clears FD_CLOEXEC on the one open,
        // validated executor-lock descriptor. It performs only fcntl calls
        // between fork and exec; the descriptor keeps the flock alive if its
        // parent controller is interrupted while the bounded child is active.
        unsafe {
            command.pre_exec(move || {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags == -1 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + budget;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(child.wait()?.success());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ControllerError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "bounded bundle operation timed out",
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct CapturedCommand {
    status: bool,
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_captured_bounded(
    program: &str,
    arguments: &[OsString],
) -> Result<CapturedCommand, ControllerError> {
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or(ControllerError::InvalidRecord)?;
    let stderr = child.stderr.take().ok_or(ControllerError::InvalidRecord)?;
    let out_task = std::thread::spawn(move || read_limited(stdout));
    let err_task = std::thread::spawn(move || read_limited(stderr));
    let deadline = Instant::now() + COMMAND_BUDGET;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_task.join();
            let _ = err_task.join();
            return Err(ControllerError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "bounded signature inspection timed out",
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = out_task
        .join()
        .map_err(|_| ControllerError::InvalidRecord)??;
    let stderr = err_task
        .join()
        .map_err(|_| ControllerError::InvalidRecord)??;
    Ok(CapturedCommand {
        status: status.success(),
        code: status.code(),
        stdout,
        stderr,
    })
}

#[cfg(target_os = "macos")]
fn rename_noreplace(
    source: &Path,
    destination: &Path,
    expected_source_parent: (u64, u64),
    expected_destination_parent: (u64, u64),
) -> Result<(), ControllerError> {
    let source_parent =
        fs::canonicalize(source.parent().ok_or(ControllerError::UntrustedDirectory)?)?;
    let destination_parent = fs::canonicalize(
        destination
            .parent()
            .ok_or(ControllerError::UntrustedDirectory)?,
    )?;
    let source_name = CString::new(
        source
            .file_name()
            .ok_or(ControllerError::UntrustedDirectory)?
            .as_bytes(),
    )
    .map_err(|_| ControllerError::InvalidRecord)?;
    let destination_name = CString::new(
        destination
            .file_name()
            .ok_or(ControllerError::UntrustedDirectory)?
            .as_bytes(),
    )
    .map_err(|_| ControllerError::InvalidRecord)?;
    let source_parent = open_directory_nofollow(&source_parent)?;
    let destination_parent = open_directory_nofollow(&destination_parent)?;
    let source_parent_metadata = source_parent.metadata()?;
    if source_parent_metadata.dev() != expected_source_parent.0
        || source_parent_metadata.ino() != expected_source_parent.1
    {
        return Err(ControllerError::UntrustedDirectory);
    }
    let destination_parent_metadata = destination_parent.metadata()?;
    if destination_parent_metadata.dev() != expected_destination_parent.0
        || destination_parent_metadata.ino() != expected_destination_parent.1
    {
        return Err(ControllerError::UntrustedDirectory);
    }
    // SAFETY: names are single path components and both parent descriptors
    // refer to opened directories. RENAME_EXCL prevents destination clobber.
    let result = unsafe {
        libc::renameatx_np(
            source_parent.as_raw_fd(),
            source_name.as_ptr(),
            destination_parent.as_raw_fd(),
            destination_name.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error().into())
    }
}

fn open_directory_nofollow(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory path must be absolute",
        ));
    }
    let root = CString::new("/").expect("static path has no NUL");
    // SAFETY: root is a static NUL-terminated path.
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is newly returned by open and ownership moves into File.
    let mut directory = unsafe { File::from_raw_fd(fd) };
    for component in path.components() {
        let std::path::Component::Normal(part) = component else {
            if matches!(component, std::path::Component::RootDir) {
                continue;
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory path contains an unsupported component",
            ));
        };
        let name = CString::new(part.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
        // SAFETY: `name` is one component, and the parent descriptor remains
        // open for the duration of openat. O_NOFOLLOW rejects symlink hops.
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is a fresh descriptor returned by openat.
        directory = unsafe { File::from_raw_fd(fd) };
    }
    Ok(directory)
}

fn remove_empty_directory_nofollow(
    path: &Path,
    expected: (u64, u64),
    expected_parent: (u64, u64),
) -> Result<(), ControllerError> {
    let parent = fs::canonicalize(path.parent().ok_or(ControllerError::UntrustedDirectory)?)?;
    let name = CString::new(
        path.file_name()
            .ok_or(ControllerError::UntrustedDirectory)?
            .as_bytes(),
    )
    .map_err(|_| ControllerError::InvalidRecord)?;
    let parent = open_directory_nofollow(&parent)?;
    let parent_metadata = parent.metadata()?;
    if parent_metadata.dev() != expected_parent.0 || parent_metadata.ino() != expected_parent.1 {
        return Err(ControllerError::UntrustedDirectory);
    }
    let metadata = fstatat_nofollow(parent.as_raw_fd(), &name)?;
    if metadata.dev() != expected.0 || metadata.ino() != expected.1 || !metadata.is_dir() {
        return Err(ControllerError::UntrustedDirectory);
    }
    // SAFETY: parent fd and one-component name are valid; AT_REMOVEDIR will
    // fail if the staging directory is no longer empty.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn remove_tree_nofollow(
    path: &Path,
    expected: Option<(u64, u64)>,
    expected_parent: (u64, u64),
) -> Result<(), ControllerError> {
    let parent = fs::canonicalize(path.parent().ok_or(ControllerError::UntrustedDirectory)?)?;
    let name = CString::new(
        path.file_name()
            .ok_or(ControllerError::UntrustedDirectory)?
            .as_bytes(),
    )
    .map_err(|_| ControllerError::InvalidRecord)?;
    let parent = open_directory_nofollow(&parent)?;
    let parent_metadata = parent.metadata()?;
    if parent_metadata.dev() != expected_parent.0 || parent_metadata.ino() != expected_parent.1 {
        return Err(ControllerError::UntrustedDirectory);
    }
    remove_tree_at(parent.as_raw_fd(), &name, expected)
}

fn fstatat_nofollow(parent: i32, name: &CStr) -> Result<fs::Metadata, ControllerError> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: stat is writable and name is NUL-terminated; AT_SYMLINK_NOFOLLOW
    // ensures the metadata describes the directory entry itself.
    if unsafe {
        libc::fstatat(
            parent,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == -1
    {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: fstatat succeeded and initialized the stat structure.
    let stat = unsafe { stat.assume_init() };
    let file_type = stat.st_mode & libc::S_IFMT;
    if file_type != libc::S_IFDIR && file_type != libc::S_IFREG {
        return Err(ControllerError::UntrustedFile);
    }
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: `fd` is freshly returned by openat.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    if metadata.dev() != stat.st_dev as u64 || metadata.ino() != stat.st_ino {
        return Err(ControllerError::UntrustedFile);
    }
    Ok(metadata)
}

fn remove_tree_at(
    parent: i32,
    name: &CStr,
    expected: Option<(u64, u64)>,
) -> Result<(), ControllerError> {
    let metadata = fstatat_nofollow(parent, name)?;
    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(ControllerError::UntrustedDirectory);
    }
    if expected.is_some_and(|(device, inode)| metadata.dev() != device || metadata.ino() != inode) {
        return Err(ControllerError::UntrustedDirectory);
    }
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: fd is a fresh directory descriptor returned by openat.
    let directory = unsafe { File::from_raw_fd(fd) };
    let opened = directory.metadata()?;
    if opened.dev() != metadata.dev() || opened.ino() != metadata.ino() {
        return Err(ControllerError::UntrustedDirectory);
    }
    remove_directory_contents(&directory)?;
    // Recheck the exact entry before unlinking it from its parent.
    let current = fstatat_nofollow(parent, name)?;
    if current.dev() != metadata.dev() || current.ino() != metadata.ino() {
        return Err(ControllerError::UntrustedDirectory);
    }
    // SAFETY: parent fd and one-component name are valid; the exact directory
    // identity was revalidated, and AT_REMOVEDIR never follows a symlink.
    if unsafe { libc::unlinkat(parent, name.as_ptr(), libc::AT_REMOVEDIR) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(test)]
mod safe_removal_tests {
    use super::*;

    #[test]
    fn descriptor_relative_removal_deletes_only_the_pinned_tree() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Roost.app");
        fs::create_dir_all(bundle.join("Contents/Helpers")).unwrap();
        fs::write(bundle.join("Contents/Helpers/roost"), b"fixture").unwrap();
        let metadata = fs::symlink_metadata(&bundle).unwrap();

        let parent = fs::symlink_metadata(root.path()).unwrap();
        remove_tree_nofollow(
            &bundle,
            Some((metadata.dev(), metadata.ino())),
            (parent.dev(), parent.ino()),
        )
        .unwrap();
        assert!(!bundle.exists());
    }

    #[test]
    fn descriptor_relative_removal_rejects_a_replaced_or_symlink_root() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Roost.app");
        fs::create_dir(&bundle).unwrap();
        fs::write(bundle.join("owned"), b"preserve").unwrap();
        let metadata = fs::symlink_metadata(&bundle).unwrap();
        let wrong_inode = metadata.ino().wrapping_add(1);
        let parent = fs::symlink_metadata(root.path()).unwrap();
        let parent_id = (parent.dev(), parent.ino());
        assert!(
            remove_tree_nofollow(&bundle, Some((metadata.dev(), wrong_inode)), parent_id).is_err()
        );
        assert_eq!(fs::read(bundle.join("owned")).unwrap(), b"preserve");

        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("owned"), b"preserve outside").unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&outside, &alias).unwrap();
        assert!(remove_tree_nofollow(&alias, None, parent_id).is_err());
        assert_eq!(
            fs::read(outside.join("owned")).unwrap(),
            b"preserve outside"
        );
    }
}

fn remove_directory_contents(directory: &File) -> Result<(), ControllerError> {
    let duplicate = unsafe { libc::dup(directory.as_raw_fd()) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: dup returned a descriptor suitable for fdopendir; ownership is
    // transferred to DIR and closed by closedir below.
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        unsafe { libc::close(duplicate) };
        return Err(io::Error::last_os_error().into());
    }
    let mut entries = Vec::<CString>::new();
    loop {
        // SAFETY: stream remains open and readdir returns an entry valid until
        // the next call. Copy names before continuing.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            entries
                .push(CString::new(name.to_bytes()).map_err(|_| ControllerError::InvalidRecord)?);
        }
    }
    unsafe { libc::closedir(stream) };
    let mut sorted = entries;
    sorted.sort();
    for name in sorted {
        let metadata = fstatat_nofollow(directory.as_raw_fd(), &name)?;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(ControllerError::UntrustedFile);
        }
        if metadata.is_dir() {
            remove_tree_at(
                directory.as_raw_fd(),
                &name,
                Some((metadata.dev(), metadata.ino())),
            )?;
        } else {
            // SAFETY: unlinkat removes this directory entry without following
            // a symlink. The private app tree was verified before quarantine.
            if unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) } == -1 {
                return Err(io::Error::last_os_error().into());
            }
        }
    }
    Ok(())
}

fn read_limited(input: impl Read) -> Result<Vec<u8>, io::Error> {
    let mut bytes = Vec::new();
    input
        .take((MAX_TOOL_OUTPUT + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_TOOL_OUTPUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "signature tool output exceeded limit",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};

    use super::*;

    #[test]
    fn status_only_command_discards_output_larger_than_capture_limit() {
        let large_output = "x".repeat(MAX_TOOL_OUTPUT + 1024);
        let status = run_bounded(
            "/usr/bin/printf",
            &[OsString::from("%s"), OsString::from(large_output)],
        )
        .unwrap();

        assert!(status);
    }

    #[test]
    fn status_only_command_distinguishes_nonzero_unavailable_and_timeout() {
        assert!(!run_bounded("/usr/bin/false", &[]).unwrap());
        assert!(matches!(
            run_bounded("/roost-test-command-does-not-exist", &[]),
            Err(ControllerError::Io(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        assert!(matches!(
            run_bounded_inner(
                "/bin/sleep",
                &[OsString::from("2")],
                None,
                Duration::from_millis(50),
            ),
            Err(ControllerError::Io(error)) if error.kind() == io::ErrorKind::TimedOut
        ));
    }

    #[test]
    fn parsed_output_overflow_remains_a_fail_closed_error() {
        let input = vec![b'x'; MAX_TOOL_OUTPUT + 1];
        let error = read_limited(std::io::Cursor::new(input)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn preflight_stage_errors_are_specific_and_do_not_echo_source_details() {
        let error = preflight_stage::<(), _>(
            Err(ControllerError::Io(io::Error::other(
                "private machine path",
            ))),
            "GUI session availability observation",
        )
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "login preflight could not complete GUI session availability observation"
        );
        assert!(!error.to_string().contains("private machine path"));
    }

    #[cfg(feature = "m6-disposable-controller")]
    #[test]
    fn readonly_custody_inspection_leaves_database_and_directory_entries_unchanged() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let state = fs::canonicalize(root.path()).unwrap();
        let database = state.join("roost.sqlite3");
        roost_store::Store::initialize(&database).unwrap();
        fs::set_permissions(&database, fs::Permissions::from_mode(0o600)).unwrap();
        let before_bytes = fs::read(&database).unwrap();
        let before_names = state_entry_names(&state).unwrap();
        let before_metadata = fs::symlink_metadata(&database).unwrap();

        inspect_no_process_custody_read_only(&state).unwrap();

        let after_metadata = fs::symlink_metadata(&database).unwrap();
        assert_eq!(fs::read(&database).unwrap(), before_bytes);
        assert_eq!(state_entry_names(&state).unwrap(), before_names);
        assert_eq!(after_metadata.dev(), before_metadata.dev());
        assert_eq!(after_metadata.ino(), before_metadata.ino());
        assert_eq!(after_metadata.len(), before_metadata.len());
        assert_eq!(after_metadata.mtime(), before_metadata.mtime());
        assert_eq!(after_metadata.mtime_nsec(), before_metadata.mtime_nsec());
    }

    #[cfg(feature = "m6-disposable-controller")]
    #[test]
    fn readonly_custody_inspection_refuses_journal_sidecars_without_touching_them() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let state = fs::canonicalize(root.path()).unwrap();
        let database = state.join("roost.sqlite3");
        roost_store::Store::initialize(&database).unwrap();
        fs::set_permissions(&database, fs::Permissions::from_mode(0o600)).unwrap();
        let wal = state.join("roost.sqlite3-wal");
        fs::write(&wal, b"fixture sidecar").unwrap();
        fs::set_permissions(&wal, fs::Permissions::from_mode(0o600)).unwrap();
        let before_names = state_entry_names(&state).unwrap();
        let before_database = fs::read(&database).unwrap();
        let before_wal = fs::read(&wal).unwrap();

        assert!(matches!(
            inspect_no_process_custody_read_only(&state),
            Err(ControllerError::IdentityUnavailable)
        ));
        assert_eq!(state_entry_names(&state).unwrap(), before_names);
        assert_eq!(fs::read(&database).unwrap(), before_database);
        assert_eq!(fs::read(&wal).unwrap(), before_wal);
    }

    #[test]
    fn stopped_singleton_fence_blocks_a_live_lock_and_pins_an_unlocked_inode() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let state = fs::canonicalize(root.path()).unwrap();
        let absent = StoppedDaemonFence::acquire(&state).unwrap();
        let daemon_lock = state.join("daemon.lock");
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&daemon_lock)
            .unwrap();
        assert!(matches!(
            absent.ensure_current(),
            Err(ControllerError::UntrustedFile)
        ));
        assert_eq!(
            unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert!(matches!(
            StoppedDaemonFence::acquire(&state),
            Err(ControllerError::ActiveOwner)
        ));
        drop(held);
        let stopped = StoppedDaemonFence::acquire(&state).unwrap();
        stopped.ensure_current().unwrap();
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&daemon_lock)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(contender.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            -1
        );
        drop(stopped);
        // Dropping the RAII guard releases its descriptor-held flock.
    }

    #[test]
    fn stopped_fence_keeps_the_exact_stale_owner_lock_inode_custodied() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let state = fs::canonicalize(root.path()).unwrap();
        let singleton_path = state.join("daemon.lock");
        let singleton = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&singleton_path)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(singleton.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let owner = crate::DaemonOwnerRecord::current(
            Uuid::new_v4(),
            &singleton,
            Some(Uuid::new_v4()),
            StartupSource::SessionController,
        )
        .unwrap();
        drop(singleton);

        let stopped = StoppedDaemonFence::acquire(&state).unwrap();
        assert!(stopped.matches_owner(&owner));
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&singleton_path)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(contender.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            -1
        );
    }

    #[test]
    fn unresolved_persisted_worker_custody_blocks_destructive_work() {
        use roost_core::{
            CodeRestartPolicy, CrashRestartPolicy, Revision, WorkerProfile, WorkerProfileId,
            worker_runtime::{ProcessLease, WorkerLeaseState},
        };

        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root_path = fs::canonicalize(root.path()).unwrap();
        let state = root_path.join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let project_root = root.path().join("laravel");
        fs::create_dir(&project_root).unwrap();
        fs::write(project_root.join("artisan"), "<?php\n").unwrap();
        let project = roost_core::Project::register(&project_root).unwrap();
        let database = state.join("roost.sqlite3");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&database)
            .unwrap();
        roost_store::Store::initialize(&database).unwrap();
        let store = roost_store::Store::open(&database).unwrap();
        store.create_project(&project).unwrap();
        let profile = WorkerProfile {
            id: WorkerProfileId(Uuid::new_v4()),
            project_id: project.id,
            name: "custody-test".into(),
            connection: "database".into(),
            queues: vec!["default".into()],
            desired_instances: 1,
            sleep_seconds: 3,
            tries: 1,
            timeout_seconds: 60,
            graceful_stop_seconds: 1,
            crash_restart: CrashRestartPolicy::Never,
            code_restart: CodeRestartPolicy::Never,
            notifications: false,
            enabled: true,
            revision: Revision(1),
        };
        store.create_worker_profile(&profile).unwrap();
        store
            .reserve_process(&ProcessLease {
                id: Uuid::new_v4(),
                project_id: project.id,
                profile_id: profile.id,
                slot: 0,
                state: WorkerLeaseState::Reserved,
            })
            .unwrap();

        assert!(matches!(
            require_no_process_custody(&state),
            Err(ControllerError::ActiveOwner)
        ));
        assert!(
            roost_store::Store::open(&database)
                .unwrap()
                .has_unresolved_process_leases()
                .unwrap()
        );
    }

    fn plist_value(state: &Path, extra_keep_alive: bool) -> Value {
        let label = "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000.daemon";
        let args = [
            "Contents/Helpers/roost-daemon".to_owned(),
            "--state-dir".to_owned(),
            state.to_string_lossy().into_owned(),
            "--startup-source".to_owned(),
            "login-agent".to_owned(),
        ];
        let mut dict = plist::Dictionary::new();
        dict.insert("Label".into(), Value::String(label.into()));
        dict.insert(
            "BundleProgram".into(),
            Value::String("Contents/Helpers/roost-daemon".into()),
        );
        dict.insert(
            "ProgramArguments".into(),
            Value::Array(args.into_iter().map(Value::String).collect()),
        );
        dict.insert("RunAtLoad".into(), Value::Boolean(true));
        if extra_keep_alive {
            dict.insert("KeepAlive".into(), Value::Boolean(true));
        }
        Value::Dictionary(dict)
    }

    #[test]
    fn disposable_launch_descriptor_is_exact_and_state_path_is_an_argv_value() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state with spaces");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let value = plist_value(&state, false);
        let label = "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000.daemon";
        assert!(validate_disposable_descriptor(&value, label, &state).is_ok());
        assert!(matches!(
            validate_disposable_descriptor(&plist_value(&state, true), label, &state),
            Err(ControllerError::InvalidRecord)
        ));
    }

    #[test]
    fn bundle_manifest_covers_every_regular_file_and_rejects_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("Roost.app");
        fs::create_dir_all(app.join("Contents/Helpers")).unwrap();
        fs::write(app.join("Contents/Helpers/roost"), b"cli").unwrap();
        fs::write(app.join("Contents/Helpers/roost-daemon"), b"daemon").unwrap();
        fs::write(app.join("Contents/MacOS/roost-desktop"), b"gui").unwrap_or_else(|_| {
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            fs::write(app.join("Contents/MacOS/roost-desktop"), b"gui").unwrap();
        });
        fs::create_dir_all(app.join("Contents/Library/LaunchAgents")).unwrap();
        let label = "dev.roost.m6.disposable.123e4567-e89b-12d3-a456-426614174000.daemon";
        fs::write(app.join("Contents/Info.plist"), b"info").unwrap();
        fs::write(
            app.join(format!("Contents/Library/LaunchAgents/{label}.plist")),
            b"plist",
        )
        .unwrap();
        fs::write(app.join("Contents/Resources/opaque.txt"), b"resource").unwrap_or_else(|_| {
            fs::create_dir_all(app.join("Contents/Resources")).unwrap();
            fs::write(app.join("Contents/Resources/opaque.txt"), b"resource").unwrap();
        });
        let mut files = BTreeMap::new();
        let mut bytes = 0;
        hash_bundle_directory(&app, &app, &mut files, &mut bytes, &mut 0, 0).unwrap();
        assert!(files.contains_key("Contents/Resources/opaque.txt"));
        assert_eq!(bytes, 3 + 6 + 3 + 4 + 5 + 8);
        #[cfg(unix)]
        std::os::unix::fs::symlink("opaque.txt", app.join("Contents/Resources/alias")).unwrap();
        assert!(matches!(
            hash_bundle_directory(&app, &app, &mut BTreeMap::new(), &mut 0, &mut 0, 0),
            Err(ControllerError::UntrustedFile)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn no_replace_install_primitive_preserves_existing_destination() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::write(&source, b"source").unwrap();
        fs::write(&target, b"preserve").unwrap();
        let parent = fs::symlink_metadata(root.path()).unwrap();
        assert!(
            rename_noreplace(
                &source,
                &target,
                (parent.dev(), parent.ino()),
                (parent.dev(), parent.ino())
            )
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), b"preserve");
        assert_eq!(fs::read(&source).unwrap(), b"source");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn no_replace_install_primitive_rejects_replaced_parent_identity() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::write(&source, b"source").unwrap();
        let parent = fs::symlink_metadata(root.path()).unwrap();
        assert!(
            rename_noreplace(
                &source,
                &target,
                (parent.dev(), parent.ino().wrapping_add(1)),
                (parent.dev(), parent.ino()),
            )
            .is_err()
        );
        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert!(!target.exists());
    }
}
