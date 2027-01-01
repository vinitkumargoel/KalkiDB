//! A readers-writer lock whose waiting can have a limit. Network threads serve many clients, so they must not sleep behind
//! one slow command: they give up after a moment and hand their command to a pool thread, which may wait.
use crate::{base::fail, base::sys};
use crate::base::waits::{self, Why};
use std::cell::{Cell, UnsafeCell};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::sync::{self, LockResult, MutexGuard, OnceLock, TryLockError, TryLockResult};
use std::time::{Duration, Instant};

/// Tries at a busy lock before sleeping on it, a few microseconds in all.
const SPINS: u32 = 100;
/// Waits shorter than this are those of network threads.
const LONG: Duration = Duration::from_millis(50);
/// For so many milliseconds a lock counts as jammed.
const JAM: u64 = 20;
/// So long a long job waits behind everyone else. Then it stands in line with them, or readers that keep coming could hold it up forever.
const LAST: Duration = Duration::from_millis(100);
/// So long a reader waits behind the writers when only a FEW readers wait. If two of them have begun meanwhile, the reader then goes
/// before those that come after, or it would hardly ever get in where many clients keep changing something. Those that writers have
/// gone before are never more than were waiting at the time, so readers that keep coming do not hold up the writers in turn.
const POLITE: Duration = Duration::from_millis(6);
const FEW: u32 = 8;
/// The same when more readers wait, for each stop costs the writers the time that all of those readers take. And when writers have
/// not gone before the reader, but wait themselves for other readers to leave.
const HUNGRY: Duration = Duration::from_millis(50);
const WRITER: u32 = 1 << 31;

#[derive(Default)]
pub struct Lock<T> {
    /// Readers inside, or WRITER.
    state: AtomicU32,
    /// Writers and readers waiting. Waiting writers go first.
    writers: AtomicU32,
    readers: AtomicU32,
    /// Readers that have waited for so long that no writer may begin before them.
    hungry: AtomicU32,
    /// Long jobs that wait to write, and are not in line yet. How many of those in line are long jobs too.
    jobs: AtomicU32,
    long: AtomicU32,
    /// What the kinds sleep on: changes with each wake-up call.
    write_call: AtomicU32,
    read_call: AtomicU32,
    job_call: AtomicU32,
    /// Counts those who have stopped waiting. Who gives way sleeps on it, and says so in `giving`.
    turns: AtomicU32,
    giving: AtomicU32,
    /// Someone waited here for longer than a network thread may. Until this moment others need not try that again: with many
    /// clients at one collection the waits would add up, for everyone else on that thread too.
    jammed: AtomicU64,
    /// What it is to those who wait for it. What its last writer does, in the lower half, and how many there were in the upper.
    kind: Why,
    by: AtomicU32,
    data: UnsafeCell<T>,
}
// SAFETY: the state lets in one writer or any number of readers.
unsafe impl<T: Send> Send for Lock<T> {}
unsafe impl<T: Send + Sync> Sync for Lock<T> {}
pub struct Reading<'a, T>(&'a Lock<T>);
pub struct Writing<'a, T>(&'a Lock<T>);

thread_local! {
    static HOLDING: Cell<u32> = const { Cell::new(0) };
    /// The same for reading.
    static READING: Cell<u32> = const { Cell::new(0) };
    /// The command has given way before: it is a long job of many steps, and short ones go before it.
    static JOB: Cell<bool> = const { Cell::new(false) };
    /// How often this thread has the catalog locked. Only counted where the order is checked.
    static CATALOGS: Cell<u32> = const { Cell::new(0) };
}
/// A new command begins, which is short as far as anyone knows.
#[inline]
pub fn begin() {
    JOB.set(false);
}
/// How many of these locks this thread holds for writing.
#[inline]
pub fn holding() -> u32 {
    HOLDING.get()
}

/// Does it hold any?
pub fn holds() -> bool {
    HOLDING.get() + READING.get() > 0
}

/// How many writers have begun between two states of `by`.
fn gone(last: u32, first: u32) -> u32 {
    (last >> 16).wrapping_sub(first >> 16) & 0xffff
}
/// How long a reader is polite when so many wait.
fn polite(readers: u32) -> Duration {
    if readers > FEW { HUNGRY } else { POLITE }
}
/// Milliseconds since the first call.
fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
/// Sleeps until `word` is no longer `seen`, or a wake-up, or the time is over.
fn sleep(word: &AtomicU32, seen: u32, until: Option<Instant>) {
    sys::sleep_on(word, seen, until.map(|u| u.saturating_duration_since(Instant::now())));
}
fn wake(word: &AtomicU32, n: i32) {
    word.fetch_add(1, SeqCst);
    sys::wake_on(word, n);
}

