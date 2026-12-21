use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// In-process serialization for pure operation planning and controller tests.
/// This is intentionally not the GUI/CLI maintenance lock; mutation code must
/// use a separately reviewed cross-process lock in the private state directory.
#[derive(Debug, Clone, Default)]
pub struct InProcessOperationGate(Arc<AtomicBool>);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("another service operation owns the in-process gate")]
pub struct GateBusy;

#[derive(Debug)]
pub struct OperationLease(Arc<AtomicBool>);

impl InProcessOperationGate {
    pub fn try_acquire(&self) -> Result<OperationLease, GateBusy> {
        self.0
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| OperationLease(Arc::clone(&self.0)))
            .map_err(|_| GateBusy)
    }
}

impl Drop for OperationLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
