//! Guarded first-registration sequencing for the disposable Milestone 6 test
//! controller.
//!
//! This module deliberately has no Service Management adapter and no CLI
//! caller. Its injected effect boundary lets the operation ordering, durable
//! phase handoff, refusal, timeout, and reconciliation behavior be exercised
//! without making a real login-item mutation available in this slice.

use std::path::Path;
use uuid::Uuid;

use crate::{
    ControllerError, LoginEffectCompletion, LoginMutationEvidence, LoginOperationPhase,
    LoginStateError, LoginStateRecord, LoginTerminalOutcome, OperationExecutorLease,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // The real adapter remains deliberately disconnected in this slice.
pub(crate) enum NativeRegistrationCall {
    /// The native call returned. Its return value is not treated as proof of
    /// registration; a fresh typed observation decides the outcome.
    Returned,
    /// The native call may still be in flight. Do not query or repeat it.
    TimedOutOrUncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginRegistrationOutcome {
    Enabled,
    AwaitingApproval,
    RevokedOrReapprovalRequired,
    Denied,
    NeedsReconciliation,
}

pub(crate) struct RegistrationRequest {
    pub operation_id: Uuid,
    pub explicit_consent: bool,
    pub bundle_fingerprint: String,
    pub evidence: LoginMutationEvidence,
    pub now_unix_ms: u64,
}

/// Effect/persistence boundary for the internal sequencing core.
///
/// `persist` must serialize the login snapshot with its matching operation and
/// registration provenance under a short `MaintenanceLease`, then release
/// that lease before returning. The caller retains the `OperationExecutorLease`
/// across the entire call. `register_once` runs with the maintenance lease
/// released. No implementation in this slice performs a real native effect.
pub(crate) trait LoginRegistrationEffects {
    fn state_directory(&self) -> &Path;
    fn persist(&mut self, state: &LoginStateRecord) -> Result<(), ControllerError>;
    fn register_once(&mut self) -> NativeRegistrationCall;
    fn observe_after_call(&mut self) -> Result<LoginMutationEvidence, ControllerError>;
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LoginRegistrationError {
    #[error(transparent)]
    Controller(#[from] ControllerError),
    #[error(transparent)]
    State(#[from] LoginStateError),
}

/// Sequence a single explicitly consented registration through the existing
/// durable login-state model. There is intentionally no retry path and no
/// service-start operation in the effect interface.
#[allow(dead_code)] // Deliberately disconnected until source/context review authorizes an adapter.
pub(crate) fn execute_registration<E: LoginRegistrationEffects>(
    executor: &OperationExecutorLease,
    current: &LoginStateRecord,
    request: RegistrationRequest,
    effects: &mut E,
) -> Result<(LoginStateRecord, LoginRegistrationOutcome), LoginRegistrationError> {
    if executor.state_directory() != effects.state_directory() {
        return Err(ControllerError::ReconciliationRequired.into());
    }
    let RegistrationRequest {
        operation_id,
        explicit_consent,
        bundle_fingerprint,
        evidence,
        now_unix_ms,
    } = request;
    let prepared = current.begin_enable(
        operation_id,
        explicit_consent,
        bundle_fingerprint,
        evidence,
        now_unix_ms,
    )?;
    effects.persist(&prepared)?;

    let requested_at = now_unix_ms
        .checked_add(1)
        .ok_or(LoginStateError::InvalidState)?;
    let requested = prepared.mark_effect_requested(operation_id, requested_at)?;
    effects.persist(&requested)?;

    if effects.register_once() == NativeRegistrationCall::TimedOutOrUncertain {
        return persist_uncertain(requested, operation_id, later_than(requested_at)?, effects);
    }

    let after = match effects.observe_after_call() {
        Ok(evidence) => evidence,
        Err(_) => {
            return persist_uncertain(requested, operation_id, later_than(requested_at)?, effects);
        }
    };
    let Some(outcome) = terminal_outcome(&after) else {
        return persist_uncertain(requested, operation_id, later_than(requested_at)?, effects);
    };
    match requested.reconcile(
        operation_id,
        outcome,
        LoginEffectCompletion::NativeCallReturned,
        after,
    ) {
        Ok(terminal) => {
            effects.persist(&terminal)?;
            Ok((terminal, map_outcome(outcome)))
        }
        Err(_) => persist_uncertain(requested, operation_id, later_than(requested_at)?, effects),
    }
}

fn later_than(now_unix_ms: u64) -> Result<u64, LoginStateError> {
    now_unix_ms
        .checked_add(1)
        .ok_or(LoginStateError::InvalidState)
}

fn persist_uncertain<E: LoginRegistrationEffects>(
    requested: LoginStateRecord,
    operation_id: Uuid,
    now_unix_ms: u64,
    effects: &mut E,
) -> Result<(LoginStateRecord, LoginRegistrationOutcome), LoginRegistrationError> {
    let uncertain = if requested
        .active_operation
        .as_ref()
        .is_some_and(|operation| operation.phase == LoginOperationPhase::OutcomeUncertain)
    {
        requested
    } else {
        requested.mark_uncertain(operation_id, now_unix_ms)?
    };
    effects.persist(&uncertain)?;
    Ok((uncertain, LoginRegistrationOutcome::NeedsReconciliation))
}

fn terminal_outcome(evidence: &LoginMutationEvidence) -> Option<LoginTerminalOutcome> {
    use crate::{LoginApprovalObservation as Approval, LoginServiceObservation as Service};

    match (evidence.observation.service, evidence.observation.approval) {
        (Service::Enabled, Approval::NotApplicable) => Some(LoginTerminalOutcome::Enabled),
        (Service::RequiresApproval, Approval::AwaitingApproval) => {
            Some(LoginTerminalOutcome::AwaitingApproval)
        }
        (Service::RequiresApproval, Approval::RevokedOrReapprovalRequired) => {
            Some(LoginTerminalOutcome::RevokedOrReapprovalRequired)
        }
        (Service::NotRegistered | Service::NotFound, Approval::Denied) => {
            Some(LoginTerminalOutcome::Denied)
        }
        _ => None,
    }
}

fn map_outcome(outcome: LoginTerminalOutcome) -> LoginRegistrationOutcome {
    match outcome {
        LoginTerminalOutcome::Enabled => LoginRegistrationOutcome::Enabled,
        LoginTerminalOutcome::AwaitingApproval => LoginRegistrationOutcome::AwaitingApproval,
        LoginTerminalOutcome::RevokedOrReapprovalRequired => {
            LoginRegistrationOutcome::RevokedOrReapprovalRequired
        }
        LoginTerminalOutcome::Denied => LoginRegistrationOutcome::Denied,
        LoginTerminalOutcome::Disabled => LoginRegistrationOutcome::NeedsReconciliation,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::PathBuf,
    };

    use super::*;
    use crate::{
        DaemonLoginIntent, DisposableInstallRecord, LoginApprovalObservation, LoginCustodyEvidence,
        LoginIdentityEvidence, LoginJobObservation, LoginNativeObservation, LoginPinnedIdentity,
        LoginProcessObservation, LoginServiceObservation, LoginStateRecord, MaintenanceLease,
        OperationAction, OperationPhase, RegistrationProvenance,
    };

    struct MockEffects {
        state_directory: PathBuf,
        call: NativeRegistrationCall,
        after: Option<LoginMutationEvidence>,
        persisted: Vec<LoginStateRecord>,
        register_calls: usize,
        observe_calls: usize,
        fail_persist_number: Option<usize>,
        maintenance_available_during_effect: bool,
        executor_busy_during_effect: bool,
    }

    impl LoginRegistrationEffects for MockEffects {
        fn state_directory(&self) -> &Path {
            &self.state_directory
        }

        fn persist(&mut self, state: &LoginStateRecord) -> Result<(), ControllerError> {
            let lease = MaintenanceLease::acquire(&self.state_directory)?;
            let active = state.active_operation.as_ref();
            let operation = lease.read_operation()?;
            if let Some(active) = active {
                match active.phase {
                    LoginOperationPhase::Prepared => {
                        if operation.as_ref().is_none_or(|record| {
                            record.operation_id != active.operation_id
                                || record.phase == OperationPhase::Reconciled
                        }) {
                            let mut record = crate::OperationRecord::begin(
                                OperationAction::EnableLogin,
                                active.explicit_consent,
                                Some(active.bundle_fingerprint.clone()),
                            );
                            record.operation_id = active.operation_id;
                            lease.begin_operation(record)?;
                        }
                    }
                    LoginOperationPhase::EffectRequested => {
                        lease.mark_registration_pending(active.operation_id, true)?;
                        lease.advance_operation(
                            active.operation_id,
                            OperationPhase::RegistrationRequested,
                        )?;
                    }
                    LoginOperationPhase::OutcomeUncertain => {
                        lease.advance_operation(
                            active.operation_id,
                            OperationPhase::OutcomeUncertain,
                        )?;
                    }
                }
            } else if let Some(terminal) = &state.last_terminal_operation {
                let provenance = match terminal.outcome {
                    LoginTerminalOutcome::Enabled => RegistrationProvenance::Enabled,
                    LoginTerminalOutcome::AwaitingApproval
                    | LoginTerminalOutcome::RevokedOrReapprovalRequired => {
                        RegistrationProvenance::RequiresApproval
                    }
                    LoginTerminalOutcome::Denied | LoginTerminalOutcome::Disabled => {
                        RegistrationProvenance::Disabled
                    }
                };
                lease.reconcile_registration(terminal.operation_id, provenance)?;
                lease.advance_operation(terminal.operation_id, OperationPhase::Reconciled)?;
            }
            lease.write_login_state(state)?;
            self.persisted.push(state.clone());
            if self.fail_persist_number == Some(self.persisted.len()) {
                return Err(ControllerError::ReconciliationRequired);
            }
            Ok(())
        }

        fn register_once(&mut self) -> NativeRegistrationCall {
            self.register_calls += 1;
            self.maintenance_available_during_effect =
                MaintenanceLease::acquire(&self.state_directory).is_ok();
            self.executor_busy_during_effect = matches!(
                OperationExecutorLease::acquire(&self.state_directory),
                Err(ControllerError::OperationInFlight)
            );
            self.call
        }

        fn observe_after_call(&mut self) -> Result<LoginMutationEvidence, ControllerError> {
            self.observe_calls += 1;
            self.after
                .clone()
                .ok_or(ControllerError::ReconciliationRequired)
        }
    }

    fn evidence(
        service: LoginServiceObservation,
        approval: LoginApprovalObservation,
        job: LoginJobObservation,
        process: LoginProcessObservation,
        custody: LoginCustodyEvidence,
        observed_at_unix_ms: u64,
    ) -> LoginMutationEvidence {
        LoginMutationEvidence {
            app_pin: LoginIdentityEvidence::Verified,
            service_descriptor: LoginIdentityEvidence::Verified,
            bundle_fingerprint: "a".repeat(64),
            service_descriptor_fingerprint: "b".repeat(64),
            custody,
            observation: LoginNativeObservation {
                service,
                approval,
                job,
                process,
                observed_at_unix_ms,
            },
        }
    }

    fn stopped_preflight() -> LoginMutationEvidence {
        evidence(
            LoginServiceObservation::NotFound,
            LoginApprovalObservation::NotApplicable,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
            LoginCustodyEvidence::StoppedConfirmed,
            10,
        )
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        root
    }

    fn state_fixture() -> (tempfile::TempDir, LoginStateRecord) {
        let root = fixture();
        let state_directory = std::fs::canonicalize(root.path()).unwrap();
        let bundle_path = state_directory.join("test.app");
        fs::create_dir(&bundle_path).unwrap();
        fs::set_permissions(&bundle_path, fs::Permissions::from_mode(0o700)).unwrap();
        let bundle_metadata = fs::symlink_metadata(&bundle_path).unwrap();
        let state_metadata = fs::symlink_metadata(&state_directory).unwrap();
        let parent_metadata = fs::symlink_metadata(bundle_path.parent().unwrap()).unwrap();
        let id = Uuid::new_v4();
        let bundle_identifier = format!("dev.roost.m6.disposable.{id}");
        let install = DisposableInstallRecord {
            schema_version: 1,
            bundle_path,
            state_directory: state_directory.clone(),
            state_device: state_metadata.dev(),
            state_inode: state_metadata.ino(),
            bundle_identifier: bundle_identifier.clone(),
            service_label: format!("{bundle_identifier}.daemon"),
            manifest_fingerprint: "a".repeat(64),
            bundle_device: bundle_metadata.dev(),
            bundle_inode: bundle_metadata.ino(),
            bundle_parent_device: parent_metadata.dev(),
            bundle_parent_inode: parent_metadata.ino(),
            install_operation_id: Uuid::new_v4(),
            installed_at_unix_ms: 1,
        };
        let lease = MaintenanceLease::acquire(&state_directory).unwrap();
        lease.write_disposable_install_record(&install).unwrap();
        let registration = lease.initialize_registration_provenance().unwrap();
        let state = LoginStateRecord::from_installer_provenance(
            &registration,
            LoginPinnedIdentity {
                bundle_fingerprint: "a".repeat(64),
                service_descriptor_fingerprint: "b".repeat(64),
            },
        )
        .unwrap();
        lease.write_login_state(&state).unwrap();
        drop(lease);
        (root, state)
    }

    fn mock(state_directory: &std::path::Path) -> MockEffects {
        MockEffects {
            state_directory: fs::canonicalize(state_directory).unwrap(),
            call: NativeRegistrationCall::Returned,
            after: Some(evidence(
                LoginServiceObservation::Enabled,
                LoginApprovalObservation::NotApplicable,
                LoginJobObservation::ExactRegistered,
                LoginProcessObservation::Absent,
                LoginCustodyEvidence::StoppedConfirmed,
                13,
            )),
            persisted: Vec::new(),
            register_calls: 0,
            observe_calls: 0,
            fail_persist_number: None,
            maintenance_available_during_effect: false,
            executor_busy_during_effect: false,
        }
    }

    #[test]
    fn registration_effect_runs_once_after_durable_handoff_and_no_start_api_exists() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        let (state, outcome) = execute_registration(
            &executor,
            &initial,
            RegistrationRequest {
                operation_id: Uuid::new_v4(),
                explicit_consent: true,
                bundle_fingerprint: "a".repeat(64),
                evidence: stopped_preflight(),
                now_unix_ms: 11,
            },
            &mut effects,
        )
        .unwrap();

        assert_eq!(outcome, LoginRegistrationOutcome::Enabled);
        assert_eq!(state.intent, DaemonLoginIntent::Enabled);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.observe_calls, 1);
        assert_eq!(effects.persisted.len(), 3);
        assert_eq!(
            effects.persisted[0]
                .active_operation
                .as_ref()
                .unwrap()
                .phase,
            LoginOperationPhase::Prepared
        );
        assert_eq!(
            effects.persisted[1]
                .active_operation
                .as_ref()
                .unwrap()
                .phase,
            LoginOperationPhase::EffectRequested
        );
        assert!(effects.persisted[2].active_operation.is_none());
        assert!(effects.maintenance_available_during_effect);
        assert!(effects.executor_busy_during_effect);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        assert_eq!(lease.login_state().unwrap().as_ref(), Some(&state));
        assert_eq!(
            lease.registration_record().unwrap().unwrap().provenance,
            RegistrationProvenance::Enabled
        );
        assert_eq!(
            lease.read_operation().unwrap().unwrap().phase,
            OperationPhase::Reconciled
        );
    }

    #[test]
    fn registration_refusals_do_not_persist_or_call_native_effect() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        assert!(matches!(
            execute_registration(
                &executor,
                &initial,
                RegistrationRequest {
                    operation_id: Uuid::new_v4(),
                    explicit_consent: false,
                    bundle_fingerprint: "a".repeat(64),
                    evidence: stopped_preflight(),
                    now_unix_ms: 11,
                },
                &mut effects,
            ),
            Err(LoginRegistrationError::State(
                LoginStateError::ConsentRequired
            ))
        ));
        assert!(effects.persisted.is_empty());
        assert_eq!(effects.register_calls, 0);

        let mut approval = mock(root.path());
        let approval_evidence = evidence(
            LoginServiceObservation::RequiresApproval,
            LoginApprovalObservation::AwaitingApproval,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
            LoginCustodyEvidence::StoppedConfirmed,
            10,
        );
        assert!(matches!(
            execute_registration(
                &executor,
                &initial,
                RegistrationRequest {
                    operation_id: Uuid::new_v4(),
                    explicit_consent: true,
                    bundle_fingerprint: "a".repeat(64),
                    evidence: approval_evidence,
                    now_unix_ms: 11,
                },
                &mut approval,
            ),
            Err(LoginRegistrationError::State(
                LoginStateError::ObservationDoesNotPermit
            ))
        ));
        assert!(approval.persisted.is_empty());
        assert_eq!(approval.register_calls, 0);
    }

    #[test]
    fn mismatched_executor_state_directory_refuses_before_persistence_or_effect() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let other_root = fixture();
        let mut effects = mock(other_root.path());
        assert!(matches!(
            execute_registration(
                &executor,
                &initial,
                RegistrationRequest {
                    operation_id: Uuid::new_v4(),
                    explicit_consent: true,
                    bundle_fingerprint: "a".repeat(64),
                    evidence: stopped_preflight(),
                    now_unix_ms: 11,
                },
                &mut effects,
            ),
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert!(effects.persisted.is_empty());
        assert_eq!(effects.register_calls, 0);
    }

    #[test]
    fn uncertain_call_is_persisted_without_status_poll_or_retry() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        effects.call = NativeRegistrationCall::TimedOutOrUncertain;
        let (state, outcome) = execute_registration(
            &executor,
            &initial,
            RegistrationRequest {
                operation_id: Uuid::new_v4(),
                explicit_consent: true,
                bundle_fingerprint: "a".repeat(64),
                evidence: stopped_preflight(),
                now_unix_ms: 11,
            },
            &mut effects,
        )
        .unwrap();

        assert_eq!(outcome, LoginRegistrationOutcome::NeedsReconciliation);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.observe_calls, 0);
        assert_eq!(effects.persisted.len(), 3);
        assert_eq!(
            effects.persisted[2]
                .active_operation
                .as_ref()
                .unwrap()
                .phase,
            LoginOperationPhase::OutcomeUncertain
        );
        assert_eq!(
            state.active_operation,
            effects.persisted[2].active_operation
        );
    }

    #[test]
    fn failed_post_call_observation_preserves_original_uncertain_operation() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        effects.after = None;
        let (state, outcome) = execute_registration(
            &executor,
            &initial,
            RegistrationRequest {
                operation_id: Uuid::new_v4(),
                explicit_consent: true,
                bundle_fingerprint: "a".repeat(64),
                evidence: stopped_preflight(),
                now_unix_ms: 11,
            },
            &mut effects,
        )
        .unwrap();
        assert_eq!(outcome, LoginRegistrationOutcome::NeedsReconciliation);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.observe_calls, 1);
        assert_eq!(
            state.active_operation.as_ref().unwrap().phase,
            LoginOperationPhase::OutcomeUncertain
        );
        assert_eq!(
            state.active_operation.as_ref().unwrap().operation_id,
            effects.persisted[1]
                .active_operation
                .as_ref()
                .unwrap()
                .operation_id
        );
    }

    #[test]
    fn approval_result_records_intent_without_starting_or_replaying() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        effects.after = Some(evidence(
            LoginServiceObservation::RequiresApproval,
            LoginApprovalObservation::AwaitingApproval,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
            LoginCustodyEvidence::StoppedConfirmed,
            13,
        ));
        let (state, outcome) = execute_registration(
            &executor,
            &initial,
            RegistrationRequest {
                operation_id: Uuid::new_v4(),
                explicit_consent: true,
                bundle_fingerprint: "a".repeat(64),
                evidence: stopped_preflight(),
                now_unix_ms: 11,
            },
            &mut effects,
        )
        .unwrap();
        assert_eq!(outcome, LoginRegistrationOutcome::AwaitingApproval);
        assert_eq!(state.intent, DaemonLoginIntent::Enabled);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.observe_calls, 1);
        assert_eq!(
            state.last_terminal_operation.as_ref().unwrap().outcome,
            LoginTerminalOutcome::AwaitingApproval
        );
    }

    #[test]
    fn persistence_failure_before_effect_keeps_effect_uninvoked() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        effects.fail_persist_number = Some(2);
        assert!(matches!(
            execute_registration(
                &executor,
                &initial,
                RegistrationRequest {
                    operation_id: Uuid::new_v4(),
                    explicit_consent: true,
                    bundle_fingerprint: "a".repeat(64),
                    evidence: stopped_preflight(),
                    now_unix_ms: 11,
                },
                &mut effects,
            ),
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert_eq!(effects.register_calls, 0);
        assert_eq!(effects.persisted.len(), 2);
    }

    #[test]
    fn ambiguous_post_effect_state_keeps_original_operation_pending() {
        let (root, initial) = state_fixture();
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = mock(root.path());
        effects.after = Some(evidence(
            LoginServiceObservation::Unknown,
            LoginApprovalObservation::Unknown,
            LoginJobObservation::Unknown,
            LoginProcessObservation::Unknown,
            LoginCustodyEvidence::Unknown,
            13,
        ));
        let (state, outcome) = execute_registration(
            &executor,
            &initial,
            RegistrationRequest {
                operation_id: Uuid::new_v4(),
                explicit_consent: true,
                bundle_fingerprint: "a".repeat(64),
                evidence: stopped_preflight(),
                now_unix_ms: 11,
            },
            &mut effects,
        )
        .unwrap();
        assert_eq!(outcome, LoginRegistrationOutcome::NeedsReconciliation);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.observe_calls, 1);
        assert_eq!(
            state.active_operation.as_ref().unwrap().phase,
            LoginOperationPhase::OutcomeUncertain
        );
    }
}
