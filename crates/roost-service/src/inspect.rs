use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    APP_BUNDLE_ID, APP_DIRECTORY, DAEMON_LABEL, DAEMON_PLIST, DaemonObservation, HelperConnection,
    InstalledBundle, Observation, ObservationIssue, ServiceRegistration, ServiceSnapshot,
    SignatureKind,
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
    let app_path = home_dir().map(|home| home.join(APP_DIRECTORY));
    let installed_bundle = match app_path.as_deref() {
        Some(path) => inspect_bundle(path).await,
        None => Observation::Unavailable {
            reason: ObservationIssue::InvalidPath,
        },
    };
    let registration = inspect_registration(&installed_bundle);
    let launchd = inspect_launchd().await;
    let daemon = inspect_daemon(state_dir).await;
    ServiceSnapshot::from_observations(
        timestamp_ms(),
        installed_bundle,
        Observation::Unavailable {
            reason: ObservationIssue::NotPersisted,
        },
        registration,
        launchd,
        daemon,
    )
}

#[cfg(target_os = "macos")]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

#[cfg(target_os = "macos")]
async fn inspect_bundle(path: &Path) -> Observation<InstalledBundle> {
    use crate::paths::{FixedAppPath, inspect_fixed_app_path};
    let Some(home) = home_dir() else {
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
    let signature = inspect_signature(path).await;
    if matches!(signature, SignatureKind::Unknown | SignatureKind::Unsigned) {
        return Observation::Unavailable {
            reason: ObservationIssue::UntrustedPath,
        };
    }
    let bundle = InstalledBundle {
        path: path.to_path_buf(),
        bundle_identifier: APP_BUNDLE_ID.to_owned(),
        gui_executable: resolved[0].clone(),
        cli_executable: resolved[1].clone(),
        daemon_executable: resolved[2].clone(),
        notification_helper: resolved[3].clone(),
        agent_plist: resolved[4].clone(),
        signature,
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
async fn inspect_signature(path: &Path) -> SignatureKind {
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
        return SignatureKind::Unknown;
    }
    let output = match bounded_command(
        "/usr/bin/codesign",
        &["-dv", "--verbose=2", path.to_string_lossy().as_ref()],
    )
    .await
    {
        Ok(output) if output.status.success() => output,
        _ => return SignatureKind::Unknown,
    };
    let details = String::from_utf8_lossy(&output.stderr);
    let identifier = details
        .lines()
        .find_map(|line| line.strip_prefix("Identifier="));
    if identifier != Some(APP_BUNDLE_ID) {
        return SignatureKind::Unknown;
    }
    if details.lines().any(|line| line == "Signature=adhoc") {
        SignatureKind::AdHoc
    } else {
        let team_identifier = details
            .lines()
            .find_map(|line| line.strip_prefix("TeamIdentifier="))
            .map(str::to_owned);
        SignatureKind::DeveloperSigned { team_identifier }
    }
}

#[cfg(target_os = "macos")]
fn inspect_registration(bundle: &Observation<InstalledBundle>) -> Observation<ServiceRegistration> {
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
    let name = NSString::from_str(DAEMON_PLIST);
    // SAFETY: the exact fixed plist exists beneath the verified installed app,
    // and the current executable is inside that app bundle. This call only
    // reads Service Management status; it cannot register or launch the agent.
    let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
    // SAFETY: status is a synchronous read-only query on the initialized object.
    let status = unsafe { service.status() };
    let status = match status {
        SMAppServiceStatus::NotRegistered => ServiceRegistration::NotRegistered,
        SMAppServiceStatus::Enabled => ServiceRegistration::Enabled,
        SMAppServiceStatus::RequiresApproval => ServiceRegistration::RequiresApproval,
        SMAppServiceStatus::NotFound => ServiceRegistration::NotFound,
        _ => {
            return Observation::Unavailable {
                reason: ObservationIssue::ParseFailure,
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
        Ok(output) => classify_launchctl(output.status.success(), &output.stdout, &output.stderr),
        Err(reason) => Observation::Unavailable { reason },
    }
}

#[cfg(target_os = "macos")]
fn classify_launchctl(
    success: bool,
    stdout: &[u8],
    stderr: &[u8],
) -> Observation<crate::LaunchdJob> {
    if !success {
        let detail = String::from_utf8_lossy(stderr).to_ascii_lowercase();
        return if detail.contains("could not find service") || detail.contains("service not found")
        {
            Observation::Absent
        } else {
            Observation::Unavailable {
                reason: ObservationIssue::IoFailure,
            }
        };
    }
    parse_launchd(&String::from_utf8_lossy(stdout))
}

#[cfg(target_os = "macos")]
pub(crate) fn parse_launchd(output: &str) -> Observation<crate::LaunchdJob> {
    let pid = output.lines().find_map(|line| {
        line.trim()
            .strip_prefix("pid = ")
            .and_then(|value| value.parse::<u32>().ok())
    });
    let program = output
        .lines()
        .find_map(|line| line.trim().strip_prefix("program = ").map(PathBuf::from));
    let state = output
        .lines()
        .find_map(|line| line.trim().strip_prefix("state = ").map(str::to_owned));
    Observation::Present(crate::LaunchdJob {
        label: DAEMON_LABEL.to_owned(),
        pid,
        program,
        state,
    })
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
        Ok(Err(roost_ipc::ClientError::Io(error)))
            if error.kind() == std::io::ErrorKind::NotFound
                || error.kind() == std::io::ErrorKind::ConnectionRefused =>
        {
            Observation::Absent
        }
        Ok(Err(roost_ipc::ClientError::Rpc(error)))
            if error.code == roost_ipc::VERSION_MISMATCH =>
        {
            Observation::Unavailable {
                reason: ObservationIssue::IncompatibleDaemon,
            }
        }
        Ok(Err(roost_ipc::ClientError::Timeout(_))) | Err(_) => Observation::Unavailable {
            reason: ObservationIssue::TimedOut,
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
