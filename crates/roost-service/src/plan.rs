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
    #[error("System Settings approval is required; do not bootstrap around consent")]
    ApprovalRequired,
    #[error("operation is not valid in the observed state")]
    InvalidState,
}

/// Construct a pure, non-executable operation plan. No step here performs an
/// OS, filesystem, login-item, or daemon mutation.
pub fn plan(operation: Operation, snapshot: &ServiceSnapshot) -> Result<OperationPlan, PlanError> {
    use ControllerState as State;
    if snapshot.state == State::ApprovalRequired {
        return Err(PlanError::ApprovalRequired);
    }
    if snapshot.state == State::Conflicted {
        return Err(PlanError::UncertainCustody);
    }
    let mut steps = vec![PlanStep::AcquireMaintenanceLock];
    match operation {
        Operation::Install => {
            if snapshot.state != State::NotInstalled {
                return Err(PlanError::InvalidState);
            }
            steps.extend([
                PlanStep::RefuseForeignOrUncertainCustody,
                PlanStep::ValidateFixedBundleAndCodeIdentity,
            ]);
        }
        Operation::StartSession => {
            require_verified_bundle(snapshot)?;
            match snapshot.state {
                State::RunningManaged => {
                    return Ok(OperationPlan {
                        operation,
                        steps: vec![],
                    });
                }
                State::InstalledStopped => steps.push(PlanStep::BootstrapExactSessionJob),
                State::LoginEnabledStopped => steps.push(PlanStep::BootstrapExactSessionJob),
                State::UnmanagedDaemon => return Err(PlanError::UncertainCustody),
                State::IncompleteObservation | State::RunningUnhealthy => {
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
                    steps.push(PlanStep::RegisterExactLaunchAgent)
                }
                crate::Observation::Present(crate::ServiceRegistration::NotRegistered) => {
                    return Err(PlanError::InvalidState);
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
        Operation::StopNow => match snapshot.state {
            State::RunningManaged => steps.extend([
                PlanStep::VerifyLaunchdAndIpcIdentity,
                PlanStep::BootoutExactLaunchdJob,
                PlanStep::WaitForOwnedProcessAndGuardianCleanup,
            ]),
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
        },
        Operation::DisableDaemonLogin => {
            require_verified_bundle(snapshot)?;
            match snapshot.state {
                State::UnmanagedDaemon | State::RunningUnhealthy | State::Conflicted => {
                    return Err(PlanError::UncertainCustody);
                }
                State::IncompleteObservation => return Err(PlanError::IncompleteObservation),
                _ => {}
            }
            match (&snapshot.registration, snapshot.state) {
                (crate::Observation::Present(crate::ServiceRegistration::NotRegistered), _) => {
                    return Ok(OperationPlan {
                        operation,
                        steps: vec![],
                    });
                }
                (
                    crate::Observation::Present(crate::ServiceRegistration::Enabled),
                    State::RunningManaged,
                ) => steps.extend([
                    PlanStep::UnregisterExactLaunchAgent,
                    PlanStep::WaitForOwnedProcessAndGuardianCleanup,
                ]),
                (
                    crate::Observation::Present(crate::ServiceRegistration::Enabled),
                    State::LoginEnabledStopped,
                ) => steps.push(PlanStep::UnregisterExactLaunchAgent),
                (
                    crate::Observation::Present(crate::ServiceRegistration::Enabled),
                    State::UnmanagedDaemon | State::RunningUnhealthy | State::Conflicted,
                ) => return Err(PlanError::UncertainCustody),
                (crate::Observation::Present(crate::ServiceRegistration::Enabled), _) => {
                    return Err(PlanError::IncompleteObservation);
                }
                (crate::Observation::Present(crate::ServiceRegistration::RequiresApproval), _) => {
                    return Err(PlanError::ApprovalRequired);
                }
                _ => return Err(PlanError::IncompleteObservation),
            }
        }
        Operation::Uninstall => {
            require_verified_bundle(snapshot)?;
            match snapshot.state {
                State::InstalledStopped => {}
                State::LoginEnabledStopped => steps.push(PlanStep::UnregisterExactLaunchAgent),
                State::RunningManaged => {
                    if matches!(
                        snapshot.registration,
                        crate::Observation::Present(crate::ServiceRegistration::Enabled)
                    ) {
                        steps.push(PlanStep::UnregisterExactLaunchAgent);
                    } else if matches!(
                        snapshot.registration,
                        crate::Observation::Present(crate::ServiceRegistration::NotRegistered)
                    ) {
                        steps.push(PlanStep::BootoutExactLaunchdJob);
                    } else if matches!(
                        snapshot.registration,
                        crate::Observation::Present(crate::ServiceRegistration::RequiresApproval)
                    ) {
                        return Err(PlanError::ApprovalRequired);
                    } else {
                        return Err(PlanError::IncompleteObservation);
                    }
                    steps.push(PlanStep::WaitForOwnedProcessAndGuardianCleanup);
                }
                State::UnmanagedDaemon | State::RunningUnhealthy | State::Conflicted => {
                    return Err(PlanError::UncertainCustody);
                }
                State::IncompleteObservation => return Err(PlanError::IncompleteObservation),
                _ => return Err(PlanError::InvalidState),
            }
            steps.extend([
                PlanStep::PreserveUserState,
                PlanStep::RemoveOnlyVerifiedAppFiles,
            ]);
        }
    }
    Ok(OperationPlan { operation, steps })
}

fn require_verified_bundle(snapshot: &ServiceSnapshot) -> Result<(), PlanError> {
    if matches!(
        &snapshot.installed_bundle,
        crate::Observation::Present(bundle)
            if bundle.bundle_identifier == crate::APP_BUNDLE_ID
                && !matches!(bundle.signature, crate::SignatureKind::Unsigned | crate::SignatureKind::Unknown)
    ) {
        Ok(())
    } else {
        Err(PlanError::BundleNotVerified)
    }
}
