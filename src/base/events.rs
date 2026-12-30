//! Rare events, counted for the command serverStatus.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What is counted. Some have several places, one for each kind: the next number leaves room for them.
#[derive(Clone, Copy)]
pub enum Event {
    TtlPass,
    /// A turn for each rule that has something left to delete.
    TtlRound,
    TtlDeleted,
    CursorTimeout,
    Duplicate,
    DefaultTimeout,
    Conflict,
    /// A command that ended because its client had left.
    Left,
    TtlTime,
    TtlKeysDeleted,
    TtlKeysSeen,
    TtlDocsSeen,
    /// Index builds, those that met a duplicate, and the keys sorted for them.
    Build,
    BuildFailed,
    KeysSorted,
    BytesSorted,
    /// Looks for transactions that took too long, and those ended for it.
    TxnPass,
    TxnExpired,
    /// Cursors that ended after more than one batch.
    LongCursor,
    /// Reads that took the default the administrator set, outside of transactions and inside.
    ReadDefault,
    TxnReadDefault,
    /// Seven more: cursors by how long they were open.
    CursorLife,
    MechsAsked,
    /// Six for each way to sign in, X509 first: speculative ones and others, each with all, then those that succeeded.
    SignIn = Event::CursorLife as isize + 7,
    /// Two for each command of CHANGERS: updates given as a pipeline, and those with arrayFilters.
    Updates = Event::SignIn as isize + 12,
    UnknownCommand = Event::Updates as isize + 6,
    /// Ten for requests to the door for files (doors/s3/traffic.rs).
    Files,
    Events = Event::Files as isize + 10,
}
/// For all threads and databases of the process together, as MongoDB counts them.
static EVENTS: [AtomicU64; Event::Events as usize] = [const { AtomicU64::new(0) }; Event::Events as usize];
/// Counts `n` more of it.
pub fn note(e: Event, n: u64) {
    note_kind(e, 0, n);
}
/// The same for one of several kinds of it.
pub fn note_kind(e: Event, kind: usize, n: u64) {
    EVENTS[e as usize + kind].fetch_add(n, Relaxed);
}
pub fn seen(e: Event) -> u64 {
    seen_kind(e, 0)
}
pub fn seen_kind(e: Event, kind: usize) -> u64 {
    EVENTS[e as usize + kind].load(Relaxed)
}
