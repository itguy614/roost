use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    APP_BUNDLE_ID, APP_DIRECTORY, DAEMON_LABEL, DAEMON_PLIST, DaemonObservation, HelperConnection,
    InstalledBundle, LaunchProgram, Observation, ObservationIssue, ServiceRegistration,
    ServiceSnapshot, SignatureKind,
};

const COMMAND_DEADLINE: Duration = Duration::from_secs(2);
const COMMAND_OUTPUT_LIMIT: usize = 64 * 1024;

pub async fn inspect(state_dir: &Path) -> ServiceSnapshot {
    #[cfg(target_os = "macos")]
    {
        inspect_macos(state_dir).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = state_dir;
        let unavailable = Observation::Unavailable {
            reason: ObservationIssue::UnsupportedPlatform,
        };
        ServiceSnapshot::from_observations(
            timestamp_ms(),
            unavailable.clone(),
            Observation::Unavailable {
                reason: ObservationIssue::NotPersisted,
            },
            unavailable.clone(),
            unavailable.clone(),
            unavailable,
        )
    }
}

#[cfg(target_os = "macos")]
async fn inspect_macos(state_dir: &Path) -> ServiceSnapshot {
    let effective_home = effective_home_dir();
    let app_path = effective_home
        .as_deref()
        .map(|home| home.join(APP_DIRECTORY));
    let installed_bundle = match app_path.as_deref() {
        Some(path) => inspect_bundle(path).await,
        None => Observation::Unavailable {
            reason: ObservationIssue::InvalidPath,
        },
    };
    let registration = inspect_registration(&installed_bundle).await;
    let launchd = inspect_launchd().await;
    let daemon = inspect_daemon(state_dir).await;
    let effective_default = effective_home
        .as_deref()
        .map(|home| home.join("Library/Application Support/Roost"));
    let configured_default = roost_ipc::state_dir().ok();
    let scope = classify_state_directory_scope(
        state_dir,
        effective_default.as_deref(),
        configured_default.as_deref(),
    );
    let daemon_lock = inspect_daemon_lock(state_dir);
    let launchd_process = match &launchd {
        Observation::Present(job) => {
            job.pid
                .map(inspect_native_process)
                .unwrap_or(Observation::Unavailable {
                    reason: ObservationIssue::InvalidProcessIdentity,
                })
        }
        _ => Observation::Unavailable {
            reason: ObservationIssue::InvalidProcessIdentity,
        },
    };
    let ipc_process = match &daemon {
        Observation::Present(daemon) => inspect_native_process(daemon.pid),
        _ => Observation::Unavailable {
            reason: ObservationIssue::ConnectionUnavailable,
        },
    };
    ServiceSnapshot::from_full_observations(
        timestamp_ms(),
        state_dir.to_path_buf(),
        scope,
        crate::ServiceObservations {
            installed_bundle,
            daemon_login_intent: Observation::Unavailable {
                reason: ObservationIssue::NotPersisted,
            },
            registration,
            launchd,
            daemon_lock,
            daemon,
            launchd_process,
            ipc_process,
        },
    )
}

