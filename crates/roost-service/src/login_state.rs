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
    pub created_at_unix_ms: u64,
    pub updated_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginTerminalOperation {
    pub operation_id: Uuid,
    pub action: LoginOperationAction,
    pub outcome: LoginTerminalOutcome,
    pub observed_at_unix_ms: u64,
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
    pub custody: LoginCustodyEvidence,
    pub observation: LoginNativeObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginStartEvidence {
    pub source: StartupSource,
    pub operation_id: Option<Uuid>,
    pub app_pin: LoginIdentityEvidence,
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
    pub effective_uid: u32,
    pub expected_uid: u32,
    pub effective_home: std::path::PathBuf,
    pub expected_home: std::path::PathBuf,
    pub is_admin: bool,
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
    #[error("current macOS account is not the approved isolated standard test account")]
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
        observed_at_unix_ms: u64,
    ) -> Result<Self, LoginStateError> {
        if provenance.schema_version != 1
            || provenance.provenance != RegistrationProvenance::NeverRequested
            || provenance.operation_id.is_some()
        {
            return Err(LoginStateError::InvalidState);
        }
        Ok(Self {
            schema_version: LOGIN_STATE_SCHEMA_VERSION,
            revision: 1,
            intent: DaemonLoginIntent::NeverRequested,
            installer_provenance: provenance.provenance,
            active_operation: None,
            last_terminal_operation: None,
            last_observation: Some(LoginNativeObservation {
                service: LoginServiceObservation::NotFound,
                approval: LoginApprovalObservation::NotApplicable,
                job: LoginJobObservation::Absent,
                process: LoginProcessObservation::Absent,
                observed_at_unix_ms,
            }),
        })
    }

    pub fn validate(&self) -> Result<(), LoginStateError> {
        if self.schema_version != LOGIN_STATE_SCHEMA_VERSION || self.revision == 0 {
            return Err(LoginStateError::InvalidState);
        }
        if let Some(operation) = &self.active_operation {
            if !operation.explicit_consent
                || operation.bundle_fingerprint.len() != 64
                || !operation
                    .bundle_fingerprint
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                || operation.created_at_unix_ms == 0
                || operation.updated_at_unix_ms < operation.created_at_unix_ms
                || self
                    .last_terminal_operation
                    .as_ref()
                    .is_some_and(|terminal| terminal.operation_id == operation.operation_id)
            {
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
            && self.installer_provenance != RegistrationProvenance::NeverRequested
        {
            return Err(LoginStateError::InvalidState);
        }
        if self
            .last_terminal_operation
            .as_ref()
            .is_some_and(|terminal| match terminal.action {
                LoginOperationAction::Enable => {
                    terminal.outcome == LoginTerminalOutcome::Disabled
                        || (self.active_operation.is_none()
                            && self.intent != DaemonLoginIntent::Enabled)
                }
                LoginOperationAction::Disable => {
                    terminal.outcome != LoginTerminalOutcome::Disabled
                        || (self.active_operation.is_none()
                            && self.intent != DaemonLoginIntent::Disabled)
                }
            })
        {
            return Err(LoginStateError::InvalidState);
        }
        if self.active_operation.is_none()
            && self
                .last_terminal_operation
                .as_ref()
                .is_some_and(|terminal| {
                    let Some(observation) = self.last_observation.as_ref() else {
                        return true;
                    };
                    match terminal.outcome {
                        LoginTerminalOutcome::Enabled => {
                            observation.service != LoginServiceObservation::Enabled
                        }
                        LoginTerminalOutcome::AwaitingApproval
                        | LoginTerminalOutcome::RevokedOrReapprovalRequired => {
                            observation.service != LoginServiceObservation::RequiresApproval
                        }
                        LoginTerminalOutcome::Denied => {
                            observation.approval != LoginApprovalObservation::Denied
                                || !matches!(
                                    observation.service,
                                    LoginServiceObservation::NotRegistered
                                        | LoginServiceObservation::NotFound
                                )
                        }
                        LoginTerminalOutcome::Disabled => !matches!(
                            observation.service,
                            LoginServiceObservation::NotRegistered
                                | LoginServiceObservation::NotFound
                        ),
                    }
                })
        {
            return Err(LoginStateError::InvalidState);
        }
        Ok(())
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
        require_verified_identity(evidence.app_pin, evidence.service_descriptor)?;
        if evidence.custody != LoginCustodyEvidence::StoppedConfirmed
            || evidence.observation.job != LoginJobObservation::Absent
            || evidence.observation.process != LoginProcessObservation::Absent
        {
            return Err(LoginStateError::CustodyUnverified);
        }
        match self.intent {
            DaemonLoginIntent::Enabled => {
                if evidence.observation.service == LoginServiceObservation::RequiresApproval {
                    return Err(LoginStateError::ApprovalActionRequired);
                }
                let explicitly_reconciled_denial = self
                    .last_terminal_operation
                    .as_ref()
                    .is_some_and(|terminal| {
                        terminal.action == LoginOperationAction::Enable
                            && terminal.outcome == LoginTerminalOutcome::Denied
                    });
                if !explicitly_reconciled_denial
                    || evidence.observation.service != LoginServiceObservation::NotRegistered
                {
                    return Err(LoginStateError::ObservationDoesNotPermit);
                }
            }
            DaemonLoginIntent::NeverRequested => {
                if self.installer_provenance != RegistrationProvenance::NeverRequested
                    || !matches!(
                        evidence.observation.service,
                        LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound
                    )
                {
                    return Err(LoginStateError::ObservationDoesNotPermit);
                }
            }
            DaemonLoginIntent::Disabled => {
                if evidence.observation.service != LoginServiceObservation::NotRegistered {
                    return Err(LoginStateError::ObservationDoesNotPermit);
                }
            }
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
        if self.intent == DaemonLoginIntent::Disabled {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        require_verified_identity(evidence.app_pin, evidence.service_descriptor)?;
        if !matches!(
            evidence.custody,
            LoginCustodyEvidence::StoppedConfirmed | LoginCustodyEvidence::ExactOwnedRunning
        ) {
            return Err(LoginStateError::CustodyUnverified);
        }
        if !matches!(
            evidence.observation.service,
            LoginServiceObservation::Enabled
                | LoginServiceObservation::RequiresApproval
                | LoginServiceObservation::NotRegistered
        ) {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        if matches!(
            evidence.observation.job,
            LoginJobObservation::Mismatch | LoginJobObservation::Unknown
        ) || matches!(
            evidence.observation.process,
            LoginProcessObservation::Mismatch | LoginProcessObservation::Unknown
        ) {
            return Err(LoginStateError::CustodyUnverified);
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
        if operation.phase != LoginOperationPhase::Prepared {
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

    pub fn mark_uncertain(
        &self,
        operation_id: Uuid,
        now_unix_ms: u64,
    ) -> Result<Self, LoginStateError> {
        let operation = self.match_active(operation_id)?;
        if operation.phase == LoginOperationPhase::Prepared {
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
        observation: LoginNativeObservation,
    ) -> Result<Self, LoginStateError> {
        let operation = self.match_active(operation_id)?;
        if operation.phase == LoginOperationPhase::Prepared {
            return Err(LoginStateError::InvalidTransition);
        }
        let valid = match (operation.action, outcome, observation.service) {
            (
                LoginOperationAction::Enable,
                LoginTerminalOutcome::Enabled,
                LoginServiceObservation::Enabled,
            ) => {
                matches!(
                    observation.job,
                    LoginJobObservation::ExactRegistered | LoginJobObservation::ExactRunning
                ) && matches!(
                    observation.process,
                    LoginProcessObservation::Absent | LoginProcessObservation::ExactOwned
                ) && (observation.job != LoginJobObservation::ExactRunning
                    || observation.process == LoginProcessObservation::ExactOwned)
            }
            (
                LoginOperationAction::Enable,
                LoginTerminalOutcome::AwaitingApproval,
                LoginServiceObservation::RequiresApproval,
            ) => {
                observation.job != LoginJobObservation::Mismatch
                    && observation.process == LoginProcessObservation::Absent
            }
            (
                LoginOperationAction::Enable,
                LoginTerminalOutcome::RevokedOrReapprovalRequired,
                LoginServiceObservation::RequiresApproval,
            ) => {
                observation.job != LoginJobObservation::Mismatch
                    && observation.process == LoginProcessObservation::Absent
            }
            (
                LoginOperationAction::Enable,
                LoginTerminalOutcome::Denied,
                LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound,
            ) => {
                observation.job == LoginJobObservation::Absent
                    && observation.process == LoginProcessObservation::Absent
            }
            (
                LoginOperationAction::Disable,
                LoginTerminalOutcome::Disabled,
                LoginServiceObservation::NotRegistered | LoginServiceObservation::NotFound,
            ) => {
                observation.job == LoginJobObservation::Absent
                    && observation.process == LoginProcessObservation::Absent
            }
            _ => false,
        };
        if !valid {
            return Err(LoginStateError::ObservationDoesNotPermit);
        }
        let operation = operation.clone();
        let mut next = self.clone();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(LoginStateError::InvalidState)?;
        next.active_operation = None;
        next.last_terminal_operation = Some(LoginTerminalOperation {
            operation_id: operation.operation_id,
            action: operation.action,
            outcome,
            observed_at_unix_ms: observation.observed_at_unix_ms,
        });
        next.last_observation = Some(observation);
        next.installer_provenance = match outcome {
            LoginTerminalOutcome::Enabled => RegistrationProvenance::Enabled,
            LoginTerminalOutcome::AwaitingApproval
            | LoginTerminalOutcome::RevokedOrReapprovalRequired => {
                RegistrationProvenance::RequiresApproval
            }
            LoginTerminalOutcome::Denied => RegistrationProvenance::NeverRequested,
            LoginTerminalOutcome::Disabled => RegistrationProvenance::Disabled,
        };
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
                    && terminal.outcome == LoginTerminalOutcome::Enabled
                    && self.last_observation.as_ref().is_some_and(|observation| {
                        observation.service == LoginServiceObservation::Enabled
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
            || self.effective_uid != self.expected_uid
            || self.effective_home != self.expected_home
            || self.is_admin
            || !self.gui_session_available
        {
            return Err(LoginStateError::TestContextRejected);
        }
        Ok(())
    }
}

fn require_verified_identity(
    app_pin: LoginIdentityEvidence,
    service_descriptor: LoginIdentityEvidence,
) -> Result<(), LoginStateError> {
    if app_pin == LoginIdentityEvidence::Verified
        && service_descriptor == LoginIdentityEvidence::Verified
    {
        Ok(())
    } else {
        Err(LoginStateError::IdentityUnverified)
    }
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
            1,
        )
        .unwrap()
    }

    fn enable_evidence(service: LoginServiceObservation) -> LoginMutationEvidence {
        LoginMutationEvidence {
            app_pin: LoginIdentityEvidence::Verified,
            service_descriptor: LoginIdentityEvidence::Verified,
            custody: LoginCustodyEvidence::StoppedConfirmed,
            observation: observation(
                service,
                LoginJobObservation::Absent,
                LoginProcessObservation::Absent,
            ),
        }
    }

    fn start_evidence() -> LoginStartEvidence {
        LoginStartEvidence {
            source: StartupSource::LoginAgent,
            operation_id: None,
            app_pin: LoginIdentityEvidence::Verified,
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
                1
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
                1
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
                observation(
                    LoginServiceObservation::Enabled,
                    LoginJobObservation::ExactRunning,
                    LoginProcessObservation::ExactOwned,
                ),
            ),
            Err(LoginStateError::OperationMismatch)
        );
        let uncertain = requested.mark_uncertain(id, 4).unwrap();
        assert_eq!(
            uncertain.reconcile(
                id,
                LoginTerminalOutcome::Enabled,
                observation(
                    LoginServiceObservation::Unknown,
                    LoginJobObservation::Unknown,
                    LoginProcessObservation::Unknown,
                ),
            ),
            Err(LoginStateError::ObservationDoesNotPermit)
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
                observation(
                    LoginServiceObservation::RequiresApproval,
                    LoginJobObservation::Absent,
                    LoginProcessObservation::Absent,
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
                LoginMutationEvidence {
                    app_pin: LoginIdentityEvidence::Verified,
                    service_descriptor: LoginIdentityEvidence::Verified,
                    custody: LoginCustodyEvidence::StoppedConfirmed,
                    observation: observation(
                        LoginServiceObservation::RequiresApproval,
                        LoginJobObservation::Absent,
                        LoginProcessObservation::Absent,
                    ),
                },
                5,
            ),
            Err(LoginStateError::ApprovalActionRequired)
        );
        let disabled = terminal
            .begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                LoginMutationEvidence {
                    app_pin: LoginIdentityEvidence::Verified,
                    service_descriptor: LoginIdentityEvidence::Verified,
                    custody: LoginCustodyEvidence::StoppedConfirmed,
                    observation: observation(
                        LoginServiceObservation::RequiresApproval,
                        LoginJobObservation::Absent,
                        LoginProcessObservation::Absent,
                    ),
                },
                6,
            )
            .unwrap();
        assert_eq!(disabled.intent, DaemonLoginIntent::Disabled);
        assert_eq!(
            disabled.active_operation.as_ref().unwrap().action,
            LoginOperationAction::Disable
        );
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
                LoginNativeObservation {
                    service: LoginServiceObservation::NotRegistered,
                    approval: LoginApprovalObservation::Denied,
                    job: LoginJobObservation::Absent,
                    process: LoginProcessObservation::Absent,
                    observed_at_unix_ms: 10,
                },
            )
            .unwrap();
        assert!(denied.active_operation.is_none());
        let retry_id = Uuid::new_v4();
        let retry = denied
            .begin_enable(
                retry_id,
                true,
                "a".repeat(64),
                enable_evidence(LoginServiceObservation::NotRegistered),
                4,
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
                observation(
                    LoginServiceObservation::Enabled,
                    LoginJobObservation::ExactRegistered,
                    LoginProcessObservation::Absent,
                ),
            )
            .unwrap();
        let disabled = active
            .begin_disable(
                Uuid::new_v4(),
                true,
                "a".repeat(64),
                LoginMutationEvidence {
                    app_pin: LoginIdentityEvidence::Verified,
                    service_descriptor: LoginIdentityEvidence::Verified,
                    custody: LoginCustodyEvidence::ExactOwnedRunning,
                    observation: observation(
                        LoginServiceObservation::Enabled,
                        LoginJobObservation::ExactRunning,
                        LoginProcessObservation::ExactOwned,
                    ),
                },
                4,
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
                observation(
                    LoginServiceObservation::Enabled,
                    LoginJobObservation::ExactRegistered,
                    LoginProcessObservation::Absent,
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
    fn read_only_test_context_requires_exact_standard_user_and_gui_session() {
        let context = LoginTestUserContext {
            effective_uid: 777,
            expected_uid: 777,
            effective_home: "/Users/roost-test".into(),
            expected_home: "/Users/roost-test".into(),
            is_admin: false,
            gui_session_available: true,
        };
        assert_eq!(context.validate(), Ok(()));

        let mut rejected = context.clone();
        rejected.is_admin = true;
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
        rejected.gui_session_available = false;
        assert_eq!(
            rejected.validate(),
            Err(LoginStateError::TestContextRejected)
        );
    }
}
