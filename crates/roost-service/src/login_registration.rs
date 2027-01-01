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
    ControllerError, DisposableInstallRecord, LoginEffectCompletion, LoginIdentityEvidence,
    LoginMutationEvidence, LoginPinnedIdentity, LoginStateError, LoginStateRecord,
    LoginTerminalOutcome, MaintenanceLease, OperationAction, OperationExecutorLease,
    OperationPhase, OperationRecord, RegistrationProvenance,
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
    install: DisposableInstallRecord,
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
    let (prepared, context, pinned_install) = {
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
        let prepared_at = effects.now_unix_ms();
        validate_observation_not_in_future(&evidence, prepared_at)?;
        let prepared = stored.login.begin_enable(
            request.operation_id,
            request.explicit_consent,
            context.pinned_identity.bundle_fingerprint.clone(),
            evidence,
            prepared_at,
        )?;
        persist_prepared(&lease, &prepared, &mut inject)?;
        (prepared, context, stored.install)
    };

    let requested = {
        executor.ensure_current()?;
        let lease = acquire_maintenance(executor, "effect-requested")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        require_same_login_state(&stored.login, &prepared)?;
        require_same_install_record(&stored.install, &pinned_install)?;
        let requested =
            prepared.mark_effect_requested(request.operation_id, effects.now_unix_ms())?;
        persist_requested(&lease, &requested, &mut inject)?;
        requested
    };

    // Final native identity/custody observation is made under the maintenance
    // lease. The lease is released before the effect; executor ownership and
    // the exact operation/pin fence the handoff.
    let (handoff_observed_at, handoff_sampled_now) = {
        executor.ensure_current()?;
        let lease = acquire_maintenance(executor, "effect-handoff")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        require_same_login_state(&stored.login, &requested)?;
        require_same_install_record(&stored.install, &pinned_install)?;
        let evidence = effects.observe_pre_effect(&context)?;
        let sampled_now = effects.now_unix_ms();
        requested.validate_registration_handoff(request.operation_id, &evidence, sampled_now)?;
        // The final observation can block. Revalidate both the named executor
        // inode and the durable install/login pin after it returns, while the
        // maintenance lease still prevents a competing state transition.
        executor.ensure_current()?;
        let latest = read_consistent_state(&lease)?;
        require_same_login_state(&latest.login, &requested)?;
        require_same_install_record(&latest.install, &pinned_install)?;
        (evidence.observation.observed_at_unix_ms, sampled_now)
    };

    executor.ensure_current()?;
    // Sample the clock at the effect boundary. Post-call evidence must be at
    // least this recent as well as newer than the final pre-effect observation.
    let pre_call_sampled_now = effects.now_unix_ms();
    if pre_call_sampled_now < handoff_sampled_now {
        return persist_uncertain(
            executor,
            requested,
            request.operation_id,
            &pinned_install,
            effects,
            &mut inject,
        );
    }
    executor.ensure_current()?;
    if effects.register_once(&context) == NativeRegistrationCall::TimedOutOrUncertain {
        return persist_uncertain(
            executor,
            requested,
            request.operation_id,
            &pinned_install,
            effects,
            &mut inject,
        );
    }

    let observed: Result<Option<LoginMutationEvidence>, ControllerError> = {
        executor.ensure_current()?;
        let lease = acquire_maintenance(executor, "post-effect-observation")?;
        executor.ensure_current()?;
        let stored = read_consistent_state(&lease)?;
        require_same_login_state(&stored.login, &requested)?;
        require_same_install_record(&stored.install, &pinned_install)?;
        // A returned native call followed by an unavailable observation is an
        // uncertain outcome, not permission to leave the request in
        // EffectRequested forever. Only the observation itself may be
        // unavailable; executor, state and installation-pin failures remain
        // fail-closed and preserve the pending evidence.
        let evidence = effects.observe_after_call(&context);
        executor.ensure_current()?;
        let latest = read_consistent_state(&lease)?;
        require_same_login_state(&latest.login, &requested)?;
        require_same_install_record(&latest.install, &pinned_install)?;
        Ok(evidence.ok())
    };
    let evidence = match observed {
        Ok(Some(evidence)) => evidence,
        Ok(None) => {
            return persist_uncertain(
                executor,
                requested,
                request.operation_id,
                &pinned_install,
                effects,
                &mut inject,
            );
        }
        Err(error) => return Err(error.into()),
    };
    let post_sampled_now = effects.now_unix_ms();
    if validate_observation_not_in_future(&evidence, post_sampled_now).is_err()
        || evidence.observation.observed_at_unix_ms <= handoff_observed_at
        || evidence.observation.observed_at_unix_ms < pre_call_sampled_now
        || post_sampled_now < pre_call_sampled_now
        || post_sampled_now < handoff_sampled_now
        || post_sampled_now
            < requested
                .active_operation
                .as_ref()
                .expect("EffectRequested state retains its operation")
                .updated_at_unix_ms
    {
        return persist_uncertain(
            executor,
            requested,
            request.operation_id,
            &pinned_install,
            effects,
            &mut inject,
        );
    }
    let Some(outcome) = terminal_outcome(&evidence) else {
        return persist_uncertain(
            executor,
            requested,
            request.operation_id,
            &pinned_install,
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
                &pinned_install,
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
    require_same_install_record(&stored.install, &pinned_install)?;
    persist_terminal(&lease, &terminal, &pinned_install, &mut inject)?;
    Ok((terminal, map_outcome(outcome)))
}

fn validate_observation_not_in_future(
    evidence: &LoginMutationEvidence,
    sampled_now_unix_ms: u64,
) -> Result<(), LoginStateError> {
    if evidence.observation.observed_at_unix_ms == 0
        || evidence.observation.observed_at_unix_ms > sampled_now_unix_ms
    {
        Err(LoginStateError::ObservationDoesNotPermit)
    } else {
        Ok(())
    }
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
    crate::maintenance::validate_login_records(
        Some(&login),
        Some(&registration),
        operation.as_ref(),
    )?;
    Ok(StoredRegistrationState { install, login })
}

fn require_same_install_record(
    observed: &DisposableInstallRecord,
    expected: &DisposableInstallRecord,
) -> Result<(), ControllerError> {
    if observed == expected {
        Ok(())
    } else {
        Err(ControllerError::ReconciliationRequired)
    }
}

fn require_expected_install_pin(
    lease: &MaintenanceLease,
    expected: &DisposableInstallRecord,
) -> Result<(), ControllerError> {
    let observed = lease
        .disposable_install_record()?
        .ok_or(ControllerError::ReconciliationRequired)?;
    validate_install_pin(lease, &observed)?;
    require_same_install_record(&observed, expected)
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
    expected_install: &DisposableInstallRecord,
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
    require_expected_install_pin(lease, expected_install)?;
    lease.advance_operation(active.operation_id, OperationPhase::OutcomeUncertain)?;
    inject(PersistPoint::UncertainAfterOperation)?;
    inject(PersistPoint::UncertainBeforeSnapshot)?;
    require_expected_install_pin(lease, expected_install)?;
    lease.write_login_state(uncertain)?;
    inject(PersistPoint::UncertainAfterSnapshot)
}

fn persist_terminal<F>(
    lease: &MaintenanceLease,
    terminal: &LoginStateRecord,
    expected_install: &DisposableInstallRecord,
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
    require_expected_install_pin(lease, expected_install)?;
    // Publish the authoritative snapshot first. A crash afterwards can leave
    // only stale pending mirrors, which continue to block replacement work.
    lease.write_login_state(terminal)?;
    inject(PersistPoint::TerminalAfterSnapshot)?;
    inject(PersistPoint::TerminalBeforeRegistration)?;
    require_expected_install_pin(lease, expected_install)?;
    lease.reconcile_registration(
        operation.operation_id,
        terminal_registration_provenance(operation.outcome),
    )?;
    inject(PersistPoint::TerminalAfterRegistration)?;
    inject(PersistPoint::TerminalBeforeOperation)?;
    require_expected_install_pin(lease, expected_install)?;
    lease.advance_operation(operation.operation_id, OperationPhase::Reconciled)?;
    inject(PersistPoint::TerminalAfterOperation)
}

fn persist_uncertain<E, F>(
    executor: &OperationExecutorLease,
    requested: LoginStateRecord,
    operation_id: Uuid,
    expected_install: &DisposableInstallRecord,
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
    require_same_install_record(&stored.install, expected_install)?;
    let uncertain = requested.mark_uncertain(operation_id, effects.now_unix_ms())?;
    persist_uncertain_state(&lease, &uncertain, expected_install, inject)?;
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
        DaemonLoginIntent, LoginApprovalObservation, LoginCustodyEvidence, LoginJobObservation,
        LoginNativeObservation, LoginOperationPhase, LoginProcessObservation,
        LoginServiceObservation,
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
        replace_executor_lock_on_second_observation: bool,
        replace_install_record_on_second_observation: bool,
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
            if self.replace_executor_lock_on_second_observation && self.pre_effect_observations == 2
            {
                let path = self.state_directory.join("service-operation-executor.lock");
                fs::remove_file(&path)?;
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
            }
            if self.replace_install_record_on_second_observation
                && self.pre_effect_observations == 2
            {
                let path = self.state_directory.join("disposable-install.json");
                let mut replacement: DisposableInstallRecord =
                    serde_json::from_slice(&fs::read(&path)?)?;
                replacement.install_operation_id = Uuid::new_v4();
                replacement.installed_at_unix_ms += 1;
                fs::write(path, serde_json::to_vec(&replacement)?)?;
            }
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

    fn replace_install_record(root: &tempfile::TempDir) {
        let path = root.path().join("disposable-install.json");
        let mut replacement: DisposableInstallRecord =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        replacement.install_operation_id = Uuid::new_v4();
        replacement.installed_at_unix_ms += 1;
        fs::write(path, serde_json::to_vec(&replacement).unwrap()).unwrap();
    }

    fn effects(root: &tempfile::TempDir) -> MockEffects {
        MockEffects {
            state_directory: fs::canonicalize(root.path()).unwrap(),
            call: NativeRegistrationCall::Returned,
            preflight: VecDeque::from([stopped_at(10), stopped_at(13)]),
            after: Some(enabled_at(15)),
            clock: VecDeque::from([11, 12, 14, 15, 16, 17]),
            register_calls: 0,
            pre_effect_observations: 0,
            post_effect_observations: 0,
            pre_effect_saw_maintenance_held: false,
            effect_saw_maintenance_released: false,
            effect_saw_executor_held: false,
            seen_context: None,
            replace_executor_lock_on_second_observation: false,
            replace_install_record_on_second_observation: false,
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
        assert_eq!(terminal_operation.observed_at_unix_ms, 15);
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
    fn future_final_observation_and_backward_handoff_clock_refuse_effect() {
        for (pre_effect_time, clock) in [
            (15, VecDeque::from([11, 12, 14])),
            (13, VecDeque::from([11, 12, 11])),
        ] {
            let root = fixture();
            let initial = initial_state(&root);
            let executor = OperationExecutorLease::acquire(root.path()).unwrap();
            let mut effects = effects(&root);
            effects.preflight[1] = stopped_at(pre_effect_time);
            effects.clock = clock;
            assert!(matches!(
                execute_registration(&executor, request(&initial), &mut effects),
                Err(LoginRegistrationError::State(
                    LoginStateError::ObservationDoesNotPermit
                ))
            ));
            assert_eq!(effects.register_calls, 0);
            let lease = MaintenanceLease::acquire(root.path()).unwrap();
            assert_eq!(
                lease
                    .login_state()
                    .unwrap()
                    .unwrap()
                    .active_operation
                    .unwrap()
                    .phase,
                LoginOperationPhase::EffectRequested
            );
        }
    }

    #[test]
    fn post_effect_observation_must_follow_final_pre_effect_and_sampled_clock() {
        for (post_time, clock) in [
            (13, VecDeque::from([11, 12, 14, 16, 18, 19])),
            (17, VecDeque::from([11, 12, 14, 18, 19, 20])),
            // Cached pre-call evidence may not terminate a request even when
            // it is newer than the final pre-effect observation.
            (14, VecDeque::from([11, 12, 14, 15, 14, 16])),
        ] {
            let root = fixture();
            let initial = initial_state(&root);
            let executor = OperationExecutorLease::acquire(root.path()).unwrap();
            let mut effects = effects(&root);
            effects.after = Some(enabled_at(post_time));
            effects.clock = clock;
            let (state, outcome) =
                execute_registration(&executor, request(&initial), &mut effects).unwrap();
            assert_eq!(effects.register_calls, 1);
            assert_eq!(outcome, LoginRegistrationOutcome::NeedsReconciliation);
            assert_eq!(
                state.active_operation.unwrap().phase,
                LoginOperationPhase::OutcomeUncertain
            );
        }
    }

    #[test]
    fn executor_replacement_during_final_observation_refuses_single_effect() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.replace_executor_lock_on_second_observation = true;
        assert!(matches!(
            execute_registration(&executor, request(&initial), &mut effects),
            Err(LoginRegistrationError::Controller(
                ControllerError::UntrustedFile
            ))
        ));
        assert_eq!(effects.register_calls, 0);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        assert_eq!(
            lease
                .login_state()
                .unwrap()
                .unwrap()
                .active_operation
                .unwrap()
                .phase,
            LoginOperationPhase::EffectRequested
        );
    }

    #[test]
    fn exact_install_record_replacement_during_final_observation_refuses_effect() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.replace_install_record_on_second_observation = true;

        assert!(matches!(
            execute_registration(&executor, request(&initial), &mut effects),
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert_eq!(effects.register_calls, 0);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        let active = lease.login_state().unwrap().unwrap();
        assert_eq!(
            active.active_operation.unwrap().phase,
            LoginOperationPhase::EffectRequested
        );
        assert_eq!(
            lease.read_operation().unwrap().unwrap().phase,
            OperationPhase::RegistrationRequested
        );
    }

    #[test]
    fn returned_native_call_with_unavailable_post_observation_persists_uncertain_receipt() {
        let root = fixture();
        let initial = initial_state(&root);
        let original_request = request(&initial);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.after = None;

        let (state, outcome) =
            execute_registration(&executor, original_request, &mut effects).unwrap();

        assert_eq!(effects.register_calls, 1);
        assert_eq!(effects.post_effect_observations, 1);
        assert_eq!(outcome, LoginRegistrationOutcome::NeedsReconciliation);
        let active = state.active_operation.as_ref().unwrap();
        assert_eq!(active.operation_id, original_request.operation_id);
        assert_eq!(active.phase, LoginOperationPhase::OutcomeUncertain);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        assert_eq!(
            lease.read_operation().unwrap().unwrap().phase,
            OperationPhase::OutcomeUncertain
        );
    }

    #[test]
    fn exact_install_replacement_at_terminal_publication_keeps_pending_evidence() {
        let root = fixture();
        let initial = initial_state(&root);
        let original_request = request(&initial);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);

        let result =
            execute_registration_with_hook(&executor, original_request, &mut effects, |point| {
                if point == PersistPoint::TerminalBeforeSnapshot {
                    replace_install_record(&root);
                }
                Ok(())
            });

        assert!(matches!(
            result,
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert_eq!(effects.register_calls, 1);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        assert_eq!(
            lease
                .login_state()
                .unwrap()
                .unwrap()
                .active_operation
                .unwrap()
                .phase,
            LoginOperationPhase::EffectRequested
        );
        assert_eq!(
            lease.read_operation().unwrap().unwrap().phase,
            OperationPhase::RegistrationRequested
        );
    }

    #[test]
    fn exact_install_replacement_at_uncertain_publication_keeps_pending_evidence() {
        let root = fixture();
        let initial = initial_state(&root);
        let original_request = request(&initial);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.call = NativeRegistrationCall::TimedOutOrUncertain;

        let result =
            execute_registration_with_hook(&executor, original_request, &mut effects, |point| {
                if point == PersistPoint::UncertainBeforeOperation {
                    replace_install_record(&root);
                }
                Ok(())
            });

        assert!(matches!(
            result,
            Err(LoginRegistrationError::Controller(
                ControllerError::ReconciliationRequired
            ))
        ));
        assert_eq!(effects.register_calls, 1);
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        assert_eq!(
            lease
                .login_state()
                .unwrap()
                .unwrap()
                .active_operation
                .unwrap()
                .phase,
            LoginOperationPhase::EffectRequested
        );
        assert_eq!(
            lease.read_operation().unwrap().unwrap().phase,
            OperationPhase::RegistrationRequested
        );
    }

    #[test]
    fn existing_disposable_admission_refuses_denied_and_approval_authority() {
        for outcome in [
            LoginTerminalOutcome::Denied,
            LoginTerminalOutcome::AwaitingApproval,
        ] {
            let root = fixture();
            let initial = initial_state(&root);
            let executor = OperationExecutorLease::acquire(root.path()).unwrap();
            let mut effects = effects(&root);
            effects.after = Some(match outcome {
                LoginTerminalOutcome::Denied => evidence(
                    LoginServiceObservation::NotRegistered,
                    LoginApprovalObservation::Denied,
                    LoginJobObservation::Absent,
                    LoginProcessObservation::Absent,
                    LoginCustodyEvidence::StoppedConfirmed,
                    15,
                ),
                LoginTerminalOutcome::AwaitingApproval => evidence(
                    LoginServiceObservation::RequiresApproval,
                    LoginApprovalObservation::AwaitingApproval,
                    LoginJobObservation::Absent,
                    LoginProcessObservation::Absent,
                    LoginCustodyEvidence::StoppedConfirmed,
                    15,
                ),
                _ => unreachable!(),
            });
            let (terminal, _) =
                execute_registration(&executor, request(&initial), &mut effects).unwrap();
            assert_eq!(
                terminal.last_terminal_operation.as_ref().unwrap().outcome,
                outcome
            );
            let lease = MaintenanceLease::acquire(root.path()).unwrap();
            let original_id = lease.read_operation().unwrap().unwrap().operation_id;
            assert!(matches!(
                lease.require_never_requested_login_authority(),
                Err(ControllerError::ReconciliationRequired)
            ));
            for action in [OperationAction::StartSession, OperationAction::Uninstall] {
                assert!(matches!(
                    lease.begin_operation(OperationRecord::begin(action, true, None)),
                    Err(ControllerError::ReconciliationRequired)
                ));
            }
            let stop = OperationRecord::begin(OperationAction::StopNow, true, None);
            lease.begin_operation(stop).unwrap();
            assert_eq!(
                lease
                    .login_state()
                    .unwrap()
                    .unwrap()
                    .last_terminal_operation,
                terminal.last_terminal_operation
            );
            assert_eq!(
                lease.read_operation().unwrap().unwrap().action,
                OperationAction::StopNow
            );
            assert_ne!(
                lease.read_operation().unwrap().unwrap().operation_id,
                original_id
            );
        }
    }

    #[test]
    fn login_agent_and_admission_reject_incomplete_active_mirrors() {
        let root = fixture();
        let initial = initial_state(&root);
        let executor = OperationExecutorLease::acquire(root.path()).unwrap();
        let mut effects = effects(&root);
        effects.call = NativeRegistrationCall::TimedOutOrUncertain;
        let (active, _) = execute_registration(&executor, request(&initial), &mut effects).unwrap();
        let lease = MaintenanceLease::acquire(root.path()).unwrap();
        let registration = lease.registration_record().unwrap().unwrap();
        let operation = lease.read_operation().unwrap().unwrap();
        let mut bad_operation = operation.clone();
        bad_operation.explicit_consent = false;
        for (registration, operation) in [
            (None, Some(operation.clone())),
            (Some(registration.clone()), None),
            (
                Some(crate::RegistrationRecord {
                    schema_version: 2,
                    ..registration.clone()
                }),
                Some(operation.clone()),
            ),
            (
                Some(crate::RegistrationRecord {
                    provenance: RegistrationProvenance::Enabled,
                    ..registration.clone()
                }),
                Some(operation.clone()),
            ),
            (
                Some(crate::RegistrationRecord {
                    operation_id: Some(Uuid::new_v4()),
                    ..registration.clone()
                }),
                Some(operation.clone()),
            ),
            (
                Some(registration.clone()),
                Some(OperationRecord {
                    operation_id: Uuid::new_v4(),
                    ..operation.clone()
                }),
            ),
            (Some(registration.clone()), Some(bad_operation)),
            (
                Some(registration.clone()),
                Some(OperationRecord {
                    source_build_sha256: Some("c".repeat(64)),
                    ..operation.clone()
                }),
            ),
        ] {
            assert!(
                crate::maintenance::validate_login_records(
                    Some(&active),
                    registration.as_ref(),
                    operation.as_ref(),
                )
                .is_err()
            );
        }
        assert!(matches!(
            lease.authorize_daemon_start(crate::DaemonStartRequest {
                source: crate::StartupSource::LoginAgent,
                operation_id: None,
            }),
            Err(ControllerError::ReconciliationRequired)
        ));
        let mut corrupt_registration = registration;
        corrupt_registration.schema_version = 2;
        fs::write(
            root.path().join("daemon-registration.json"),
            serde_json::to_vec(&corrupt_registration).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            lease.authorize_daemon_start(crate::DaemonStartRequest {
                source: crate::StartupSource::LoginAgent,
                operation_id: None,
            }),
            Err(ControllerError::ReconciliationRequired)
        ));
    }

    #[test]
    fn login_agent_start_rejects_unsupported_operation_schema_and_target_parent_fields() {
        let make_effect_requested = || {
            let root = fixture();
            let initial = initial_state(&root);
            let operation_id = Uuid::new_v4();
            let lease = MaintenanceLease::acquire(root.path()).unwrap();
            let prepared = initial
                .begin_enable(
                    operation_id,
                    true,
                    initial.pinned_identity.bundle_fingerprint.clone(),
                    stopped_at(10),
                    11,
                )
                .unwrap();
            persist_prepared(&lease, &prepared, &mut |_| Ok(())).unwrap();
            let requested = prepared.mark_effect_requested(operation_id, 12).unwrap();
            persist_requested(&lease, &requested, &mut |_| Ok(())).unwrap();
            (root, operation_id)
        };

        let active_mutations: [fn(&mut OperationRecord); 3] = [
            |record: &mut OperationRecord| record.schema_version = 2,
            |record: &mut OperationRecord| record.target_parent_device = Some(7),
            |record: &mut OperationRecord| record.target_parent_inode = Some(9),
        ];
        for mutate in active_mutations {
            let (root, operation_id) = make_effect_requested();
            let operation_path = root.path().join("service-operation.json");
            let mut operation: OperationRecord =
                serde_json::from_slice(&fs::read(&operation_path).unwrap()).unwrap();
            mutate(&mut operation);
            fs::write(&operation_path, serde_json::to_vec(&operation).unwrap()).unwrap();

            let lease = MaintenanceLease::acquire(root.path()).unwrap();
            assert!(matches!(
                lease.authorize_daemon_start(crate::DaemonStartRequest {
                    source: crate::StartupSource::LoginAgent,
                    operation_id: None,
                }),
                Err(ControllerError::ReconciliationRequired)
            ));
            assert_eq!(
                lease
                    .login_state()
                    .unwrap()
                    .unwrap()
                    .active_operation
                    .unwrap()
                    .operation_id,
                operation_id
            );
        }

        let terminal_mutations: [fn(&mut OperationRecord); 3] = [
            |record: &mut OperationRecord| record.schema_version = 2,
            |record: &mut OperationRecord| record.target_parent_device = Some(7),
            |record: &mut OperationRecord| record.target_parent_inode = Some(9),
        ];
        for mutate in terminal_mutations {
            let root = fixture();
            let initial = initial_state(&root);
            let executor = OperationExecutorLease::acquire(root.path()).unwrap();
            let mut effects = effects(&root);
            execute_registration(&executor, request(&initial), &mut effects).unwrap();
            let operation_path = root.path().join("service-operation.json");
            let mut operation: OperationRecord =
                serde_json::from_slice(&fs::read(&operation_path).unwrap()).unwrap();
            mutate(&mut operation);
            fs::write(&operation_path, serde_json::to_vec(&operation).unwrap()).unwrap();

            let lease = MaintenanceLease::acquire(root.path()).unwrap();
            assert!(matches!(
                lease.authorize_daemon_start(crate::DaemonStartRequest {
                    source: crate::StartupSource::LoginAgent,
                    operation_id: None,
                }),
                Err(ControllerError::ReconciliationRequired)
            ));
        }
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
        assert!(
            crate::maintenance::validate_login_records(
                Some(&uncertain),
                Some(&registration),
                Some(&operation),
            )
            .is_ok()
        );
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
            let mirrors = crate::maintenance::validate_login_records(
                Some(&login),
                Some(&registration),
                operation.as_ref(),
            );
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
            assert_eq!(
                lease.require_never_requested_login_authority().is_ok(),
                point == PersistPoint::PreparedBeforeOperation,
                "legacy session/uninstall admission disagreed at {point:?}"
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
            15,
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
