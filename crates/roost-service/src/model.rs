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
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchdJob {
    pub label: String,
    pub pid: Option<u32>,
    pub program: Option<PathBuf>,
    pub state: Option<String>,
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
    InstalledStopped,
    LoginEnabledStopped,
    ApprovalRequired,
    RunningManaged,
    RunningUnhealthy,
    UnmanagedDaemon,
    Conflicted,
    IncompleteObservation,
    UnsupportedPlatform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSnapshot {
    pub observed_at_unix_ms: u64,
    pub installed_bundle: Observation<InstalledBundle>,
    pub daemon_login_intent: Observation<LoginIntent>,
    pub registration: Observation<ServiceRegistration>,
    pub launchd: Observation<LaunchdJob>,
    pub daemon: Observation<DaemonObservation>,
    pub state: ControllerState,
}

impl ServiceSnapshot {
    pub fn from_observations(
        observed_at_unix_ms: u64,
        installed_bundle: Observation<InstalledBundle>,
        daemon_login_intent: Observation<LoginIntent>,
        registration: Observation<ServiceRegistration>,
        launchd: Observation<LaunchdJob>,
        daemon: Observation<DaemonObservation>,
    ) -> Self {
        let state = derive_state(&installed_bundle, &registration, &launchd, &daemon);
        Self {
            observed_at_unix_ms,
            installed_bundle,
            daemon_login_intent,
            registration,
            launchd,
            daemon,
            state,
        }
    }
}

fn derive_state(
    bundle: &Observation<InstalledBundle>,
    registration: &Observation<ServiceRegistration>,
    launchd: &Observation<LaunchdJob>,
    daemon: &Observation<DaemonObservation>,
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
        return match (launchd, daemon) {
            (Observation::Present(_), _) | (_, Observation::Present(_)) => {
                ControllerState::UnmanagedDaemon
            }
            (Observation::Absent, Observation::Absent) => ControllerState::NotInstalled,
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
    if matches!(
        registration,
        Observation::Present(ServiceRegistration::RequiresApproval)
    ) {
        return match (launchd, daemon) {
            (Observation::Present(_), _) => ControllerState::Conflicted,
            (Observation::Absent, Observation::Present(_)) => ControllerState::UnmanagedDaemon,
            (Observation::Absent, Observation::Absent) => ControllerState::ApprovalRequired,
            _ => ControllerState::IncompleteObservation,
        };
    }
    match (launchd, daemon) {
        (Observation::Present(job), Observation::Present(process)) => {
            if job.pid == Some(process.pid)
                && matches!(bundle, Observation::Present(app) if job.program.as_ref() == Some(&app.daemon_executable))
            {
                ControllerState::RunningManaged
            } else {
                ControllerState::Conflicted
            }
        }
        (Observation::Present(_), _) => ControllerState::RunningUnhealthy,
        (Observation::Absent, Observation::Present(_)) => ControllerState::UnmanagedDaemon,
        (Observation::Absent, Observation::Absent) => match registration {
            Observation::Present(ServiceRegistration::Enabled) => {
                ControllerState::LoginEnabledStopped
            }
            Observation::Present(ServiceRegistration::NotRegistered) => {
                ControllerState::InstalledStopped
            }
            _ => ControllerState::IncompleteObservation,
        },
        _ => ControllerState::IncompleteObservation,
    }
}
