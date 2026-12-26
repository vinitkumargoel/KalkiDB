//! fsync with lock: writes wait outside while the files are copied, reads go on. Network threads turn writing commands away
//! at their start; all other threads stop here, where they take a collection or the catalog to change it.
use crate::err::*;
use crate::store::Db;
use crate::{lock, work};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

static SHUT: AtomicBool = AtomicBool::new(false);
/// How often the lock was taken.
static COUNT: Mutex<u32> = Mutex::new(0);
static OPENED: Condvar = Condvar::new();
/// Held while someone takes the lock.
static TAKING: Mutex<()> = Mutex::new(());
/// A counter of each network thread: odd while it works, even while it waits for clients.
static LOOPS: Mutex<Vec<Arc<AtomicU64>>> = Mutex::new(vec![]);
const STEP: Duration = Duration::from_millis(100);

thread_local! {
    /// This thread may pass at any time.
    static FREE: Cell<bool> = const { Cell::new(false) };
}
/// Makes the caller a network thread, which must never wait here: the unlock may have to come through it.
pub fn join() -> Arc<AtomicU64> {
    FREE.set(true);
    let n = Arc::new(AtomicU64::new(0));
    LOOPS.lock().unwrap().push(n.clone());
    n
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
    SHUT.load(SeqCst)
}
/// May this thread, which has just taken a lock to change something, go ahead? Who already holds another lock must not wait.
/// `command`: it can do as `wait` says.
#[inline]
pub fn pass(command: bool) -> bool {
    !shut() || lock::holding() > 1 || FREE.get() && !(command && work::movable())
}
/// Waits for the gate to open. A command stops waiting when it is given up, and leaves a network thread at once.
#[cold]
pub fn wait(command: bool) -> Res<()> {
    if FREE.get() {
        return err(OFFLOAD, "");
    }
    let mut n = COUNT.lock().unwrap();
    work::waiting(true);
    let mut r = Ok(());
    while r.is_ok() && shut() && !crate::stopped() {
        n = OPENED.wait_timeout(n, STEP).unwrap().0;
        if command {
            r = work::look();
        }
    }
    work::waiting(false);
    r
}
/// Shuts the gate, or counts one more who wants it shut, and waits until no write is under way.
pub fn close(db: &Db, most: Option<Duration>) -> Res<u32> {
    let until = most.map(|m| Instant::now() + m);
    let _one = TAKING.lock().unwrap();
    {
        let mut n = COUNT.lock().unwrap();
        if *n > 0 {
            *n += 1;
            return Ok(*n);
        }
    }
    SHUT.store(true, SeqCst);
    let mut look = || {
        work::look()?;
        if until.is_some_and(|u| Instant::now() >= u) { err(24, "Timed out waiting for the writes under way to end") } else { Ok(()) }
    };
    let loops = LOOPS.lock().unwrap().clone();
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
            *COUNT.lock().unwrap() = 1;
            Ok(1)
        }
        Err(e) => {
            open_now();
            Err(e)
        }
    }
}
fn open_now() {
    let _n = COUNT.lock().unwrap();
    SHUT.store(false, SeqCst);
    OPENED.notify_all();
}
/// Takes back one call of close. None: the gate is open.
pub fn open() -> Option<u32> {
    let mut n = COUNT.lock().unwrap();
    if *n == 0 {
        return None;
    }
    *n -= 1;
    if *n == 0 {
        SHUT.store(false, SeqCst);
        OPENED.notify_all();
    }
    Some(*n)
}
/// Is the lock held?
pub fn locked() -> bool {
    *COUNT.lock().unwrap() > 0
}
