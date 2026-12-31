//! Pure, crash-consistent daemon-login state model.
//!
//! This module does not invoke Service Management or launchd. It exists so
//! state transitions and startup refusals can be tested before any native
//! login mutation path is enabled.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{RegistrationProvenance, RegistrationRecord, StartupSource};

const LOGIN_STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonLoginIntent {
    NeverRequested,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginServiceObservation {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginJobObservation {
    Absent,
    ExactRegistered,
    ExactRunning,
    Mismatch,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginProcessObservation {
    Absent,
    ExactOwned,
    Mismatch,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginApprovalObservation {
    NotApplicable,
    AwaitingApproval,
    RevokedOrReapprovalRequired,
    Denied,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginOperationAction {
    Enable,
    Disable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginOperationPhase {
    Prepared,
    EffectRequested,
    OutcomeUncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginTerminalOutcome {
    Enabled,
    AwaitingApproval,
    RevokedOrReapprovalRequired,
    Denied,
    Disabled,
}

/// Evidence that the native effect can no longer apply after this snapshot.
/// A reply is accepted only after the original call has returned; an uncertain
/// call requires a separately established no-longer-in-flight condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoginEffectCompletion {
    NativeCallReturned,
    NoOutstandingNativeCall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginPinnedIdentity {
    pub bundle_fingerprint: String,
    pub service_descriptor_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginNativeObservation {
    pub service: LoginServiceObservation,
    pub approval: LoginApprovalObservation,
    pub job: LoginJobObservation,
    pub process: LoginProcessObservation,
    pub observed_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginOperationRecord {
    pub operation_id: Uuid,
    pub action: LoginOperationAction,
    pub phase: LoginOperationPhase,
    pub explicit_consent: bool,
    pub bundle_fingerprint: String,
    pub service_descriptor_fingerprint: String,
    pub created_at_unix_ms: u64,
    pub updated_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginTerminalOperation {
    pub operation_id: Uuid,
    pub action: LoginOperationAction,
    pub outcome: LoginTerminalOutcome,
    pub completion: LoginEffectCompletion,
    pub completed_from_phase: LoginOperationPhase,
    pub explicit_consent: bool,
    pub operation_updated_at_unix_ms: u64,
    pub observed_at_unix_ms: u64,
    pub bundle_fingerprint: String,
    pub service_descriptor_fingerprint: String,
}

/// One atomic file snapshot contains both user intent and the active native
/// operation. A file replacement can therefore never publish a new intent
/// without its operation phase, or vice versa.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStateRecord {
    pub schema_version: u32,
    pub revision: u64,
    pub intent: DaemonLoginIntent,
    /// Installer-created provenance is retained separately from observations.
    pub installer_provenance: RegistrationProvenance,
    /// Immutable install-time pin for this fixture. Terminal history retains
    /// the same values so a later replacement cannot inherit old consent.
    pub pinned_identity: LoginPinnedIdentity,
    pub active_operation: Option<LoginOperationRecord>,
    pub last_terminal_operation: Option<LoginTerminalOperation>,
    pub last_observation: Option<LoginNativeObservation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginIdentityEvidence {
    Verified,
    Mismatch,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginCustodyEvidence {
    StoppedConfirmed,
    ExactOwnedRunning,
    Mismatch,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginMutationEvidence {
    pub app_pin: LoginIdentityEvidence,
    pub service_descriptor: LoginIdentityEvidence,
    pub bundle_fingerprint: String,
    pub service_descriptor_fingerprint: String,
    pub custody: LoginCustodyEvidence,
    pub observation: LoginNativeObservation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginStartEvidence {
    pub source: StartupSource,
    pub operation_id: Option<Uuid>,
    pub app_pin: LoginIdentityEvidence,
    pub service_descriptor: LoginIdentityEvidence,
    pub bundle_fingerprint: String,
    pub service_descriptor_fingerprint: String,
    pub signed_code: LoginIdentityEvidence,
    pub launchd_parent: LoginIdentityEvidence,
    pub service: LoginServiceObservation,
    pub exact_job: LoginJobObservation,
    pub current_pid_matches_job: bool,
    pub conflicting_owner: bool,
}

/// Inputs collected by a read-only test-context preflight. The native caller
/// must obtain these from the current process/account and GUI launchd domain,
/// not from an environment marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginTestUserContext {
    pub real_uid: u32,
    pub effective_uid: u32,
    pub expected_uid: u32,
    pub effective_home: std::path::PathBuf,
    pub expected_home: std::path::PathBuf,
    pub is_admin: bool,
    pub elevated: bool,
    pub gui_session_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoginStateError {
    #[error("login state is invalid or cannot be reconciled")]
    InvalidState,
    #[error("another login registration operation needs reconciliation")]
    OperationInFlight,
    #[error("explicit consent is required")]
    ConsentRequired,
    #[error("the exact installed app and service identity could not be verified")]
    IdentityUnverified,
    #[error("daemon process custody is not confirmed")]
    CustodyUnverified,
    #[error("macOS approval must be completed in System Settings")]
    ApprovalActionRequired,
    #[error("login service observation does not permit this operation")]
    ObservationDoesNotPermit,
    #[error("login-agent startup authority could not be verified")]
    StartupNotAuthorized,
    #[error("current macOS process is elevated or does not match the reviewed fixture account")]
    TestContextRejected,
    #[error("the operation identifier does not match the active request")]
    OperationMismatch,
    #[error("login operation phase transition is invalid")]
    InvalidTransition,
}

impl LoginStateRecord {
    /// Create the initial state only from installer-owned first-run evidence.
    /// A missing or unknown old record never implies `never_requested`.
    pub fn from_installer_provenance(
        provenance: &RegistrationRecord,
        pinned_identity: LoginPinnedIdentity,
    ) -> Result<Self, LoginStateError> {
        if provenance.schema_version != 1
            || provenance.provenance != RegistrationProvenance::NeverRequested
            || provenance.operation_id.is_some()
            || provenance.updated_at_unix_ms == 0
            || !valid_fingerprint(&pinned_identity.bundle_fingerprint)
            || !valid_fingerprint(&pinned_identity.service_descriptor_fingerprint)
        {
            return Err(LoginStateError::InvalidState);
        }
        Ok(Self {
            schema_version: LOGIN_STATE_SCHEMA_VERSION,
            revision: 1,
            intent: DaemonLoginIntent::NeverRequested,
            installer_provenance: provenance.provenance,
            pinned_identity,
            active_operation: None,
            last_terminal_operation: None,
            // Installer provenance is not a native service observation.
            last_observation: None,
        })
    }

    pub fn validate(&self) -> Result<(), LoginStateError> {
        if self.schema_version != LOGIN_STATE_SCHEMA_VERSION
            || self.revision == 0
            || self.installer_provenance != RegistrationProvenance::NeverRequested
            || !valid_fingerprint(&self.pinned_identity.bundle_fingerprint)
            || !valid_fingerprint(&self.pinned_identity.service_descriptor_fingerprint)
        {
            return Err(LoginStateError::InvalidState);
        }
        if let Some(operation) = &self.active_operation {
            if !operation.explicit_consent
                || operation.operation_id.is_nil()
                || operation.bundle_fingerprint != self.pinned_identity.bundle_fingerprint
                || operation.service_descriptor_fingerprint
                    != self.pinned_identity.service_descriptor_fingerprint
                || operation.created_at_unix_ms == 0
                || operation.updated_at_unix_ms < operation.created_at_unix_ms
                || self
                    .last_terminal_operation
                    .as_ref()
                    .is_some_and(|terminal| terminal.operation_id == operation.operation_id)
            {
                return Err(LoginStateError::InvalidState);
            }
            if self.last_observation.as_ref().is_none_or(|observation| {
                observation.observed_at_unix_ms == 0
                    || observation.observed_at_unix_ms > operation.created_at_unix_ms
            }) {
                return Err(LoginStateError::InvalidState);
            }
            match operation.action {
                LoginOperationAction::Enable if self.intent != DaemonLoginIntent::Enabled => {
                    return Err(LoginStateError::InvalidState);
                }
                LoginOperationAction::Disable if self.intent != DaemonLoginIntent::Disabled => {
                    return Err(LoginStateError::InvalidState);
                }
                _ => {}
            }
        }
        if self.intent == DaemonLoginIntent::NeverRequested
            && (self.installer_provenance != RegistrationProvenance::NeverRequested
                || self.active_operation.is_some()
                || self.last_terminal_operation.is_some()
                || self.last_observation.is_some())
        {
            return Err(LoginStateError::InvalidState);
        }
        if self
            .last_terminal_operation
            .as_ref()
            .is_some_and(|terminal| match terminal.action {
                LoginOperationAction::Enable => {
                    terminal.outcome == LoginTerminalOutcome::Disabled
                        || terminal.bundle_fingerprint != self.pinned_identity.bundle_fingerprint
                        || terminal.service_descriptor_fingerprint
                            != self.pinned_identity.service_descriptor_fingerprint
                        || (self.active_operation.is_none()
                            && self.intent != DaemonLoginIntent::Enabled)
                }
                LoginOperationAction::Disable => {
                    terminal.outcome != LoginTerminalOutcome::Disabled
                        || terminal.bundle_fingerprint != self.pinned_identity.bundle_fingerprint
                        || terminal.service_descriptor_fingerprint
                            != self.pinned_identity.service_descriptor_fingerprint
                        || (self.active_operation.is_none()
                            && self.intent != DaemonLoginIntent::Disabled)
                }
            })
        {
            return Err(LoginStateError::InvalidState);
        }
        if let Some(terminal) = &self.last_terminal_operation
            && (terminal.operation_id.is_nil()
                || !terminal.explicit_consent
                || terminal.bundle_fingerprint != self.pinned_identity.bundle_fingerprint
                || terminal.service_descriptor_fingerprint
                    != self.pinned_identity.service_descriptor_fingerprint
                || terminal.observed_at_unix_ms == 0)
        {
            return Err(LoginStateError::InvalidState);
        }
        if let Some(terminal) = &self.last_terminal_operation {
            let completion_matches_phase = matches!(
                (terminal.completed_from_phase, terminal.completion),
                (
                    LoginOperationPhase::EffectRequested,
                    LoginEffectCompletion::NativeCallReturned
                ) | (
                    LoginOperationPhase::OutcomeUncertain,
                    LoginEffectCompletion::NoOutstandingNativeCall
                )
            );
            if !completion_matches_phase
                || terminal.operation_updated_at_unix_ms == 0
                || terminal.observed_at_unix_ms <= terminal.operation_updated_at_unix_ms
            {
                return Err(LoginStateError::InvalidState);
            }
            if self.active_operation.is_none()
                && self
                    .last_observation
                    .as_ref()
                    .is_none_or(|observation| !terminal_observation_matches(terminal, observation))
            {
                return Err(LoginStateError::InvalidState);
            }
        }
        if self.active_operation.is_none()
            && self.intent != DaemonLoginIntent::NeverRequested
            && self.last_terminal_operation.is_none()
        {
            return Err(LoginStateError::InvalidState);
        }
        if let Some(operation) = &self.active_operation {
            let Some(observation) = self.last_observation.as_ref() else {
                return Err(LoginStateError::InvalidState);
            };
            if !active_operation_observation_matches(
                operation.action,
                self.intent,
                self.last_terminal_operation.as_ref(),
                observation,
            ) || self
                .last_terminal_operation
                .as_ref()
                .is_some_and(|terminal| {
                    observation.observed_at_unix_ms <= terminal.observed_at_unix_ms
                })
            {
                return Err(LoginStateError::InvalidState);
            }
        }
        Ok(())
    }

    /// Reject a valid-looking but illegal snapshot replacement at the durable
    /// write boundary. Revision equality alone is not sufficient authority to
    /// delete, replace, or skip an in-flight operation.
    pub(crate) fn validate_successor_of(
        &self,
        current: Option<&Self>,
    ) -> Result<(), LoginStateError> {
        self.validate()?;
        match current {
            None => {
                if self.revision == 1
                    && self.intent == DaemonLoginIntent::NeverRequested
                    && self.active_operation.is_none()
                    && self.last_terminal_operation.is_none()
                    && self.last_observation.is_none()
                {
                    Ok(())
                } else {
                    Err(LoginStateError::InvalidTransition)
                }
            }
            Some(current) => {
                current.validate()?;
                if self.revision
                    != current
                        .revision
                        .checked_add(1)
                        .ok_or(LoginStateError::InvalidState)?
                    || self.schema_version != current.schema_version
                    || self.installer_provenance != current.installer_provenance
                    || self.pinned_identity != current.pinned_identity
                {
                    return Err(LoginStateError::InvalidTransition);
                }
                if legal_operation_phase_successor(current, self)
                    || legal_operation_completion_successor(current, self)
                    || legal_new_operation_successor(current, self)
                    || legal_approval_observation_successor(current, self)
                {
                    Ok(())
                } else {
                    Err(LoginStateError::InvalidTransition)
                }
            }
        }
    }

    pub fn begin_enable(
        &self,
        operation_id: Uuid,
        explicit_consent: bool,
        bundle_fingerprint: String,
        evidence: LoginMutationEvidence,
        now_unix_ms: u64,
    ) -> Result<Self, LoginStateError> {
        self.validate()?;
        if self.active_operation.is_some() {
            return Err(LoginStateError::OperationInFlight);
        }
        if !explicit_consent {
            return Err(LoginStateError::ConsentRequired);
        }
        require_verified_identity(&self.pinned_identity, &evidence, &bundle_fingerprint)?;
        if self.intent == DaemonLoginIntent::Enabled
            && evidence.observation.service == LoginServiceObservation::RequiresApproval
        {
            return Err(LoginStateError::ApprovalActionRequired);
        }
        if evidence.custody != LoginCustodyEvidence::StoppedConfirmed
            || evidence.observation.job != LoginJobObservation::Absent
            || evidence.observation.process != LoginProcessObservation::Absent
        {
            return Err(LoginStateError::CustodyUnverified);
        }
        if !enable_start_observation_matches(
            self.intent,
            self.last_terminal_operation.as_ref(),
            &evidence.observation,
        ) {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        if self.last_observation.as_ref().is_some_and(|previous| {
            evidence.observation.observed_at_unix_ms <= previous.observed_at_unix_ms
        }) || evidence.observation.observed_at_unix_ms == 0
        {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        next.intent = DaemonLoginIntent::Enabled;
        next.last_observation = Some(evidence.observation);
        next.active_operation = Some(LoginOperationRecord {
            operation_id,
            action: LoginOperationAction::Enable,
            phase: LoginOperationPhase::Prepared,
            explicit_consent,
            bundle_fingerprint,
            service_descriptor_fingerprint: evidence.service_descriptor_fingerprint,
            created_at_unix_ms: now_unix_ms,
            updated_at_unix_ms: now_unix_ms,
        });
        next.validate()?;
        Ok(next)
    }

    /// Persist disabled intent together with the operation before any stop or
    /// unregister effect. Exact running custody is permitted because the
    /// subsequent operation must first ask that daemon to stop gracefully.
    pub fn begin_disable(
        &self,
        operation_id: Uuid,
        explicit_consent: bool,
        bundle_fingerprint: String,
        evidence: LoginMutationEvidence,
        now_unix_ms: u64,
    ) -> Result<Self, LoginStateError> {
        self.validate()?;
        if self.active_operation.is_some() {
            return Err(LoginStateError::OperationInFlight);
        }
        if !explicit_consent {
            return Err(LoginStateError::ConsentRequired);
        }
        if self.intent != DaemonLoginIntent::Enabled {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        require_verified_identity(&self.pinned_identity, &evidence, &bundle_fingerprint)?;
        if !consistent_custody(evidence.custody, &evidence.observation) {
            return Err(LoginStateError::CustodyUnverified);
        }
        if !disable_start_observation_matches(&evidence.observation) {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        if self.last_observation.as_ref().is_some_and(|previous| {
            evidence.observation.observed_at_unix_ms <= previous.observed_at_unix_ms
        }) || evidence.observation.observed_at_unix_ms == 0
        {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        next.intent = DaemonLoginIntent::Disabled;
        next.last_observation = Some(evidence.observation);
        next.active_operation = Some(LoginOperationRecord {
            operation_id,
            action: LoginOperationAction::Disable,
            phase: LoginOperationPhase::Prepared,
            explicit_consent,
            bundle_fingerprint,
            service_descriptor_fingerprint: evidence.service_descriptor_fingerprint,
            created_at_unix_ms: now_unix_ms,
            updated_at_unix_ms: now_unix_ms,
        });
        next.validate()?;
        Ok(next)
    }

    pub fn mark_effect_requested(
        &self,
        operation_id: Uuid,
        now_unix_ms: u64,
    ) -> Result<Self, LoginStateError> {
        let operation = self.match_active(operation_id)?;
        if operation.phase != LoginOperationPhase::Prepared
            || now_unix_ms < operation.updated_at_unix_ms
        {
            return Err(LoginStateError::InvalidTransition);
        }
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        let operation = next.active_operation.as_mut().expect("matched above");
        operation.phase = LoginOperationPhase::EffectRequested;
        operation.updated_at_unix_ms = now_unix_ms;
        next.validate()?;
        Ok(next)
    }

    /// Revalidate exact stopped-service evidence immediately before the one
    /// registration effect. This is deliberately separate from initial
    /// preparation because observations can change while the controller hands
    /// off from durable persistence to Service Management.
    pub(crate) fn validate_registration_handoff(
        &self,
        operation_id: Uuid,
        evidence: &LoginMutationEvidence,
        now_unix_ms: u64,
    ) -> Result<(), LoginStateError> {
        let operation = self.match_active(operation_id)?;
        if operation.action != LoginOperationAction::Enable
            || operation.phase != LoginOperationPhase::EffectRequested
            || self.intent != DaemonLoginIntent::Enabled
        {
            return Err(LoginStateError::InvalidTransition);
        }
        require_verified_identity(
            &self.pinned_identity,
            evidence,
            &operation.bundle_fingerprint,
        )?;
        if evidence.custody != LoginCustodyEvidence::StoppedConfirmed
            || !prepared_observation_matches(LoginOperationAction::Enable, &evidence.observation)
            || evidence.observation.observed_at_unix_ms <= operation.updated_at_unix_ms
            || evidence.observation.observed_at_unix_ms > now_unix_ms
            || now_unix_ms < operation.updated_at_unix_ms
            || self.last_observation.as_ref().is_some_and(|previous| {
                evidence.observation.observed_at_unix_ms <= previous.observed_at_unix_ms
            })
        {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        Ok(())
    }

    pub fn mark_uncertain(
        &self,
        operation_id: Uuid,
        now_unix_ms: u64,
    ) -> Result<Self, LoginStateError> {
        let operation = self.match_active(operation_id)?;
        if operation.phase == LoginOperationPhase::Prepared
            || now_unix_ms < operation.updated_at_unix_ms
        {
            return Err(LoginStateError::InvalidTransition);
        }
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        let operation = next.active_operation.as_mut().expect("matched above");
        operation.phase = LoginOperationPhase::OutcomeUncertain;
        operation.updated_at_unix_ms = now_unix_ms;
        next.validate()?;
        Ok(next)
    }

    pub fn reconcile(
        &self,
        operation_id: Uuid,
        outcome: LoginTerminalOutcome,
        completion: LoginEffectCompletion,
        evidence: LoginMutationEvidence,
    ) -> Result<Self, LoginStateError> {
        let operation = self.match_active(operation_id)?;
        match (operation.phase, completion) {
            (LoginOperationPhase::EffectRequested, LoginEffectCompletion::NativeCallReturned)
            | (
                LoginOperationPhase::OutcomeUncertain,
                LoginEffectCompletion::NoOutstandingNativeCall,
            ) => {}
            _ => return Err(LoginStateError::InvalidTransition),
        }
        require_verified_identity(
            &self.pinned_identity,
            &evidence,
            &operation.bundle_fingerprint,
        )?;
        let observation = &evidence.observation;
        if observation.observed_at_unix_ms <= operation.updated_at_unix_ms
            || !consistent_custody(evidence.custody, observation)
        {
            return Err(LoginStateError::CustodyUnverified);
        }
        let terminal = LoginTerminalOperation {
            operation_id: operation.operation_id,
            action: operation.action,
            outcome,
            completion,
            completed_from_phase: operation.phase,
            explicit_consent: operation.explicit_consent,
            operation_updated_at_unix_ms: operation.updated_at_unix_ms,
            observed_at_unix_ms: observation.observed_at_unix_ms,
            bundle_fingerprint: operation.bundle_fingerprint.clone(),
            service_descriptor_fingerprint: operation.service_descriptor_fingerprint.clone(),
        };
        if !terminal_observation_matches(&terminal, observation)
            || !matches!(operation.action, LoginOperationAction::Enable)
                && !matches!(outcome, LoginTerminalOutcome::Disabled)
            || matches!(operation.action, LoginOperationAction::Enable)
                && matches!(outcome, LoginTerminalOutcome::Disabled)
        {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        next.active_operation = None;
        next.last_terminal_operation = Some(terminal);
        next.last_observation = Some(observation.clone());
        next.validate()?;
        Ok(next)
    }

    /// Read-only reconciliation after the user completes macOS approval.
    /// The original consent UUID and awaiting/revoked outcome remain durable;
    /// this updates only fresh native observations and never replays register.
    pub fn observe_enabled_after_approval(
        &self,
        evidence: LoginMutationEvidence,
    ) -> Result<Self, LoginStateError> {
        self.validate()?;
        if self.active_operation.is_some() || self.intent != DaemonLoginIntent::Enabled {
            return Err(LoginStateError::OperationInFlight);
        }
        let terminal = self
            .last_terminal_operation
            .as_ref()
            .ok_or(LoginStateError::ObservationDoesNotPermit)?;
        if terminal.action != LoginOperationAction::Enable
            || !matches!(
                terminal.outcome,
                LoginTerminalOutcome::AwaitingApproval
                    | LoginTerminalOutcome::RevokedOrReapprovalRequired
            )
        {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        require_verified_identity(
            &self.pinned_identity,
            &evidence,
            &terminal.bundle_fingerprint,
        )?;
        if evidence.observation.observed_at_unix_ms
            <= self
                .last_observation
                .as_ref()
                .map_or(terminal.observed_at_unix_ms, |observation| {
                    observation.observed_at_unix_ms
                })
            || !service_observation_is_consistent(&evidence.observation)
            || evidence.observation.service != LoginServiceObservation::Enabled
            || !consistent_custody(evidence.custody, &evidence.observation)
        {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        next.last_observation = Some(evidence.observation);
        next.validate()?;
        Ok(next)
    }

    pub fn authorize_login_agent_start(
        &self,
        evidence: LoginStartEvidence,
    ) -> Result<Uuid, LoginStateError> {
        self.validate()?;
        if evidence.source != StartupSource::LoginAgent
            || evidence.operation_id.is_some()
            || evidence.app_pin != LoginIdentityEvidence::Verified
            || evidence.service_descriptor != LoginIdentityEvidence::Verified
            || evidence.bundle_fingerprint != self.pinned_identity.bundle_fingerprint
            || evidence.service_descriptor_fingerprint
                != self.pinned_identity.service_descriptor_fingerprint
            || evidence.signed_code != LoginIdentityEvidence::Verified
            || evidence.launchd_parent != LoginIdentityEvidence::Verified
            || evidence.service != LoginServiceObservation::Enabled
            || !matches!(
                evidence.exact_job,
                LoginJobObservation::ExactRegistered | LoginJobObservation::ExactRunning
            )
            || !evidence.current_pid_matches_job
            || evidence.conflicting_owner
            || self.intent != DaemonLoginIntent::Enabled
        {
            return Err(LoginStateError::StartupNotAuthorized);
        }
        if let Some(operation) = &self.active_operation {
            return if operation.action == LoginOperationAction::Enable
                && operation.phase == LoginOperationPhase::EffectRequested
                && operation.explicit_consent
            {
                Ok(operation.operation_id)
            } else {
                Err(LoginStateError::StartupNotAuthorized)
            };
        }
        match &self.last_terminal_operation {
            Some(terminal)
                if terminal.action == LoginOperationAction::Enable
                    && matches!(
                        terminal.outcome,
                        LoginTerminalOutcome::Enabled
                            | LoginTerminalOutcome::AwaitingApproval
                            | LoginTerminalOutcome::RevokedOrReapprovalRequired
                    )
                    && self.last_observation.as_ref().is_some_and(|observation| {
                        observation.service == LoginServiceObservation::Enabled
                            && matches!(
                                observation.job,
                                LoginJobObservation::ExactRegistered
                                    | LoginJobObservation::ExactRunning
                            )
                            && (observation.job != LoginJobObservation::ExactRunning
                                || observation.process == LoginProcessObservation::ExactOwned)
                    }) =>
            {
                Ok(terminal.operation_id)
            }
            _ => Err(LoginStateError::StartupNotAuthorized),
        }
    }

    fn match_active(&self, operation_id: Uuid) -> Result<&LoginOperationRecord, LoginStateError> {
        let operation = self
            .active_operation
            .as_ref()
            .ok_or(LoginStateError::OperationMismatch)?;
        if operation.operation_id != operation_id {
            return Err(LoginStateError::OperationMismatch);
        }
        Ok(operation)
    }
}

impl LoginTestUserContext {
    pub fn validate(&self) -> Result<(), LoginStateError> {
        if self.effective_uid == 0
            || self.real_uid != self.effective_uid
            || self.effective_uid != self.expected_uid
            || self.effective_home != self.expected_home
            || self.elevated
            || !self.gui_session_available
        {
            return Err(LoginStateError::TestContextRejected);
        }
        Ok(())
    }
}

fn require_verified_identity(
    expected: &LoginPinnedIdentity,
    evidence: &LoginMutationEvidence,
    requested_bundle_fingerprint: &str,
) -> Result<(), LoginStateError> {
    if evidence.app_pin == LoginIdentityEvidence::Verified
        && evidence.service_descriptor == LoginIdentityEvidence::Verified
        && evidence.bundle_fingerprint == expected.bundle_fingerprint
        && evidence.bundle_fingerprint == requested_bundle_fingerprint
        && evidence.service_descriptor_fingerprint == expected.service_descriptor_fingerprint
    {
        Ok(())
    } else {
        Err(LoginStateError::IdentityUnverified)
    }
}

fn valid_fingerprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn service_observation_is_consistent(observation: &LoginNativeObservation) -> bool {
    match observation.service {
        LoginServiceObservation::Enabled => {
            observation.approval == LoginApprovalObservation::NotApplicable
                && matches!(
                    (observation.job, observation.process),
                    (
                        LoginJobObservation::ExactRegistered,
                        LoginProcessObservation::Absent
                    ) | (
                        LoginJobObservation::ExactRunning,
                        LoginProcessObservation::ExactOwned
                    )
                )
        }
        LoginServiceObservation::RequiresApproval => match observation.approval {
            LoginApprovalObservation::AwaitingApproval => {
                observation.job == LoginJobObservation::Absent
                    && observation.process == LoginProcessObservation::Absent
            }
            LoginApprovalObservation::RevokedOrReapprovalRequired => matches!(
                (observation.job, observation.process),
                (LoginJobObservation::Absent, LoginProcessObservation::Absent)
                    | (
                        LoginJobObservation::ExactRegistered,
                        LoginProcessObservation::Absent
                    )
                    | (
                        LoginJobObservation::ExactRunning,
                        LoginProcessObservation::ExactOwned
                    )
            ),
            _ => false,
        },
        LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound => {
            matches!(
                observation.approval,
                LoginApprovalObservation::NotApplicable | LoginApprovalObservation::Denied
            ) && observation.job == LoginJobObservation::Absent
                && observation.process == LoginProcessObservation::Absent
        }
        LoginServiceObservation::Unavailable | LoginServiceObservation::Unknown => false,
    }
}

fn enable_start_observation_matches(
    intent: DaemonLoginIntent,
    previous_terminal: Option<&LoginTerminalOperation>,
    observation: &LoginNativeObservation,
) -> bool {
    if !service_observation_is_consistent(observation) {
        return false;
    }
    match intent {
        DaemonLoginIntent::NeverRequested => {
            matches!(
                observation.service,
                LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound
            ) && observation.approval == LoginApprovalObservation::NotApplicable
        }
        DaemonLoginIntent::Disabled => {
            observation.service == LoginServiceObservation::NotRegistered
                && observation.approval == LoginApprovalObservation::NotApplicable
        }
        DaemonLoginIntent::Enabled => {
            previous_terminal.is_some_and(|terminal| {
                terminal.action == LoginOperationAction::Enable
                    && terminal.outcome == LoginTerminalOutcome::Denied
            }) && observation.service == LoginServiceObservation::NotRegistered
                && matches!(
                    observation.approval,
                    LoginApprovalObservation::Denied | LoginApprovalObservation::NotApplicable
                )
        }
    }
}

fn disable_start_observation_matches(observation: &LoginNativeObservation) -> bool {
    service_observation_is_consistent(observation)
        && matches!(
            observation.service,
            LoginServiceObservation::Enabled
                | LoginServiceObservation::RequiresApproval
                | LoginServiceObservation::NotRegistered
        )
}

fn prepared_observation_matches(
    action: LoginOperationAction,
    observation: &LoginNativeObservation,
) -> bool {
    match action {
        LoginOperationAction::Enable => {
            service_observation_is_consistent(observation)
                && matches!(
                    observation.service,
                    LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound
                )
        }
        LoginOperationAction::Disable => disable_start_observation_matches(observation),
    }
}

/// The durable observation is the pre-effect snapshot for every active phase.
/// It must remain coherent after a crash and must be explainable by the
/// preceding terminal operation, when one exists.
fn active_operation_observation_matches(
    action: LoginOperationAction,
    intent: DaemonLoginIntent,
    previous_terminal: Option<&LoginTerminalOperation>,
    observation: &LoginNativeObservation,
) -> bool {
    match action {
        LoginOperationAction::Enable => {
            let previous_intent = match previous_terminal {
                None => DaemonLoginIntent::NeverRequested,
                Some(terminal)
                    if terminal.action == LoginOperationAction::Disable
                        && terminal.outcome == LoginTerminalOutcome::Disabled =>
                {
                    DaemonLoginIntent::Disabled
                }
                Some(terminal)
                    if terminal.action == LoginOperationAction::Enable
                        && terminal.outcome == LoginTerminalOutcome::Denied =>
                {
                    DaemonLoginIntent::Enabled
                }
                _ => return false,
            };
            intent == DaemonLoginIntent::Enabled
                && enable_start_observation_matches(previous_intent, previous_terminal, observation)
        }
        LoginOperationAction::Disable => {
            intent == DaemonLoginIntent::Disabled
                && previous_terminal
                    .is_some_and(|terminal| terminal.action == LoginOperationAction::Enable)
                && disable_start_observation_matches(observation)
        }
    }
}

fn terminal_observation_matches(
    terminal: &LoginTerminalOperation,
    observation: &LoginNativeObservation,
) -> bool {
    if observation.observed_at_unix_ms == terminal.observed_at_unix_ms {
        return match terminal.outcome {
            LoginTerminalOutcome::Enabled => {
                observation.service == LoginServiceObservation::Enabled
                    && service_observation_is_consistent(observation)
            }
            LoginTerminalOutcome::AwaitingApproval => {
                observation.service == LoginServiceObservation::RequiresApproval
                    && observation.approval == LoginApprovalObservation::AwaitingApproval
                    && observation.job == LoginJobObservation::Absent
                    && observation.process == LoginProcessObservation::Absent
            }
            LoginTerminalOutcome::RevokedOrReapprovalRequired => {
                observation.service == LoginServiceObservation::RequiresApproval
                    && observation.approval == LoginApprovalObservation::RevokedOrReapprovalRequired
                    && observation.job == LoginJobObservation::Absent
                    && observation.process == LoginProcessObservation::Absent
            }
            LoginTerminalOutcome::Denied => {
                matches!(
                    observation.service,
                    LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound
                ) && observation.approval == LoginApprovalObservation::Denied
                    && service_observation_is_consistent(observation)
            }
            LoginTerminalOutcome::Disabled => {
                matches!(
                    observation.service,
                    LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound
                ) && observation.approval == LoginApprovalObservation::NotApplicable
                    && service_observation_is_consistent(observation)
            }
        };
    }
    if observation.observed_at_unix_ms < terminal.observed_at_unix_ms {
        return false;
    }
    match terminal.outcome {
        LoginTerminalOutcome::Enabled => false,
        LoginTerminalOutcome::AwaitingApproval => {
            observation.service == LoginServiceObservation::Enabled
                && service_observation_is_consistent(observation)
        }
        LoginTerminalOutcome::RevokedOrReapprovalRequired => {
            observation.service == LoginServiceObservation::Enabled
                && service_observation_is_consistent(observation)
        }
        LoginTerminalOutcome::Denied | LoginTerminalOutcome::Disabled => false,
    }
}

fn consistent_custody(custody: LoginCustodyEvidence, observation: &LoginNativeObservation) -> bool {
    matches!(
        (custody, observation.job, observation.process),
        (
            LoginCustodyEvidence::StoppedConfirmed,
            LoginJobObservation::Absent | LoginJobObservation::ExactRegistered,
            LoginProcessObservation::Absent,
        ) | (
            LoginCustodyEvidence::ExactOwnedRunning,
            LoginJobObservation::ExactRunning,
            LoginProcessObservation::ExactOwned,
        )
    )
}

fn legal_operation_phase_successor(current: &LoginStateRecord, next: &LoginStateRecord) -> bool {
    let (Some(before), Some(after)) = (&current.active_operation, &next.active_operation) else {
        return false;
    };
    let allowed_phase = matches!(
        (before.phase, after.phase),
        (
            LoginOperationPhase::Prepared,
            LoginOperationPhase::EffectRequested
        ) | (
            LoginOperationPhase::EffectRequested,
            LoginOperationPhase::OutcomeUncertain
        )
    );
    allowed_phase
        && before.operation_id == after.operation_id
        && before.action == after.action
        && before.explicit_consent == after.explicit_consent
        && before.bundle_fingerprint == after.bundle_fingerprint
        && before.service_descriptor_fingerprint == after.service_descriptor_fingerprint
        && before.created_at_unix_ms == after.created_at_unix_ms
        && after.updated_at_unix_ms >= before.updated_at_unix_ms
        && current.intent == next.intent
        && current.installer_provenance == next.installer_provenance
        && current.pinned_identity == next.pinned_identity
        && current.last_terminal_operation == next.last_terminal_operation
        && current.last_observation == next.last_observation
}

fn legal_operation_completion_successor(
    current: &LoginStateRecord,
    next: &LoginStateRecord,
) -> bool {
    let Some(before) = &current.active_operation else {
        return false;
    };
    if next.active_operation.is_some()
        || !matches!(
            before.phase,
            LoginOperationPhase::EffectRequested | LoginOperationPhase::OutcomeUncertain
        )
        || next.intent != current.intent
        || next
            .last_terminal_operation
            .as_ref()
            .is_none_or(|terminal| {
                terminal.operation_id != before.operation_id
                    || terminal.action != before.action
                    || terminal.explicit_consent != before.explicit_consent
                    || terminal.completion
                        != match before.phase {
                            LoginOperationPhase::EffectRequested => {
                                LoginEffectCompletion::NativeCallReturned
                            }
                            LoginOperationPhase::OutcomeUncertain => {
                                LoginEffectCompletion::NoOutstandingNativeCall
                            }
                            LoginOperationPhase::Prepared => return false,
                        }
                    || terminal.bundle_fingerprint != before.bundle_fingerprint
                    || terminal.service_descriptor_fingerprint
                        != before.service_descriptor_fingerprint
                    || terminal.completed_from_phase != before.phase
                    || terminal.operation_updated_at_unix_ms != before.updated_at_unix_ms
                    || terminal.observed_at_unix_ms <= before.updated_at_unix_ms
            })
    {
        return false;
    }
    next.last_observation.as_ref().is_some_and(|observation| {
        next.last_terminal_operation
            .as_ref()
            .is_some_and(|terminal| terminal.observed_at_unix_ms == observation.observed_at_unix_ms)
    }) && current
        .last_terminal_operation
        .as_ref()
        .map(|terminal| terminal.operation_id)
        != next
            .last_terminal_operation
            .as_ref()
            .map(|terminal| terminal.operation_id)
}

fn legal_new_operation_successor(current: &LoginStateRecord, next: &LoginStateRecord) -> bool {
    if current.active_operation.is_some() {
        return false;
    }
    let Some(after) = &next.active_operation else {
        return false;
    };
    if after.phase != LoginOperationPhase::Prepared
        || !after.explicit_consent
        || after.created_at_unix_ms == 0
        || after.updated_at_unix_ms != after.created_at_unix_ms
        || current.last_terminal_operation != next.last_terminal_operation
        || next
            .last_terminal_operation
            .as_ref()
            .is_some_and(|terminal| terminal.operation_id == after.operation_id)
    {
        return false;
    }
    let Some(observation) = &next.last_observation else {
        return false;
    };
    if observation.observed_at_unix_ms > after.created_at_unix_ms
        || current
            .last_observation
            .as_ref()
            .is_some_and(|previous| observation.observed_at_unix_ms <= previous.observed_at_unix_ms)
        || !prepared_observation_matches(after.action, observation)
    {
        return false;
    }
    match after.action {
        LoginOperationAction::Enable => {
            next.intent == DaemonLoginIntent::Enabled
                && enable_start_observation_matches(
                    current.intent,
                    current.last_terminal_operation.as_ref(),
                    observation,
                )
        }
        LoginOperationAction::Disable => {
            current.intent == DaemonLoginIntent::Enabled
                && next.intent == DaemonLoginIntent::Disabled
        }
    }
}

fn legal_approval_observation_successor(
    current: &LoginStateRecord,
    next: &LoginStateRecord,
) -> bool {
    if current.active_operation.is_some()
        || next.active_operation.is_some()
        || current.intent != DaemonLoginIntent::Enabled
        || next.intent != current.intent
        || current.last_terminal_operation != next.last_terminal_operation
    {
        return false;
    }
    current
        .last_terminal_operation
        .as_ref()
        .is_some_and(|terminal| {
            terminal.action == LoginOperationAction::Enable
                && matches!(
                    terminal.outcome,
                    LoginTerminalOutcome::AwaitingApproval
                        | LoginTerminalOutcome::RevokedOrReapprovalRequired
                )
        })
        && current.last_observation != next.last_observation
        && current.last_observation.as_ref().is_some_and(|before| {
            next.last_observation.as_ref().is_some_and(|after| {
                after.observed_at_unix_ms > before.observed_at_unix_ms
                    && after.service == LoginServiceObservation::Enabled
                    && service_observation_is_consistent(after)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(
        service: LoginServiceObservation,
        job: LoginJobObservation,
        process: LoginProcessObservation,
    ) -> LoginNativeObservation {
        LoginNativeObservation {
            service,
            approval: match service {
                LoginServiceObservation::RequiresApproval => {
                    LoginApprovalObservation::AwaitingApproval
                }
                _ => LoginApprovalObservation::NotApplicable,
            },
            job,
            process,
            observed_at_unix_ms: 10,
        }
    }

    fn first_run() -> LoginStateRecord {
        LoginStateRecord::from_installer_provenance(
            &RegistrationRecord {
                schema_version: 1,
                provenance: RegistrationProvenance::NeverRequested,
                operation_id: None,
                updated_at_unix_ms: 1,
            },
            LoginPinnedIdentity {
                bundle_fingerprint: "a".repeat(64),
                service_descriptor_fingerprint: "b".repeat(64),
            },
        )
        .unwrap()
    }

    fn pin() -> LoginPinnedIdentity {
        LoginPinnedIdentity {
            bundle_fingerprint: "a".repeat(64),
            service_descriptor_fingerprint: "b".repeat(64),
        }
    }

    fn mutation_evidence(
        observation: LoginNativeObservation,
        custody: LoginCustodyEvidence,
    ) -> LoginMutationEvidence {
        LoginMutationEvidence {
            app_pin: LoginIdentityEvidence::Verified,
            service_descriptor: LoginIdentityEvidence::Verified,
            bundle_fingerprint: "a".repeat(64),
            service_descriptor_fingerprint: "b".repeat(64),
            custody,
            observation,
        }
    }

    fn enable_evidence(service: LoginServiceObservation) -> LoginMutationEvidence {
        enable_evidence_at(service, 2)
    }

    fn enable_evidence_at(
        service: LoginServiceObservation,
        observed_at_unix_ms: u64,
    ) -> LoginMutationEvidence {
        LoginMutationEvidence {
            app_pin: LoginIdentityEvidence::Verified,
            service_descriptor: LoginIdentityEvidence::Verified,
            bundle_fingerprint: "a".repeat(64),
            service_descriptor_fingerprint: "b".repeat(64),
            custody: LoginCustodyEvidence::StoppedConfirmed,
            observation: LoginNativeObservation {
                observed_at_unix_ms,
                ..observation(
                    service,
                    LoginJobObservation::Absent,
                    LoginProcessObservation::Absent,
                )
            },
        }
    }

    fn start_evidence() -> LoginStartEvidence {
        LoginStartEvidence {
            source: StartupSource::LoginAgent,
            operation_id: None,
            app_pin: LoginIdentityEvidence::Verified,
            bundle_fingerprint: "a".repeat(64),
            service_descriptor_fingerprint: "b".repeat(64),
            service_descriptor: LoginIdentityEvidence::Verified,
            signed_code: LoginIdentityEvidence::Verified,
            launchd_parent: LoginIdentityEvidence::Verified,
            service: LoginServiceObservation::Enabled,
            exact_job: LoginJobObservation::ExactRunning,
            current_pid_matches_job: true,
            conflicting_owner: false,
        }
    }

    #[test]
    fn first_state_requires_installer_owned_never_requested_provenance() {
        assert!(
            LoginStateRecord::from_installer_provenance(
                &RegistrationRecord {
                    schema_version: 1,
                    provenance: RegistrationProvenance::Unknown,
                    operation_id: None,
                    updated_at_unix_ms: 1,
                },
                pin()
            )
            .is_err()
        );
        assert!(
            LoginStateRecord::from_installer_provenance(
                &RegistrationRecord {
                    schema_version: 1,
                    provenance: RegistrationProvenance::NotFound,
                    operation_id: None,
                    updated_at_unix_ms: 1,
                },
                pin()
            )
            .is_err()
        );
        assert_eq!(first_run().intent, DaemonLoginIntent::NeverRequested);
    }

    #[test]
    fn enable_requires_consent_exact_identity_and_stopped_custody() {
        let state = first_run();
        let id = Uuid::new_v4();
        assert_eq!(
            state.begin_enable(
                id,
                false,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            ),
            Err(LoginStateError::ConsentRequired)
        );
        let mut evidence = enable_evidence(LoginServiceObservation::NotFound);
        evidence.app_pin = LoginIdentityEvidence::Unknown;
        assert_eq!(
            state.begin_enable(id, true, "a".repeat(64), evidence, 2),
            Err(LoginStateError::IdentityUnverified)
        );
        let mut evidence = enable_evidence(LoginServiceObservation::NotRegistered);
        evidence.custody = LoginCustodyEvidence::Unknown;
        assert_eq!(
            state.begin_enable(id, true, "a".repeat(64), evidence, 2),
            Err(LoginStateError::CustodyUnverified)
        );
        let next = state
            .begin_enable(
                id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            )
            .unwrap();
        assert_eq!(next.intent, DaemonLoginIntent::Enabled);
        assert_eq!(
            next.active_operation.unwrap().phase,
            LoginOperationPhase::Prepared
        );
    }

    #[test]
    fn disabled_or_unknown_intent_does_not_infer_first_registration() {
        let state = first_run();
        assert_eq!(
            state.begin_enable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::Unknown),
                2,
            ),
            Err(LoginStateError::ObservationDoesNotPermit)
        );
        assert_eq!(
            state.begin_enable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::Unavailable),
                2,
            ),
            Err(LoginStateError::ObservationDoesNotPermit)
        );
    }

    #[test]
    fn pending_operation_is_single_and_reconciliation_uses_original_uuid() {
        let id = Uuid::new_v4();
        let prepared = first_run()
            .begin_enable(
                id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotRegistered),
                2,
            )
            .unwrap();
        assert_eq!(
            prepared.begin_enable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotRegistered),
                3,
            ),
            Err(LoginStateError::OperationInFlight)
        );
        let requested = prepared.mark_effect_requested(id, 3).unwrap();
        assert_eq!(
            requested.reconcile(
                Uuid::new_v4(),
                LoginTerminalOutcome::Enabled,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::Enabled,
                        LoginJobObservation::ExactRunning,
                        LoginProcessObservation::ExactOwned,
                    ),
                    LoginCustodyEvidence::ExactOwnedRunning,
                ),
            ),
            Err(LoginStateError::OperationMismatch)
        );
        let uncertain = requested.mark_uncertain(id, 4).unwrap();
        assert_eq!(
            uncertain.reconcile(
                id,
                LoginTerminalOutcome::Enabled,
                LoginEffectCompletion::NoOutstandingNativeCall,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::Unknown,
                        LoginJobObservation::Unknown,
                        LoginProcessObservation::Unknown,
                    ),
                    LoginCustodyEvidence::Unknown,
                ),
            ),
            Err(LoginStateError::CustodyUnverified)
        );
        assert_eq!(
            uncertain.active_operation.as_ref().unwrap().phase,
            LoginOperationPhase::OutcomeUncertain
        );
    }

    #[test]
    fn approval_needed_is_terminal_and_disable_is_separately_consented() {
        let id = Uuid::new_v4();
        let requested = first_run()
            .begin_enable(
                id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            )
            .unwrap()
            .mark_effect_requested(id, 3)
            .unwrap();
        let terminal = requested
            .reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::RequiresApproval,
                        LoginJobObservation::Absent,
                        LoginProcessObservation::Absent,
                    ),
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            )
            .unwrap();
        assert!(terminal.active_operation.is_none());
        assert_eq!(terminal.intent, DaemonLoginIntent::Enabled);
        assert_eq!(
            terminal.last_terminal_operation.as_ref().unwrap().outcome,
            LoginTerminalOutcome::AwaitingApproval
        );
        assert_eq!(
            terminal.begin_enable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                mutation_evidence(
                    observation(
                        LoginServiceObservation::RequiresApproval,
                        LoginJobObservation::Absent,
                        LoginProcessObservation::Absent,
                    ),
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
                5,
            ),
            Err(LoginStateError::ApprovalActionRequired)
        );
        let mut revoked_running = observation(
            LoginServiceObservation::RequiresApproval,
            LoginJobObservation::ExactRunning,
            LoginProcessObservation::ExactOwned,
        );
        revoked_running.approval = LoginApprovalObservation::RevokedOrReapprovalRequired;
        revoked_running.observed_at_unix_ms = 11;
        let disabled_while_revoked = terminal
            .begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                mutation_evidence(revoked_running, LoginCustodyEvidence::ExactOwnedRunning),
                11,
            )
            .unwrap();
        assert_eq!(disabled_while_revoked.intent, DaemonLoginIntent::Disabled);
        assert_eq!(
            disabled_while_revoked
                .active_operation
                .as_ref()
                .unwrap()
                .action,
            LoginOperationAction::Disable
        );
        let mut awaiting_running = observation(
            LoginServiceObservation::RequiresApproval,
            LoginJobObservation::ExactRunning,
            LoginProcessObservation::ExactOwned,
        );
        awaiting_running.observed_at_unix_ms = 11;
        assert_eq!(
            terminal.begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                mutation_evidence(awaiting_running, LoginCustodyEvidence::ExactOwnedRunning,),
                11,
            ),
            Err(LoginStateError::ObservationDoesNotPermit)
        );
        let disabled = terminal
            .begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                mutation_evidence(
                    LoginNativeObservation {
                        observed_at_unix_ms: 11,
                        ..observation(
                            LoginServiceObservation::RequiresApproval,
                            LoginJobObservation::Absent,
                            LoginProcessObservation::Absent,
                        )
                    },
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
                11,
            )
            .unwrap();
        assert_eq!(disabled.intent, DaemonLoginIntent::Disabled);
        assert_eq!(
            disabled.active_operation.as_ref().unwrap().action,
            LoginOperationAction::Disable
        );
    }

    #[test]
    fn reconciliation_requires_settled_effect_and_consistent_exact_observations() {
        let id = Uuid::new_v4();
        let requested = first_run()
            .begin_enable(
                id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            )
            .unwrap()
            .mark_effect_requested(id, 3)
            .unwrap();
        let awaiting = observation(
            LoginServiceObservation::RequiresApproval,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
        );
        let mut same_phase_timestamp = awaiting.clone();
        same_phase_timestamp.observed_at_unix_ms = 3;
        assert_eq!(
            requested.reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(same_phase_timestamp, LoginCustodyEvidence::StoppedConfirmed,),
            ),
            Err(LoginStateError::CustodyUnverified)
        );
        assert_eq!(
            requested.reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NoOutstandingNativeCall,
                mutation_evidence(awaiting.clone(), LoginCustodyEvidence::StoppedConfirmed),
            ),
            Err(LoginStateError::InvalidTransition)
        );

        let mut unknown_job = awaiting.clone();
        unknown_job.job = LoginJobObservation::Unknown;
        assert_eq!(
            requested.reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(unknown_job, LoginCustodyEvidence::Unknown),
            ),
            Err(LoginStateError::CustodyUnverified)
        );
        let mut wrong_approval = awaiting.clone();
        wrong_approval.approval = LoginApprovalObservation::RevokedOrReapprovalRequired;
        assert_eq!(
            requested.reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(wrong_approval, LoginCustodyEvidence::StoppedConfirmed),
            ),
            Err(LoginStateError::ObservationDoesNotPermit)
        );
        let mut running_without_owned_process = observation(
            LoginServiceObservation::Enabled,
            LoginJobObservation::ExactRunning,
            LoginProcessObservation::Absent,
        );
        running_without_owned_process.approval = LoginApprovalObservation::NotApplicable;
        assert_eq!(
            requested.reconcile(
                id,
                LoginTerminalOutcome::Enabled,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    running_without_owned_process,
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            ),
            Err(LoginStateError::CustodyUnverified)
        );
        let mut replaced_pin = mutation_evidence(awaiting, LoginCustodyEvidence::StoppedConfirmed);
        replaced_pin.bundle_fingerprint = "c".repeat(64);
        assert_eq!(
            requested.reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                replaced_pin,
            ),
            Err(LoginStateError::IdentityUnverified)
        );
        assert_eq!(
            requested.active_operation.as_ref().unwrap().operation_id,
            id
        );
    }

    #[test]
    fn system_settings_approval_is_observed_without_replaying_registration() {
        let id = Uuid::new_v4();
        let waiting = first_run()
            .begin_enable(
                id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            )
            .unwrap()
            .mark_effect_requested(id, 3)
            .unwrap()
            .reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::RequiresApproval,
                        LoginJobObservation::Absent,
                        LoginProcessObservation::Absent,
                    ),
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            )
            .unwrap();
        let mut observed_enabled = observation(
            LoginServiceObservation::Enabled,
            LoginJobObservation::ExactRegistered,
            LoginProcessObservation::Absent,
        );
        observed_enabled.observed_at_unix_ms = 11;
        let enabled = waiting
            .observe_enabled_after_approval(mutation_evidence(
                observed_enabled,
                LoginCustodyEvidence::StoppedConfirmed,
            ))
            .unwrap();
        assert_eq!(
            enabled.observe_enabled_after_approval(mutation_evidence(
                enabled.last_observation.clone().unwrap(),
                LoginCustodyEvidence::StoppedConfirmed,
            )),
            Err(LoginStateError::ObservationDoesNotPermit)
        );
        let mut stale_after_second_read = enabled.last_observation.clone().unwrap();
        stale_after_second_read.observed_at_unix_ms = 10;
        assert_eq!(
            enabled.observe_enabled_after_approval(mutation_evidence(
                stale_after_second_read,
                LoginCustodyEvidence::StoppedConfirmed,
            )),
            Err(LoginStateError::ObservationDoesNotPermit)
        );
        assert_eq!(
            enabled.last_terminal_operation,
            waiting.last_terminal_operation
        );
        assert_eq!(
            enabled
                .last_terminal_operation
                .as_ref()
                .unwrap()
                .operation_id,
            id
        );
        assert_eq!(
            enabled.last_observation.as_ref().unwrap().service,
            LoginServiceObservation::Enabled
        );
        assert!(enabled.active_operation.is_none());
        assert_eq!(
            enabled.authorize_login_agent_start(start_evidence()),
            Ok(id)
        );
    }

    #[test]
    fn durable_shape_rejects_unconsented_enabled_and_forged_terminal_snapshots() {
        let mut unconsented = first_run();
        unconsented.revision += 1;
        unconsented.intent = DaemonLoginIntent::Enabled;
        assert_eq!(unconsented.validate(), Err(LoginStateError::InvalidState));

        let id = Uuid::new_v4();
        let mut never_observed = first_run();
        never_observed.revision += 1;
        never_observed.intent = DaemonLoginIntent::NeverRequested;
        never_observed.last_observation = Some(observation(
            LoginServiceObservation::NotFound,
            LoginJobObservation::Absent,
            LoginProcessObservation::Absent,
        ));
        assert_eq!(
            never_observed.validate(),
            Err(LoginStateError::InvalidState)
        );

        let waiting = first_run()
            .begin_enable(
                id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            )
            .unwrap()
            .mark_effect_requested(id, 3)
            .unwrap()
            .reconcile(
                id,
                LoginTerminalOutcome::AwaitingApproval,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::RequiresApproval,
                        LoginJobObservation::Absent,
                        LoginProcessObservation::Absent,
                    ),
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            )
            .unwrap();
        let mut forged = waiting;
        forged.last_observation.as_mut().unwrap().job = LoginJobObservation::Unknown;
        assert_eq!(forged.validate(), Err(LoginStateError::InvalidState));
    }

    #[test]
    fn denied_enable_requires_a_fresh_explicit_operation_after_reconciliation() {
        let first_id = Uuid::new_v4();
        let denied = first_run()
            .begin_enable(
                first_id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotFound),
                2,
            )
            .unwrap()
            .mark_effect_requested(first_id, 3)
            .unwrap()
            .reconcile(
                first_id,
                LoginTerminalOutcome::Denied,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    LoginNativeObservation {
                        service: LoginServiceObservation::NotRegistered,
                        approval: LoginApprovalObservation::Denied,
                        job: LoginJobObservation::Absent,
                        process: LoginProcessObservation::Absent,
                        observed_at_unix_ms: 10,
                    },
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            )
            .unwrap();
        assert!(denied.active_operation.is_none());
        let retry_id = Uuid::new_v4();
        let retry = denied
            .begin_enable(
                retry_id,
                true,
                "a".repeat(64),
                enable_evidence_at(LoginServiceObservation::NotRegistered, 11),
                11,
            )
            .unwrap();
        assert_eq!(retry.active_operation.unwrap().operation_id, retry_id);
    }

    #[test]
    fn disable_persists_intent_before_shutdown_and_blocks_start() {
        let enabled = first_run()
            .begin_enable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotRegistered),
                2,
            )
            .unwrap();
        let active = enabled
            .mark_effect_requested(enabled.active_operation.as_ref().unwrap().operation_id, 3)
            .unwrap()
            .reconcile(
                enabled.active_operation.as_ref().unwrap().operation_id,
                LoginTerminalOutcome::Enabled,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::Enabled,
                        LoginJobObservation::ExactRegistered,
                        LoginProcessObservation::Absent,
                    ),
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            )
            .unwrap();
        let mut stopped_but_running = mutation_evidence(
            observation(
                LoginServiceObservation::Enabled,
                LoginJobObservation::ExactRunning,
                LoginProcessObservation::ExactOwned,
            ),
            LoginCustodyEvidence::StoppedConfirmed,
        );
        stopped_but_running.observation.observed_at_unix_ms = 11;
        assert_eq!(
            active.begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                stopped_but_running,
                11
            ),
            Err(LoginStateError::CustodyUnverified)
        );
        let mut running_but_absent = mutation_evidence(
            observation(
                LoginServiceObservation::Enabled,
                LoginJobObservation::ExactRegistered,
                LoginProcessObservation::Absent,
            ),
            LoginCustodyEvidence::ExactOwnedRunning,
        );
        running_but_absent.observation.observed_at_unix_ms = 11;
        assert_eq!(
            active.begin_disable(Uuid::new_v4(), true, "a".repeat(64), running_but_absent, 11),
            Err(LoginStateError::CustodyUnverified)
        );
        let disabled = active
            .begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                mutation_evidence(
                    LoginNativeObservation {
                        observed_at_unix_ms: 11,
                        ..observation(
                            LoginServiceObservation::Enabled,
                            LoginJobObservation::ExactRunning,
                            LoginProcessObservation::ExactOwned,
                        )
                    },
                    LoginCustodyEvidence::ExactOwnedRunning,
                ),
                11,
            )
            .unwrap();
        assert_eq!(disabled.intent, DaemonLoginIntent::Disabled);
        assert_eq!(
            disabled.active_operation.as_ref().unwrap().phase,
            LoginOperationPhase::Prepared
        );
        assert_eq!(
            disabled.authorize_login_agent_start(start_evidence()),
            Err(LoginStateError::StartupNotAuthorized)
        );
    }

    #[test]
    fn registered_login_start_requires_exact_native_context_and_prior_enabled_intent() {
        let enable_id = Uuid::new_v4();
        let enabled = first_run()
            .begin_enable(
                enable_id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotRegistered),
                2,
            )
            .unwrap()
            .mark_effect_requested(enable_id, 3)
            .unwrap()
            .reconcile(
                enable_id,
                LoginTerminalOutcome::Enabled,
                LoginEffectCompletion::NativeCallReturned,
                mutation_evidence(
                    observation(
                        LoginServiceObservation::Enabled,
                        LoginJobObservation::ExactRegistered,
                        LoginProcessObservation::Absent,
                    ),
                    LoginCustodyEvidence::StoppedConfirmed,
                ),
            )
            .unwrap();
        assert_eq!(
            enabled.authorize_login_agent_start(start_evidence()),
            Ok(enable_id)
        );
        let mut forged = start_evidence();
        forged.launchd_parent = LoginIdentityEvidence::Mismatch;
        assert_eq!(
            enabled.authorize_login_agent_start(forged),
            Err(LoginStateError::StartupNotAuthorized)
        );
        let mut supplied_uuid = start_evidence();
        supplied_uuid.operation_id = Some(Uuid::new_v4());
        assert_eq!(
            enabled.authorize_login_agent_start(supplied_uuid),
            Err(LoginStateError::StartupNotAuthorized)
        );
        let mut conflict = start_evidence();
        conflict.conflicting_owner = true;
        assert_eq!(
            enabled.authorize_login_agent_start(conflict),
            Err(LoginStateError::StartupNotAuthorized)
        );
        let mut disabled = start_evidence();
        disabled.service = LoginServiceObservation::RequiresApproval;
        assert_eq!(
            enabled.authorize_login_agent_start(disabled),
            Err(LoginStateError::StartupNotAuthorized)
        );
    }

    #[test]
    fn read_only_test_context_matches_current_user_without_confusing_admin_membership_with_elevation()
     {
        let context = LoginTestUserContext {
            real_uid: 777,
            effective_uid: 777,
            expected_uid: 777,
            effective_home: "/Users/roost-test".into(),
            expected_home: "/Users/roost-test".into(),
            is_admin: true,
            elevated: false,
            gui_session_available: true,
        };
        assert_eq!(context.validate(), Ok(()));

        let mut rejected = context.clone();
        rejected.elevated = true;
        assert_eq!(
            rejected.validate(),
            Err(LoginStateError::TestContextRejected)
        );
        let mut rejected = context.clone();
        rejected.expected_uid = 501;
        assert_eq!(
            rejected.validate(),
            Err(LoginStateError::TestContextRejected)
        );
        let mut rejected = context;
        rejected.real_uid = 501;
        assert_eq!(
            rejected.validate(),
            Err(LoginStateError::TestContextRejected)
        );
        let mut rejected = LoginTestUserContext {
            real_uid: 777,
            effective_uid: 777,
            expected_uid: 777,
            effective_home: "/Users/roost-test".into(),
            expected_home: "/Users/roost-test".into(),
            is_admin: true,
            elevated: false,
            gui_session_available: true,
        };
        rejected.gui_session_available = false;
        assert_eq!(
            rejected.validate(),
            Err(LoginStateError::TestContextRejected)
        );
    }
}
