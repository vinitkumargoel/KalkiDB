//! A readers-writer lock whose waiting can have a limit. Network threads serve many clients, so they must not sleep behind
//! one slow command: they give up after a moment and hand their command to a pool thread, which may wait.
use std::cell::{Cell, UnsafeCell};
use std::ops::{Deref, DerefMut};
use std::ptr::null;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

/// Tries at a busy lock before sleeping on it, a few microseconds in all.
const SPINS: u32 = 100;
/// Waits shorter than this are those of network threads.
const LONG: Duration = Duration::from_millis(50);
/// For so many milliseconds a lock counts as jammed.
const JAM: u64 = 20;
const WRITER: u32 = 1 << 31;

#[derive(Default)]
pub struct Lock<T> {
    /// Readers inside, or WRITER.
    state: AtomicU32,
    /// Writers and readers waiting. Waiting writers go first.
    writers: AtomicU32,
    readers: AtomicU32,
    /// What the two kinds sleep on: changes with each wake-up call.
    write_call: AtomicU32,
    read_call: AtomicU32,
    /// Someone waited here for longer than a network thread may. Until this moment others need not try that again: with many
    /// clients at one collection the waits would add up, for everyone else on that thread too.
    jammed: AtomicU64,
    data: UnsafeCell<T>,
}
// SAFETY: the state lets in one writer or any number of readers.
unsafe impl<T: Send> Send for Lock<T> {}
unsafe impl<T: Send + Sync> Sync for Lock<T> {}
pub struct Reading<'a, T>(&'a Lock<T>);
pub struct Writing<'a, T>(&'a Lock<T>);

thread_local! {
    static HOLDING: Cell<u32> = const { Cell::new(0) };
}
/// How many of these locks this thread holds for writing.
#[inline]
pub fn holding() -> u32 {
    HOLDING.get()
}

/// Milliseconds since the first call.
fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
/// Sleeps until `word` is no longer `seen`, or a wake-up, or the time is over.
fn sleep(word: &AtomicU32, seen: u32, until: Option<Instant>) {
    let t = until.map(|u| u.saturating_duration_since(Instant::now())).map(|d| libc::timespec { tv_sec: d.as_secs() as _, tv_nsec: d.subsec_nanos() as _ });
    // SAFETY: word and t outlive the call.
    unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG, seen, t.as_ref().map_or(null(), |t| t as *const _)) };
}
fn wake(word: &AtomicU32, n: i32) {
    word.fetch_add(1, SeqCst);
    // SAFETY: a plain call on our own word.
    unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG, n) };
}

impl<T> Lock<T> {
    pub fn new(data: T) -> Lock<T> {
        Lock { state: AtomicU32::new(0), writers: AtomicU32::new(0), readers: AtomicU32::new(0), write_call: AtomicU32::new(0), read_call: AtomicU32::new(0), jammed: AtomicU64::new(0), data: UnsafeCell::new(data) }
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
    #[inline]
    fn seize(&self) -> bool {
        self.state.load(SeqCst) == 0 && self.state.compare_exchange(0, WRITER, SeqCst, Relaxed).is_ok()
    }
    /// Tries, then sleeps, until `get` succeeds. False when `limit` was over first.
    #[cold]
    fn wait(&self, get: fn(&Self) -> bool, count: &AtomicU32, call: &AtomicU32, limit: Option<Duration>) -> bool {
        for _ in 0..SPINS {
            std::hint::spin_loop();
            if get(self) {
                return true;
            }
        }
        if limit.is_some_and(|l| l < LONG) && self.jammed.load(Relaxed) > now() {
            return false;
        }
        let until = limit.map(|l| Instant::now() + l);
        count.fetch_add(1, SeqCst);
        let got = loop {
            let seen = call.load(SeqCst);
            if get(self) {
                break true;
            }
            if until.is_some_and(|u| Instant::now() >= u) {
                break false;
            }
            sleep(call, seen, until);
        };
        count.fetch_sub(1, SeqCst);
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
        if self.writers.load(SeqCst) > 0 {
            wake(&self.write_call, 1);
        } else if self.readers.load(SeqCst) > 0 {
            wake(&self.read_call, i32::MAX);
        }
    }
    #[inline]
    pub fn read(&self, limit: Option<Duration>) -> Option<Reading<'_, T>> {
        (self.enter() || self.wait(Self::enter, &self.readers, &self.read_call, limit)).then(|| Reading(self))
    }
    #[inline]
    pub fn write(&self, limit: Option<Duration>) -> Option<Writing<'_, T>> {
        (self.seize() || self.wait(Self::seize, &self.writers, &self.write_call, limit)).then(|| {
            HOLDING.set(HOLDING.get() + 1);
            Writing(self)
        })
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
        if self.0.state.fetch_sub(1, SeqCst) == 1 {
            self.0.freed();
        }
    }
}
impl<T> Drop for Writing<'_, T> {
    #[inline]
    fn drop(&mut self) {
        HOLDING.set(HOLDING.get() - 1);
        self.0.state.store(0, SeqCst);
        self.0.freed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_writers_apart_and_loses_no_wake_up() {
        let l = Lock::new([0u64; 2]);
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
}
