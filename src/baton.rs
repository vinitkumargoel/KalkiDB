//! On a machine with one processor, the event loops work one after the other, a round each. Left to the kernel, a loop that always
//! finds more to do keeps the processor for several milliseconds, and the clients of all the others wait that long.
//!
//! There are still several loops, because one may be held up by a disk that stands still. Whoever has waited for [PATIENCE] takes
//! the place of the one at work, so that this one holds up nobody else.
//!
//! With two processors and four loops this made things slower: waking a thread on the other one takes longer than most rounds.
//! There each loop offers its processor to the kernel after a round instead ([Way]), which wakes nobody.
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::thread::Thread;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_millis(5);
/// So many rounds in a row without another loop mean that the others have nothing to do.
const ALONE: usize = 16;
/// After so many it looks whether that is so.
const LOOK: usize = 4;
/// What a loop that gives way works for at a time, in nanoseconds. The least that Linux takes.
const SLICE: u64 = 100_000;
/// A yield that takes longer than this, and than a round of each loop, gave the processor to another program.
const LONG: Duration = Duration::from_millis(1);
/// It counts as much as so many short ones the other way: a few long ones happen without another program, too.
const COUNTS: u32 = 4;
/// For so long no loop yields once one of them has had too many long ones.
const REST: Duration = Duration::from_secs(1);
/// How a loop makes room for the others after each round, with fewer processors than loops, but more than one.
///
/// Linux may put a thread that yields behind all others by a whole slice: late updates of 6.6, 6.8, 6.12 and 6.18 do. Beside
/// another busy program that is 3 ms for each round, and little would get done, so the slice has to be short. Before Linux 6.12 it
/// can't be. There the loops watch how long their yields take, and leave them for a while if they are long. All of them do so
/// together: one that goes on without yielding would make those of the others long.
pub enum Way {
    /// Goes on, as nobody else needs the processor.
    Keep,
    Yield,
    Watch(Watch),
}
pub struct Watch {
    loops: u64,
    /// Rises with long yields and falls with short ones.
    score: Cell<u32>,
    /// Until when nobody yields, for all loops: in microseconds since [START].
    rest: &'static AtomicU64,
}
static START: LazyLock<Instant> = LazyLock::new(Instant::now);
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}
impl Watch {
    fn new(loops: usize, rest: &'static AtomicU64) -> Watch {
        Watch { loops: loops as u64, score: Cell::new(0), rest }
    }
    /// After a round that `began` then.
    fn give(&self, began: u64, give: impl FnOnce()) {
        let from = now();
        if from < self.rest.load(Relaxed) {
            return;
        }
        give();
        let to = now();
        let score = self.score.get();
        self.score.set(if to - from <= (LONG.as_micros() as u64).max((from - began) * self.loops) {
            score.saturating_sub(1)
        } else if score < 2 * COUNTS {
            score + COUNTS
        } else {
            self.rest.store(to + REST.as_micros() as u64, Relaxed);
            0
        });
    }
}
impl Way {
    /// For the calling loop, one of `loops`.
    pub fn of(loops: usize) -> Way {
        static REST_UNTIL: AtomicU64 = AtomicU64::new(0);
        if !(2..loops).contains(&std::thread::available_parallelism().map_or(loops, |n| n.get())) {
            Way::Keep
        } else if short_slices() {
            Way::Yield
        } else {
            Way::Watch(Watch::new(loops, &REST_UNTIL))
        }
    }
    /// Before a round, for [Way::give] after it.
    pub fn begin(&self) -> u64 {
        if let Way::Watch(_) = self { now() } else { 0 }
    }
    /// After a round. Costs next to nothing when no other loop waits for this processor.
    pub fn give(&self, began: u64) {
        match self {
            Way::Keep => {}
            Way::Yield => std::thread::yield_now(),
            Way::Watch(w) => w.give(began, std::thread::yield_now),
        }
    }
}
fn attributes() -> Option<libc::sched_attr> {
    const SIZE: u32 = size_of::<libc::sched_attr>() as u32;
    // SAFETY: plain numbers, for which zero is a value.
    let mut a: libc::sched_attr = unsafe { std::mem::zeroed() };
    // SAFETY: the kernel writes no more than SIZE bytes into a. 0 is the calling thread.
    (unsafe { libc::syscall(libc::SYS_sched_getattr, 0, &raw mut a, SIZE, 0) } == 0).then_some(a)
}
/// Gives the calling thread short slices, if the kernel can and nobody has chosen another way to schedule it.
fn short_slices() -> bool {
    let Some(mut a) = attributes().filter(|a| a.sched_policy == libc::SCHED_OTHER as u32) else { return false };
    a.sched_runtime = SLICE;
    if a.sched_nice >= 0 {
        // threads that it starts for long commands get ordinary slices. They would lose a nice value below 0, too
        a.sched_flags |= libc::SCHED_FLAG_RESET_ON_FORK as u64;
    }
    // SAFETY: a lives until the call returns, and says how long it is.
    let set = unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &raw const a, 0) } == 0;
    // an older kernel takes the call and forgets the slice
    set && attributes().is_some_and(|a| a.sched_runtime == SLICE)
}
#[derive(Default)]
struct Line {
    at_work: Option<usize>,
    waiting: VecDeque<(usize, Thread)>,
    /// Who came last, and how many times in a row.
    last: Option<usize>,
    row: usize,
}
/// `None`: nobody has to wait.
pub struct Baton(Option<Mutex<Line>>);
impl Baton {
    pub fn new(loops: usize) -> Baton {
        Baton::among(loops, std::thread::available_parallelism().map_or(loops, |n| n.get()))
    }
    fn among(loops: usize, cores: usize) -> Baton {
        Baton((cores == 1 && loops > 1).then(Mutex::default))
    }
    /// Whether loop `me` may look out for its next message instead of sleeping: not while others could use the processor.
    pub fn alone(&self, me: usize) -> bool {
        self.0.as_ref().is_none_or(|m| {
            let l = m.lock().unwrap();
            l.last == Some(me) && l.row >= ALONE
        })
    }
    /// Before a round of loop `me`. True if it had to wait, so that there may be more to do by now. `other` finds a loop that has
    /// something to do: one that was asleep only comes here once the kernel lets it, which can take as long as without turns.
    pub fn take(&self, me: usize, other: impl FnOnce() -> Option<usize>) -> bool {
        let Some(m) = &self.0 else { return false };
        {
            let mut l = m.lock().unwrap();
            l.row = if l.last == Some(me) { l.row + 1 } else { 0 };
            l.last = Some(me);
            if l.at_work.is_none_or(|w| w == me) {
                let next = if l.row % LOOK == LOOK - 1 { other() } else { None };
                l.at_work = next.or(Some(me));
                if next.is_none() {
                    return false;
                }
            }
            l.waiting.push_back((me, std::thread::current()));
        }
        let until = Instant::now() + PATIENCE;
        loop {
            std::thread::park_timeout(until.saturating_duration_since(Instant::now()));
            let mut l = m.lock().unwrap();
            if l.at_work == Some(me) {
                return true;
            }
            if Instant::now() >= until {
                l.waiting.retain(|w| w.0 != me);
                l.at_work = Some(me);
                return true;
            }
        }
    }
    /// After the round.
    pub fn give(&self, me: usize) {
        let Some(m) = &self.0 else { return };
        let next = {
            let mut l = m.lock().unwrap();
            if l.at_work != Some(me) {
                return; // someone has taken its place
            }
            let next = l.waiting.pop_front();
            l.at_work = next.as_ref().map(|w| w.0);
            next
        };
        if let Some((_, t)) = next {
            t.unpark();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rounds(b: &Baton, loops: std::ops::Range<usize>, n: usize) {
        std::thread::scope(|s| {
            for me in loops {
                s.spawn(move || {
                    for _ in 0..n {
                        b.take(me, || None);
                        b.give(me);
                    }
                });
            }
        });
        let l = b.0.as_ref().unwrap().lock().unwrap();
        assert!(l.at_work.is_none() && l.waiting.is_empty());
    }
    #[test]
    fn everyone_gets_a_turn() {
        rounds(&Baton::among(6, 1), 0..6, 2000);
    }
    #[test]
    fn one_that_stands_still_holds_up_the_others_once() {
        let b = Baton::among(4, 1);
        b.take(0, || None); // and does not come back
        let t = Instant::now();
        rounds(&b, 1..4, 200);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        b.take(1, || None);
        b.give(0); // now it does, and its place is another's
        assert_eq!(b.0.as_ref().unwrap().lock().unwrap().at_work, Some(1));
    }
    #[test]
    fn nobody_waits_with_more_processors() {
        let b = Baton::among(4, 2);
        assert!((0..4).all(|me| b.alone(me) && !b.take(me, || None)));
    }
    #[test]
    fn all_stop_yielding_after_several_long_ones() {
        static UNTIL: AtomicU64 = AtomicU64::new(0);
        let (a, b) = (Watch::new(4, &UNTIL), Watch::new(4, &UNTIL));
        let long = || std::thread::sleep(LONG * 50);
        a.give(now(), long);
        a.give(now(), long);
        assert_eq!((a.score.get(), UNTIL.load(Relaxed)), (2 * COUNTS, 0));
        a.give(now(), long);
        assert!(UNTIL.load(Relaxed) > 0 && a.score.get() == 0);
        UNTIL.store(u64::MAX, Relaxed); // however slow this machine is
        b.give(now(), || panic!("too early"));
        UNTIL.store(now(), Relaxed);
        let mut again = false;
        b.give(now(), || again = true);
        assert!(again);
    }
    #[test]
    fn a_long_yield_after_long_rounds_is_no_reason_to_stop() {
        static UNTIL: AtomicU64 = AtomicU64::new(0);
        let w = Watch::new(4, &UNTIL);
        let began = now();
        std::thread::sleep(LONG * 20);
        (0..5).for_each(|_| w.give(began, || std::thread::sleep(LONG * 2)));
        assert_eq!((w.score.get(), UNTIL.load(Relaxed)), (0, 0));
    }
    #[test]
    fn only_loops_have_short_slices() {
        std::thread::spawn(|| {
            assert!(matches!(Way::of(1), Way::Keep) && attributes().is_none_or(|a| a.sched_runtime != SLICE));
            if short_slices() {
                let nice = attributes().unwrap().sched_nice;
                let of_its_own = std::thread::spawn(|| attributes().unwrap()).join().unwrap();
                assert!(nice < 0 || of_its_own.sched_runtime != SLICE);
                assert_eq!(of_its_own.sched_nice, nice);
            }
        })
        .join()
        .unwrap();
    }
    #[test]
    fn one_that_was_asleep_comes_first() {
        let b = Baton::among(4, 1);
        (1..LOOK).for_each(|_| {
            assert!(!b.take(0, || panic!("too early")));
            b.give(0);
        });
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                assert!(b.take(0, || Some(3)));
                b.give(0);
            });
            while b.0.as_ref().unwrap().lock().unwrap().waiting.is_empty() && !first.is_finished() {
                std::thread::yield_now();
            }
            // if it waited too long, it has gone on by itself
            b.take(3, || None);
            b.give(3);
        });
        assert_eq!(b.0.as_ref().unwrap().lock().unwrap().at_work, None);
    }
    #[test]
    fn alone_while_no_other_comes() {
        let b = Baton::among(4, 1);
        let turn = |me| {
            b.take(me, || None);
            b.give(me);
        };
        assert!(!b.alone(2));
        (0..=ALONE).for_each(|_| turn(2));
        assert!(b.alone(2) && !b.alone(1));
        turn(1);
        assert!(!b.alone(2) && !b.alone(1));
    }
}