#[cfg(target_os = "macos")]
pub(crate) fn inspect_daemon_lock(state_dir: &Path) -> Observation<crate::DaemonLockObservation> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    match roost_ipc::endpoint::private_directory(state_dir, false) {
        Ok(_) => {}
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && state_dir
                    .parent()
                    .and_then(|parent| std::fs::canonicalize(parent).ok())
                    .is_some()
                && state_dir.file_name().is_some() =>
        {
            return Observation::Present(crate::DaemonLockObservation::FileAbsent);
        }
        Err(_) => {
            return Observation::Unavailable {
                reason: ObservationIssue::UntrustedPath,
            };
        }
    }
    let path = state_dir.join("daemon.lock");
    let metadata = match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Observation::Present(crate::DaemonLockObservation::FileAbsent);
        }
        Err(_) => {
            return Observation::Unavailable {
                reason: ObservationIssue::IoFailure,
            };
        }
        Ok(metadata) => metadata,
    };
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() } as u32
        || metadata.mode() & 0o077 != 0
    {
        return Observation::Unavailable {
            reason: ObservationIssue::UntrustedPath,
        };
    }
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    {
        Ok(file) => file,
        Err(_) => {
            return Observation::Unavailable {
                reason: ObservationIssue::IoFailure,
            };
        }
    };
    let opened = match file.metadata() {
        Ok(opened) if opened.dev() == metadata.dev() && opened.ino() == metadata.ino() => opened,
        _ => {
            return Observation::Unavailable {
                reason: ObservationIssue::UntrustedPath,
            };
        }
    };
    // F_GETLKPID is a query only. Darwin reports l_pid=-1 for BSD flock locks,
    // so a held lock is observable but its owner PID may remain unavailable.
    let mut query = unsafe { std::mem::zeroed::<libc::flock>() };
    query.l_type = libc::F_WRLCK;
    query.l_whence = libc::SEEK_SET as i16;
    query.l_pid = -1;
    // F_GETLKPID is Darwin-specific and libc 0.2 does not yet expose its name.
    const DARWIN_F_GETLKPID: libc::c_int = 66;
    let result = unsafe { libc::fcntl(file.as_raw_fd(), DARWIN_F_GETLKPID, &mut query) };
    if result < 0 {
        return Observation::Unavailable {
            reason: ObservationIssue::IoFailure,
        };
    }
    let device = opened.dev();
    let inode = opened.ino();
    if query.l_type == libc::F_UNLCK {
        Observation::Present(crate::DaemonLockObservation::Unlocked { device, inode })
    } else {
        let pid = u32::try_from(query.l_pid).ok().filter(|pid| *pid > 0);
        Observation::Present(crate::DaemonLockObservation::Held { pid, device, inode })
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn inspect_native_process(pid: u32) -> Observation<crate::NativeProcess> {
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStringExt;
    if pid == 0 || pid > i32::MAX as u32 {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidProcessIdentity,
        };
    }
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let result = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    if result != std::mem::size_of::<libc::proc_bsdinfo>() as i32 {
        if result == 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Observation::Absent;
        }
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidProcessIdentity,
        };
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid
        || info.pbi_uid != unsafe { libc::geteuid() }
        || info.pbi_status == libc::SZOMB
    {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidProcessIdentity,
        };
    }
    let identity = roost_core::worker_runtime::ProcessIdentity {
        pid,
        group: info.pbi_pgid,
        uid: info.pbi_uid,
        started_seconds: info.pbi_start_tvsec,
        started_microseconds: info.pbi_start_tvusec,
    };
    let mut buffer = vec![0_u8; 4096];
    let length =
        unsafe { libc::proc_pidpath(pid as i32, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 || length as usize > buffer.len() {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidProcessIdentity,
        };
    }
    buffer.truncate(length as usize);
    if buffer.last() == Some(&0) {
        buffer.pop();
    }
    if buffer.is_empty() {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidProcessIdentity,
        };
    }
    let executable = PathBuf::from(std::ffi::OsString::from_vec(buffer));
    Observation::Present(crate::NativeProcess {
        identity,
        executable,
    })
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn inspect_native_process(_pid: u32) -> Observation<crate::NativeProcess> {
    Observation::Unavailable {
        reason: ObservationIssue::UnsupportedPlatform,
    }
}

#[cfg(target_os = "macos")]
fn effective_home_dir() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    use std::{ffi::CStr, mem::MaybeUninit, ptr};
    let mut entry = MaybeUninit::<libc::passwd>::zeroed();
    let mut result = ptr::null_mut();
    let mut buffer = vec![0_u8; 16 * 1024];
    let status = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() {
        return None;
    }
    let entry = unsafe { entry.assume_init() };
    if entry.pw_dir.is_null() {
        return None;
    }
    let path = PathBuf::from(std::ffi::OsStr::from_bytes(unsafe {
        CStr::from_ptr(entry.pw_dir).to_bytes()
    }));
    path.is_absolute().then_some(path)
}

