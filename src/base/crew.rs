//! Several threads for one long read. The work is cut into slices that any of them can prepare, and the command's own thread
//! takes the results in order, so that what comes out is what one thread would have made.
//!
//! All of these threads together, those of other commands included, are at most half of the machine's cores: with more, short
//! commands beside them would have to wait. Where there is nobody to spare, a command does all of it alone, as others do.
use crate::base::err::*;
use crate::base::threads::{STACK, Vital};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::{Builder, Scope};

/// Threads that work here: commands that could use help, and their helpers.
static BUSY: AtomicUsize = AtomicUsize::new(0);
/// After a fork: the threads that were at work are not in the new process.
#[cfg(feature = "embed")]
pub fn forked() {
    BUSY.store(0, SeqCst);
    MAKERS.store(0, SeqCst);
}
fn most() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    // tests are to meet every order of events, on any machine
    *N.get_or_init(|| if cfg!(any(test, feature = "tiny-segments")) { 4 } else { cores() / 2 })
}
/// All that this process may use.
fn cores() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| if cfg!(any(test, feature = "tiny-segments")) { 4 } else { std::thread::available_parallelism().map_or(1, |n| n.get()) })
}
/// The command's own place among them, for as long as it lives, and how many helpers it may have. Those give up their places
/// themselves.
pub struct Crew {
    helpers: usize,
    /// The helpers go when there are more at work than this.
    most: usize,
}
impl Crew {
    pub fn new(want: usize) -> Crew {
        BUSY.fetch_add(1, SeqCst);
        Crew::of(want, most())
    }
    /// For work that is over soon, and does nothing but to go through memory: on all cores, if nobody else is at work here. As soon as
    /// somebody is, all helpers go, and they step back for others, see Pace.
    pub fn brief(want: usize) -> Crew {
        let alone = BUSY.fetch_add(1, SeqCst) == 0;
        Crew::of(want, if alone { cores() } else { most() })
    }
    fn of(want: usize, most: usize) -> Crew {
        let helpers = (0..want).take_while(|_| BUSY.try_update(SeqCst, SeqCst, |n| (n < most).then_some(n + 1)).is_ok()).count();
        Crew { helpers, most }
    }
    pub fn helpers(&self) -> usize {
        self.helpers
    }
}
impl Drop for Crew {
    fn drop(&mut self) {
        BUSY.fetch_sub(1 + self.helpers, SeqCst);
    }
}
/// Threads that make indexes, those of commands included.
static MAKERS: AtomicUsize = AtomicUsize::new(0);
/// Places for the threads of a command that makes an index: one for each core, less those that others have. An index is wanted soon,
/// and it is work for the processor alone, so these may take all cores that have nothing else to do. They step back when others want
/// them, see Pace.
pub struct Makers(usize);
impl Makers {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Makers {
        let cores = cores();
        let mut n = 0;
        MAKERS.update(SeqCst, SeqCst, |all| {
            n = cores.saturating_sub(all).max(1);
            all + n
        });
        Makers(n)
    }
    /// How many there are beside the command's own thread.
    pub fn helpers(&self) -> usize {
        self.0 - 1
    }
}
impl Drop for Makers {
    fn drop(&mut self) {
        MAKERS.fetch_sub(self.0, SeqCst);
    }
}
/// Keeps a helper from taking a core that others want: when the system took it away from the helper since the last time, the helper
/// rests for a moment.
pub struct Pace(Option<i64>);
impl Pace {
    /// The command's own thread goes on like that of any other command.
    pub fn own() -> Pace {
        Pace(None)
    }
    /// For a thread that nobody waits for.
    pub fn helper() -> Pace {
        Pace(Some(crate::base::sys::pushed()))
    }
    /// Between two pieces of work, with nothing locked.
    pub fn keep(&mut self) {
        let Some(seen) = self.0 else { return };
        if crate::base::sys::pushed() != seen {
            std::thread::sleep(REST);
            self.0 = Some(crate::base::sys::pushed());
        }
    }
}
/// Several times as long as a short command takes.
const REST: std::time::Duration = std::time::Duration::from_millis(3);
/// Runs f on this thread and on so many helpers at once, and gives what each of them made.
pub fn together<T: Send>(helpers: usize, f: &(dyn Fn(&mut Pace) -> T + Sync)) -> Vec<T> {
    beside(helpers, f, || f(&mut Pace::own()))
}
/// The same with something else to do for this thread.
pub fn beside<T: Send>(helpers: usize, f: &(dyn Fn(&mut Pace) -> T + Sync), own: impl FnOnce() -> T) -> Vec<T> {
    let (db, careful) = (crate::base::own::own(), crate::base::work::careful());
    std::thread::scope(|s| {
        let help = |_| {
            let work = move || {
                let _vital = Vital("helper");
                let _as_well = crate::base::work::Careful::is(careful);
                crate::base::own::enter(db);
                (f(&mut Pace::helper()), crate::base::work::hurt())
            };
            // without it the others do its part
            crate::base::work::room_for_thread().then(|| crate::base::sys::quiet(|| Builder::new().name("helper".into()).stack_size(STACK).spawn_scoped(s, work)).ok()).flatten()
        };
        let all: Vec<_> = (0..helpers).filter_map(help).collect();
        let mut done = vec![own()];
        for t in all {
            let (made, hurt) = t.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
            hurt.into_iter().for_each(crate::base::work::met_hurt);
            done.push(made);
        }
        done
    })
}
/// What became of a slice.
pub enum Slice<P> {
    Done(P),
    /// The command's own thread has to do it, one thing after the other.
    Odd,
    /// There is nothing left from here on.
    End,
}
struct Desk<P> {
    /// The first slice that nobody has begun, and the first that the command's thread has not taken.
    next: usize,
    head: usize,
    end: usize,
    ready: BTreeMap<usize, Option<P>>,
}
struct Shared<'a, P> {
    desk: Mutex<Desk<P>>,
    bell: Condvar,
    /// No more slices are wanted.
    stop: &'a AtomicBool,
    /// Slices that may be under way or wait to be taken.
    ahead: usize,
    /// See Crew.
    most: usize,
    /// What work::met_hurt() was told of by a helper, and 1 more. 0: nothing.
    hurt: AtomicU64,
}
impl<P> Shared<'_, P> {
    fn put(&self, n: usize, s: Slice<P>) {
        let mut d = self.desk.lock().unwrap();
        match s {
            Slice::Done(p) => _ = d.ready.insert(n, Some(p)),
            Slice::Odd => _ = d.ready.insert(n, None),
            Slice::End => d.end = d.end.min(n),
        }
        drop(d);
        self.bell.notify_all();
    }
    /// What a helper does next, if it is to go on.
    fn next(&self) -> Option<usize> {
        let mut d = self.desk.lock().unwrap();
        loop {
            if self.stop.load(SeqCst) || d.next >= d.end || BUSY.load(SeqCst) > self.most {
                return None;
            }
            if d.next < d.head + self.ahead {
                d.next += 1;
                return Some(d.next - 1);
            }
            d = self.bell.wait(d).unwrap();
        }
    }
}
/// Sends the helpers home, however the command's thread gets out.
struct Close<'a, 'b, P>(&'a Shared<'b, P>);
impl<P> Drop for Close<'_, '_, P> {
    fn drop(&mut self) {
        // under the lock, so that nobody is just about to wait
        let _d = self.0.desk.lock();
        self.0.stop.store(true, SeqCst);
        self.0.bell.notify_all();
    }
}
/// Starts a helper. False: there is none to be had.
fn start<'s, 'e>(s: &'s Scope<'s, 'e>, f: impl FnOnce() + Send + 's) -> bool {
    let careful = crate::base::work::careful();
    let f = move || {
        let _as_well = crate::base::work::Careful::is(careful);
        f()
    };
    crate::base::work::room_for_thread() && crate::base::sys::quiet(|| Builder::new().name("helper".into()).stack_size(STACK).spawn_scoped(s, f)).is_ok()
}
/// Has slices 0, 1, 2 and so on prepared, by `own` here and by what `helper` makes in each helper's thread, and gives them to
/// `take` in order: None for an odd one. When `take` says false, that was the last one. Gives the number of the first slice
/// not taken, if there may be more.
pub fn run<'h, P: Send>(
    crew: &mut Crew,
    stop: &AtomicBool,
    helper: &(dyn Fn() -> Box<dyn FnMut(usize) -> Slice<P> + 'h> + Sync),
    own: &mut dyn FnMut(usize) -> Slice<P>,
    take: &mut dyn FnMut(usize, Option<P>) -> Res<bool>,
) -> Res<Option<usize>> {
    let shared = Shared { desk: Mutex::new(Desk { next: 0, head: 0, end: usize::MAX, ready: BTreeMap::new() }), bell: Condvar::new(), stop, ahead: 3 * (crew.helpers + 1), most: crew.most, hurt: AtomicU64::new(0) };
    let r = std::thread::scope(|s| {
        let _close = Close(&shared);
        for _ in 0..std::mem::take(&mut crew.helpers) {
            let shared = &shared;
            // whoever has the place gives it up, also if the thread never starts
            let place = Place;
            start(s, move || {
                let _vital = Vital("helper");
                let _place = place;
                let mut f = helper();
                let mut pace = if shared.most > most() { Pace::helper() } else { Pace::own() };
                while let Some(n) = shared.next() {
                    let mut owed = Owed(shared, n, Some(Slice::Odd));
                    owed.2 = Some(f(n));
                    crate::base::work::hurt().into_iter().for_each(|off| shared.hurt.store(off + 1, SeqCst));
                    drop(owed);
                    pace.keep();
                }
            });
        }
        let mut d = shared.desk.lock().unwrap();
        loop {
            let n = d.head;
            if n >= d.end {
                return Ok(None);
            }
            if let Some(p) = d.ready.remove(&n) {
                d.head += 1;
                drop(d);
                shared.bell.notify_all();
                if !take(n, p)? {
                    return Ok(Some(n + 1));
                }
            } else if d.next < d.end && d.next < n + shared.ahead {
                let mine = d.next;
                d.next += 1;
                drop(d);
                shared.put(mine, own(mine));
            } else {
                drop(shared.bell.wait(d).unwrap());
            }
            d = shared.desk.lock().unwrap();
        }
    });
    shared.hurt.load(SeqCst).checked_sub(1).into_iter().for_each(crate::base::work::met_hurt);
    r
}
/// A slice that a helper has begun. The command waits for it, so it gets one also when the helper fails.
struct Owed<'a, 'b, P>(&'a Shared<'b, P>, usize, Option<Slice<P>>);
impl<P> Drop for Owed<'_, '_, P> {
    fn drop(&mut self) {
        if let Some(s) = self.2.take() {
            self.0.put(self.1, s);
        }
    }
}
/// A helper's place among the busy.
struct Place;
impl Drop for Place {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Slices of ten numbers each: those that divide by seven are odd, and 95 is the last.
    fn slice(n: usize) -> Slice<usize> {
        std::thread::sleep(std::time::Duration::from_micros((n * 7919 % 50) as u64));
        match n {
            96.. => Slice::End,
            n if n % 7 == 0 => Slice::Odd,
            n => Slice::Done(n * 10),
        }
    }
    #[test]
    fn slices_come_in_order_and_places_are_given_back() {
        for round in 0..200 {
            let mut got = vec![];
            let stop = AtomicBool::new(false);
            let r = run(&mut Crew::new(3), &stop, &|| Box::new(slice), &mut slice, &mut |n, p| {
                assert_eq!(p, (n % 7 != 0).then_some(n * 10));
                got.push(n);
                match round % 3 {
                    0 if n == 40 => err(INTERNAL_ERROR, "enough"),
                    1 if n == 40 => Ok(false),
                    _ => Ok(true),
                }
            });
            assert_eq!(got, (0..if round % 3 == 2 { 96 } else { 41 }).collect::<Vec<_>>());
            match round % 3 {
                0 => assert!(r.is_err()),
                1 => assert_eq!(r.unwrap(), Some(41)),
                _ => assert_eq!(r.unwrap(), None),
            }
            assert_eq!(BUSY.load(SeqCst), 0);
        }
        let (a, b) = (Crew::new(9), Crew::new(9));
        assert_eq!((a.helpers(), b.helpers()), (3, 0));
        drop((a, b));
        let (a, b) = (Crew::brief(9), Crew::brief(9));
        assert_eq!((a.helpers(), b.helpers()), (3, 0));
        drop((a, b));
        assert_eq!(BUSY.load(SeqCst), 0);
    }
}
