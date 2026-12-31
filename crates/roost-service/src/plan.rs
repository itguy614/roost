use crate::{ControllerState, ServiceSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Install,
    StartSession,
    EnableDaemonLogin,
    StopNow,
    DisableDaemonLogin,
    Uninstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStep {
    AcquireMaintenanceLock,
    ValidateFixedBundleAndCodeIdentity,
    RefuseForeignOrUncertainCustody,
    RegisterExactLaunchAgent,
    BootstrapExactSessionJob,
    VerifyLaunchdAndIpcIdentity,
    BootoutExactLaunchdJob,
    WaitForOwnedProcessAndGuardianCleanup,
    StopSessionDaemonAndWaitForCleanup,
    PersistDisabledLoginIntentAndOperation,
    UnregisterExactLaunchAgent,
    PreserveUserState,
    RemoveOnlyVerifiedAppFiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationPlan {
    pub operation: Operation,
    pub steps: Vec<PlanStep>,
}

#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    #[error("service observations are incomplete; refresh status before continuing")]
    IncompleteObservation,
    #[error("service or process ownership is conflicting or uncertain")]
    UncertainCustody,
    #[error("the fixed Roost bundle is not verified")]
    BundleNotVerified,
    #[error("service operations require the default Roost state directory")]
    CustomStateDirectory,
    #[error("the bundled launch descriptor does not match the approved contract")]
    DescriptorMismatch,
    #[error("System Settings approval is required; do not bootstrap around consent")]
    ApprovalRequired,
    #[error("registered login services require a separately guarded registered-service start")]
    RegisteredServiceStartNotSupported,
    #[error("stop the session-owned daemon and confirm cleanup before enabling login")]
    StopSessionBeforeEnable,
    #[error("durable login intent or operation state is unavailable; reconcile before continuing")]
    ReconciliationRequired,
    #[error("use Stop Now and confirm daemon and process cleanup before uninstall")]
    StopNowBeforeUninstall,
    #[error("disable login and confirm unregistration before uninstall")]
    DisableLoginBeforeUninstall,
    #[error("operation is not valid in the observed state")]
    InvalidState,
}

/// Construct a pure, non-executable operation plan. No step here performs an
/// OS, filesystem, login-item, or daemon mutation.
pub fn plan(operation: Operation, snapshot: &ServiceSnapshot) -> Result<OperationPlan, PlanError> {
    use ControllerState as State;
    if snapshot.state == State::Conflicted {
        return Err(PlanError::UncertainCustody);
    }
    let mut steps = vec![PlanStep::AcquireMaintenanceLock];
    match operation {
        Operation::Install => {
            return Err(PlanError::BundleNotVerified);
        }
        Operation::StartSession => {
            require_verified_bundle(snapshot)?;
            if matches!(snapshot.state, State::InstalledStopped)
                && !matches!(
                    snapshot.daemon_login_intent,
                    crate::Observation::Present(crate::LoginIntent::NeverRequested)
                )
            {
                return Err(PlanError::ReconciliationRequired);
            }
            match snapshot.state {
                State::ApprovalRequired | State::RunningApprovalRequired => {
                    return Err(PlanError::ApprovalRequired);
                }
                State::RunningManaged => {
                    return Ok(OperationPlan {
                        operation,
                        steps: vec![],
                    });
                }
                State::RunningSessionOnly => {
                    return Ok(OperationPlan {
                        operation,
                        steps: vec![],
                    });
                }
                State::InstalledStopped => steps.push(PlanStep::BootstrapExactSessionJob),
                // Session bootstrap is only for an explicitly session-owned
                // daemon. A registered-but-stopped LaunchAgent must never be
                // bypassed by creating a second session job.
                State::LoginEnabledStopped => {
                    return Err(PlanError::RegisteredServiceStartNotSupported);
                }
                State::UnmanagedDaemon => return Err(PlanError::UncertainCustody),
                State::IncompleteObservation | State::RunningUnhealthy => {
                    return Err(PlanError::IncompleteObservation);
                }
                State::NotInstalledObserved
                | State::InstalledStoppedObserved
                | State::LoginEnabledStoppedObserved
                | State::ApprovalRequiredObserved => {
                    return Err(PlanError::IncompleteObservation);
                }
                _ => return Err(PlanError::InvalidState),
            }
            steps.push(PlanStep::VerifyLaunchdAndIpcIdentity);
        }
        Operation::EnableDaemonLogin => {
            require_verified_bundle(snapshot)?;
            // A matching registration is not sufficient evidence of safe
            // ownership if the daemon or launchd observation conflicts.
            match snapshot.state {
                State::UnmanagedDaemon | State::RunningUnhealthy | State::Conflicted => {
                    return Err(PlanError::UncertainCustody);
                }
                State::IncompleteObservation => return Err(PlanError::IncompleteObservation),
                _ => {}
            }
            match snapshot.registration {
                crate::Observation::Present(crate::ServiceRegistration::NotRegistered)
                    if snapshot.state == State::InstalledStopped =>
                {
                    if !matches!(
                        snapshot.daemon_login_intent,
                        crate::Observation::Present(crate::LoginIntent::NeverRequested)
                    ) {
                        return Err(PlanError::ReconciliationRequired);
                    }
                    steps.push(PlanStep::RegisterExactLaunchAgent)
                }
                crate::Observation::Present(crate::ServiceRegistration::NotRegistered) => {
                    if snapshot.state == State::RunningSessionOnly {
                        return Err(PlanError::StopSessionBeforeEnable);
                    } else {
                        return Err(PlanError::ReconciliationRequired);
                    }
                }
                crate::Observation::Present(crate::ServiceRegistration::Enabled) => {
                    return Ok(OperationPlan {
                        operation,
                        steps: vec![],
                    });
                }
                crate::Observation::Present(crate::ServiceRegistration::RequiresApproval) => {
                    return Err(PlanError::ApprovalRequired);
                }
                crate::Observation::Present(crate::ServiceRegistration::NotFound)
                | crate::Observation::Unavailable { .. }
                | crate::Observation::Absent => return Err(PlanError::IncompleteObservation),
            }
            steps.push(PlanStep::VerifyLaunchdAndIpcIdentity);
        }
        Operation::StopNow => {
            require_verified_bundle(snapshot)?;
            match snapshot.state {
                State::RunningManaged => steps.extend([
                    PlanStep::VerifyLaunchdAndIpcIdentity,
                    PlanStep::StopSessionDaemonAndWaitForCleanup,
                ]),
                State::RunningApprovalRequired => steps.extend([
                    PlanStep::VerifyLaunchdAndIpcIdentity,
                    PlanStep::StopSessionDaemonAndWaitForCleanup,
                ]),
                State::RunningSessionOnly => {
                    steps.push(PlanStep::StopSessionDaemonAndWaitForCleanup)
                }
                State::InstalledStopped | State::LoginEnabledStopped => {
                    return Ok(OperationPlan {
                        operation,
                        steps: vec![],
                    });
                }
                State::UnmanagedDaemon | State::RunningUnhealthy | State::Conflicted => {
                    return Err(PlanError::UncertainCustody);
                }
                _ => return Err(PlanError::IncompleteObservation),
            }
        }
        Operation::DisableDaemonLogin => {
            require_verified_bundle(snapshot)?;
            match snapshot.state {
                State::UnmanagedDaemon
                | State::RunningUnhealthy
                | State::Conflicted
                | State::RunningObserved => {
                    return Err(PlanError::UncertainCustody);
                }
                State::IncompleteObservation => return Err(PlanError::IncompleteObservation),
                _ => {}
            }
            match (&snapshot.registration, snapshot.state) {
                (crate::Observation::Present(crate::ServiceRegistration::NotRegistered), _) => {
                    // The native status is not durable intent, and this
                    // snapshot has no pending-operation observation. Do not
                    // turn NotRegistered into a successful Disable no-op.
                    return Err(PlanError::ReconciliationRequired);
                }
                (
                    crate::Observation::Present(crate::ServiceRegistration::Enabled),
                    State::RunningManaged,
                ) => steps.extend([
                    PlanStep::VerifyLaunchdAndIpcIdentity,
                    PlanStep::PersistDisabledLoginIntentAndOperation,
                    PlanStep::StopSessionDaemonAndWaitForCleanup,
                    PlanStep::UnregisterExactLaunchAgent,
                ]),
                (
                    crate::Observation::Present(crate::ServiceRegistration::Enabled),
                    State::LoginEnabledStopped,
                ) => steps.extend([
                    PlanStep::VerifyLaunchdAndIpcIdentity,
                    PlanStep::PersistDisabledLoginIntentAndOperation,
                    PlanStep::UnregisterExactLaunchAgent,
                ]),
                (
                    crate::Observation::Present(crate::ServiceRegistration::Enabled),
                    State::UnmanagedDaemon | State::RunningUnhealthy | State::Conflicted,
                ) => return Err(PlanError::UncertainCustody),
                (crate::Observation::Present(crate::ServiceRegistration::Enabled), _) => {
                    return Err(PlanError::IncompleteObservation);
                }
                (
                    crate::Observation::Present(crate::ServiceRegistration::RequiresApproval),
                    State::ApprovalRequired,
                ) => {
                    steps.extend([
                        PlanStep::VerifyLaunchdAndIpcIdentity,
                        PlanStep::PersistDisabledLoginIntentAndOperation,
                        PlanStep::UnregisterExactLaunchAgent,
                    ]);
                }
                (
                    crate::Observation::Present(crate::ServiceRegistration::RequiresApproval),
                    State::RunningApprovalRequired,
                ) => steps.extend([
                    PlanStep::VerifyLaunchdAndIpcIdentity,
                    PlanStep::PersistDisabledLoginIntentAndOperation,
                    PlanStep::StopSessionDaemonAndWaitForCleanup,
                    PlanStep::UnregisterExactLaunchAgent,
                ]),
                _ => return Err(PlanError::IncompleteObservation),
            }
        }
        Operation::Uninstall => {
            require_verified_bundle(snapshot)?;
            // This observation-only snapshot cannot prove exact durable
            // never-requested/disabled intent and absence of a pending login
            // operation. Never turn Stop/Disable/Unregister into an implicit
            // uninstall sequence.
            match snapshot.state {
                State::RunningManaged
                | State::RunningApprovalRequired
                | State::RunningSessionOnly => return Err(PlanError::StopNowBeforeUninstall),
                State::LoginEnabledStopped | State::ApprovalRequired => {
                    return Err(PlanError::DisableLoginBeforeUninstall);
                }
                State::InstalledStopped => match snapshot.registration {
                    crate::Observation::Present(
                        crate::ServiceRegistration::Enabled
                        | crate::ServiceRegistration::RequiresApproval,
                    ) => return Err(PlanError::DisableLoginBeforeUninstall),
                    crate::Observation::Present(crate::ServiceRegistration::NotRegistered) => {
                        return Err(PlanError::ReconciliationRequired);
                    }
                    _ => return Err(PlanError::IncompleteObservation),
                },
                State::UnmanagedDaemon | State::RunningUnhealthy | State::RunningObserved => {
                    return Err(PlanError::UncertainCustody);
                }
                State::IncompleteObservation
                | State::NotInstalled
                | State::NotInstalledObserved
                | State::InstalledStoppedObserved
                | State::LoginEnabledStoppedObserved
                | State::ApprovalRequiredObserved
                | State::UnsupportedPlatform => {
                    return Err(PlanError::IncompleteObservation);
                }
                State::Conflicted => return Err(PlanError::UncertainCustody),
            }
        }
    }
    Ok(OperationPlan { operation, steps })
}

fn require_verified_bundle(snapshot: &ServiceSnapshot) -> Result<(), PlanError> {
    if snapshot.state_directory_scope != crate::StateDirectoryScope::DefaultRoostState {
        return Err(PlanError::CustomStateDirectory);
    }
    let crate::Observation::Present(bundle) = &snapshot.installed_bundle else {
        return Err(PlanError::BundleNotVerified);
    };
    if bundle.bundle_identifier != crate::APP_BUNDLE_ID {
        return Err(PlanError::BundleNotVerified);
    }
    let crate::Observation::Present(authority) = &bundle.mutation_authority else {
        return Err(PlanError::BundleNotVerified);
    };
    if authority.identifier != crate::APP_BUNDLE_ID || authority.policy.trim().is_empty() {
        return Err(PlanError::BundleNotVerified);
    }
    let crate::Observation::Present(descriptor) = &bundle.launch_descriptor else {
        return Err(PlanError::BundleNotVerified);
    };
    if descriptor.label != crate::DAEMON_LABEL
        || descriptor.bundle_program != std::path::Path::new("Contents/Helpers/roost-daemon")
        || descriptor.program_arguments != ["Contents/Helpers/roost-daemon"]
        || !descriptor.run_at_load
        || descriptor.keep_alive
        || descriptor.has_keep_alive_key
        || descriptor.has_environment
        || descriptor.has_program_override
        || descriptor.has_working_directory
        || !descriptor.unexpected_keys.is_empty()
    {
        return Err(PlanError::DescriptorMismatch);
    }
    Ok(())
}