#[cfg(target_os = "macos")]
pub(crate) fn classify_state_directory_scope(
    selected: &Path,
    effective_default: Option<&Path>,
    environment_default: Option<&Path>,
) -> crate::StateDirectoryScope {
    if let (Some(effective), Some(environment)) = (effective_default, environment_default)
        && effective != environment
    {
        return crate::StateDirectoryScope::EnvironmentHomeMismatch;
    }
    if effective_default == Some(selected) {
        crate::StateDirectoryScope::DefaultRoostState
    } else {
        crate::StateDirectoryScope::Custom
    }
}

#[cfg(target_os = "macos")]
async fn inspect_bundle(path: &Path) -> Observation<InstalledBundle> {
    use crate::paths::{FixedAppPath, inspect_fixed_app_path};
    let Some(home) = effective_home_dir() else {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidPath,
        };
    };
    match inspect_fixed_app_path(&home, path) {
        Ok(FixedAppPath::Absent) => return Observation::Absent,
        Ok(FixedAppPath::Present(_)) => {}
        Ok(FixedAppPath::Unavailable { reason }) => return Observation::Unavailable { reason },
        Err(crate::FixedPathError::SymlinkOrType | crate::FixedPathError::WrongOwner) => {
            return Observation::Unavailable {
                reason: ObservationIssue::UntrustedPath,
            };
        }
        Err(_) => {
            return Observation::Unavailable {
                reason: ObservationIssue::InvalidPath,
            };
        }
    }
    let components = [
        ("Contents/MacOS/roost-desktop", true),
        ("Contents/Helpers/roost", true),
        ("Contents/Helpers/roost-daemon", true),
        (
            "Contents/Library/LoginItems/Roost Notifications.app/Contents/MacOS/RoostNotificationHelper",
            true,
        ),
        (
            "Contents/Library/LaunchAgents/dev.roost.daemon.plist",
            false,
        ),
    ];
    let mut resolved = Vec::with_capacity(components.len());
    for (relative, executable) in components {
        let candidate = path.join(relative);
        match inspect_bundle_child(path, &candidate, executable) {
            Ok(child) => resolved.push(child),
            Err(ObservationIssue::MissingBundleComponent) => {
                return Observation::Unavailable {
                    reason: ObservationIssue::MissingBundleComponent,
                };
            }
            Err(reason) => return Observation::Unavailable { reason },
        }
    }
    let info_path = match inspect_bundle_child(path, &path.join("Contents/Info.plist"), false) {
        Ok(path) => path,
        Err(reason) => return Observation::Unavailable { reason },
    };
    let bundle_identifier = match plist::Value::from_file(info_path).ok().and_then(|value| {
        value
            .as_dictionary()
            .and_then(|dict| dict.get("CFBundleIdentifier"))
            .and_then(plist::Value::as_string)
            .map(str::to_owned)
    }) {
        Some(identifier) if identifier == APP_BUNDLE_ID => identifier,
        _ => {
            return Observation::Unavailable {
                reason: ObservationIssue::WrongBundleIdentity,
            };
        }
    };
    let (mut signature, outer) = inspect_signature(path).await;
    if outer.identifier.as_deref() != Some(bundle_identifier.as_str()) {
        signature = SignatureKind::Unknown;
    }
    let mut nested_signatures = vec![outer];
    for child in [&resolved[0], &resolved[1], &resolved[2], &resolved[3]] {
        nested_signatures.push(inspect_signature_evidence(child).await);
    }
    let bundle = InstalledBundle {
        path: path.to_path_buf(),
        bundle_identifier,
        gui_executable: resolved[0].clone(),
        cli_executable: resolved[1].clone(),
        daemon_executable: resolved[2].clone(),
        notification_helper: resolved[3].clone(),
        agent_plist: resolved[4].clone(),
        signature,
        nested_signatures,
        mutation_authority: Observation::Unavailable {
            reason: ObservationIssue::SignaturePolicyUnavailable,
        },
        launch_descriptor: inspect_launch_descriptor(&resolved[4]),
    };
    Observation::Present(bundle)
}

