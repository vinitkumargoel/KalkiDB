//! What becomes of open databases when the application forks. Threads and locks do not survive one, so in the new process nothing
//! that was open can be used, but databases can be opened there.
use crate::embedded::embed::{FAILED, OPEN, Open};
use crate::{backups, base, commands, storage, types};
use std::cell::UnsafeCell;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicUsize, Ordering::*};

/// Counts the forks that lead to this process. Threads and locks do not survive one, so what was open before cannot be used.
static FORKS: AtomicUsize = AtomicUsize::new(0);
/// Kept over a fork, so that no other thread is at the list meanwhile, whose lock would then stay closed in the new process.
struct Held(UnsafeCell<Option<MutexGuard<'static, Open>>>);
// SAFETY: only the handlers below use it, all on the thread that forks and while it has the lock.
unsafe impl Sync for Held {}
static HELD: Held = Held(UnsafeCell::new(None));
extern "C" fn forking() {
    let g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: see Held.
    unsafe { *HELD.0.get() = Some(g) };
}
extern "C" fn parent() {
    // SAFETY: see Held. It is taken out before the lock opens.
    drop(unsafe { (*HELD.0.get()).take() });
}
extern "C" fn child() {
    FORKS.fetch_add(1, SeqCst);
    // SAFETY: see Held.
    if let Some(mut g) = unsafe { (*HELD.0.get()).take() } {
        for e in g.iter().flat_map(|open| open.values()).filter_map(std::sync::Weak::upgrade) {
            e.let_go_of_lock();
            // (never the last one to let go of it: that would close what the other process has open)
            std::mem::forget(e);
        }
        *g = None; // these are open in the other process
    }
    base::fork::renew(&FAILED, None);
    types::collation::forked();
    base::crew::forked();
    base::spare::forked();
    base::fail::forked();
    base::report::forked();
    backups::online::forked();
    storage::forked();
    commands::failpoint::forked();
    commands::kept::forked();
    commands::search_indexes::forked();
    commands::users::forked();
    commands::params::forked();
    commands::recent::forked();
    commands::server::forked();
    commands::status::forked();
    base::waits::forked();
    base::work::forked();
    types::zone::forked();
}
/// Has the system call these at each fork from now on. Once is enough.
pub fn watch() {
    // SAFETY: the handlers do nothing but what they say.
    unsafe { libc::pthread_atfork(Some(forking), Some(parent), Some(child)) };
}
/// How many forks lead to this process.
pub fn count() -> usize {
    FORKS.load(Relaxed)
}
