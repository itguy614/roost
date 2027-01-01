use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationIssue {
    NotInstalled,
    InvalidPath,
    UntrustedPath,
    WrongBundleIdentity,
    MissingBundleComponent,
    NotRunningFromInstalledBundle,
    MissingAgentPlist,
    UnsupportedPlatform,
    PermissionDenied,
    TimedOut,
    OutputLimit,
    ParseFailure,
    IoFailure,
    IncompatibleDaemon,
    ConnectionUnavailable,
    Unavailable,
    NotPersisted,
    IdentityPolicyUnavailable,
    InvalidProcessIdentity,
    InvalidLaunchDescriptor,
    SignaturePolicyUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum Observation<T> {
    Present(T),
    Absent,
    Unavailable { reason: ObservationIssue },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureKind {
    AdHoc,
    DeveloperSigned { team_identifier: Option<String> },
    Unsigned,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledBundle {
    pub path: PathBuf,
    pub bundle_identifier: String,
    pub gui_executable: PathBuf,
    pub cli_executable: PathBuf,
    pub daemon_executable: PathBuf,
    pub notification_helper: PathBuf,
    pub agent_plist: PathBuf,
    pub signature: SignatureKind,
    pub nested_signatures: Vec<CodeSignatureEvidence>,
    /// A valid code seal is not itself authorization to manage a service.
    pub mutation_authority: Observation<AuthorizedBundleIdentity>,
    pub launch_descriptor: Observation<LaunchAgentDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSignatureEvidence {
    pub path: PathBuf,
    pub identifier: Option<String>,
    pub team_identifier: Option<String>,
    pub cdhash: Option<String>,
    pub seal_valid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizedBundleIdentity {
    /// The explicit policy that authorized this exact code identity. There is
    /// no production or development allow-list in the read-only foundation.
    pub policy: String,
    pub identifier: String,
    pub team_identifier: Option<String>,
    pub cdhash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchAgentDescriptor {
    pub label: String,
    pub bundle_program: PathBuf,
    pub program_arguments: Vec<String>,
    pub run_at_load: bool,
    pub keep_alive: bool,
    pub has_environment: bool,
    pub has_keep_alive_key: bool,
    pub has_program_override: bool,
    pub has_working_directory: bool,
    /// Keys outside the small reviewed LaunchAgent contract. These are kept
    /// visible so the planner can reject any launchd-triggering behavior.
    pub unexpected_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "path", rename_all = "snake_case")]
pub enum LaunchProgram {
    Absolute(PathBuf),
    BundleRelative(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceRegistration {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
}

/// User intent is deliberately distinct from the observed Service Management
/// registration. The current foundation has no durable intent source yet, so
/// it reports `Unavailable(NotPersisted)` rather than inferring intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginIntent {
    /// The durable controller snapshot explicitly records that login
    /// registration has never been requested.
    NeverRequested,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchdJob {
    pub label: String,
    pub domain: String,
    pub pid: Option<u32>,
    pub bundle_program_identifier: Option<PathBuf>,
    pub program: LaunchProgram,
    pub absolute_program: Option<PathBuf>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeProcess {
    pub identity: roost_core::worker_runtime::ProcessIdentity,
    pub executable: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DaemonLockObservation {
    FileAbsent,
    Unlocked {
        device: u64,
        inode: u64,
    },
    Held {
        pid: Option<u32>,
        device: u64,
        inode: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateDirectoryScope {
    DefaultRoostState,
    EnvironmentHomeMismatch,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonObservation {
    pub pid: u32,
    pub protocol_version: u32,
    pub uptime_seconds: u64,
    pub startup: Option<roost_core::worker_runtime::DaemonStartup>,
    pub notification_helper: HelperConnection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperConnection {
    Connected,
    Disconnected,
    Stale,
    Unknown,
    Unsupported,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerState {
    NotInstalled,
    /// The app path is absent, but process absence could not be proven.
    NotInstalledObserved,
    InstalledStopped,
    /// No job/endpoint/lock is observed, but the current snapshot is not a
    /// proof that no process exists. This state never authorizes mutation.
    InstalledStoppedObserved,
    LoginEnabledStopped,
    LoginEnabledStoppedObserved,
    ApprovalRequired,
    ApprovalRequiredObserved,
    RunningManaged,
    RunningSessionOnly,
    RunningObserved,
    RunningApprovalRequired,
    RunningUnhealthy,
    UnmanagedDaemon,
    Conflicted,
    IncompleteObservation,
    UnsupportedPlatform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSnapshot {
    pub observed_at_unix_ms: u64,
    pub state_directory: PathBuf,
    pub state_directory_scope: StateDirectoryScope,
    pub installed_bundle: Observation<InstalledBundle>,
    pub daemon_login_intent: Observation<LoginIntent>,
    pub registration: Observation<ServiceRegistration>,
    pub launchd: Observation<LaunchdJob>,
    pub daemon_lock: Observation<DaemonLockObservation>,
    pub daemon: Observation<DaemonObservation>,
    /// The PID reported by launchd, independently corroborated with macOS
    /// process start identity and actual executable path.
    pub launchd_process: Observation<NativeProcess>,
    /// The PID returned by the daemon endpoint, independently corroborated
    /// with macOS process start identity and actual executable path.
    pub ipc_process: Observation<NativeProcess>,
    pub state: ControllerState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceObservations {
    pub installed_bundle: Observation<InstalledBundle>,
    pub daemon_login_intent: Observation<LoginIntent>,
    pub registration: Observation<ServiceRegistration>,
    pub launchd: Observation<LaunchdJob>,
    pub daemon_lock: Observation<DaemonLockObservation>,
    pub daemon: Observation<DaemonObservation>,
    pub launchd_process: Observation<NativeProcess>,
    pub ipc_process: Observation<NativeProcess>,
}

impl ServiceSnapshot {
    /// Compatibility constructor for pure planner fixtures. Production
    /// inspection uses `from_full_observations` and supplies independent
    /// custody and process evidence.
    pub fn from_observations(
        observed_at_unix_ms: u64,
        installed_bundle: Observation<InstalledBundle>,
        daemon_login_intent: Observation<LoginIntent>,
        registration: Observation<ServiceRegistration>,
        launchd: Observation<LaunchdJob>,
        daemon: Observation<DaemonObservation>,
    ) -> Self {
        Self::from_full_observations(
            observed_at_unix_ms,
            PathBuf::new(),
            StateDirectoryScope::Custom,
            ServiceObservations {
                installed_bundle,
                daemon_login_intent,
                registration,
                launchd,
                daemon_lock: Observation::Unavailable {
                    reason: ObservationIssue::Unavailable,
                },
                daemon,
                launchd_process: Observation::Unavailable {
                    reason: ObservationIssue::Unavailable,
                },
                ipc_process: Observation::Unavailable {
                    reason: ObservationIssue::Unavailable,
                },
            },
        )
    }

    pub fn from_full_observations(
        observed_at_unix_ms: u64,
        state_directory: PathBuf,
        state_directory_scope: StateDirectoryScope,
        observations: ServiceObservations,
    ) -> Self {
        let ServiceObservations {
            installed_bundle,
            daemon_login_intent,
            registration,
            launchd,
            daemon_lock,
            daemon,
            launchd_process,
            ipc_process,
        } = observations;
        let state = derive_state(
            &installed_bundle,
            &registration,
            &launchd,
            &daemon_lock,
            &daemon,
            &launchd_process,
            &ipc_process,
        );
        Self {
            observed_at_unix_ms,
            state_directory,
            state_directory_scope,
            installed_bundle,
            daemon_login_intent,
            registration,
            launchd,
            daemon_lock,
            daemon,
            launchd_process,
            ipc_process,
            state,
        }
    }
}

fn derive_state(
    bundle: &Observation<InstalledBundle>,
    registration: &Observation<ServiceRegistration>,
    launchd: &Observation<LaunchdJob>,
    daemon_lock: &Observation<DaemonLockObservation>,
    daemon: &Observation<DaemonObservation>,
    launchd_process: &Observation<NativeProcess>,
    ipc_process: &Observation<NativeProcess>,
) -> ControllerState {
    if matches!(
        bundle,
        Observation::Unavailable {
            reason: ObservationIssue::UnsupportedPlatform
        }
    ) && matches!(
        registration,
        Observation::Unavailable {
            reason: ObservationIssue::UnsupportedPlatform
        }
    ) && matches!(
        launchd,
        Observation::Unavailable {
            reason: ObservationIssue::UnsupportedPlatform
        }
    ) && matches!(
        daemon,
        Observation::Unavailable {
            reason: ObservationIssue::UnsupportedPlatform
        }
    ) {
        return ControllerState::UnsupportedPlatform;
    }
    if matches!(bundle, Observation::Absent) {
        let lock_clear = matches!(
            daemon_lock,
            Observation::Present(
                DaemonLockObservation::FileAbsent | DaemonLockObservation::Unlocked { .. }
            )
        );
        if matches!(launchd, Observation::Present(_))
            || matches!(daemon, Observation::Present(_))
            || matches!(
                daemon_lock,
                Observation::Present(DaemonLockObservation::Held { .. })
            )
            || matches!(launchd_process, Observation::Present(_))
            || matches!(ipc_process, Observation::Present(_))
        {
            return ControllerState::UnmanagedDaemon;
        }
        return match (launchd, daemon, lock_clear) {
            (Observation::Absent, Observation::Absent, true) => ControllerState::NotInstalled,
            (Observation::Absent, Observation::Unavailable { .. }, true) => {
                ControllerState::NotInstalledObserved
            }
            (Observation::Absent, _, false) => ControllerState::IncompleteObservation,
            _ => ControllerState::IncompleteObservation,
        };
    }
    if matches!(
        bundle,
        Observation::Unavailable {
            reason: ObservationIssue::WrongBundleIdentity
                | ObservationIssue::UntrustedPath
                | ObservationIssue::InvalidPath
                | ObservationIssue::MissingBundleComponent
        }
    ) {
        return ControllerState::Conflicted;
    }
    let lock_clear = matches!(
        daemon_lock,
        Observation::Present(
            DaemonLockObservation::FileAbsent | DaemonLockObservation::Unlocked { .. }
        )
    );
    let no_process_observation = !matches!(launchd_process, Observation::Present(_))
        && !matches!(ipc_process, Observation::Present(_));
    if matches!(
        registration,
        Observation::Present(ServiceRegistration::RequiresApproval)
    ) && matches!(launchd, Observation::Absent)
        && matches!(daemon, Observation::Absent)
        && matches!(
            daemon_lock,
            Observation::Present(
                DaemonLockObservation::FileAbsent | DaemonLockObservation::Unlocked { .. }
            )
        )
        && matches!(launchd_process, Observation::Absent)
        && matches!(ipc_process, Observation::Absent)
    {
        return ControllerState::ApprovalRequired;
    }
    if matches!(launchd, Observation::Absent)
        && matches!(daemon, Observation::Unavailable { .. })
        && lock_clear
        && no_process_observation
    {
        return match registration {
            Observation::Present(ServiceRegistration::NotRegistered) => {
                ControllerState::InstalledStoppedObserved
            }
            Observation::Present(ServiceRegistration::Enabled) => {
                ControllerState::LoginEnabledStoppedObserved
            }
            Observation::Present(ServiceRegistration::RequiresApproval) => {
                ControllerState::ApprovalRequiredObserved
            }
            _ => ControllerState::IncompleteObservation,
        };
    }
    match (launchd, daemon) {
        (Observation::Present(job), Observation::Present(process)) => {
            let exact_program = job.label == crate::DAEMON_LABEL
                && job.domain.ends_with(&format!("/{DAEMON_LABEL}", DAEMON_LABEL = crate::DAEMON_LABEL))
                && (job.bundle_program_identifier.as_ref().is_none_or(|relative| relative == std::path::Path::new("Contents/Helpers/roost-daemon")))
                && job.absolute_program.as_ref().is_none_or(|absolute| matches!(bundle, Observation::Present(app) if absolute == &app.daemon_executable))
                && (matches!((bundle, &job.program),
                    (Observation::Present(app), LaunchProgram::Absolute(path))
                        if path == &app.daemon_executable)
                    || matches!((bundle, &job.program),
                        (Observation::Present(app), LaunchProgram::BundleRelative(path))
                            if app.path.join(path) == app.daemon_executable));
            let exact_native = matches!((launchd_process, ipc_process),
            (Observation::Present(launchd_native), Observation::Present(ipc_native))
                if launchd_native == ipc_native
                    && Some(launchd_native.identity.pid) == job.pid
                    && ipc_native.identity.pid == process.pid
                    && launchd_native.executable == ipc_native.executable
                    && launchd_native.executable == match &job.program {
                        LaunchProgram::Absolute(path) => path.clone(),
                        LaunchProgram::BundleRelative(path) => match bundle {
                            Observation::Present(app) => app.path.join(path),
                            _ => PathBuf::new(),
                        },
                    });
            if !exact_program
                || !exact_native
                || job.pid.unwrap_or(0) == 0
                || job.state != "running"
                || process.protocol_version != 1
            {
                return ControllerState::Conflicted;
            }
            let lock_owner = match daemon_lock {
                Observation::Present(DaemonLockObservation::Held { pid, .. }) => *pid,
                Observation::Unavailable { .. } => return ControllerState::IncompleteObservation,
                _ => return ControllerState::Conflicted,
            };
            if lock_owner.is_none() {
                return ControllerState::RunningObserved;
            }
            if lock_owner != Some(process.pid) {
                return ControllerState::Conflicted;
            }
            match registration {
                Observation::Present(ServiceRegistration::Enabled) => match bundle {
                    Observation::Present(app)
                        if matches!(app.mutation_authority, Observation::Present(_))
                            && matches!(app.launch_descriptor, Observation::Present(_)) =>
                    {
                        ControllerState::RunningManaged
                    }
                    _ => ControllerState::RunningObserved,
                },
                Observation::Present(ServiceRegistration::NotRegistered) => {
                    ControllerState::RunningSessionOnly
                }
                Observation::Present(ServiceRegistration::RequiresApproval) => {
                    ControllerState::RunningApprovalRequired
                }
                _ => ControllerState::RunningObserved,
            }
        }
        (Observation::Present(job), _) => {
            if job.state == "running"
                && matches!(launchd_process, Observation::Present(native)
                if Some(native.identity.pid) == job.pid && native.executable == match &job.program {
                    LaunchProgram::Absolute(path) => path.clone(),
                    LaunchProgram::BundleRelative(path) => match bundle { Observation::Present(app) => app.path.join(path), _ => PathBuf::new() },
                })
                && matches!(
                    daemon_lock,
                    Observation::Present(DaemonLockObservation::Held { .. })
                )
            {
                ControllerState::RunningUnhealthy
            } else {
                ControllerState::IncompleteObservation
            }
        }
        (Observation::Absent, Observation::Present(_)) => ControllerState::UnmanagedDaemon,
        (Observation::Absent, Observation::Absent) => {
            if matches!(launchd_process, Observation::Present(_))
                || matches!(ipc_process, Observation::Present(_))
                || matches!(
                    daemon_lock,
                    Observation::Present(DaemonLockObservation::Held { .. })
                )
            {
                return ControllerState::UnmanagedDaemon;
            }
            if matches!(daemon_lock, Observation::Unavailable { .. }) {
                return ControllerState::IncompleteObservation;
            }
            match registration {
                Observation::Present(ServiceRegistration::Enabled) => match bundle {
                    Observation::Present(app)
                        if matches!(app.mutation_authority, Observation::Present(_))
                            && matches!(app.launch_descriptor, Observation::Present(_)) =>
                    {
                        ControllerState::LoginEnabledStopped
                    }
                    _ => ControllerState::IncompleteObservation,
                },
                Observation::Present(ServiceRegistration::NotRegistered) => {
                    ControllerState::InstalledStopped
                }
                _ => ControllerState::IncompleteObservation,
            }
        }
        _ => ControllerState::IncompleteObservation,
    }
}
