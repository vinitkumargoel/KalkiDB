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
/// In an application: when nobody has given a turn back for this long, those who have them hold a lock or wait for their helpers, and may take
/// minutes. Then as many others go on as there are turns, not all at once: a hundred that begin together are what turns are for.
const STUCK: Duration = Duration::from_millis(100);
/// Those who wait, and what tells them that their turn has come.
struct Line {
    all: isize,
    /// Less than none when some went on without.
    free: isize,
    /// When somebody last gave one back, or was let on without.
    given: Instant,
    /// Commands that have just begun, in an application, go first, as most of them need only one turn.
    new: VecDeque<(u64, Thread)>,
    waiting: VecDeque<(u64, Thread)>,
    /// So many of those in a row went before one that waited.
    first: u32,
    next: u64,
    /// Those whose turn has come and who don't know yet.
    called: Vec<u64>,
}
static LINE: OnceLock<Mutex<Line>> = OnceLock::new();
fn all_free() -> Line {
    let n = std::thread::available_parallelism().map_or(1, |n| n.get() as isize);
    // an application has work of its own, and often a single thread for it
    let all = if crate::server::is_inside() { n } else { n * 2 };
    Line { all, free: all, given: Instant::now(), new: VecDeque::new(), waiting: VecDeque::new(), first: 0, next: 0, called: vec![] }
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
    /// It runs a query of an application, which waits for a turn before it does anything.
    static QUERY: Cell<bool> = const { Cell::new(false) };
    /// That query has had none yet.
    static NEW: Cell<bool> = const { Cell::new(false) };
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
/// Runs a command of an application that takes turns, on a thread that may give other commands which don't. `query`: from its beginning.
#[cfg(any(feature = "embed", test))]
pub fn playing<T>(query: bool, f: impl FnOnce() -> T) -> T {
    let set = |plays, query| (PLAYS.set(plays), QUERY.set(query), NEW.set(query));
    set(true, query);
    let r = f();
    leave(); // it may have been left without coming to its end
    set(false, false);
    r
}
pub fn is_query() -> bool {
    QUERY.get()
}
/// A command begins. A query of an application may hold a lock from its first step to its last: then it could wait nowhere else.
#[inline]
pub fn begin() {
    if is_query() {
        due();
    }
}
/// Has its turn been long enough, or has it none?
fn over_time() -> bool {
    HAS.get().is_none_or(|t| WAITING.load(Relaxed) > 0 && t.elapsed() >= TURN)
}
/// The command has worked for a while.
pub fn due() {
    if PLAYS.get() && over_time() {
        DUE.set(true);
        now();
    }
}
/// A good moment to wait, if the thread has to and holds no lock. A query looks each time, as most are over before they have worked for
/// a while: then a short one would wait for all of the long ones before it.
#[inline]
pub fn now() {
    if DUE.get() || is_query() && !NEW.get() && over_time() {
        take();
    }
}
#[cold]
fn take() {
    if crate::lock::holds() {
        return;
    }
    DUE.set(false);
    let new = NEW.replace(false);
    let id = {
        let mut l = line().lock().unwrap();
        if HAS.take().is_some() {
            l.free += 1;
            l.given = Instant::now();
        }
        if l.free > 0 && l.waiting.is_empty() && l.new.is_empty() {
            l.free -= 1;
            drop(l);
            return HAS.set(Some(Instant::now()));
        }
        let id = l.next;
        l.next += 1;
        if new { &mut l.new } else { &mut l.waiting }.push_back((id, std::thread::current()));
        WAITING.fetch_add(1, Relaxed);
        call(&mut l);
        id
    };
    let (until, query) = (Instant::now() + PATIENCE, is_query());
    loop {
        let mut l = line().lock().unwrap();
        if query && l.given.elapsed() >= STUCK {
            l.given = Instant::now();
            (0..l.all).for_each(|_| _ = one(&mut l));
        }
        if let Some(i) = l.called.iter().position(|c| *c == id) {
            l.called.swap_remove(i);
            break;
        }
        let left = if query { STUCK.saturating_sub(l.given.elapsed()).max(Duration::from_millis(1)) } else { until.saturating_duration_since(Instant::now()) };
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
    while l.free > 0 && one(l) {}
}
/// Tells the next one that its turn has come. False: nobody waits.
fn one(l: &mut Line) -> bool {
    // now and then one that waits longer, or many short commands would keep it from ever coming to its end
    let new = !l.new.is_empty() && (l.first < 3 || l.waiting.is_empty());
    let next = if new { l.new.pop_front() } else { l.waiting.pop_front() };
    let Some((id, t)) = next else { return false };
    l.first = if new { l.first + 1 } else { 0 };
    WAITING.fetch_sub(1, Relaxed);
    l.free -= 1;
    l.called.push(id);
    t.unpark();
    true
}
/// The command is over, or a part of it: a query would have to wait again for each part.
#[inline]
pub fn over() {
    if !is_query() {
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
    fn queries_get_a_turn_a_few_at_a_time_or_go_on_without() {
        none_left(|| {
            let state = || (line().lock().unwrap().free, WAITING.load(SeqCst));
            let query = |f: &(dyn Fn() + Sync)| playing(true, || (begin(), assert!(HAS.get().is_some()), f()));
            // nobody gives a turn back: as many go on as there are turns, and the others wait
            let all = line().lock().unwrap().all;
            let (stop, on) = (std::sync::atomic::AtomicBool::new(false), AtomicU32::new(0));
            std::thread::scope(|s| {
                line().lock().unwrap().given = Instant::now();
                let start = Instant::now();
                for _ in 0..3 * all {
                    s.spawn(|| query(&|| {
                        on.fetch_add(1, SeqCst);
                        while !stop.load(SeqCst) {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }));
                }
                while on.load(SeqCst) < 3 * all as u32 {
                    let (n, took) = (on.load(SeqCst) as u128, start.elapsed().as_millis());
                    assert!(n <= all as u128 * (took / 100), "{n} go on after {took} ms");
                    std::thread::yield_now();
                }
                stop.store(true, SeqCst);
            });
            assert_eq!(state(), (0, 0));
            // who has just begun goes before those who had a turn, but for each fourth
            let order = std::sync::Mutex::new(vec![]);
            std::thread::scope(|s| {
                line().lock().unwrap().given = Instant::now() + Duration::from_secs(60);
                for (i, new) in [false, false, true, true, true, true].into_iter().enumerate() {
                    let order = &order;
                    s.spawn(move || playing(true, || {
                        NEW.set(new);
                        begin();
                        order.lock().unwrap().push(i);
                    }));
                    while state().1 <= i as u32 {
                        std::thread::yield_now();
                    }
                }
                let mut l = line().lock().unwrap();
                (l.first, l.free) = (0, 1);
                call(&mut l);
            });
            assert_eq!(*order.lock().unwrap(), [2, 3, 4, 0, 5, 1]);
            let mut l = line().lock().unwrap();
            assert_eq!(std::mem::take(&mut l.free), 1);
        });
    }
}
