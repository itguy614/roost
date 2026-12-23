//! Read-only observation and pure lifecycle planning for the per-user Roost service.
//!
//! This crate deliberately contains no install, launchd, Service Management, or
//! filesystem mutation operation. Those require the separately reviewed
//! mutation contract and a cross-process maintenance lock.

mod gate;
mod inspect;
mod model;
mod paths;
mod plan;

pub use gate::{GateBusy, InProcessOperationGate, OperationLease};
pub use inspect::inspect;
pub use model::*;
pub use paths::{FixedAppPath, FixedPathError, inspect_fixed_app_path};
pub use plan::{Operation, OperationPlan, PlanError, PlanStep, plan};

pub const APP_BUNDLE_ID: &str = "dev.roost.desktop";
pub const DAEMON_LABEL: &str = "dev.roost.daemon";
pub const DAEMON_PLIST: &str = "dev.roost.daemon.plist";
pub const APP_DIRECTORY: &str = "Applications/Roost.app";

#[cfg(test)]
mod tests;
