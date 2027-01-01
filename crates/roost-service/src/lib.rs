//! Service observations, operation fencing, and lifecycle planning for Roost.
//!
//! The controller state primitives are private to the user's state directory.
//! Platform service mutations remain limited to the reviewed disposable test
//! target until the fixed production identity receives its own acceptance.

#[cfg(feature = "m6-disposable-controller")]
mod disposable;
mod gate;
mod inspect;
#[cfg(feature = "m6-disposable-controller")]
mod login_registration;
mod login_state;
mod maintenance;
mod model;
mod paths;
mod plan;

#[cfg(feature = "m6-disposable-controller")]
pub use disposable::{BundleManifest, DisposableBundle, LoginFixturePreflight};
pub use gate::{GateBusy, InProcessOperationGate, OperationLease};
pub use inspect::inspect;
pub use login_state::{
    DaemonLoginIntent, LoginApprovalObservation, LoginCustodyEvidence, LoginEffectCompletion,
    LoginIdentityEvidence, LoginJobObservation, LoginMutationEvidence, LoginNativeObservation,
    LoginOperationAction, LoginOperationPhase, LoginOperationRecord, LoginPinnedIdentity,
    LoginProcessObservation, LoginServiceObservation, LoginStartEvidence, LoginStateError,
    LoginStateRecord, LoginTerminalOperation, LoginTerminalOutcome, LoginTestUserContext,
};
pub use maintenance::{
    ControllerError, DaemonOwnerRecord, DaemonStartRequest, DisposableInstallRecord,
    MaintenanceLease, OperationAction, OperationExecutorLease, OperationPhase, OperationRecord,
    RegistrationProvenance, RegistrationRecord, StartupSource, StateFileIdentity,
};
pub use model::*;
pub use paths::{FixedAppPath, FixedPathError, inspect_fixed_app_path};
pub use plan::{Operation, OperationPlan, PlanError, PlanStep, plan};

pub const APP_BUNDLE_ID: &str = "dev.roost.desktop";
pub const DAEMON_LABEL: &str = "dev.roost.daemon";
pub const DAEMON_PLIST: &str = "dev.roost.daemon.plist";
pub const APP_DIRECTORY: &str = "Applications/Roost.app";

#[cfg(test)]
mod tests;
