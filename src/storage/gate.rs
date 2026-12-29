//! fsync with lock: writes wait outside while the files are copied, reads go on. Network threads turn writing commands away
//! at their start; all other threads stop here, where they take a collection or the catalog to change it.
use crate::base::err::*;
use crate::base::own::own;
use crate::storage::store::Db;
use crate::base::lock::Mutex;
use crate::{base::fail, base::lock, base::waits, base::work};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar};
use std::time::{Duration, Instant};

/// The lock of one database.
#[derive(Default)]
pub struct Own {
    shut: AtomicBool,
    /// How often the lock was taken.
    count: Mutex<u32>,
    opened: Condvar,
    /// Held while someone takes the lock.
    taking: Mutex<()>,
    /// A counter of each network thread, and of each seat of an application: odd while it works, even while it waits for clients.
    loops: Mutex<Vec<Arc<AtomicU64>>>,
}
const STEP: Duration = Duration::from_millis(100);

thread_local! {
    /// This thread may pass at any time.
    static FREE: Cell<bool> = const { Cell::new(false) };
}
/// Makes the caller a network thread, which must never wait here: the unlock may have to come through it.
pub fn join() -> Arc<AtomicU64> {
    FREE.set(true);
    counter()
}
/// A counter for `swift`, which is forgotten once the caller drops it.
pub fn counter() -> Arc<AtomicU64> {
    let n = Arc::new(AtomicU64::new(0));
    let mut all = own().gate.loops.lock().unwrap();
    all.retain(|l| Arc::strong_count(l) > 1);
    all.push(n.clone());
    n
}
/// Runs a command that is not in the pool as a network thread does. It must not wait here either: the program that is to
/// open the gate may wait for this thread, and so may a transaction that begins. The thread that compresses files does the same.
pub fn swift<T>(busy: &AtomicU64, f: impl FnOnce() -> T) -> T {
    busy.fetch_add(1, SeqCst);
    let r = free(f);
    busy.fetch_add(1, SeqCst);
    r
}
/// Runs f on a thread that the one who shuts the gate waits for in another way.
pub fn free<T>(f: impl FnOnce() -> T) -> T {
    let was = FREE.replace(true);
    let r = f();
    FREE.set(was);
    r
}
#[inline]
pub fn shut() -> bool {
    own().gate.shut.load(SeqCst)
}
/// May this thread, which has just taken a lock to change something, go ahead? Who already holds another lock must not wait.
/// `command`: it can do as `wait` says.
#[inline]
pub fn pass(command: bool) -> bool {
    !shut() || fail::failed() || lock::holding() > 1 || FREE.get() && !(command && work::movable())
}
/// Waits for the gate to open. A command stops waiting when it is given up, and leaves a network thread at once.
#[cold]
pub fn wait(command: bool) -> Res<()> {
    if FREE.get() {
        return err(OFFLOAD, "");
    }
    let mut n = own().gate.count.lock().unwrap();
    let _wait = waits::wait(waits::Why::Fsync, 0, false);
    let mut r = Ok(());
    while r.is_ok() && shut() && !crate::base::stop::stopped() && !fail::failed() {
        drop(own().gate.opened.wait_timeout(n, STEP).unwrap());
        if command {
            r = work::look();
        }
        n = own().gate.count.lock().unwrap();
    }
    r
}
/// Shuts the gate, or counts one more who wants it shut, and waits until no write is under way.
pub fn close(db: &Db, most: Option<Duration>) -> Res<u32> {
    let until = most.map(|m| Instant::now() + m);
    let _one = own().gate.taking.lock().unwrap();
    {
        let mut n = own().gate.count.lock().unwrap();
        if *n > 0 {
            *n += 1;
            return Ok(*n);
        }
    }
    own().gate.shut.store(true, SeqCst);
    let mut look = || {
        work::look()?;
        if until.is_some_and(|u| Instant::now() >= u) { err(LOCK_TIMEOUT, "Timed out waiting for the writes under way to end") } else { Ok(()) }
    };
    let loops = own().gate.loops.lock().unwrap().clone();
    let r = loops.iter().try_for_each(|l| {
        let seen = l.load(SeqCst);
        while seen % 2 == 1 && l.load(SeqCst) == seen {
            look()?;
            std::thread::sleep(Duration::from_micros(100));
        }
        Ok(())
    });
    match r.and_then(|_| db.still(&mut look)) {
        Ok(()) => {
            *own().gate.count.lock().unwrap() = 1;
            Ok(1)
        }
        Err(e) => {
            open_now();
            Err(e)
        }
    }
}
fn open_now() {
    let _n = own().gate.count.lock().unwrap();
    own().gate.shut.store(false, SeqCst);
    own().gate.opened.notify_all();
}
/// Takes back one call of close. None: the gate is open.
pub fn open() -> Option<u32> {
    let mut n = own().gate.count.lock().unwrap();
    if *n == 0 {
        return None;
    }
    *n -= 1;
    if *n == 0 {
        own().gate.shut.store(false, SeqCst);
        own().gate.opened.notify_all();
    }
    Some(*n)
}
/// Is the lock held?
pub fn locked() -> bool {
    *own().gate.count.lock().unwrap() > 0
}
