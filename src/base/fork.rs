//! Locks in a process that a fork has made, which only an application does that has the database inside it.
use std::sync::{Mutex, RwLock, TryLockError};

/// For a new process that a fork has made. A lock that another thread had at that moment stays closed there, as that thread is not in
/// it, and what is behind the lock may be half changed: both begin anew. All locks that databases share have to come through here.
/// Keeping them over a fork instead, as embedded/fork.rs does with that of the open databases, could wait forever: a thread may have one while it calls the application.
pub fn renew<T>(m: &'static Mutex<T>, new: T) {
    if let Err(TryLockError::WouldBlock) = m.try_lock() {
        // SAFETY: this is the only thread, and it is in the handler above. What was there is not dropped, as it may be broken.
        unsafe { std::ptr::write(std::ptr::from_ref(m).cast_mut(), Mutex::new(new)) };
    }
}
/// The same for a lock with readers.
pub fn renew_rw<T>(m: &'static RwLock<T>, new: T) {
    if let Err(TryLockError::WouldBlock) = m.try_write() {
        // SAFETY: as in renew().
        unsafe { std::ptr::write(std::ptr::from_ref(m).cast_mut(), RwLock::new(new)) };
    }
}
