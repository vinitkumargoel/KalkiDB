//! Large commands take turns at the processors. A hundred threads that all want to run would share them just as well, but each
//! may be stopped with a lock of the memory allocator or the kernel in its hand, and gets on only when the other ninety-nine have had their
//! slice. Everyone else waits for that lock meanwhile, the network threads too, and with them all the small commands.
use crate::base::lock::Mutex;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// How long a turn is at least while others wait.
const TURN: Duration = Duration::from_millis(10);
/// Nobody waits longer than this: who has a turn may be waiting for something this one has.
const PATIENCE: Duration = Duration::from_secs(1);
/// Those who wait, and what tells them that their turn has come.
struct Line {
    free: usize,
    waiting: VecDeque<(u64, Thread)>,
    next: u64,
    /// Those whose turn has come and who don't know yet.
    called: Vec<u64>,
}
fn line() -> &'static Mutex<Line> {
    static L: OnceLock<Mutex<Line>> = OnceLock::new();
    L.get_or_init(|| {
        let n = std::thread::available_parallelism().map_or(1, |n| n.get());
        Mutex::new(Line { free: n * 2, waiting: VecDeque::new(), next: 0, called: vec![] })
    })
}
thread_local! {
    /// The thread takes turns at all.
    static PLAYS: Cell<bool> = const { Cell::new(false) };
    /// Since when it has its turn.
    static HAS: Cell<Option<Instant>> = const { Cell::new(None) };
    /// It should wait for one as soon as it holds no lock.
    static DUE: Cell<bool> = const { Cell::new(false) };
}
static WAITING: AtomicU32 = AtomicU32::new(0);
/// This thread runs commands in the pool.
pub fn play() {
    PLAYS.set(true);
}
/// The command has worked for a while.
pub fn due() {
    if PLAYS.get() && HAS.get().is_none_or(|t| WAITING.load(Relaxed) > 0 && t.elapsed() >= TURN) {
        DUE.set(true);
        now();
    }
}
/// A good moment to wait, if the thread has to and holds no lock.
#[inline]
pub fn now() {
    if DUE.get() {
        take();
    }
}
#[cold]
fn take() {
    if crate::base::lock::holds() {
        return;
    }
    DUE.set(false);
    let id = {
        let mut l = line().lock().unwrap();
        if HAS.take().is_some() {
            l.free += 1;
        }
        if l.free > 0 && l.waiting.is_empty() {
            l.free -= 1;
            drop(l);
            return HAS.set(Some(Instant::now()));
        }
        let id = l.next;
        l.next += 1;
        l.waiting.push_back((id, std::thread::current()));
        WAITING.fetch_add(1, Relaxed);
        call(&mut l);
        id
    };
    let until = Instant::now() + PATIENCE;
    loop {
        let mut l = line().lock().unwrap();
        if let Some(i) = l.called.iter().position(|c| *c == id) {
            l.called.swap_remove(i);
            break;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            l.waiting.retain(|w| w.0 != id);
            WAITING.fetch_sub(1, Relaxed);
            return;
        }
        drop(l);
        std::thread::park_timeout(left);
    }
    HAS.set(Some(Instant::now()));
}
fn call(l: &mut Line) {
    while l.free > 0
        && let Some((id, t)) = l.waiting.pop_front()
    {
        WAITING.fetch_sub(1, Relaxed);
        l.free -= 1;
        l.called.push(id);
        t.unpark();
    }
}
/// The command is over, or waits for something else.
#[inline]
pub fn leave() {
    DUE.set(false);
    if HAS.get().is_some() {
        give();
    }
}
#[cold]
fn give() {
    HAS.set(None);
    let mut l = line().lock().unwrap();
    l.free += 1;
    call(&mut l);
}
/// Runs something while others seem to have all the turns.
#[cfg(test)]
pub fn none_left<T>(f: impl FnOnce() -> T) -> T {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap();
    let all = std::mem::take(&mut line().lock().unwrap().free);
    let r = f();
    let mut l = line().lock().unwrap();
    l.free += all;
    call(&mut l);
    r
}
