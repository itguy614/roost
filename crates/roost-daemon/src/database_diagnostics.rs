use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use roost_store::Error as StoreError;

static EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_BUSY_LOG_MS: AtomicU64 = AtomicU64::new(u64::MAX);

fn allow_busy_log(now_ms: u64) -> bool {
    let mut previous = LAST_BUSY_LOG_MS.load(Ordering::Relaxed);
    loop {
        if previous != u64::MAX && now_ms.saturating_sub(previous) < 5_000 {
            return false;
        }
        match LAST_BUSY_LOG_MS.compare_exchange_weak(
            previous,
            now_ms,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(actual) => previous = actual,
        }
    }
}

pub(crate) fn report_busy(stage: &'static str, error: &StoreError, started: Instant) {
    let StoreError::Sql(sqlite) = error else {
        return;
    };
    if sqlite.code & 0xff != 5 && sqlite.code & 0xff != 6 {
        return;
    }
    let now_ms = EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    if allow_busy_log(now_ms) {
        tracing::warn!(
            stage,
            sqlite_extended_code = sqlite.code,
            elapsed_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            "database operation encountered SQLite lock contention"
        );
    }
}
