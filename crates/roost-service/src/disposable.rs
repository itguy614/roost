//! Disposable-only app identity and staged-copy support for Milestone 6 tests.
//!
//! This module is opt-in (`m6-disposable-controller`) and rejects the fixed
//! production bundle ID and service label. It is not an installer for users.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use plist::Value;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    ControllerError, MaintenanceLease, OperationAction, OperationPhase, OperationRecord,
    RegistrationProvenance, StartupSource,
};

const COMMAND_BUDGET: Duration = Duration::from_secs(20);
const MAX_TOOL_OUTPUT: usize = 64 * 1024;
const MAX_BUNDLE_FILES: usize = 20_000;
const MAX_BUNDLE_ENTRIES: usize = 40_000;
const MAX_BUNDLE_DEPTH: usize = 64;
const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
const SERVICE_WAIT: Duration = Duration::from_secs(75);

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
}

impl DisposableBundle {
    /// Inspect one already-built disposable source or installed bundle.
    /// Every target must be under the OS temporary directory and use a unique
    /// M6 identifier; the production bundle/service constants are rejected.
    pub fn inspect(path: &Path, state_directory: &Path) -> Result<Self, ControllerError> {
        let original_meta = fs::symlink_metadata(path)?;
        if original_meta.file_type().is_symlink()
            || !original_meta.is_dir()
            || original_meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        let path = fs::canonicalize(path)?;
        let temp = fs::canonicalize(std::env::temp_dir())?;
        if !path.starts_with(&temp) || path.extension().is_none_or(|ext| ext != "app") {
            return Err(ControllerError::UntrustedDirectory);
        }
        let state_directory = fs::canonicalize(state_directory)?;
        if !state_directory.starts_with(&temp) || state_directory == temp {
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
        verify_adhoc_signature(&path)?;
        let manifest = build_manifest(&path, &bundle_identifier, &service_label)?;
        Ok(Self {
            path,
            state_directory,
            plist_name,
            manifest,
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
        let destination = validate_install_destination(&source.path, destination)?;
        let operation = OperationRecord::for_target(
            OperationAction::Install,
            true,
            Some(source.manifest.fingerprint.clone()),
            destination.clone(),
        );
        let operation_id = operation.operation_id;
        {
            let lease = MaintenanceLease::acquire(state_directory)?;
            lease.begin_operation(operation)?;
            lease.advance_operation(operation_id, OperationPhase::Staging)?;
            lease.advance_operation(operation_id, OperationPhase::Staged)?;
            lease.advance_operation(operation_id, OperationPhase::PlacementRequested)?;
        }
        let installed = match Self::install_only_inner(&source, &destination) {
            Ok(installed) => installed,
            Err(error) => {
                if let Ok(lease) = MaintenanceLease::acquire(state_directory) {
                    let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                }
                return Err(error);
            }
        };
        let lease = MaintenanceLease::acquire(state_directory)?;
        lease.advance_operation(operation_id, OperationPhase::Placed)?;
        lease.initialize_registration_provenance()?;
        lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
        Ok(installed)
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
    fn install_only_inner(source: &Self, destination: &Path) -> Result<Self, ControllerError> {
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
        let name = destination
            .file_name()
            .ok_or(ControllerError::UntrustedDirectory)?;
        let destination = parent.join(name);
        match fs::symlink_metadata(&destination) {
            Ok(_) => return Err(ControllerError::UntrustedDirectory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let staging = parent.join(format!(".roost-install-{}", Uuid::new_v4()));
        fs::create_dir(&staging)?;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
        let staged_bundle = staging.join("Roost.app");
        let status = run_bounded(
            "/usr/bin/ditto",
            &[
                source.path.as_os_str().to_owned(),
                staged_bundle.as_os_str().to_owned(),
            ],
        )?;
        if !status {
            let _ = fs::remove_dir_all(&staging);
            return Err(ControllerError::InvalidRecord);
        }
        let installed = Self::inspect(&staged_bundle, &source.state_directory)?;
        if installed.manifest != source.manifest {
            let _ = fs::remove_dir_all(&staging);
            return Err(ControllerError::UntrustedFile);
        }
        rename_noreplace(&staged_bundle, &destination)?;
        let _ = fs::remove_dir(&staging);
        let installed = Self::inspect(&destination, &source.state_directory)?;
        if installed.manifest != source.manifest {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(installed)
    }

    /// Record explicit consent and request registration of this exact
    /// disposable embedded LaunchAgent. `SMAppService` remains the authority;
    /// a request that does not reconcile to enabled stays visibly uncertain.
    #[cfg(target_os = "macos")]
    pub fn enable_login(&self, explicit_consent: bool) -> Result<(), ControllerError> {
        self.require_bundle_cli()?;
        if !explicit_consent {
            return Err(ControllerError::ConsentRequired);
        }
        let operation = OperationRecord::begin(
            OperationAction::EnableLogin,
            true,
            Some(self.manifest.fingerprint.clone()),
        );
        let operation_id = operation.operation_id;
        {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            self.verify_bundle_manifest()?;
            lease.ensure_previous_owner_inactive()?;
            if daemon_lock_is_held(&self.state_directory)? {
                return Err(ControllerError::ActiveOwner);
            }
            lease.begin_operation(operation)?;
            lease.mark_registration_pending(operation_id, explicit_consent)?;
            lease.advance_operation(operation_id, OperationPhase::RegistrationRequested)?;
        }
        let status = smappservice_change(&self.plist_name, true)?;
        let observed = match status {
            Some(RegistrationProvenance::Enabled) => RegistrationProvenance::Enabled,
            Some(RegistrationProvenance::RequiresApproval) => {
                RegistrationProvenance::RequiresApproval
            }
            _ => {
                if let Ok(lease) = MaintenanceLease::acquire(&self.state_directory) {
                    let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                }
                return Err(ControllerError::ReconciliationRequired);
            }
        };
        let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
        lease.reconcile_registration(operation_id, observed)?;
        lease.advance_operation(operation_id, OperationPhase::RegistrationObserved)?;
        lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
        if observed == RegistrationProvenance::Enabled {
            Ok(())
        } else {
            Err(ControllerError::ApprovalRequired)
        }
    }

    /// Explicitly unregister this exact LaunchAgent. No worker or scheduler
    /// lifecycle request is sent. A running daemon may be stopped by the OS;
    /// the method waits for its exact native owner and lock to disappear.
    #[cfg(target_os = "macos")]
    pub fn disable_login(&self, explicit_consent: bool) -> Result<(), ControllerError> {
        self.require_bundle_cli()?;
        if !explicit_consent {
            return Err(ControllerError::ConsentRequired);
        }
        let mut operation = OperationRecord::begin(
            OperationAction::DisableLogin,
            true,
            Some(self.manifest.fingerprint.clone()),
        );
        let operation_id = operation.operation_id;
        {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            self.verify_bundle_manifest()?;
            if let Some(owner) = lease.owner_record()? {
                if owner.executable_path != self.path.join("Contents/Helpers/roost-daemon") {
                    return Err(ControllerError::UntrustedFile);
                }
                match super::inspect::inspect_native_process(owner.process.pid) {
                    crate::Observation::Present(current)
                        if current.identity == owner.process
                            && current.executable == owner.executable_path =>
                    {
                        operation.cleanup_required = true;
                    }
                    crate::Observation::Absent | crate::Observation::Present(_) => {}
                    crate::Observation::Unavailable { .. } => {
                        return Err(ControllerError::IdentityUnavailable);
                    }
                }
            } else if daemon_lock_is_held(&self.state_directory)? {
                return Err(ControllerError::IdentityUnavailable);
            }
            lease.begin_operation(operation)?;
            lease.mark_unregistration_pending(operation_id, explicit_consent)?;
            lease.advance_operation(operation_id, OperationPhase::UnregistrationRequested)?;
        }
        let status = smappservice_change(&self.plist_name, false)?;
        if status != Some(RegistrationProvenance::Disabled) {
            if let Ok(lease) = MaintenanceLease::acquire(&self.state_directory) {
                let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
            }
            return Err(ControllerError::ReconciliationRequired);
        }
        let deadline = Instant::now() + SERVICE_WAIT;
        loop {
            let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
            let mut owner_active = false;
            if let Some(owner) = lease.owner_record()? {
                match super::inspect::inspect_native_process(owner.process.pid) {
                    crate::Observation::Present(current)
                        if current.identity == owner.process
                            && current.executable == owner.executable_path =>
                    {
                        owner_active = true;
                    }
                    crate::Observation::Present(_) | crate::Observation::Absent => {
                        lease.remove_owner_record_if_matches(&owner)?;
                    }
                    crate::Observation::Unavailable { .. } => {
                        return Err(ControllerError::IdentityUnavailable);
                    }
                }
            }
            if !owner_active && !daemon_lock_is_held(&self.state_directory)? {
                let current_operation = lease
                    .read_operation()?
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if current_operation.operation_id != operation_id
                    || (current_operation.cleanup_required
                        && current_operation.phase != OperationPhase::CleanupConfirmed)
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                lease.reconcile_registration(operation_id, RegistrationProvenance::Disabled)?;
                lease.advance_operation(operation_id, OperationPhase::UnregistrationObserved)?;
                lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
                return Ok(());
            }
            drop(lease);
            if Instant::now() >= deadline {
                return Err(ControllerError::ReconciliationRequired);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn enable_login(&self, _explicit_consent: bool) -> Result<(), ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn disable_login(&self, _explicit_consent: bool) -> Result<(), ControllerError> {
        Err(ControllerError::UnsupportedPlatform)
    }

    /// Start the exact bundled daemon for this disposable service. The CLI
    /// must itself be running from this bundle. No worker/scheduler request is
    /// issued by this operation; the daemon resumes its persisted desired state.
    #[cfg(target_os = "macos")]
    pub fn start_session(&self) -> Result<u32, ControllerError> {
        self.require_bundle_cli()?;
        let operation = OperationRecord::begin(
            OperationAction::StartSession,
            true,
            Some(self.manifest.fingerprint.clone()),
        );
        let operation_id = operation.operation_id;
        {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            self.verify_bundle_manifest()?;
            lease.ensure_previous_owner_inactive()?;
            if daemon_lock_is_held(&self.state_directory)? {
                return Err(ControllerError::ActiveOwner);
            }
            lease.begin_operation(operation)?;
            lease.advance_operation(operation_id, OperationPhase::SessionStartRequested)?;
        }

        let startup_diagnostics = std::env::var_os("ROOST_M6_DISPOSABLE_STARTUP_DIAGNOSTICS")
            .as_deref()
            == Some(std::ffi::OsStr::new("1"));
        let child = Command::new(self.path.join("Contents/Helpers/roost-daemon"))
            .arg("--state-dir")
            .arg(&self.state_directory)
            .arg("--service-operation")
            .arg(operation_id.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if startup_diagnostics {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
                lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain)?;
                return Err(error.into());
            }
        };
        let deadline = Instant::now() + COMMAND_BUDGET;
        loop {
            if let Some(status) = child.try_wait()? {
                let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
                lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain)?;
                return Err(ControllerError::DaemonExited(status.code()));
            }
            if let Ok(lease) = MaintenanceLease::acquire(&self.state_directory)
                && let Some(owner) = lease.owner_record()?
                && owner.startup_operation_id == Some(operation_id)
                && owner.startup_source == StartupSource::SessionController
                && owner.executable_path == self.path.join("Contents/Helpers/roost-daemon")
            {
                let pid = owner.process.pid;
                lease.advance_operation(operation_id, OperationPhase::SessionObserved)?;
                lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
                drop(child);
                return Ok(pid);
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
        let mut operation = OperationRecord::begin(
            OperationAction::StopNow,
            true,
            Some(self.manifest.fingerprint.clone()),
        );
        operation.cleanup_required = true;
        let operation_id = operation.operation_id;
        let owner = {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            self.verify_bundle_manifest()?;
            let owner = lease
                .owner_record()?
                .ok_or(ControllerError::IdentityUnavailable)?;
            if owner.executable_path != self.path.join("Contents/Helpers/roost-daemon")
                || !matches!(
                    owner.startup_source,
                    StartupSource::SessionController | StartupSource::LoginAgent
                )
            {
                return Err(ControllerError::UntrustedFile);
            }
            match super::inspect::inspect_native_process(owner.process.pid) {
                crate::Observation::Present(current)
                    if current.identity == owner.process
                        && current.executable == owner.executable_path => {}
                _ => return Err(ControllerError::IdentityUnavailable),
            }
            lease.begin_operation(operation)?;
            lease.advance_operation(operation_id, OperationPhase::SessionStopRequested)?;
            owner
        };
        if owner.startup_source == StartupSource::SessionController {
            // Revalidate immediately before signaling. A reused PID or replaced
            // executable is never signaled.
            match super::inspect::inspect_native_process(owner.process.pid) {
                crate::Observation::Present(current)
                    if current.identity == owner.process
                        && current.executable == owner.executable_path => {}
                crate::Observation::Absent => return Err(ControllerError::IdentityUnavailable),
                _ => return Err(ControllerError::IdentityUnavailable),
            }
            // SAFETY: the PID was just matched against the complete persisted
            // process start identity and executable path owned by this bundle.
            if unsafe { libc::kill(owner.process.pid as i32, libc::SIGTERM) } == -1 {
                let lease = MaintenanceLease::acquire(&self.state_directory)?;
                let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                return Err(io::Error::last_os_error().into());
            }
        } else {
            match super::inspect::inspect_native_process(owner.process.pid) {
                crate::Observation::Present(current)
                    if current.identity == owner.process
                        && current.executable == owner.executable_path => {}
                _ => return Err(ControllerError::IdentityUnavailable),
            }
            match self.launchd_status()? {
                crate::Observation::Present(job)
                    if job.label == self.manifest.service_label
                        && job.domain
                            == format!(
                                "gui/{}/{}",
                                unsafe { libc::geteuid() },
                                self.manifest.service_label
                            )
                        && job.pid == Some(owner.process.pid) => {}
                _ => return Err(ControllerError::IdentityUnavailable),
            }
            let domain = format!(
                "gui/{}/{label}",
                unsafe { libc::geteuid() },
                label = self.manifest.service_label
            );
            let result = run_bounded(
                "/bin/launchctl",
                &[OsString::from("bootout"), OsString::from(domain)],
            );
            if !matches!(result, Ok(true)) {
                let lease = MaintenanceLease::acquire(&self.state_directory)?;
                let _ = lease.advance_operation(operation_id, OperationPhase::OutcomeUncertain);
                return Err(result
                    .err()
                    .unwrap_or(ControllerError::ReconciliationRequired));
            }
        }
        let deadline = Instant::now() + SERVICE_WAIT;
        loop {
            let process_absent = matches!(
                super::inspect::inspect_native_process(owner.process.pid),
                crate::Observation::Absent
            );
            if process_absent && !daemon_lock_is_held(&self.state_directory)? {
                let lease = acquire_lease_until_available(&self.state_directory, SERVICE_WAIT)?;
                let current_operation = lease
                    .read_operation()?
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if current_operation.operation_id != operation_id
                    || current_operation.phase != OperationPhase::CleanupConfirmed
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                lease.remove_owner_record_if_matches(&owner)?;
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
        self.verify_bundle_manifest()
    }

    fn verify_bundle_manifest(&self) -> Result<(), ControllerError> {
        let fresh = Self::inspect(&self.path, &self.state_directory)?;
        if fresh.manifest != self.manifest {
            return Err(ControllerError::UntrustedFile);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn registration_status(&self) -> Result<RegistrationProvenance, ControllerError> {
        self.require_bundle_cli()?;
        smappservice_status(&self.plist_name)?.ok_or(ControllerError::IdentityUnavailable)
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
        Ok(crate::inspect::classify_launchctl(
            captured.code,
            &captured.stdout,
            &captured.stderr,
            &domain,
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
        let lease = MaintenanceLease::acquire(&self.state_directory)?;
        lease.read_operation()
    }

    pub fn registration_provenance(
        &self,
    ) -> Result<Option<crate::RegistrationRecord>, ControllerError> {
        let lease = MaintenanceLease::acquire(&self.state_directory)?;
        lease.registration_record()
    }

    /// Reconcile an interrupted operation using current native/process
    /// observations. It never repeats the original mutation. Ambiguous or
    /// unavailable observations leave the operation pending.
    #[cfg(target_os = "macos")]
    pub fn reconcile(&self) -> Result<OperationRecord, ControllerError> {
        let lease = acquire_lease_until_available(&self.state_directory, COMMAND_BUDGET)?;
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
                if let Some(owner) = lease.owner_record()? {
                    if owner.startup_operation_id == Some(operation.operation_id)
                        && owner.startup_source == StartupSource::SessionController
                        && owner.executable_path == self.path.join("Contents/Helpers/roost-daemon")
                        && matches!(
                            super::inspect::inspect_native_process(owner.process.pid),
                            crate::Observation::Present(ref process)
                                if process.identity == owner.process && process.executable == owner.executable_path
                        )
                    {
                        lease.advance_operation(
                            operation.operation_id,
                            OperationPhase::Reconciled,
                        )?;
                        return lease
                            .read_operation()?
                            .ok_or(ControllerError::InvalidRecord);
                    }
                    return Err(ControllerError::IdentityUnavailable);
                }
                if daemon_lock_is_held(&self.state_directory)? {
                    return Err(ControllerError::IdentityUnavailable);
                }
                lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
            }
            OperationAction::StopNow => {
                if operation.cleanup_required && operation.phase != OperationPhase::CleanupConfirmed
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                if let Some(owner) = lease.owner_record()? {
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
                        crate::Observation::Absent | crate::Observation::Present(_) => {
                            lease.remove_owner_record_if_matches(&owner)?;
                        }
                    }
                }
                if daemon_lock_is_held(&self.state_directory)? {
                    return Err(ControllerError::IdentityUnavailable);
                }
                lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
            }
            OperationAction::EnableLogin | OperationAction::DisableLogin => {
                if operation.cleanup_required && operation.phase != OperationPhase::CleanupConfirmed
                {
                    return Err(ControllerError::ReconciliationRequired);
                }
                let status = smappservice_status(&self.plist_name)?
                    .ok_or(ControllerError::IdentityUnavailable)?;
                let registration = lease
                    .registration_record()?
                    .ok_or(ControllerError::ReconciliationRequired)?;
                if registration.operation_id != Some(operation.operation_id) {
                    return Err(ControllerError::ReconciliationRequired);
                }
                let reconciled = match (operation.action, registration.provenance, status) {
                    (
                        OperationAction::EnableLogin,
                        RegistrationProvenance::RegistrationPending,
                        RegistrationProvenance::Enabled,
                    ) => RegistrationProvenance::Enabled,
                    (
                        OperationAction::EnableLogin,
                        RegistrationProvenance::RegistrationPending,
                        RegistrationProvenance::RequiresApproval,
                    ) => RegistrationProvenance::RequiresApproval,
                    (
                        OperationAction::EnableLogin,
                        RegistrationProvenance::RegistrationPending,
                        RegistrationProvenance::Disabled,
                    ) => RegistrationProvenance::Disabled,
                    (
                        OperationAction::DisableLogin,
                        RegistrationProvenance::UnregistrationPending,
                        RegistrationProvenance::Disabled,
                    ) => RegistrationProvenance::Disabled,
                    _ => return Err(ControllerError::ReconciliationRequired),
                };
                lease.reconcile_registration(operation.operation_id, reconciled)?;
                lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
            }
            OperationAction::Install => {
                let target = operation
                    .target_path
                    .as_deref()
                    .ok_or(ControllerError::InvalidRecord)?;
                match fs::symlink_metadata(target) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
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
                        {
                            return Err(ControllerError::UntrustedFile);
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
            }
            OperationAction::Uninstall => {
                let target = operation
                    .target_path
                    .as_deref()
                    .ok_or(ControllerError::InvalidRecord)?;
                match fs::symlink_metadata(target) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        lease.advance_operation(
                            operation.operation_id,
                            OperationPhase::Reconciled,
                        )?;
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => return Err(ControllerError::ReconciliationRequired),
                }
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
        let operation = OperationRecord::for_target(
            OperationAction::Uninstall,
            true,
            Some(self.manifest.fingerprint.clone()),
            self.path.clone(),
        );
        let operation_id = operation.operation_id;
        let lease = MaintenanceLease::acquire(&self.state_directory)?;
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
        if lease.owner_record()?.is_some() || daemon_lock_is_held(&self.state_directory)? {
            return Err(ControllerError::ActiveOwner);
        }
        lease.begin_operation(operation)?;
        lease.advance_operation(operation_id, OperationPhase::RemovalRequested)?;
        let parent = self
            .path
            .parent()
            .ok_or(ControllerError::UntrustedDirectory)?;
        let parent = fs::canonicalize(parent)?;
        let parent_metadata = fs::symlink_metadata(&parent)?;
        if parent_metadata.uid() != unsafe { libc::geteuid() }
            || !parent_metadata.is_dir()
            || parent_metadata.file_type().is_symlink()
            || !self.path.starts_with(&parent)
            || Self::inspect(&self.path, &self.state_directory)?.manifest != self.manifest
        {
            return Err(ControllerError::UntrustedDirectory);
        }
        fs::remove_dir_all(&self.path)?;
        lease.advance_operation(operation_id, OperationPhase::Reconciled)?;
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
    use objc2_foundation::NSString;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};
    let name = NSString::from_str(plist_name);
    // SAFETY: caller validated the current executable is the exact app bundle
    // and `plist_name` came from its inspected unique disposable descriptor.
    let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
    Ok(Some(match unsafe { service.status() } {
        SMAppServiceStatus::NotRegistered => RegistrationProvenance::Disabled,
        SMAppServiceStatus::Enabled => RegistrationProvenance::Enabled,
        SMAppServiceStatus::RequiresApproval => RegistrationProvenance::RequiresApproval,
        SMAppServiceStatus::NotFound => RegistrationProvenance::NotFound,
        _ => RegistrationProvenance::Unknown,
    }))
}

#[cfg(target_os = "macos")]
fn smappservice_change(
    plist_name: &str,
    register: bool,
) -> Result<Option<RegistrationProvenance>, ControllerError> {
    use objc2_foundation::NSString;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};
    let name = NSString::from_str(plist_name);
    // SAFETY: the public entry point verifies exact bundle provenance and the
    // plist name was derived from a validated, unique M6 bundle identifier.
    let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
    let before = unsafe { service.status() };
    if register {
        match before {
            SMAppServiceStatus::Enabled => return Ok(Some(RegistrationProvenance::Enabled)),
            SMAppServiceStatus::RequiresApproval => {
                return Ok(Some(RegistrationProvenance::RequiresApproval));
            }
            // This exact descriptor and its durable provenance were checked
            // before the register call; SMAppService commonly reports this
            // status before first registration.
            SMAppServiceStatus::NotFound => {}
            SMAppServiceStatus::NotRegistered => {}
            _ => return Ok(Some(RegistrationProvenance::Unknown)),
        }
        // The NSError is deliberately not serialized or logged. Its localized
        // text can contain system details; a fresh typed status is authoritative.
        let _ = unsafe { service.registerAndReturnError() };
    } else {
        match before {
            SMAppServiceStatus::Enabled | SMAppServiceStatus::RequiresApproval => {
                let _ = unsafe { service.unregisterAndReturnError() };
            }
            SMAppServiceStatus::NotRegistered => {
                return Ok(Some(RegistrationProvenance::Disabled));
            }
            SMAppServiceStatus::NotFound => return Ok(Some(RegistrationProvenance::NotFound)),
            _ => return Ok(Some(RegistrationProvenance::Unknown)),
        }
    }
    match unsafe { service.status() } {
        SMAppServiceStatus::NotRegistered => Ok(Some(RegistrationProvenance::Disabled)),
        SMAppServiceStatus::Enabled => Ok(Some(RegistrationProvenance::Enabled)),
        SMAppServiceStatus::RequiresApproval => Ok(Some(RegistrationProvenance::RequiresApproval)),
        SMAppServiceStatus::NotFound => Ok(Some(RegistrationProvenance::NotFound)),
        _ => Ok(Some(RegistrationProvenance::Unknown)),
    }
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

fn validate_install_destination(
    source_bundle: &Path,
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
    if !parent.starts_with(&temp)
        || parent == temp
        || parent.starts_with(source_bundle)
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
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + COMMAND_BUDGET;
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
fn rename_noreplace(source: &Path, destination: &Path) -> Result<(), ControllerError> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source =
        CString::new(source.as_os_str().as_bytes()).map_err(|_| ControllerError::InvalidRecord)?;
    let destination = CString::new(destination.as_os_str().as_bytes())
        .map_err(|_| ControllerError::InvalidRecord)?;
    // SAFETY: both paths are NUL-terminated, absolute and within a verified
    // private temporary directory; RENAME_EXCL prevents destination clobber.
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error().into())
    }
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
        assert!(rename_noreplace(&source, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"preserve");
        assert_eq!(fs::read(&source).unwrap(), b"source");
    }
}
