//! What commands waited for, who held them up, and how long the server's own work takes. The clock is read only once
//! something has to wait or such work begins, so a command that never waits costs next to nothing here.
use crate::base::clock::now_ms;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What there is to wait for.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Why {
    /// Someone changes the collection, or reads it while a change waits.
    #[default]
    Collection,
    /// The list of all collections, while one is made, dropped or altered.
    Catalog,
    /// A document or collection that an open transaction uses.
    Transaction,
    /// fsync with lock: writes wait for the unlock.
    Fsync,
    /// All threads for long commands were busy.
    Thread,
    /// Documents that are on their way to another shard.
    Migration,
    /// The write has to be on disk before the reply.
    Disk,
    /// The write, or what is to be read, has to be on other members and their disks before the reply.
    Members,
    /// Documents that are not in memory.
    Read,
}
use Why::*;
const WHYS: [(Why, &str); 9] = [(Collection, "collectionLock"), (Catalog, "catalogLock"), (Transaction, "transaction"), (Fsync, "fsyncLock"), (Thread, "freeThread"), (Migration, "chunkMigration"), (Disk, "diskFlush"), (Members, "otherMembers"), (Read, "diskRead")];
/// What the server does by itself, or in the middle of a command.
#[derive(Clone, Copy)]
pub enum Work {
    /// One segment of the log copied and deleted.
    Clean,
    /// One look for documents that are over.
    Expire,
    /// One index filled, for a command.
    Index,
    /// One flush of the log to disk.
    Flush,
    /// The list of collections written to its file.
    Catalog,
    /// Memory handed back to the system.
    Trim,
    /// One data file compressed.
    Compress,
}
const WORKS: [&str; 7] = ["cleaning", "expiry", "indexBuild", "diskFlush", "catalogSave", "memoryReturn", "compression"];

