//! Guarded first-registration sequencing for the disposable Milestone 6 test
//! controller.
//!
//! Persistence, durable-state validation, operation fencing, and mirror-write
//! ordering live here and are exercised against the real private files. The
//! only injected boundary is native observation/call behavior. No Service
//! Management adapter, CLI route, or real native effect exists in this slice.

use std::os::unix::fs::MetadataExt;
use uuid::Uuid;

use crate::{
    ControllerError, DaemonLoginIntent, DisposableInstallRecord, LoginEffectCompletion,
    LoginIdentityEvidence, LoginMutationEvidence, LoginOperationAction, LoginOperationPhase,
    LoginPinnedIdentity, LoginStateError, LoginStateRecord, LoginTerminalOutcome, MaintenanceLease,
    OperationAction, OperationExecutorLease, OperationPhase, OperationRecord,
    RegistrationProvenance,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // The real adapter remains deliberately disconnected in this slice.
pub(crate) enum NativeRegistrationCall {
    /// The native call returned. Its result is not treated as proof of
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

#[derive(Debug, Clone, Copy)]
pub(crate) struct RegistrationRequest {
    pub operation_id: Uuid,
    pub expected_state_revision: u64,
    pub explicit_consent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RegistrationEffectContext {
    pub operation_id: Uuid,
    pub pinned_identity: LoginPinnedIdentity,
}

/// Injection boundary for clock and native observations/effect only.
///
/// Observation methods are called while a short `MaintenanceLease` is held.
/// `register_once` is called after that lease is released, while the caller
/// still owns the `OperationExecutorLease`. The exact durable operation and
/// identity pin are passed to every native-facing method.
pub(crate) trait LoginRegistrationEffects {
    fn now_unix_ms(&mut self) -> u64;
    fn observe_pre_effect(
        &mut self,
        context: &RegistrationEffectContext,
    ) -> Result<LoginMutationEvidence, ControllerError>;
    fn register_once(&mut self, context: &RegistrationEffectContext) -> NativeRegistrationCall;
    fn observe_after_call(
        &mut self,
        context: &RegistrationEffectContext,
    ) -> Result<LoginMutationEvidence, ControllerError>;
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LoginRegistrationError {
    #[error(transparent)]
    Controller(#[from] ControllerError),
    #[error(transparent)]
    State(#[from] LoginStateError),
    #[error("durable registration state lock was busy during {0}")]
    MaintenanceBusy(&'static str),
}

fn acquire_maintenance(
    executor: &OperationExecutorLease,
    phase: &'static str,
) -> Result<MaintenanceLease, LoginRegistrationError> {
    match MaintenanceLease::acquire(executor.state_directory()) {
        Ok(lease) => Ok(lease),
        Err(ControllerError::Busy) => Err(LoginRegistrationError::MaintenanceBusy(phase)),
        Err(error) => Err(LoginRegistrationError::Controller(error)),
    }
}

/// Test-only failure points around the ordered durable writes. A failure after
/// one file replacement models a lost reply/crash before the next replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Used by deterministic failure-injection tests.
enum PersistPoint {
    PreparedBeforeOperation,
    PreparedAfterOperation,
    PreparedBeforeRegistration,
    PreparedAfterRegistration,
    PreparedBeforeSnapshot,
    PreparedAfterSnapshot,
    RequestedBeforeOperation,
    RequestedAfterOperation,
    RequestedBeforeSnapshot,
    RequestedAfterSnapshot,
    UncertainBeforeOperation,
    UncertainAfterOperation,
    UncertainBeforeSnapshot,
    UncertainAfterSnapshot,
    TerminalBeforeSnapshot,
    TerminalAfterSnapshot,
    TerminalBeforeRegistration,
    TerminalAfterRegistration,
    TerminalBeforeOperation,
    TerminalAfterOperation,
}

struct StoredRegistrationState {
    login: LoginStateRecord,
}

/// Sequence one explicitly consented registration using the current durable
/// snapshot, not a caller-supplied copy. No automatic retry or service-start
/// path is present.
#[allow(dead_code)] // Deliberately disconnected until later reviewed adapter work.
pub(crate) fn execute_registration<E: LoginRegistrationEffects>(
    executor: &OperationExecutorLease,
    request: RegistrationRequest,
    effects: &mut E,
) -> Result<(LoginStateRecord, LoginRegistrationOutcome), LoginRegistrationError> {
    execute_registration_with_hook(executor, request, effects, |_| Ok(()))
}

fn execute_registration_with_hook<E, F>(
    executor: &OperationExecutorLease,
    request: RegistrationRequest,
    effects: &mut E,
    mut inject: F,
) -> Result<(LoginStateRecord, LoginRegistrationOutcome), LoginRegistrationError>
where
    E: LoginRegistrationEffects,
    F: FnMut(PersistPoint) -> Result<(), ControllerError>,
{
    executor.ensure_current()?;
    if !request.explicit_consent {
        return Err(LoginStateError::ConsentRequired.into());
    }
    let (prepared, context) = {
        let lease = acquire_maintenance(executor, "prepare")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        if stored.login.revision != request.expected_state_revision {
            return Err(ControllerError::ReconciliationRequired.into());
        }
        if stored.login.active_operation.is_some() {
            return Err(LoginStateError::OperationInFlight.into());
        }
        let context = RegistrationEffectContext {
            operation_id: request.operation_id,
            pinned_identity: stored.login.pinned_identity.clone(),
        };
        let evidence = effects.observe_pre_effect(&context)?;
        validate_effect_identity(&context, &evidence)?;
        let prepared = stored.login.begin_enable(
            request.operation_id,
            request.explicit_consent,
            context.pinned_identity.bundle_fingerprint.clone(),
            evidence,
            effects.now_unix_ms(),
        )?;
        persist_prepared(&lease, &prepared, &mut inject)?;
        (prepared, context)
    };

    let requested = {
        executor.ensure_current()?;
        let lease = acquire_maintenance(executor, "effect-requested")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        require_same_login_state(&stored.login, &prepared)?;
        let requested =
            prepared.mark_effect_requested(request.operation_id, effects.now_unix_ms())?;
        persist_requested(&lease, &requested, &mut inject)?;
        requested
    };

    // Final native identity/custody observation is made under the maintenance
    // lease. The lease is released before the effect; executor ownership and
    // the exact operation/pin fence the handoff.
    {
        executor.ensure_current()?;
        let lease = acquire_maintenance(executor, "effect-handoff")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        require_same_login_state(&stored.login, &requested)?;
        let evidence = effects.observe_pre_effect(&context)?;
        requested.validate_registration_handoff(request.operation_id, &evidence)?;
    }

    if effects.register_once(&context) == NativeRegistrationCall::TimedOutOrUncertain {
        return persist_uncertain(
            executor,
            requested,
            request.operation_id,
            effects,
            &mut inject,
        );
    }

    let observed = {
        executor.ensure_current()?;
        let lease = acquire_maintenance(executor, "post-effect-observation")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        require_same_login_state(&stored.login, &requested)?;
        effects.observe_after_call(&context)
    };
    let evidence = match observed {
        Ok(evidence) => evidence,
        Err(_) => {
            return persist_uncertain(
                executor,
                requested,
                request.operation_id,
                effects,
                &mut inject,
            );
        }
    };
    let Some(outcome) = terminal_outcome(&evidence) else {
        return persist_uncertain(
            executor,
            requested,
            request.operation_id,
            effects,
            &mut inject,
        );
    };
    let terminal = match requested.reconcile(
        request.operation_id,
        outcome,
        LoginEffectCompletion::NativeCallReturned,
        evidence,
    ) {
        Ok(terminal) => terminal,
        Err(_) => {
            return persist_uncertain(
                executor,
                requested,
                request.operation_id,
                effects,
                &mut inject,
            );
        }
    };

    executor.ensure_current()?;
    let lease = acquire_maintenance(executor, "terminal-publication")?;
    executor.ensure_current()?;
    let stored = read_consistent_state(&lease)?;
    require_same_login_state(&stored.login, &requested)?;
    persist_terminal(&lease, &terminal, &mut inject)?;
    Ok((terminal, map_outcome(outcome)))
}

fn validate_effect_identity(
    context: &RegistrationEffectContext,
    evidence: &LoginMutationEvidence,
) -> Result<(), LoginStateError> {
    if evidence.app_pin != LoginIdentityEvidence::Verified
        || evidence.service_descriptor != LoginIdentityEvidence::Verified
        || evidence.bundle_fingerprint != context.pinned_identity.bundle_fingerprint
        || evidence.service_descriptor_fingerprint
            != context.pinned_identity.service_descriptor_fingerprint
    {
        return Err(LoginStateError::IdentityUnverified);
    }
    Ok(())
}

fn read_consistent_state(
    lease: &MaintenanceLease,
) -> Result<StoredRegistrationState, ControllerError> {
    let install = lease
        .disposable_install_record()?
        .ok_or(ControllerError::ReconciliationRequired)?;
    validate_install_pin(lease, &install)?;
    let login = lease
        .login_state()?
        .ok_or(ControllerError::ReconciliationRequired)?;
    login
        .validate()
        .map_err(|_| ControllerError::InvalidRecord)?;
    if login.pinned_identity.bundle_fingerprint != install.manifest_fingerprint {
        return Err(ControllerError::IdentityUnavailable);
    }
    let registration = lease
        .registration_record()?
        .ok_or(ControllerError::ReconciliationRequired)?;
    let operation = lease.read_operation()?;
    validate_legacy_mirrors(&login, &registration, operation.as_ref())?;
    Ok(StoredRegistrationState { login })
}

fn validate_install_pin(
    lease: &MaintenanceLease,
    install: &DisposableInstallRecord,
) -> Result<(), ControllerError> {
    let state_dir = lease.state_directory();
    let state_metadata = std::fs::symlink_metadata(state_dir)?;
    let bundle_metadata = std::fs::symlink_metadata(&install.bundle_path)?;
    let parent = install
        .bundle_path
        .parent()
        .ok_or(ControllerError::UntrustedDirectory)?;
    let parent_metadata = std::fs::symlink_metadata(parent)?;
    if install.schema_version != 1
        || install.state_directory != state_dir
        || state_metadata.file_type().is_symlink()
        || !state_metadata.is_dir()
        || state_metadata.dev() != install.state_device
        || state_metadata.ino() != install.state_inode
        || bundle_metadata.file_type().is_symlink()
        || !bundle_metadata.is_dir()
        || bundle_metadata.uid() != unsafe { libc::geteuid() }
        || bundle_metadata.dev() != install.bundle_device
        || bundle_metadata.ino() != install.bundle_inode
        || parent_metadata.dev() != install.bundle_parent_device
        || parent_metadata.ino() != install.bundle_parent_inode
        || !install
            .bundle_identifier
            .starts_with("dev.roost.m6.disposable.")
        || install.service_label != format!("{}.daemon", install.bundle_identifier)
        || !valid_digest(&install.manifest_fingerprint)
        || install.install_operation_id.is_nil()
    {
        return Err(ControllerError::IdentityUnavailable);
    }
    Ok(())
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// The login snapshot is authoritative. Legacy registration and operation
/// mirrors may lag only in the fail-closed direction: active login work must
/// have the same pending UUID in both mirrors; terminal login state is not
/// usable for another operation until both mirrors agree and are reconciled.
fn validate_legacy_mirrors(
    login: &LoginStateRecord,
    registration: &crate::RegistrationRecord,
    operation: Option<&OperationRecord>,
) -> Result<(), ControllerError> {
    if registration.schema_version != 1 {
        return Err(ControllerError::ReconciliationRequired);
    }
    if let Some(active) = &login.active_operation {
        let expected_phase = match active.phase {
            LoginOperationPhase::Prepared => OperationPhase::Prepared,
            LoginOperationPhase::EffectRequested => OperationPhase::RegistrationRequested,
            LoginOperationPhase::OutcomeUncertain => OperationPhase::OutcomeUncertain,
        };
        let Some(operation) = operation else {
            return Err(ControllerError::ReconciliationRequired);
        };
        if active.action != LoginOperationAction::Enable
            || login.intent != DaemonLoginIntent::Enabled
            || registration.provenance != RegistrationProvenance::RegistrationPending
            || registration.operation_id != Some(active.operation_id)
            || operation.operation_id != active.operation_id
            || operation.action != OperationAction::EnableLogin
            || operation.phase != expected_phase
            || !operation.explicit_consent
            || operation.source_build_sha256.as_deref() != Some(active.bundle_fingerprint.as_str())
            || operation.target_path.is_some()
            || operation.cleanup_required
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        return Ok(());
    }

    if let Some(terminal) = &login.last_terminal_operation {
        let Some(operation) = operation else {
            return Err(ControllerError::ReconciliationRequired);
        };
        let expected_action = match terminal.action {
            LoginOperationAction::Enable => OperationAction::EnableLogin,
            LoginOperationAction::Disable => OperationAction::DisableLogin,
        };
        if operation.operation_id != terminal.operation_id
            || operation.action != expected_action
            || operation.phase != OperationPhase::Reconciled
            || !operation.explicit_consent
            || operation.source_build_sha256.as_deref()
                != Some(terminal.bundle_fingerprint.as_str())
            || registration.operation_id != Some(terminal.operation_id)
            || registration.provenance != terminal_registration_provenance(terminal.outcome)
        {
            return Err(ControllerError::ReconciliationRequired);
        }
        return Ok(());
    }

    if login.intent != DaemonLoginIntent::NeverRequested
        || registration.provenance != RegistrationProvenance::NeverRequested
        || registration.operation_id.is_some()
        || operation.is_some_and(|record| {
            record.needs_reconciliation()
                || matches!(
                    record.action,
                    OperationAction::EnableLogin | OperationAction::DisableLogin
                )
        })
    {
        return Err(ControllerError::ReconciliationRequired);
    }
    Ok(())
}

fn terminal_registration_provenance(outcome: LoginTerminalOutcome) -> RegistrationProvenance {
    match outcome {
        LoginTerminalOutcome::Enabled => RegistrationProvenance::Enabled,
        LoginTerminalOutcome::AwaitingApproval
        | LoginTerminalOutcome::RevokedOrReapprovalRequired => {
            RegistrationProvenance::RequiresApproval
        }
        LoginTerminalOutcome::Denied | LoginTerminalOutcome::Disabled => {
            RegistrationProvenance::Disabled
        }
    }
}

fn require_same_login_state(
    observed: &LoginStateRecord,
    expected: &LoginStateRecord,
) -> Result<(), ControllerError> {
    if observed == expected {
        Ok(())
    } else {
        Err(ControllerError::ReconciliationRequired)
    }
}

fn persist_prepared<F>(
    lease: &MaintenanceLease,
    prepared: &LoginStateRecord,
    inject: &mut F,
) -> Result<(), ControllerError>
where
    F: FnMut(PersistPoint) -> Result<(), ControllerError>,
{
    let active = prepared
        .active_operation
        .as_ref()
        .ok_or(ControllerError::InvalidRecord)?;
    inject(PersistPoint::PreparedBeforeOperation)?;
    let mut operation = OperationRecord::begin(
        OperationAction::EnableLogin,
        active.explicit_consent,
        Some(active.bundle_fingerprint.clone()),
    );
    operation.operation_id = active.operation_id;
    lease.begin_operation(operation)?;
    inject(PersistPoint::PreparedAfterOperation)?;
    inject(PersistPoint::PreparedBeforeRegistration)?;
    lease.mark_registration_pending(active.operation_id, active.explicit_consent)?;
    inject(PersistPoint::PreparedAfterRegistration)?;
    inject(PersistPoint::PreparedBeforeSnapshot)?;
    lease.write_login_state(prepared)?;
    inject(PersistPoint::PreparedAfterSnapshot)
}

fn persist_requested<F>(
    lease: &MaintenanceLease,
    requested: &LoginStateRecord,
    inject: &mut F,
) -> Result<(), ControllerError>
where
    F: FnMut(PersistPoint) -> Result<(), ControllerError>,
{
    let active = requested
        .active_operation
        .as_ref()
        .ok_or(ControllerError::InvalidRecord)?;
    inject(PersistPoint::RequestedBeforeOperation)?;
    lease.advance_operation(active.operation_id, OperationPhase::RegistrationRequested)?;
    inject(PersistPoint::RequestedAfterOperation)?;
    inject(PersistPoint::RequestedBeforeSnapshot)?;
    lease.write_login_state(requested)?;
    inject(PersistPoint::RequestedAfterSnapshot)
}

fn persist_uncertain_state<F>(
    lease: &MaintenanceLease,
    uncertain: &LoginStateRecord,
    inject: &mut F,
) -> Result<(), ControllerError>
where
    F: FnMut(PersistPoint) -> Result<(), ControllerError>,
{
    let active = uncertain
        .active_operation
        .as_ref()
        .ok_or(ControllerError::InvalidRecord)?;
    inject(PersistPoint::UncertainBeforeOperation)?;
    lease.advance_operation(active.operation_id, OperationPhase::OutcomeUncertain)?;
    inject(PersistPoint::UncertainAfterOperation)?;
    inject(PersistPoint::UncertainBeforeSnapshot)?;
    lease.write_login_state(uncertain)?;
    inject(PersistPoint::UncertainAfterSnapshot)
}

fn persist_terminal<F>(
    lease: &MaintenanceLease,
    terminal: &LoginStateRecord,
    inject: &mut F,
) -> Result<(), ControllerError>
where
    F: FnMut(PersistPoint) -> Result<(), ControllerError>,
{
    let operation = terminal
        .last_terminal_operation
        .as_ref()
        .ok_or(ControllerError::InvalidRecord)?;
    inject(PersistPoint::TerminalBeforeSnapshot)?;
    // Publish the authoritative snapshot first. A crash afterwards can leave
    // only stale pending mirrors, which continue to block replacement work.
    lease.write_login_state(terminal)?;
    inject(PersistPoint::TerminalAfterSnapshot)?;
    inject(PersistPoint::TerminalBeforeRegistration)?;
    lease.reconcile_registration(
        operation.operation_id,
        terminal_registration_provenance(operation.outcome),
    )?;
    inject(PersistPoint::TerminalAfterRegistration)?;
    inject(PersistPoint::TerminalBeforeOperation)?;
    lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
    inject(PersistPoint::TerminalAfterOperation)
}

fn persist_uncertain<E, F>(
    executor: &OperationExecutorLease,
    requested: LoginStateRecord,
    operation_id: Uuid,
    effects: &mut E,
    inject: &mut F,
) -> Result<(LoginStateRecord, LoginRegistrationOutcome), LoginRegistrationError>
where
    E: LoginRegistrationEffects,
    F: FnMut(PersistPoint) -> Result<(), ControllerError>,
{
    executor.ensure_current()?;
    let lease = acquire_maintenance(executor, "uncertain-publication")?;
    executor.ensure_current()?;
    let stored = read_consistent_state(&lease)?;
    require_same_login_state(&stored.login, &requested)?;
    let uncertain = requested.mark_uncertain(operation_id, effects.now_unix_ms())?;
    persist_uncertain_state(&lease, &uncertain, inject)?;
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
        collections::VecDeque,
        fs,
        os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        path::PathBuf,
    };

    use super::*;
    use crate::{
        LoginApprovalObservation, LoginCustodyEvidence, LoginJobObservation,
        LoginNativeObservation, LoginProcessObservation, LoginServiceObservation,
    };

    struct MockEffects {
        state_directory: PathBuf,
        call: NativeRegistrationCall,
        preflight: VecDeque<LoginMutationEvidence>,
        after: Option<LoginMutationEvidence>,
        clock: VecDeque<u64>,
        register_calls: usize,
        pre_effect_observations: usize,
        post_effect_observations: usize,
        pre_effect_saw_maintenance_held: bool,
        effect_saw_maintenance_released: bool,
        effect_saw_executor_held: bool,
        seen_context: Option<RegistrationEffectContext>,
    }

    impl LoginRegistrationEffects for MockEffects {
        fn now_unix_ms(&mut self) -> u64 {
            self.clock.pop_front().expect("test clock has a value")
        }

        fn observe_pre_effect(
            &mut self,
            context: &RegistrationEffectContext,
        ) -> Result<LoginMutationEvidence, ControllerError> {
            self.pre_effect_observations += 1;
            self.seen_context = Some(context.clone());
            self.pre_effect_saw_maintenance_held |= matches!(
                MaintenanceLease::acquire(&self.state_directory),
                Err(ControllerError::Busy)
            );
            self.preflight
                .pop_front()
                .ok_or(ControllerError::ReconciliationRequired)
        }

        fn register_once(&mut self, context: &RegistrationEffectContext) -> NativeRegistrationCall {
            self.register_calls += 1;
            self.seen_context = Some(context.clone());
            self.effect_saw_maintenance_released =
                MaintenanceLease::acquire(&self.state_directory).is_ok();
            self.effect_saw_executor_held = matches!(
                OperationExecutorLease::acquire(&self.state_directory),
                Err(ControllerError::OperationInFlight)
            );
            self.call
        }

        fn observe_after_call(
            &mut self,
            context: &RegistrationEffectContext,
        ) -> Result<LoginMutationEvidence, ControllerError> {
            self.post_effect_observations += 1;
            self.seen_context = Some(context.clone());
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

    fn stopped_at(time: u64) -> LoginMutationEvidence {
        evidence(
            LoginServiceObservation::NotFound,
            LoginApprovalObservation::NotApplicable,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
            LoginCustodyEvidence::StoppedConfirmed,
            time,
        )
    }

    fn enabled_at(time: u64) -> LoginMutationEvidence {
        evidence(
            LoginServiceObservation::Enabled,
            LoginApprovalObservation::NotApplicable,
            LoginJobObservation::ExactRegistered,
            LoginProcessObservation::Absent,
            LoginCustodyEvidence::StoppedConfirmed,
            time,
        )
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        root
    }

    fn initial_state(root: &tempfile::TempDir) -> LoginStateRecord {
        let state_directory = fs::canonicalize(root.path()).unwrap();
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
        state
    }

    fn effects(root: &tempfile::TempDir) -> MockEffects {
        MockEffects {
            state_directory: fs::canonicalize(root.path()).unwrap(),
            call: NativeRegistrationCall::Returned,
            preflight: VecDeque::from([stopped_at(10), stopped_at(13)]),
            after: Some(enabled_at(14)),
            clock: VecDeque::from([11, 12, 15]),
            register_calls: 0,
            pre_effect_observations: 0,
            post_effect_observations: 0,
            pre_effect_saw_maintenance_held: false,
            effect_saw_maintenance_released: false,
            effect_saw_executor_held: false,
            seen_context: None,
        }
    }

    fn request(state: &LoginStateRecord) -> RegistrationRequest {
        RegistrationRequest {
            operation_id: Uuid::new_v4(),
            expected_state_revision: state.revision,
            explicit_consent: true,
        }
    }

    fn success(
        root: &tempfile::TempDir,
        state: &LoginStateRecord,
    ) -> (LoginStateRecord, LoginRegistrationOutcome, MockEffects) {
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(root);
        let (terminal, outcome) =
            execute_registration(&executor, request(state), &mut effects).unwrap();
        (terminal, outcome, effects)
    }

    #[test]
    fn registration_persists_and_revalidates_before_one_effect_with_lock_handoff() {
        let root = fixture();
        let initial = initial_state(&root);
        let (terminal, outcome, effects) = success(&root, &initial);

        assert_eq!(outcome, LoginRegistrationOutcome::Enabled);
        assert_eq!(terminal.intent, DaemonLoginIntent::Enabled);
        let terminal_operation = terminal.last_terminal_operation.as_ref().unwrap();
        assert_eq!(terminal_operation.observed_at_unix_ms, 14);
        assert_eq!(terminal_operation.operation_updated_at_unix_ms, 12);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.pre_effect_observations, 2);
        assert_eq!(effects.post_effect_observations, 1);
        assert!(effects.pre_effect_saw_maintenance_held);
        assert!(effects.effect_saw_maintenance_released);
        assert!(effects.effect_saw_executor_held);
        assert_eq!(
            effects.seen_context.unwrap(),
            RegistrationEffectContext {
                operation_id: terminal
                    .last_terminal_operation
                    .as_ref()
                    .unwrap()
                    .operation_id,
                pinned_identity: terminal.pinned_identity.clone(),
            }
        );
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        assert_eq!(lease.login_state().unwrap(), Some(terminal));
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
    fn backward_phase_clock_leaves_prepared_operation_pending_without_effect() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.clock = VecDeque::from([11, 10]);

        assert!(matches!(
            execute_registration(&executor, request(&initial), &mut effects),
            Err(LoginRegistrationError::State(
                LoginStateError::InvalidTransition
            ))
        ));
        assert_eq!(effects.register_calls, 0);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        let state = lease.login_state().unwrap().unwrap();
        assert_eq!(
            state.active_operation.as_ref().unwrap().phase,
            LoginOperationPhase::Prepared
        );
        assert_eq!(state.active_operation.unwrap().created_at_unix_ms, 11);
    }

    #[test]
    fn refusal_stale_revision_and_identity_mismatch_do_not_write_or_call() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut refused = effects(&root);
        let mut no_consent = request(&initial);
        no_consent.explicit_consent = false;
        assert!(matches!(
            execute_registration(&executor, no_consent, &mut refused),
            Err(LoginRegistrationError::State(
                LoginStateError::ConsentRequired
            ))
        ));
        assert_eq!(refused.pre_effect_observations, 0);
        assert_eq!(refused.register_calls, 0);

        let mut stale = effects(&root);
        let mut stale_request = request(&initial);
        stale_request.expected_state_revision += 1;
        assert!(matches!(
            execute_registration(&executor, stale_request, &mut stale),
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert_eq!(stale.pre_effect_observations, 0);
        assert_eq!(stale.register_calls, 0);

        let mut wrong_identity = effects(&root);
        wrong_identity.preflight[0].service_descriptor_fingerprint = "c".repeat(64);
        assert!(matches!(
            execute_registration(&executor, request(&initial), &mut wrong_identity),
            Err(LoginRegistrationError::State(
                LoginStateError::IdentityUnverified
            ))
        ));
        assert_eq!(wrong_identity.register_calls, 0);
        assert_eq!(
            MaintenanceLease::read_login_state_at(root.path()).unwrap(),
            Some(initial)
        );
    }

    #[test]
    fn replaced_executor_lock_inode_refuses_before_observation_or_persistence() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let lock_path = root.path().join("service-operation-executor.lock");
        fs::remove_file(&lock_path).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&lock_path)
            .unwrap();
        let mut effects = effects(&root);
        assert!(matches!(
            execute_registration(&executor, request(&initial), &mut effects),
            Err(LoginRegistrationError::Controller(
                ControllerError::UntrustedFile
            ))
        ));
        assert_eq!(effects.pre_effect_observations, 0);
        assert_eq!(effects.register_calls, 0);
        assert_eq!(
            MaintenanceLease::read_login_state_at(root.path()).unwrap(),
            Some(initial)
        );
    }

    #[test]
    fn pre_effect_observation_change_leaves_requested_operation_pending_without_call() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.preflight[1] = enabled_at(13);
        assert!(matches!(
            execute_registration(&executor, request(&initial), &mut effects),
            Err(LoginRegistrationError::State(
                LoginStateError::ObservationDoesNotPermit
            ))
        ));
        assert_eq!(effects.register_calls, 0);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        let state = lease.login_state().unwrap().unwrap();
        assert_eq!(
            state.active_operation.unwrap().phase,
            LoginOperationPhase::EffectRequested
        );
        assert_eq!(
            lease.read_operation().unwrap().unwrap().phase,
            OperationPhase::RegistrationRequested
        );
    }

    #[test]
    fn uncertain_native_return_persists_original_uuid_without_status_poll_or_replay() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let original_request = request(&initial);
        let mut effects = effects(&root);
        effects.call = NativeRegistrationCall::TimedOutOrUncertain;

        let (uncertain, outcome) =
            execute_registration(&executor, original_request, &mut effects).unwrap();
        assert_eq!(outcome, LoginRegistrationOutcome::NeedsReconciliation);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.post_effect_observations, 0);
        let active = uncertain.active_operation.as_ref().unwrap();
        assert_eq!(active.operation_id, original_request.operation_id);
        assert_eq!(active.phase, LoginOperationPhase::OutcomeUncertain);

        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        let registration = lease.registration_record().unwrap().unwrap();
        let operation = lease.read_operation().unwrap().unwrap();
        assert_eq!(
            registration.operation_id,
            Some(original_request.operation_id)
        );
        assert_eq!(
            registration.provenance,
            RegistrationProvenance::RegistrationPending
        );
        assert_eq!(operation.operation_id, original_request.operation_id);
        assert_eq!(operation.phase, OperationPhase::OutcomeUncertain);
        assert!(validate_legacy_mirrors(&uncertain, &registration, Some(&operation)).is_ok());
        drop(lease);

        assert!(matches!(
            execute_registration(&executor, original_request, &mut effects),
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.pre_effect_observations, 2);
    }

    #[test]
    fn injected_failure_at_every_write_boundary_keeps_mirrors_fail_closed() {
        let points = [
            PersistPoint::PreparedBeforeOperation,
            PersistPoint::PreparedAfterOperation,
            PersistPoint::PreparedBeforeRegistration,
            PersistPoint::PreparedAfterRegistration,
            PersistPoint::PreparedBeforeSnapshot,
            PersistPoint::PreparedAfterSnapshot,
            PersistPoint::RequestedBeforeOperation,
            PersistPoint::RequestedAfterOperation,
            PersistPoint::RequestedBeforeSnapshot,
            PersistPoint::RequestedAfterSnapshot,
            PersistPoint::UncertainBeforeOperation,
            PersistPoint::UncertainAfterOperation,
            PersistPoint::UncertainBeforeSnapshot,
            PersistPoint::UncertainAfterSnapshot,
            PersistPoint::TerminalBeforeSnapshot,
            PersistPoint::TerminalAfterSnapshot,
            PersistPoint::TerminalBeforeRegistration,
            PersistPoint::TerminalAfterRegistration,
            PersistPoint::TerminalBeforeOperation,
            PersistPoint::TerminalAfterOperation,
        ];
        for point in points {
            let root = fixture();
            let initial = initial_state(&root);
            let original_request = request(&initial);
            let executor = OperationExecutorLease::acquire(root.path()).unwrap();
            let mut mock_effects = effects(&root);
            if matches!(
                point,
                PersistPoint::UncertainBeforeOperation
                    | PersistPoint::UncertainAfterOperation
                    | PersistPoint::UncertainBeforeSnapshot
                    | PersistPoint::UncertainAfterSnapshot
            ) {
                mock_effects.call = NativeRegistrationCall::TimedOutOrUncertain;
            }
            let result = execute_registration_with_hook(
                &executor,
                original_request,
                &mut mock_effects,
                |at| {
                    if at == point {
                        Err(ControllerError::ReconciliationRequired)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(result.is_err(), "failure point {point:?} was not reached");
            assert!(mock_effects.register_calls <= 1, "{point:?}");

            let lease = MaintenanceLease::acquire(root.path()).unwrap();
            let login = lease.login_state().unwrap().unwrap();
            let registration = lease.registration_record().unwrap().unwrap();
            let operation = lease.read_operation().unwrap();
            let mirrors = validate_legacy_mirrors(&login, &registration, operation.as_ref());
            let fully_committed_boundary = matches!(
                point,
                PersistPoint::PreparedBeforeOperation
                    | PersistPoint::PreparedAfterSnapshot
                    | PersistPoint::RequestedBeforeOperation
                    | PersistPoint::RequestedAfterSnapshot
                    | PersistPoint::UncertainBeforeOperation
                    | PersistPoint::UncertainAfterSnapshot
                    | PersistPoint::TerminalBeforeSnapshot
                    | PersistPoint::TerminalAfterOperation
            );
            assert_eq!(
                mirrors.is_ok(),
                fully_committed_boundary,
                "unexpected mirror validation at {point:?}: {mirrors:?}"
            );
            let login_agent_start_is_authorized = lease
                .authorize_daemon_start(crate::DaemonStartRequest {
                    source: crate::StartupSource::LoginAgent,
                    operation_id: None,
                })
                .is_ok();
            assert_eq!(
                login_agent_start_is_authorized,
                matches!(
                    point,
                    PersistPoint::RequestedAfterSnapshot
                        | PersistPoint::UncertainBeforeOperation
                        | PersistPoint::TerminalBeforeSnapshot
                        | PersistPoint::TerminalAfterOperation
                ),
                "startup authorization disagreed with the authoritative login phase at {point:?}"
            );
            if let Some(active) = login.active_operation.as_ref() {
                assert_eq!(
                    active.operation_id, original_request.operation_id,
                    "original UUID was not retained at {point:?}"
                );
            }
            drop(lease);

            // A second explicit call with the original revision must never
            // reuse a partially written/terminal mirror as permission to act.
            // A failure before the first operation write leaves no durable
            // attempt and no effect, so no retry is performed in this case.
            if point == PersistPoint::PreparedBeforeOperation {
                assert_eq!(
                    MaintenanceLease::read_login_state_at(root.path()).unwrap(),
                    Some(initial)
                );
                continue;
            }
            drop(executor);
            let next_executor = OperationExecutorLease::acquire(root.path()).unwrap();
            let mut retry = effects(&root);
            assert!(execute_registration(&next_executor, original_request, &mut retry).is_err());
            assert_eq!(retry.register_calls, 0, "{point:?}");
        }
    }

    #[test]
    fn approval_result_is_terminal_and_never_starts_or_replays_a_service() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.after = Some(evidence(
            LoginServiceObservation::RequiresApproval,
            LoginApprovalObservation::AwaitingApproval,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
            LoginCustodyEvidence::StoppedConfirmed,
            14,
        ));
        let (terminal, outcome) =
            execute_registration(&executor, request(&initial), &mut effects).unwrap();
        assert_eq!(outcome, LoginRegistrationOutcome::AwaitingApproval);
        assert_eq!(terminal.intent, DaemonLoginIntent::Enabled);
        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.post_effect_observations, 1);
        assert_eq!(
            terminal.last_terminal_operation.unwrap().outcome,
            LoginTerminalOutcome::AwaitingApproval
        );
    }
}