#[cfg(target_os = "macos")]
fn inspect_bundle_child(
    root: &Path,
    child: &Path,
    executable: bool,
) -> Result<PathBuf, ObservationIssue> {
    let relative = child
        .strip_prefix(root)
        .map_err(|_| ObservationIssue::InvalidPath)?;
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ObservationIssue::MissingBundleComponent
            } else if error.kind() == std::io::ErrorKind::PermissionDenied {
                ObservationIssue::PermissionDenied
            } else {
                ObservationIssue::IoFailure
            }
        })?;
        if metadata.file_type().is_symlink() {
            return Err(ObservationIssue::UntrustedPath);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != unsafe { libc::geteuid() } as u32 || metadata.mode() & 0o022 != 0 {
                return Err(ObservationIssue::UntrustedPath);
            }
        }
        let is_final = path == child;
        if is_final && executable {
            use std::os::unix::fs::PermissionsExt;
            if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
                return Err(ObservationIssue::MissingBundleComponent);
            }
        } else if is_final && !metadata.is_file() {
            return Err(ObservationIssue::MissingBundleComponent);
        }
    }
    path.canonicalize().map_err(|_| ObservationIssue::IoFailure)
}

#[cfg(target_os = "macos")]
async fn inspect_signature(path: &Path) -> (SignatureKind, crate::CodeSignatureEvidence) {
    let verification = bounded_command(
        "/usr/bin/codesign",
        &[
            "--verify",
            "--strict",
            "--deep",
            path.to_string_lossy().as_ref(),
        ],
    )
    .await;
    if !verification.is_ok_and(|output| output.status.success()) {
        return (
            SignatureKind::Unknown,
            crate::CodeSignatureEvidence {
                path: path.to_path_buf(),
                identifier: None,
                team_identifier: None,
                cdhash: None,
                seal_valid: false,
            },
        );
    }
    let output = match bounded_command(
        "/usr/bin/codesign",
        &["-dv", "--verbose=2", path.to_string_lossy().as_ref()],
    )
    .await
    {
        Ok(output) if output.status.success() => output,
        _ => {
            return (
                SignatureKind::Unknown,
                crate::CodeSignatureEvidence {
                    path: path.to_path_buf(),
                    identifier: None,
                    team_identifier: None,
                    cdhash: None,
                    seal_valid: false,
                },
            );
        }
    };
    let details = String::from_utf8_lossy(&output.stderr);
    let identifier = details
        .lines()
        .find_map(|line| line.strip_prefix("Identifier="));
    let identifier = identifier.map(str::to_owned);
    let team_identifier = details
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .filter(|value| !value.is_empty() && *value != "not set")
        .map(str::to_owned);
    let cdhash = details
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .map(str::to_owned);
    let kind = classify_signature_kind(&details, team_identifier.as_deref());
    (
        kind,
        crate::CodeSignatureEvidence {
            path: path.to_path_buf(),
            identifier,
            team_identifier,
            cdhash,
            seal_valid: true,
        },
    )
}

#[cfg(target_os = "macos")]
pub(crate) fn classify_signature_kind(
    details: &str,
    team_identifier: Option<&str>,
) -> SignatureKind {
    if details.lines().any(|line| line == "Signature=adhoc") {
        SignatureKind::AdHoc
    } else if team_identifier.is_some() {
        SignatureKind::DeveloperSigned {
            team_identifier: team_identifier.map(str::to_owned),
        }
    } else {
        SignatureKind::Unknown
    }
}

#[cfg(target_os = "macos")]
async fn inspect_signature_evidence(path: &Path) -> crate::CodeSignatureEvidence {
    inspect_signature(path).await.1
}

