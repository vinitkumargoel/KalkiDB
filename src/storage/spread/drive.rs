//! One drive: whether it can be used, and the threads that work on it. A disk that fails often doesn't say so, but takes minutes to answer or
//! never does. So nobody but these threads calls it, and whoever waits for them gives up after a while: then the drive counts as gone,
//! and everything goes on without it.
use super::place::{Place, Room};
use crate::base::sys;
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// How a drive is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    Good,
    /// Something could not be written or flushed. It is read from, and nothing is written to it for a while.
    Faulty,
    /// It is not there, or doesn't answer.
    Gone,
    /// There is a directory, but nothing in it says that it is this drive.
    Empty,
    /// Another drive is there, or another server uses it.
    Other,
    /// It was used with a newer state of the data directory, or with a copy of it.
    Newer,
}
impl How {
    pub fn word(self) -> &'static str {
        match self {
            How::Good => "good",
            How::Faulty => "faulty",
            How::Gone => "gone",
            How::Empty => "empty",
            How::Other => "other",
            How::Newer => "newer",
        }
    }
}
/// So long may a drive take for one thing while it gets nothing else done either. (A disk with a bad place may try for half a minute, and one that sleeps takes ten
/// seconds to turn again.)
const ANSWER: Duration = Duration::from_secs(if cfg!(debug_assertions) { 6 } else { 30 });
/// And so many times that for one thing while others get done.
const STUCK: u32 = 2;
/// How long nothing is written to a drive after an error: the first time, and at most.
const REST: (Duration, Duration) = if cfg!(test) {
    (Duration::from_millis(5), Duration::from_millis(20))
} else if cfg!(debug_assertions) {
    (Duration::from_secs(1), Duration::from_secs(8))
} else {
    (Duration::from_secs(60), Duration::from_secs(3600))
};
/// Who has gone so long without an error begins with a short rest again.
const WELL: Duration = Duration::from_secs(4 * 3600);
/// A few errors while reading are bad places of a disk. So many in a minute are more than that.
const READS: u32 = 5;
/// The most threads for a drive, and how long one stays without work.
const HANDS: usize = 12;
const IDLE: Duration = Duration::from_secs(10);
/// What is known of the free space is good for so long.
const ROOM: Duration = Duration::from_millis(500);

