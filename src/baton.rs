//! On a machine with one processor, the event loops work one after the other, a round each. Left to the kernel, a loop that always
//! finds more to do keeps the processor for several milliseconds, and the clients of all the others wait that long.
//!
//! There are still several loops, because one may be held up by a disk that stands still. Whoever has waited for [PATIENCE] takes
//! the place of the one at work, so that this one holds up nobody else.
//!
//! With two processors and four loops this made things slower: waking a thread on the other one takes longer than most rounds.
//! There each loop offers its processor to the kernel after a round instead ([gives_way]), which wakes nobody.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::thread::Thread;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_millis(5);
/// So many rounds in a row without another loop mean that the others have nothing to do.
const ALONE: usize = 16;
/// After so many it looks whether that is so.
const LOOK: usize = 4;
/// What a loop that gives way works for at a time, in nanoseconds. The least that Linux takes.
const SLICE: u64 = 100_000;
/// Whether the calling loop, one of `loops`, should yield after each round: with fewer processors than loops, but more than one.
///
/// Linux puts a thread that yields behind all others by a whole slice. Beside another busy program that is 3 ms for each round, and
/// little would get done, so the slice has to be short. Before Linux 6.12 it can't be, and the loops go on as they are.
pub fn gives_way(loops: usize) -> bool {
    (2..loops).contains(&std::thread::available_parallelism().map_or(loops, |n| n.get())) && short_slices()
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
    fn only_loops_have_short_slices() {
        std::thread::spawn(|| {
            assert!(!gives_way(1) && attributes().is_none_or(|a| a.sched_runtime != SLICE));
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