#[cfg(target_os = "macos")]
pub(crate) fn inspect_launch_descriptor(path: &Path) -> Observation<crate::LaunchAgentDescriptor> {
    let value = match plist::Value::from_file(path) {
        Ok(value) => value,
        Err(_) => {
            return Observation::Unavailable {
                reason: ObservationIssue::InvalidLaunchDescriptor,
            };
        }
    };
    let Some(dict) = value.as_dictionary() else {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidLaunchDescriptor,
        };
    };
    let string = |key: &str| {
        dict.get(key)
            .and_then(plist::Value::as_string)
            .map(str::to_owned)
    };
    let Some(label) = string("Label") else {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidLaunchDescriptor,
        };
    };
    let Some(bundle_program) = string("BundleProgram") else {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidLaunchDescriptor,
        };
    };
    let program_arguments = dict
        .get("ProgramArguments")
        .and_then(plist::Value::as_array)
        .and_then(|args| {
            args.iter()
                .map(plist::Value::as_string)
                .collect::<Option<Vec<_>>>()
        })
        .map(|args| args.into_iter().map(str::to_owned).collect::<Vec<_>>());
    let Some(program_arguments) = program_arguments else {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidLaunchDescriptor,
        };
    };
    let Some(run_at_load) = dict.get("RunAtLoad").and_then(plist::Value::as_boolean) else {
        return Observation::Unavailable {
            reason: ObservationIssue::InvalidLaunchDescriptor,
        };
    };
    let keep_alive = dict
        .get("KeepAlive")
        .and_then(plist::Value::as_boolean)
        .unwrap_or(false);
    const ALLOWED_KEYS: &[&str] = &["Label", "BundleProgram", "ProgramArguments", "RunAtLoad"];
    let unexpected_keys = dict
        .keys()
        .filter(|key| !ALLOWED_KEYS.contains(&key.as_str()))
        .cloned()
        .collect();
    Observation::Present(crate::LaunchAgentDescriptor {
        label,
        bundle_program: PathBuf::from(bundle_program),
        program_arguments,
        run_at_load,
        keep_alive,
        has_environment: dict.contains_key("EnvironmentVariables"),
        has_keep_alive_key: dict.contains_key("KeepAlive"),
        has_program_override: dict.contains_key("Program"),
        has_working_directory: dict.contains_key("WorkingDirectory"),
        unexpected_keys,
    })
}

#[cfg(target_os = "macos")]
async fn inspect_registration(
    bundle: &Observation<InstalledBundle>,
) -> Observation<ServiceRegistration> {
    use objc2_foundation::NSString;
    use objc2_service_management::{SMAppService, SMAppServiceStatus};
    let Observation::Present(bundle) = bundle else {
        return Observation::Unavailable {
            reason: ObservationIssue::NotInstalled,
        };
    };
    let Ok(current_exe) = std::env::current_exe().and_then(|path| path.canonicalize()) else {
        return Observation::Unavailable {
            reason: ObservationIssue::NotRunningFromInstalledBundle,
        };
    };
    if !current_exe.starts_with(&bundle.path) {
        return Observation::Unavailable {
            reason: ObservationIssue::NotRunningFromInstalledBundle,
        };
    }
    let plist = &bundle.agent_plist;
    if !plist.starts_with(&bundle.path) || !plist.is_file() {
        return Observation::Unavailable {
            reason: ObservationIssue::MissingAgentPlist,
        };
    }
    // One process-wide permit bounds the synchronous Service Management call.
    // A timed-out blocking task retains the permit until it actually returns.
    static STATUS_GATE: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    let gate = STATUS_GATE.get_or_init(|| tokio::sync::Semaphore::new(1));
    let Ok(permit) = gate.try_acquire() else {
        return Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        };
    };
    let status_call = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let name = NSString::from_str(DAEMON_PLIST);
        // SAFETY: this constructs and reads only the exact fixed plist service.
        let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
        match unsafe { service.status() } {
            SMAppServiceStatus::NotRegistered => Ok(ServiceRegistration::NotRegistered),
            SMAppServiceStatus::Enabled => Ok(ServiceRegistration::Enabled),
            SMAppServiceStatus::RequiresApproval => Ok(ServiceRegistration::RequiresApproval),
            SMAppServiceStatus::NotFound => Ok(ServiceRegistration::NotFound),
            _ => Err(()),
        }
    });
    let status = match tokio::time::timeout(COMMAND_DEADLINE, status_call).await {
        Ok(Ok(Ok(status))) => status,
        Ok(Ok(Err(()))) => {
            return Observation::Unavailable {
                reason: ObservationIssue::ParseFailure,
            };
        }
        _ => {
            return Observation::Unavailable {
                reason: ObservationIssue::TimedOut,
            };
        }
    };
    Observation::Present(status)
}