pub(super) struct St {
    pub(super) how: How,
    pub(super) why: String,
    /// When it may be tried again.
    pub(super) until: Instant,
    rest: Duration,
    last: Option<Instant>,
    /// Errors since the start, and those while reading in this minute.
    pub(super) errors: u64,
    reads: (Instant, u32),
    pub(super) room: Option<(Instant, Room)>,
    /// Bytes written since that was found out.
    wrote: u64,
}
pub struct Drive {
    pub(super) id: u64,
    /// What the settings call its place.
    pub(super) name: String,
    pub(super) place: Arc<dyn Place>,
    st: Mutex<St>,
    crew: Mutex<Arc<Crew>>,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
impl Drive {
    pub(super) fn new(id: u64, name: String, place: Arc<dyn Place>) -> Arc<Drive> {
        let now = Instant::now();
        let st = St { how: How::Gone, why: "nobody has looked yet".into(), until: now, rest: REST.0, last: None, errors: 0, reads: (now, 0), room: None, wrote: 0 };
        Arc::new(Drive { id, name, place, st: Mutex::new(st), crew: Default::default() })
    }
    pub(super) fn st(&self) -> MutexGuard<'_, St> {
        lock(&self.st)
    }
    pub(super) fn how(&self) -> How {
        self.st().how
    }
    pub(super) fn writes(&self) -> bool {
        self.how() == How::Good
    }
    pub(super) fn reads(&self) -> bool {
        matches!(self.how(), How::Good | How::Faulty)
    }
    pub(super) fn is(&self, how: How, why: impl Into<String>) {
        let mut st = self.st();
        (st.how, st.why, st.room) = (how, why.into(), None);
    }
    /// It works again.
    pub(super) fn is_good(&self) {
        self.is(How::Good, "");
    }
    /// Something could not be written.
    pub(super) fn failed(&self, e: &io::Error) {
        // (a file that has to be opened anew says nothing of the drive)
        if sys::is_disk_full(e) || matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::StaleNetworkFileHandle) {
            return;
        }
        let mut st = self.st();
        st.errors += 1;
        if !matches!(st.how, How::Good | How::Faulty) {
            return;
        }
        if st.how == How::Good {
            st.rest = if st.last.is_some_and(|t| t.elapsed() < WELL) { (st.rest * 2).min(REST.1) } else { REST.0 };
        }
        let now = Instant::now();
        (st.last, st.until, st.why) = (Some(now), now + st.rest, e.to_string());
        st.how = if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotConnected) { How::Gone } else { How::Faulty };
    }
    /// Something could not be read, or is not what was written.
    pub(super) fn misread(&self, e: &io::Error) {
        let many = {
            let mut st = self.st();
            if st.reads.0.elapsed() > Duration::from_secs(60) {
                st.reads = (Instant::now(), 0);
            }
            // (one that gives what is wrong without an error can still be written to, and each part is made anew there)
            st.reads.1 += !matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::StaleNetworkFileHandle) as u32;
            st.reads.1 > READS
        };
        if many { self.failed(e) } else { self.st().errors += 1 }
    }
    fn hangs(&self) {
        // (its threads stay where they are until it answers, and end then)
        let old = std::mem::take(&mut *lock(&self.crew));
        lock(&old.q).over = true;
        let mut st = self.st();
        st.errors += 1;
        (st.how, st.why, st.until) = (How::Gone, format!("it has not answered for {} seconds", ANSWER.as_secs()), Instant::now());
    }
    /// Has something done on a thread of this drive.
    pub(super) fn ask<T: Send + 'static>(self: &Arc<Self>, work: impl FnOnce(&dyn Place) -> io::Result<T> + Send + 'static) -> Wait<T> {
        let (tell, hear) = sync_channel(1);
        let place = self.place.clone();
        let begun = Arc::new(OnceLock::new());
        let at = begun.clone();
        let job = move || {
            _ = at.set(Instant::now());
            _ = tell.send(work(&*place))
        };
        let crew = lock(&self.crew).clone();
        crew.take(Box::new(job), self.id);
        Wait { hear, drive: self.clone(), crew, since: Instant::now(), begun }
    }
    /// The same, unless it can't be used: then the error comes at once.
    pub(super) fn ask_if<T: Send + 'static>(self: &Arc<Self>, may: bool, work: impl FnOnce(&dyn Place) -> io::Result<T> + Send + 'static) -> Wait<T> {
        if may { self.ask(work) } else { self.ask_nobody() }
    }
    fn ask_nobody<T>(self: &Arc<Self>) -> Wait<T> {
        let (tell, hear) = sync_channel(1);
        _ = tell.send(Err(io::Error::new(ErrorKind::WouldBlock, "the drive can't be used")));
        Wait { hear, drive: self.clone(), crew: Default::default(), since: Instant::now(), begun: Default::default() }
    }
    /// How much room it has. None: it can't be used.
    pub(super) fn room(self: &Arc<Self>) -> Option<Room> {
        if !self.writes() {
            return None;
        }
        if let Some((t, r)) = &self.st().room
            && t.elapsed() < ROOM
        {
            return Some(r.clone());
        }
        let r = self.ask(|p| p.room()).get().inspect_err(|e| self.failed(e)).ok()?;
        let mut st = self.st();
        (st.room, st.wrote) = (Some((Instant::now(), r.clone())), 0);
        Some(r)
    }
    /// So many bytes have been written since somebody looked at the free space.
    pub(super) fn wrote(&self, n: u64) {
        let mut st = self.st();
        st.wrote += n;
        if let Some((_, r)) = &mut st.room {
            r.free = r.free.saturating_sub(n);
        }
    }
    /// How many that are, for others on the same disk.
    pub(super) fn wrote_lately(&self) -> u64 {
        self.st().wrote
    }
}
/// Something that a drive does.
pub(super) struct Wait<T> {
    hear: Receiver<io::Result<T>>,
    drive: Arc<Drive>,
    crew: Arc<Crew>,
    since: Instant,
    /// When it was taken up.
    begun: Arc<OnceLock<Instant>>,
}
impl<T> Wait<T> {
    /// Waits for it, but not for longer than one can wait for a drive.
    pub(super) fn get(self) -> io::Result<T> {
        loop {
            // (as long as it gets other things done it is busy, not dead)
            let since = self.since.max(lock(&self.crew.q).last.unwrap_or(self.since));
            // (but one thing may hang for good while all else gets done, and whoever waits for that waits no longer than this)
            let left = ANSWER.saturating_sub(since.elapsed()).min(self.begun.get().map_or(ANSWER, |t| (ANSWER * STUCK).saturating_sub(t.elapsed())));
            match self.hear.recv_timeout(left.max(Duration::from_millis(1))) {
                Ok(r) => return r,
                Err(RecvTimeoutError::Disconnected) => return Err(io::Error::other("a thread that worked on a drive failed")),
                Err(RecvTimeoutError::Timeout) if left.is_zero() => {
                    if Arc::ptr_eq(&self.crew, &*lock(&self.drive.crew)) {
                        self.drive.hangs();
                    }
                    return Err(io::Error::new(ErrorKind::TimedOut, "the drive does not answer"));
                }
                Err(_) => {}
            }
        }
    }
    /// Waits for so long at most. None: it isn't done yet.
    pub(super) fn get_within(&self, most: Duration) -> Option<io::Result<T>> {
        match self.hear.recv_timeout(most) {
            Ok(r) => Some(r),
            Err(RecvTimeoutError::Timeout) => None,
            Err(_) => Some(Err(io::Error::other("a thread that worked on a drive failed"))),
        }
    }
}
type Job = Box<dyn FnOnce() + Send>;
#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    hands: usize,
    idle: usize,
    /// When something was done last.
    last: Option<Instant>,
    /// Nothing more comes, and whoever returns ends.
    over: bool,
}
#[derive(Default)]
struct Crew {
    q: Mutex<Queue>,
    more: Condvar,
}
impl Crew {
    fn take(self: &Arc<Self>, job: Job, id: u64) {
        let mut q = lock(&self.q);
        if q.over {
            return; // (whoever waits for it hears that at once)
        }
        q.jobs.push_back(job);
        if q.idle >= q.jobs.len() || q.hands >= HANDS {
            self.more.notify_one();
            return;
        }
        q.hands += 1;
        drop(q);
        let crew = self.clone();
        let made = std::thread::Builder::new().name(format!("drive-{:04x}", id as u16)).stack_size(256 << 10).spawn(move || crew.work());
        if made.is_err() {
            // (no thread to be had: another one does it, or this one)
            let mut q = lock(&self.q);
            q.hands -= 1;
            let job = if q.hands == 0 { q.jobs.pop_back() } else { None };
            drop(q);
            job.into_iter().for_each(|j| j());
        }
    }
    fn work(&self) {
        let mut q = lock(&self.q);
        loop {
            if let Some(job) = q.jobs.pop_front() {
                drop(q);
                // (a panic is told to whoever waits, and must not cost the drive a hand)
                _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                q = lock(&self.q);
                q.last = Some(Instant::now());
                continue;
            }
            if q.over {
                break;
            }
            q.idle += 1;
            let (g, end) = self.more.wait_timeout(q, IDLE).unwrap_or_else(|e| e.into_inner());
            q = g;
            q.idle -= 1;
            if end.timed_out() && q.jobs.is_empty() {
                break;
            }
        }
        q.hands -= 1;
    }
}