// Who holds a lock is kept as a number: 0 for nobody known, READS, then the kinds of work, then the commands.
/// Such a number, taken apart.
pub enum Holder {
    Reads,
    Work(&'static str),
    /// The number that begin() was told.
    Command(usize),
}
const READS: u32 = 1;
const FIRST_WORK: u32 = 2;
const FIRST_COMMAND: u32 = 16;
fn holder(code: u32) -> Option<Holder> {
    match code {
        0 => None,
        READS => Some(Holder::Reads),
        FIRST_WORK..FIRST_COMMAND => WORKS.get((code - FIRST_WORK) as usize).map(|w| Holder::Work(w)),
        _ => Some(Holder::Command((code - FIRST_COMMAND) as usize)),
    }
}

/// Waits for one thing.
struct Total {
    count: AtomicU64,
    micros: AtomicU64,
    longest: AtomicU64,
}
static TOTALS: [Total; WHYS.len()] = [const { Total { count: AtomicU64::new(0), micros: AtomicU64::new(0), longest: AtomicU64::new(0) } }; WHYS.len()];
fn count(why: Why, new: bool, took: Duration, whole: Duration) {
    let t = &TOTALS[why as usize];
    t.count.fetch_add(new as u64, Relaxed);
    t.micros.fetch_add(took.as_micros() as u64, Relaxed);
    t.longest.fetch_max(whole.as_micros() as u64, Relaxed);
}

/// What one command waited for so far: microseconds for each reason, and who held it up for most of them. Of the latter only one is
/// remembered, with how far it is ahead of all others together.
#[derive(Clone, Copy, Default)]
pub struct Account {
    micros: [u64; WHYS.len()],
    by: [(u32, u64); WHYS.len()],
}
impl Account {
    fn add(&mut self, why: Why, by: u32, took: Duration) {
        let (i, us) = (why as usize, took.as_micros() as u64);
        self.micros[i] += us;
        let b = &mut self.by[i];
        *b = if b.0 == by { (by, b.1 + us) } else if b.1 >= us { (b.0, b.1 - us) } else { (by, us - b.1) };
    }
}
/// A wait may come in slices, between which the command looks whether it is to stop. Those so close together are one.
const SAME: Duration = Duration::from_millis(2);
/// A wait for a thread is only worth a word from here on.
const QUEUED: Duration = Duration::from_millis(1);
/// The newest wait of this thread: for what, since when, until when.
type Last = Option<(Why, Instant, Instant)>;
/// What currentOp shows of a listed command that waits now.
#[derive(Default)]
pub struct Now(Mutex<Option<(Why, u32, Instant)>>);

thread_local! {
    /// Set on threads that run commands. What others wait for keeps no client waiting.
    static SERVES: Cell<bool> = const { Cell::new(false) };
    static DOING: Cell<u32> = const { Cell::new(0) };
    static MINE: RefCell<Account> = const { RefCell::new(Account { micros: [0; WHYS.len()], by: [(0, 0); WHYS.len()] }) };
    /// What earlier statements of the same command have told already.
    static TOLD: Cell<[u64; WHYS.len()]> = const { Cell::new([0; WHYS.len()]) };
    /// Has it waited at all?
    static ANY: Cell<bool> = const { Cell::new(false) };
    /// How long the command had been waiting when this thread took it over.
    static BEFORE: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static LAST: Cell<Last> = const { Cell::new(None) };
    static SHOWN: RefCell<Option<Arc<Now>>> = const { RefCell::new(None) };
    static HELD: Cell<Held> = const { Cell::new(None) };
}
/// What this thread does, for those who will have to wait for it.
#[inline]
pub fn doing() -> u32 {
    DOING.get()
}
/// Starts the account of a command, and says how long it had waited before it came to this thread. `command`: a number that stands
/// for its name, if it has one.
#[inline]
pub fn begin(command: Option<usize>) -> Duration {
    DOING.set(command.map_or(0, |i| FIRST_COMMAND + i as u32));
    SERVES.set(true);
    let before = BEFORE.replace(Duration::ZERO);
    if before.is_zero() {
        over();
    }
    if TOLD.get() != [0; WHYS.len()] {
        TOLD.set([0; WHYS.len()]);
    }
    before
}
/// The command has ended, and what it waited for has been told.
#[inline]
pub fn over() {
    if ANY.replace(false) {
        MINE.set(Account::default());
        LAST.set(None);
    }
}
/// The command is listed for currentOp from now on.
pub fn show() -> Arc<Now> {
    let n = Arc::new(Now::default());
    SHOWN.set(Some(n.clone()));
    n
}
pub fn hide() {
    SHOWN.set(None);
}

/// Sleeps for a moment before something is tried again. Every loop of a command that does so has to sleep by this: others get its turn meanwhile.
pub fn pause(t: Duration) {
    crate::base::turns::leave();
    std::thread::sleep(t);
}

/// A command that is waiting, for as long as this exists.
pub struct Wait {
    why: Why,
    by: u32,
    start: Instant,
}
/// `by`: what doing() said to whoever is in the way. `reads`: it is reading.
pub fn wait(why: Why, by: u32, reads: bool) -> Wait {
    crate::base::turns::leave();
    let w = Wait { why, by: if reads { READS } else { by }, start: Instant::now() };
    SHOWN.with_borrow(|s| s.iter().for_each(|s| *s.0.lock().unwrap() = Some((why, w.by, w.since()))));
    w
}
impl Wait {
    /// It turned out that this one was in the way.
    pub fn blame(&mut self, by: u32) {
        self.by = by;
    }
    /// When it began, together with the slices just before.
    fn since(&self) -> Instant {
        LAST.get().filter(|l| l.0 == self.why && self.start.saturating_duration_since(l.2) < SAME).map_or(self.start, |l| l.1)
    }
}
impl Drop for Wait {
    fn drop(&mut self) {
        let (since, now) = (self.since(), Instant::now());
        LAST.set(Some((self.why, since, now)));
        SHOWN.with_borrow(|s| s.iter().for_each(|s| *s.0.lock().unwrap() = None));
        if SERVES.get() {
            let (took, whole) = (now - self.start, now - since);
            count(self.why, since == self.start, took, whole);
            MINE.with_borrow_mut(|a| a.add(self.why, self.by, took));
            ANY.set(true);
        }
    }
}

/// A command on its way to another thread.
pub struct Moving(Account, Instant);
/// Takes along what the command has waited for on this thread.
pub fn leave() -> Moving {
    let a = if ANY.get() { MINE.with_borrow(|a| *a) } else { Account::default() };
    over();
    Moving(a, Instant::now())
}
impl Moving {
    /// It was no thread that the command has waited for until now, but this.
    pub fn waited(&mut self, why: Why) {
        let took = self.1.elapsed();
        count(why, true, took, took);
        self.0.add(why, 0, took);
        self.1 = Instant::now();
    }
    /// The command begins next on this thread.
    pub fn arrive(self) {
        let Moving(mut a, since) = self;
        let queued = since.elapsed();
        let before = Duration::from_micros(a.micros.iter().sum()) + queued;
        if queued >= QUEUED {
            count(Thread, true, queued, queued);
            a.add(Thread, 0, queued);
        }
        MINE.set(a);
        ANY.set(true);
        LAST.set(None);
        BEFORE.set(before);
    }
}

// Some commands don't wait on a thread, but are put aside and begin again when there is news.

/// Why a command was put aside, and since when. None: it only waits for something to tell, as change streams do.
pub type Held = Option<(Why, Instant)>;
/// The running command is going to be put aside for this.
pub fn sleeps(why: Why) {
    HELD.set(Some((why, Instant::now())));
}
pub fn held() -> Held {
    HELD.take()
}
/// Such a command begins again next, on this thread.
pub fn resume(h: &Held) {
    if let Some((why, since)) = h {
        let took = since.elapsed();
        let mut a = Account::default();
        a.add(*why, 0, took);
        MINE.set(a);
        ANY.set(true);
        BEFORE.set(took);
    }
}
/// It got through.
pub fn released(h: &Held) {
    if let Some((why, since)) = h {
        waited(*why, *since);
    }
}

/// A reply has waited for this until now, on no thread of its command's. Gives how long.
pub fn waited(why: Why, since: Instant) -> Duration {
    let took = since.elapsed();
    count(why, true, took, took);
    took
}

// ---- what is told of it ----

/// One reason to wait: what the reports call it, for how many microseconds, and who was in the way most of them.
pub struct Waited {
    pub why: &'static str,
    pub micros: u64,
    pub by: Option<Holder>,
}
pub fn name(why: Why) -> &'static str {
    WHYS[why as usize].1
}
/// What the running command has waited for. `part`: only what no earlier part of it has told. None: it has not waited.
pub fn account(part: bool) -> Option<impl Iterator<Item = Waited>> {
    if !ANY.get() {
        return None;
    }
    let (told, a) = (if part { TOLD.get() } else { [0; WHYS.len()] }, MINE.with_borrow(|a| *a));
    if part {
        TOLD.set(a.micros);
    }
    let one = move |(i, w): (usize, &(Why, &'static str))| Waited { why: w.1, micros: a.micros[i] - told[i], by: holder(a.by[i].0) };
    Some(WHYS.iter().enumerate().map(one).filter(|w| w.micros > 0))
}
impl Now {
    /// What the command waits for now, and whether that is a lock of any kind.
    pub fn get(&self) -> Option<(Waited, bool)> {
        let (why, by, since) = (*self.0.lock().unwrap())?;
        let w = Waited { why: name(why), micros: since.elapsed().as_micros() as u64, by: holder(by) };
        Some((w, matches!(why, Collection | Catalog | Transaction | Fsync)))
    }
}
/// All waits since the start for one reason.
pub struct Sum {
    pub why: &'static str,
    pub count: u64,
    pub micros: u64,
    pub longest: u64,
}
pub fn totals() -> impl Iterator<Item = Sum> {
    WHYS.iter().zip(&TOTALS).map(|((_, why), t)| Sum { why, count: t.count.load(Relaxed), micros: t.micros.load(Relaxed), longest: t.longest.load(Relaxed) })
}

// ---- the server's own work ----

/// How often one kind of work ran and how long it took.
#[derive(Clone, Copy)]
pub struct Did {
    pub runs: u64,
    pub micros: u64,
    /// Microseconds, and when it ended.
    pub longest: (u64, i64),
    pub last: (u64, i64),
    pub running: u32,
}
const NEVER: Did = Did { runs: 0, micros: 0, longest: (0, 0), last: (0, 0), running: 0 };
static DID: [Mutex<Did>; WORKS.len()] = [const { Mutex::new(NEVER) }; WORKS.len()];
/// See fork::renew. The threads that were at work are not in this process.
#[cfg(feature = "embed")]
pub fn forked() {
    for d in &DID {
        crate::base::fork::renew(d, NEVER);
        d.lock().unwrap_or_else(|e| e.into_inner()).running = 0;
    }
}
/// Times a piece of work until it is dropped, and gives it as the reason to those who have to wait for this thread meanwhile.
pub struct Doing(Work, Instant, u32);
pub fn work(w: Work) -> Doing {
    DID[w as usize].lock().unwrap().running += 1;
    Doing(w, Instant::now(), DOING.replace(FIRST_WORK + w as u32))
}
impl Drop for Doing {
    fn drop(&mut self) {
        DOING.set(self.2);
        let now = (self.1.elapsed().as_micros() as u64, now_ms());
        let mut d = DID[self.0 as usize].lock().unwrap();
        d.running -= 1;
        d.runs += 1;
        d.micros += now.0;
        d.last = now;
        if now.0 >= d.longest.0 {
            d.longest = now;
        }
    }
}
/// Each kind of work by its name.
pub fn works() -> impl Iterator<Item = (&'static str, Did)> {
    WORKS.iter().zip(&DID).map(|(name, d)| (*name, *d.lock().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_stand_where_their_reasons_do() {
        WHYS.iter().enumerate().for_each(|(i, w)| assert_eq!(w.0 as usize, i));
        let named = |w: Work, name| assert!(matches!(holder(FIRST_WORK + w as u32), Some(Holder::Work(n)) if n == name));
        named(Work::Trim, "memoryReturn");
        named(Work::Compress, "compression");
        assert!(FIRST_WORK as usize + WORKS.len() <= FIRST_COMMAND as usize);
        begin(Some(7));
        assert!(matches!(holder(doing()), Some(Holder::Command(7))));
        begin(None);
        assert!(holder(doing()).is_none());
    }
    #[test]
    fn the_one_most_in_the_way_is_named() {
        let mut a = Account::default();
        let ms = Duration::from_millis;
        [(READS, 5), (FIRST_WORK, 100), (READS, 1), (FIRST_WORK, 100), (READS, 90)].iter().for_each(|x| a.add(Collection, x.0, ms(x.1)));
        assert_eq!((a.by[0].0, a.micros[0]), (FIRST_WORK, 296_000));
    }
    #[test]
    fn slices_of_a_wait_are_one_and_go_along() {
        begin(Some(1));
        for _ in 0..3 {
            let w = wait(Collection, FIRST_WORK, false);
            std::thread::sleep(Duration::from_millis(5));
            drop(w);
        }
        let waited = MINE.with_borrow(|a| a.micros[0]);
        assert!(waited >= 15_000 && TOTALS[0].longest.load(Relaxed) >= waited, "{waited}");
        let m = leave();
        assert!(LAST.get().is_none(), "the next command's waits are its own");
        begin(None);
        assert!(account(false).is_none());
        std::thread::sleep(Duration::from_millis(3));
        m.arrive();
        assert!(begin(Some(1)) >= Duration::from_millis(18));
        let told: Vec<Waited> = account(true).unwrap().collect();
        let of = |why| told.iter().find(|w| w.why == why).unwrap();
        assert!(matches!(of("collectionLock").by, Some(Holder::Work("cleaning"))));
        assert!(of("freeThread").micros >= 3000);
        assert_eq!(account(true).unwrap().count(), 0, "told twice");
    }
}