#[cfg(target_os = "macos")]
async fn inspect_launchd() -> Observation<crate::LaunchdJob> {
    let uid = unsafe { libc::geteuid() };
    let domain = format!("gui/{uid}/{DAEMON_LABEL}");
    match bounded_command("/bin/launchctl", &["print", &domain]).await {
        Ok(output) => classify_launchctl(
            output.status.code(),
            &output.stdout,
            &output.stderr,
            &domain,
        ),
        Err(reason) => Observation::Unavailable { reason },
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn classify_launchctl(
    exit_code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
    expected_domain: &str,
) -> Observation<crate::LaunchdJob> {
    classify_launchctl_for_label(exit_code, stdout, stderr, expected_domain, DAEMON_LABEL)
}

/// Classify a single exact per-user launchd service. The caller supplies the
/// identity it independently derived from a verified embedded descriptor.
#[cfg(target_os = "macos")]
pub(crate) fn classify_launchctl_for_label(
    exit_code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
    expected_domain: &str,
    expected_label: &str,
) -> Observation<crate::LaunchdJob> {
    let Some((uid, label)) = launchd_target_for_label(expected_domain, expected_label) else {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    };
    if exit_code != Some(0) {
        let detail = String::from_utf8_lossy(stderr);
        let exact_missing = detail.lines().any(|line| {
            line.trim()
                == format!("Could not find service \"{label}\" in domain for user gui: {uid}")
        });
        return if exit_code == Some(113) && exact_missing {
            Observation::Absent
        } else {
            Observation::Unavailable {
                reason: ObservationIssue::IoFailure,
            }
        };
    }
    parse_launchd_for_label(
        &String::from_utf8_lossy(stdout),
        expected_domain,
        expected_label,
    )
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub(crate) fn parse_launchd(output: &str, expected_domain: &str) -> Observation<crate::LaunchdJob> {
    parse_launchd_for_label(output, expected_domain, DAEMON_LABEL)
}

#[cfg(target_os = "macos")]
pub(crate) fn parse_launchd_for_label(
    output: &str,
    expected_domain: &str,
    expected_label: &str,
) -> Observation<crate::LaunchdJob> {
    if launchd_target_for_label(expected_domain, expected_label).is_none() {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    let mut lines = output.lines();
    let Some(header) = lines.next().map(str::trim_end) else {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    };
    if header.trim() != format!("{expected_domain} = {{") {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    let mut depth = 1_i32;
    let mut closed = false;
    let mut fields = std::collections::BTreeMap::<String, Vec<String>>::new();
    for raw in lines {
        let line = raw.trim();
        if closed {
            if !line.is_empty() {
                return Observation::Unavailable {
                    reason: ObservationIssue::ParseFailure,
                };
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        // Only fields directly inside the requested domain are identity
        // evidence. Values inside arguments/environment dictionaries are
        // deliberately ignored.
        if depth == 1
            && !line.contains('{')
            && !line.starts_with('}')
            && let Some((key, value)) = line.split_once(" = ")
        {
            let key = key.trim();
            if matches!(
                key,
                "pid" | "program" | "program identifier" | "state" | "job state"
            ) {
                fields
                    .entry(key.to_owned())
                    .or_default()
                    .push(value.trim().to_owned());
            }
        }
        let (opens, closes) = count_unquoted_braces(line);
        depth = depth + opens as i32 - closes as i32;
        if depth < 0 || opens > 1 || closes > 1 || depth > 32 {
            return Observation::Unavailable {
                reason: ObservationIssue::ParseFailure,
            };
        }
        if depth == 0 {
            if line != "}" {
                return Observation::Unavailable {
                    reason: ObservationIssue::ParseFailure,
                };
            }
            closed = true;
        }
    }
    if !closed || depth != 0 {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    if fields.values().any(|values| values.len() != 1) {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    let one = |key: &str| fields.get(key).and_then(|values| values.first());
    let pid = match one("pid") {
        Some(value) => match value.parse::<u32>() {
            Ok(pid) if pid > 0 => Some(pid),
            _ => {
                return Observation::Unavailable {
                    reason: ObservationIssue::ParseFailure,
                };
            }
        },
        None => None,
    };
    let program_identifier = one("program identifier")
        .and_then(|value| {
            value
                .split_once(" (mode:")
                .filter(|(_, mode)| mode.ends_with(')'))
                .map(|(path, _)| path)
        })
        .filter(|p| Path::new(p).is_relative())
        .map(PathBuf::from);
    if one("program identifier").is_some() && program_identifier.is_none() {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    let absolute_program = one("program").map(PathBuf::from);
    if absolute_program
        .as_ref()
        .is_some_and(|path| !path.is_absolute())
    {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    let program = match (&program_identifier, &absolute_program) {
        (Some(relative), _) => LaunchProgram::BundleRelative(relative.clone()),
        (_, Some(absolute)) => LaunchProgram::Absolute(absolute.clone()),
        _ => {
            return Observation::Unavailable {
                reason: ObservationIssue::ParseFailure,
            };
        }
    };
    if (one("job state").is_some() || one("state").is_some())
        && one("job state")
            .zip(one("state"))
            .is_some_and(|(left, right)| left != right)
        || one("job state").is_none() && one("state").is_none()
    {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    let Some(state) = one("job state").or_else(|| one("state")) else {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    };
    if state.is_empty() {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    if (state == "running" && pid.is_none())
        || program_identifier.is_none() && absolute_program.is_none()
    {
        return Observation::Unavailable {
            reason: ObservationIssue::ParseFailure,
        };
    }
    Observation::Present(crate::LaunchdJob {
        label: expected_label.to_owned(),
        domain: expected_domain.to_owned(),
        pid,
        bundle_program_identifier: program_identifier,
        program,
        absolute_program,
        state: state.to_owned(),
    })
}

#[cfg(target_os = "macos")]
fn launchd_target_for_label<'a>(domain: &str, expected_label: &'a str) -> Option<(u32, &'a str)> {
    let mut parts = domain.split('/');
    let namespace = parts.next()?;
    let uid = parts.next()?.parse::<u32>().ok()?;
    let label = parts.next()?;
    if namespace != "gui" || parts.next().is_some() || label != expected_label {
        return None;
    }
    Some((uid, expected_label))
}

#[cfg(target_os = "macos")]
fn count_unquoted_braces(line: &str) -> (usize, usize) {
    let mut opens = 0;
    let mut closes = 0;
    let mut quoted = false;
    let mut escaped = false;
    for character in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '{' if !quoted => opens += 1,
            '}' if !quoted => closes += 1,
            _ => {}
        }
    }
    (opens, closes)
}

#[cfg(target_os = "macos")]
async fn inspect_daemon(state_dir: &Path) -> Observation<DaemonObservation> {
    use roost_ipc::Client;
    match tokio::time::timeout(COMMAND_DEADLINE, async {
        let mut client = Client::connect(state_dir).await?;
        let status = client.status().await?;
        let notification_helper = if client.supports("notifications.helper.status") {
            match client
                .notification_status()
                .await
                .ok()
                .and_then(|status| {
                    status
                        .get("connection")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .as_deref()
            {
                Some("connected") => HelperConnection::Connected,
                Some("disconnected") => HelperConnection::Disconnected,
                Some("stale") => HelperConnection::Stale,
                Some("unknown") => HelperConnection::Unknown,
                Some(_) | None => HelperConnection::Unavailable,
            }
        } else {
            HelperConnection::Unsupported
        };
        Ok::<_, roost_ipc::ClientError>(DaemonObservation {
            pid: status.pid,
            protocol_version: status.protocol_version,
            uptime_seconds: status.uptime_seconds,
            startup: status.startup,
            notification_helper,
        })
    })
    .await
    {
        Ok(Ok(status)) => Observation::Present(status),
        Ok(Err(roost_ipc::ClientError::Io(_))) => Observation::Unavailable {
            reason: ObservationIssue::ConnectionUnavailable,
        },
        Ok(Err(roost_ipc::ClientError::Rpc(error)))
            if error.code == roost_ipc::VERSION_MISMATCH || error.code == -32601 =>
        {
            Observation::Unavailable {
                reason: ObservationIssue::IncompatibleDaemon,
            }
        }
        Ok(Err(roost_ipc::ClientError::Timeout(_))) | Err(_) => Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
        },
        Ok(Err(roost_ipc::ClientError::Response)) => Observation::Unavailable {
            reason: ObservationIssue::IncompatibleDaemon,
        },
        Ok(Err(_)) => Observation::Unavailable {
            reason: ObservationIssue::ConnectionUnavailable,
        },
    }
}

#[cfg(target_os = "macos")]
struct CommandOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

#[cfg(target_os = "macos")]
async fn bounded_command(program: &str, args: &[&str]) -> Result<CommandOutput, ObservationIssue> {
    use tokio::{
        io::AsyncRead,
        process::{Child, Command},
    };

    async fn read_capped<R: AsyncRead + Unpin>(mut reader: R) -> Result<Vec<u8>, ObservationIssue> {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = reader
                .read(&mut chunk)
                .await
                .map_err(|_| ObservationIssue::IoFailure)?;
            if read == 0 {
                return Ok(bytes);
            }
            if bytes.len().saturating_add(read) > COMMAND_OUTPUT_LIMIT {
                return Err(ObservationIssue::OutputLimit);
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
    }

    async fn terminate(child: &mut Child) {
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
        let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
    }

    let mut child = Command::new(program)
        .args(args)
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|_| ObservationIssue::IoFailure)?;
    let stdout = child.stdout.take().ok_or(ObservationIssue::IoFailure)?;
    let stderr = child.stderr.take().ok_or(ObservationIssue::IoFailure)?;
    let mut stdout_read = Box::pin(read_capped(stdout));
    let mut stderr_read = Box::pin(read_capped(stderr));
    let mut stdout_result = None;
    let mut stderr_result = None;
    let mut status = None;
    let deadline = tokio::time::Instant::now() + COMMAND_DEADLINE;
    loop {
        if status.is_none() {
            status = child.try_wait().map_err(|_| ObservationIssue::IoFailure)?;
        }
        if status.is_some() && stdout_result.is_some() && stderr_result.is_some() {
            return Ok(CommandOutput {
                status: status.take().ok_or(ObservationIssue::IoFailure)?,
                stdout: stdout_result.take().ok_or(ObservationIssue::IoFailure)?,
                stderr: stderr_result.take().ok_or(ObservationIssue::IoFailure)?,
            });
        }
        tokio::select! {
            result = &mut stdout_read, if stdout_result.is_none() => match result {
                Ok(bytes) => stdout_result = Some(bytes),
                Err(reason) => { terminate(&mut child).await; return Err(reason); }
            },
            result = &mut stderr_read, if stderr_result.is_none() => match result {
                Ok(bytes) => stderr_result = Some(bytes),
                Err(reason) => { terminate(&mut child).await; return Err(reason); }
            },
            _ = tokio::time::sleep_until(deadline) => {
                terminate(&mut child).await;
                return Err(ObservationIssue::TimedOut);
            },
            _ = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
    }
}

fn timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

#[cfg(not(target_os = "macos"))]
async fn _inspect_stub(_: &Path) {}