impl<T> Lock<T> {
    pub fn new(kind: Why, data: T) -> Lock<T> {
        let n = || AtomicU32::new(0);
        Lock { kind, by: n(), state: n(), writers: n(), readers: n(), hungry: n(), jobs: n(), long: n(), write_call: n(), read_call: n(), job_call: n(), turns: n(), giving: n(), jammed: AtomicU64::new(0), data: UnsafeCell::new(data) }
    }
    #[inline]
    fn enter(&self) -> bool {
        let mut s = self.state.load(SeqCst);
        while s != WRITER && self.writers.load(SeqCst) == 0 {
            match self.state.compare_exchange_weak(s, s + 1, SeqCst, Relaxed) {
                Ok(_) => return true,
                Err(now) => s = now, // another reader came or went
            }
        }
        false
    }
    /// enter() for a hungry reader.
    fn enter_first(&self) -> bool {
        let mut s = self.state.load(SeqCst);
        while s != WRITER {
            match self.state.compare_exchange_weak(s, s + 1, SeqCst, Relaxed) {
                Ok(_) => return true,
                Err(now) => s = now,
            }
        }
        false
    }
    #[inline]
    fn seize(&self) -> bool {
        self.state.load(SeqCst) == 0 && self.hungry.load(SeqCst) == 0 && self.state.compare_exchange(0, WRITER, SeqCst, Relaxed).is_ok()
    }
    /// seize() for a long job: nobody else may be in line.
    #[inline]
    fn seize_last(&self) -> bool {
        self.writers.load(SeqCst) == 0 && self.seize()
    }
    /// Lets a long job write.
    #[cold]
    fn wait_last(&self, limit: Option<Duration>) -> bool {
        let wait = waits::wait(self.kind, self.by.load(Relaxed) & 0xffff, false);
        let until = Instant::now() + limit.map_or(LAST, |l| l.min(LAST));
        self.jobs.fetch_add(1, SeqCst);
        let got = loop {
            let seen = self.job_call.load(SeqCst);
            if self.seize_last() {
                break true;
            }
            if Instant::now() >= until {
                break false;
            }
            sleep(&self.job_call, seen, Some(until));
        };
        self.jobs.fetch_sub(1, SeqCst);
        drop(wait);
        got || self.wait(Self::seize, &self.writers, &self.write_call, limit, false)
    }
    /// Tries, then sleeps, until `get` succeeds. False when `limit` was over first. `reads`: a reader, who may become hungry.
    #[cold]
    fn wait(&self, get: fn(&Self) -> bool, count: &AtomicU32, call: &AtomicU32, limit: Option<Duration>, reads: bool) -> bool {
        for _ in 0..SPINS {
            std::hint::spin_loop();
            if get(self) {
                return true;
            }
        }
        // who does not wait at all says nothing about how long the others would have to
        if limit.is_some_and(|l| l.is_zero() || l < LONG && self.jammed.load(Relaxed) > now()) {
            return false;
        }
        let (by, held) = (self.by.load(Relaxed), self.state.load(Relaxed));
        let read = held != 0 && held != WRITER;
        let mut wait = waits::wait(self.kind, by & 0xffff, read);
        let start = Instant::now();
        let until = limit.map(|l| start + l);
        let (mut hungry, mut patient) = (false, start);
        let job = JOB.get();
        self.long.fetch_add(job as u32, SeqCst); // before the other, so that nobody gives way to it
        count.fetch_add(1, SeqCst);
        let got = loop {
            let seen = call.load(SeqCst);
            if get(self) || hungry && self.enter_first() {
                break true;
            }
            let time = Instant::now();
            if until.is_some_and(|u| time >= u) {
                break false;
            }
            let due = patient.max(start + polite(self.readers.load(SeqCst)));
            if !reads || hungry {
                sleep(call, seen, until);
            } else if time < due {
                sleep(call, seen, Some(until.map_or(due, |u| u.min(due))));
            } else if gone(self.by.load(Relaxed), by) >= 2 || time - start >= HUNGRY {
                hungry = true;
                self.jammed.store(now() + JAM, Relaxed); // it will be a while for the next one too
                self.hungry.fetch_add(1, SeqCst);
            } else {
                patient = (time + (time - start)).min(start + HUNGRY); // looks again after twice the time
            }
        };
        self.hungry.fetch_sub(hungry as u32, SeqCst); // before the call below, which has to reach the writers that stood back
        count.fetch_sub(1, SeqCst);
        self.long.fetch_sub(job as u32, SeqCst);
        self.turns.fetch_add(!job as u32, SeqCst);
        if self.giving.load(SeqCst) > 0 {
            sys::wake_on(&self.turns, i32::MAX);
        }
        // Whoever changes something as the wait begins is most likely the one who does so for long. But between two steps of a
        // long change others may read for a moment, and that is not what the wait was about.
        let last = self.by.load(Relaxed);
        let writers = gone(last, by);
        if held != WRITER && writers > read as u32 {
            wait.blame(last & 0xffff);
        }
        drop(wait);
        if !got {
            // (set for longer waits too, which come here again and again)
            self.jammed.store(now() + JAM, Relaxed);
            // a wake-up meant for this thread, or readers kept out by it, must not be forgotten
            if self.state.load(SeqCst) != WRITER {
                self.call();
            }
        }
        got
    }
    /// Wakes whoever is next.
    fn call(&self) {
        if self.hungry.load(SeqCst) > 0 {
            wake(&self.read_call, i32::MAX);
        } else if self.writers.load(SeqCst) > 0 {
            wake(&self.write_call, 1);
        } else if self.readers.load(SeqCst) > 0 {
            wake(&self.read_call, i32::MAX);
        } else if self.jobs.load(SeqCst) > 0 {
            wake(&self.job_call, 1);
        }
    }
    #[inline]
    fn took(&self, n: i32) {
        if cfg!(debug_assertions) && self.kind == Why::Catalog {
            CATALOGS.set(CATALOGS.get().wrapping_add_signed(n));
        }
    }
    /// Collections come before the catalog. Two threads that take them in different orders would wait for each other for ever, but
    /// hardly ever in a test, so there each wrong order counts, also when nobody was in the way.
    #[inline]
    fn in_order(&self) {
        debug_assert!(self.kind != Why::Collection || CATALOGS.get() == 0, "a collection was locked by a thread that has the catalog locked");
    }
    /// Locks a collection that no other thread can know of, in whatever order.
    pub fn first(&self) -> Writing<'_, T> {
        assert!(self.seize(), "a new lock is taken");
        self.taken()
    }
    #[inline]
    fn taken(&self) -> Writing<'_, T> {
        HOLDING.set(HOLDING.get() + 1);
        self.took(1);
        self.by.store((self.by.load(Relaxed) & !0xffff).wrapping_add(1 << 16) | waits::doing(), Relaxed);
        Writing(self)
    }
    #[inline]
    pub fn read(&self, limit: Option<Duration>) -> Option<Reading<'_, T>> {
        self.in_order();
        (self.enter() || self.wait(Self::enter, &self.readers, &self.read_call, limit, true)).then(|| {
            READING.set(READING.get() + 1);
            self.took(1);
            Reading(self)
        })
    }
    /// Reads if that is possible at once.
    pub fn glance(&self) -> Option<Reading<'_, T>> {
        self.enter().then(|| {
            READING.set(READING.get() + 1);
            self.took(1);
            Reading(self)
        })
    }
    #[inline]
    pub fn write(&self, limit: Option<Duration>) -> Option<Writing<'_, T>> {
        self.in_order();
        let got = if JOB.get() { self.seize_last() || self.wait_last(limit) } else { self.seize() || self.wait(Self::seize, &self.writers, &self.write_call, limit, false) };
        got.then(|| self.taken())
    }
    /// How many wait, without long jobs.
    fn waiting(&self) -> u32 {
        (self.writers.load(SeqCst) + self.readers.load(SeqCst)).saturating_sub(self.long.load(SeqCst))
    }
    /// For a job of many steps, between two of them, when it has let go of the lock: those who wait already go first, but it
    /// waits no longer than `most` for that. Without this the job has the lock back before the first of them is awake. Others
    /// may keep coming, so it waits for as many turns as there were waiters, not until nobody waits. It does not wait for other long
    /// jobs: with many of them, each would spend its time letting the others go first.
    #[inline]
    pub fn give_way(&self, most: Duration) {
        JOB.set(true);
        // they may be waiting for another lock that this thread holds
        if self.waiting() > 0 && holding() == 0 {
            self.let_in(most);
        }
    }
    #[cold]
    fn let_in(&self, most: Duration) {
        let until = Instant::now() + most;
        self.giving.fetch_add(1, SeqCst);
        let (all, start) = (self.waiting(), self.turns.load(SeqCst)); // in this order: one turn too many does no harm
        loop {
            let seen = self.turns.load(SeqCst);
            if self.waiting() == 0 || seen.wrapping_sub(start) >= all || Instant::now() >= until {
                break;
            }
            sleep(&self.turns, seen, Some(until));
        }
        self.giving.fetch_sub(1, SeqCst);
    }
    fn freed(&self) {
        self.call();
    }
}
impl<T> Deref for Reading<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        // SAFETY: counted as a reader, so there is no writer.
        unsafe { &*self.0.data.get() }
    }
}
impl<T> Deref for Writing<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        // SAFETY: the only one inside.
        unsafe { &*self.0.data.get() }
    }
}
impl<T> DerefMut for Writing<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the only one inside.
        unsafe { &mut *self.0.data.get() }
    }
}
impl<T> Drop for Reading<'_, T> {
    #[inline]
    fn drop(&mut self) {
        READING.set(READING.get() - 1);
        self.0.took(-1);
        if self.0.state.fetch_sub(1, SeqCst) == 1 {
            self.0.freed();
        }
        crate::base::turns::now();
    }
}
impl<T> Drop for Writing<'_, T> {
    #[inline]
    fn drop(&mut self) {
        HOLDING.set(HOLDING.get() - 1);
        self.0.took(-1);
        self.0.state.store(0, SeqCst);
        self.0.freed();
    }
}

