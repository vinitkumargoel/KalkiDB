//! Large commands take turns at the processors. A hundred threads that all want to run would share them just as well, but each
//! may be stopped with a lock of the memory allocator or the kernel in its hand, and gets on only when the other ninety-nine have had their
//! slice. Everyone else waits for that lock meanwhile, the network threads too, and with them all the small commands.
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Mutex, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// How long a turn is at least while others wait.
const TURN: Duration = Duration::from_millis(10);
/// Nobody waits longer than this: who has a turn may be waiting for something this one has.
const PATIENCE: Duration = Duration::from_secs(1);
/// A command that waits at its beginning goes on when nobody has given back a turn for this long: those who have them can't, as they hold
/// a lock or wait for their helpers, and may take minutes.
const STUCK: Duration = Duration::from_millis(100);
/// Those who wait, and what tells them that their turn has come.
struct Line {
    /// Less than none when some went on without.
    free: isize,
    /// When somebody last gave one back.
    given: Instant,
    waiting: VecDeque<(u64, Thread)>,
    next: u64,
    /// Those whose turn has come and who don't know yet.
    called: Vec<u64>,
}
static LINE: OnceLock<Mutex<Line>> = OnceLock::new();
fn all_free() -> Line {
    let n = std::thread::available_parallelism().map_or(1, |n| n.get() as isize);
    // an application has work of its own, and often a single thread for it
    Line { free: if crate::server::is_inside() { n } else { n * 2 }, given: Instant::now(), waiting: VecDeque::new(), next: 0, called: vec![] }
}
fn line() -> &'static Mutex<Line> {
    LINE.get_or_init(|| Mutex::new(all_free()))
}
/// In a new process that a fork has made: whoever had a turn, or waited for one, is not in it.
#[cfg(feature = "embed")]
pub fn forked() {
    WAITING.store(0, SeqCst);
    if let Some(l) = LINE.get() {
        crate::embed::renew(l, all_free());
        *l.lock().unwrap_or_else(|e| e.into_inner()) = all_free();
    }
}
thread_local! {
    /// The thread takes turns at all.
    static PLAYS: Cell<bool> = const { Cell::new(false) };
    /// Its commands wait for a turn before they do anything.
    static FIRST: Cell<bool> = const { Cell::new(false) };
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
/// Runs a command of an application that takes turns, on a thread that may give other commands which don't. `first`: from its beginning.
#[cfg(any(feature = "embed", test))]
pub fn playing<T>(first: bool, f: impl FnOnce() -> T) -> T {
    play();
    FIRST.set(first);
    let r = f();
    leave(); // it may have been left without coming to its end
    FIRST.set(false);
    PLAYS.set(false);
    r
}
pub fn plays_first() -> bool {
    FIRST.get()
}
/// A command begins. It is known to be a long one, and may hold a lock from its first step to its last: then it could wait nowhere else.
#[inline]
pub fn first() {
    if plays_first() {
        due();
    }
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
    if crate::lock::holds() {
        return;
    }
    DUE.set(false);
    let id = {
        let mut l = line().lock().unwrap();
        if HAS.take().is_some() {
            l.free += 1;
            l.given = Instant::now();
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
    let (start, first) = (Instant::now(), plays_first());
    loop {
        let mut l = line().lock().unwrap();
        let until = if first { (start.max(l.given) + STUCK).min(start + PATIENCE) } else { start + PATIENCE };
        if let Some(i) = l.called.iter().position(|c| *c == id) {
            l.called.swap_remove(i);
            break;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            l.waiting.retain(|w| w.0 != id);
            WAITING.fetch_sub(1, Relaxed);
            if first {
                l.free -= 1; // it has a turn too many, or it would come back here at its next step
                break;
            }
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
/// The command is over, or a part of it. One that waited for its turn at the beginning would have to do so for each part.
#[inline]
pub fn over() {
    if !plays_first() {
        leave();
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
    l.given = Instant::now();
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn who_waits_at_the_beginning_gets_a_turn_or_goes_on_without() {
        none_left(|| {
            let free = || line().lock().unwrap().free;
            let turn = || playing(true, || (first(), HAS.get().is_some(), free()));
            // nobody moves
            let start = Instant::now();
            assert_eq!((turn().1, free()), (true, 0));
            assert!(start.elapsed() >= STUCK && start.elapsed() < PATIENCE);
            // somebody gives one back
            std::thread::scope(|s| {
                let waits = s.spawn(turn);
                while WAITING.load(SeqCst) == 0 {
                    std::thread::yield_now();
                }
                HAS.set(Some(Instant::now()));
                leave();
                assert_eq!(waits.join().unwrap().2, 0);
            });
            assert_eq!(free(), 1);
            // who doesn't wait at the beginning, nor works for long, takes none
            playing(false, || assert!((first(), HAS.get()).1.is_none()));
            line().lock().unwrap().free -= 1;
            // the parts of a command are one turn
            playing(true, || {
                first();
                let had = HAS.get();
                over();
                first();
                assert!(had.is_some() && had == HAS.get());
            });
            assert!(HAS.get().is_none() && free() == 0);
        });
    }
}
