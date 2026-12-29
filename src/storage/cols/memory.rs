//! How much memory the columns have, and may have.
use crate::base::work;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::time::Instant;

/// How often a query was given columns to read.
pub static READS: AtomicU64 = AtomicU64::new(0);
pub(super) static USED: AtomicUsize = AtomicUsize::new(0);
/// What all columns may hold, in bytes, and one more. 0: not decided yet.
static LIMIT: AtomicU64 = AtomicU64::new(0);
/// Another column wanted room.
pub(super) static FULL: AtomicU64 = AtomicU64::new(0);
pub fn limit(bytes: u64) {
    LIMIT.store(bytes.saturating_add(1), Relaxed);
}
pub fn used() -> u64 {
    USED.load(Relaxed) as u64
}
/// After a fork: the columns of the other process do not count in the new one.
#[cfg(feature = "embed")]
pub fn forked() {
    USED.store(0, Relaxed);
}
/// Bytes held by columns, and how many they may hold: an eighth of the memory if nothing else was said, and never more than a
/// quarter of what the indexes leave.
pub fn held() -> (u64, u64) {
    let most = match LIMIT.load(Relaxed) {
        0 => {
            let n = work::machine() / 8;
            limit(n);
            n
        }
        n => n - 1,
    };
    let used = used();
    (used, if work::scarce() { 0 } else { most.min((work::spare() as u64 + used) / 4) })
}
pub(super) fn seconds() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() + 1
}