/// The standard mutex, for what belongs to one database. When that has failed, threads left while they had it, and it is no news
/// that what it holds may be half changed: those who come after must find their way out, and destructors must not panic.
#[derive(Default)]
pub struct Mutex<T>(sync::Mutex<T>);
impl<T> Mutex<T> {
    pub const fn new(data: T) -> Mutex<T> {
        Mutex(sync::Mutex::new(data))
    }
    #[inline]
    pub fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
        match self.0.lock() {
            Err(e) if fail::failed() => Ok(e.into_inner()),
            r => r,
        }
    }
    pub fn try_lock(&self) -> TryLockResult<MutexGuard<'_, T>> {
        match self.0.try_lock() {
            Err(TryLockError::Poisoned(e)) if fail::failed() => Ok(e.into_inner()),
            r => r,
        }
    }
    pub fn get_mut(&mut self) -> LockResult<&mut T> {
        self.0.get_mut()
    }
    pub fn into_inner(self) -> LockResult<T> {
        self.0.into_inner()
    }
    pub fn is_poisoned(&self) -> bool {
        self.0.is_poisoned()
    }
    /// See `fork::renew`.
    #[cfg(feature = "embed")]
    pub fn renew(&'static self, new: T) {
        super::fork::renew(&self.0, new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    #[test]
    fn a_glance_counts_as_reading() {
        let (a, b) = (Lock::new(Why::Collection, 0), Lock::new(Why::Collection, 0));
        let read = a.read(None).unwrap();
        drop(b.glance().unwrap());
        assert!(holds(), "the thread still reads under the first lock");
        drop(read);
        assert!(!holds());
    }
    #[test]
    fn keeps_writers_apart_and_loses_no_wake_up() {
        let l = Lock::new(Why::Collection, [0u64; 2]);
        let gave_up = AtomicU32::new(0);
        std::thread::scope(|s| {
            for t in 0..12u64 {
                let (l, gave_up) = (&l, &gave_up);
                s.spawn(move || {
                    for i in 0..60_000u64 {
                        let limit = (t % 3 == 0).then_some(Duration::from_micros(i % 40));
                        if (i + t) % 4 == 0 {
                            match l.write(limit) {
                                Some(mut d) => {
                                    d[0] += 1;
                                    if i % 64 == 0 {
                                        std::thread::yield_now();
                                    }
                                    d[1] += 1;
                                }
                                None => _ = gave_up.fetch_add(1, Relaxed),
                            }
                        } else if let Some(d) = l.read(limit) {
                            assert_eq!(d[0], d[1]);
                        }
                    }
                });
            }
        });
        let d = l.read(None).unwrap();
        assert_eq!(d[0] + gave_up.load(Relaxed) as u64, 12 * 15_000);
    }
    const EVER: Duration = Duration::from_secs(3600);
    /// Starts someone who waits for the lock, which the caller holds, and comes back once they do.
    fn waiter<'s>(s: &'s std::thread::Scope<'s, '_>, l: &'s Lock<Vec<u32>>, id: u32, writes: bool) {
        let before = l.waiting();
        s.spawn(move || {
            if writes {
                l.write(None).unwrap().push(id);
            } else {
                let d = l.read(None).unwrap();
                assert!(!d.contains(&99));
            }
        });
        while l.waiting() == before {
            std::thread::yield_now();
        }
    }
    #[test]
    fn a_long_job_lets_those_who_wait_go_first() {
        let mut early = 0;
        for round in 0..200 {
            let l = Lock::new(Why::Collection, vec![]);
            std::thread::scope(|s| {
                let d = l.write(None).unwrap();
                (0..4).for_each(|i| waiter(s, &l, i, (i + round) % 3 == 0));
                drop(d);
                l.give_way(EVER);
                // One that no longer counts as waiting as this begins, but whose turn is yet to be counted, makes it a turn too short.
                // That takes a thread that the system stops at that very place.
                early += (l.waiting() > 0) as u32;
                while l.waiting() > 0 {
                    std::thread::yield_now();
                }
                l.write(None).unwrap().push(99); // the readers would see it
            });
            assert_eq!(l.read(None).unwrap().last(), Some(&99));
            assert_eq!(l.giving.load(SeqCst), 0);
        }
        assert!(early < 20, "{early} of 200 times it went before others");
    }
    #[test]
    fn giving_way_ends_though_others_keep_coming() {
        let (l, stop) = (Lock::new(Why::Collection, 0u64), AtomicBool::new(false));
        std::thread::scope(|s| {
            for t in 0..4 {
                let (l, stop) = (&l, &stop);
                s.spawn(move || {
                    while !stop.load(SeqCst) {
                        if t == 0 {
                            l.read(None).unwrap();
                        } else {
                            *l.write(None).unwrap() += 1;
                        }
                    }
                });
            }
            for _ in 0..5_000 {
                *l.write(None).unwrap() += 1;
                l.give_way(EVER);
            }
            stop.store(true, SeqCst);
        });
    }
    #[test]
    fn readers_get_in_though_writers_keep_coming() {
        let (l, stop) = (Lock::new(Why::Collection, 0u64), AtomicBool::new(false));
        std::thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| {
                    while !stop.load(SeqCst) {
                        let mut d = l.write(None).unwrap();
                        *d += 1;
                        std::thread::sleep(Duration::from_micros(200));
                    }
                });
            }
            for _ in 0..5 {
                assert!(l.read(Some(Duration::from_secs(20))).is_some());
            }
            stop.store(true, SeqCst);
        });
        assert_eq!(l.hungry.load(SeqCst), 0);
    }
    #[test]
    fn a_reader_that_was_passed_over_goes_next() {
        let l = Lock::new(Why::Collection, vec![]);
        std::thread::scope(|s| {
            let d = l.write(None).unwrap();
            waiter(s, &l, 0, false);
            while l.hungry.load(SeqCst) == 0 {
                std::thread::yield_now();
            }
            drop(d);
            // it is not awake yet, or has been in already
            l.write(None).unwrap().push(99);
        });
        // one that gives up leaves nothing behind that would keep a writer out
        std::thread::scope(|s| {
            let d = l.write(None).unwrap();
            s.spawn(|| assert!(l.read(Some(HUNGRY * 2)).is_none())).join().unwrap();
            waiter(s, &l, 1, true);
            drop(d);
        });
        assert_eq!((l.hungry.load(SeqCst), l.waiting(), l.state.load(SeqCst)), (0, 0, 0));
    }
    #[test]
    fn many_readers_wait_as_long_as_ever() {
        assert_eq!([1, FEW, FEW + 1, u32::MAX].map(polite), [POLITE, POLITE, HUNGRY, HUNGRY]);
        assert_eq!((gone(5 << 16 | 7, 5 << 16 | 9), gone(1 << 16, 0xffff << 16)), (0, 2)); // the count starts again
    }
    #[test]
    fn readers_that_come_later_do_not_go_before_a_writer() {
        let l = Lock::new(Why::Collection, vec![]);
        std::thread::scope(|s| {
            let d = l.read(None).unwrap();
            waiter(s, &l, 1, true);
            s.spawn(|| assert!(l.read(Some(HUNGRY / 2)).is_none())).join().unwrap();
            assert_eq!(l.hungry.load(SeqCst), 0);
            drop(d);
        });
        assert_eq!(l.read(None).unwrap().len(), 1);
    }
    #[test]
    fn nobody_gives_way_with_another_lock_in_hand() {
        let (l, other) = (Lock::new(Why::Collection, vec![]), Lock::new(Why::Collection, 0));
        std::thread::scope(|s| {
            let (d, o) = (l.write(None).unwrap(), other.write(None).unwrap());
            waiter(s, &l, 1, false);
            l.give_way(EVER); // would not come back: the lock itself is still held
            drop((d, o));
        });
    }
}
