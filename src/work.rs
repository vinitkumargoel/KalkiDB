//! Limits on what one command may use. Loops whose length a client controls report their work here, so that a command can
//! move off a network thread, run out of time, be killed, or end when its client has left. Memory has a limit per stage
//! and one for all commands together.
use crate::err::*;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::time::Instant;

/// Units of work (a few nanoseconds each) between looks at the clock.
const SLICE: i64 = 200_000;
/// Units a network thread may spend on one command before it moves to the pool.
const QUICK: i64 = 1_000_000;
/// What it may always spend, and what it can save up. While many commands come that take longer, each gets less, so that
/// those behind them need not wait for one long try after the other.
const LEAST: i64 = 20_000;
const SAVED: i64 = 3 * QUICK;
/// Units that a microsecond gives back: about half of what one can do in it.
const REFILL: i64 = 100;
/// The same for a command that keeps other threads of an application from running.
const BRIEF: i64 = 2_000;

thread_local! {
    static LEFT: Cell<i64> = const { Cell::new(0) };
    /// Index keys the command has added and removed.
    static KEYED: Cell<[i64; 2]> = const { Cell::new([0; 2]) };
    /// Units given out so far, those in LEFT included.
    static GIVEN: Cell<i64> = const { Cell::new(0) };
    /// Why the command has to stop; 0 while it may go on.
    static STOP: Cell<i32> = const { Cell::new(0) };
    /// The command is on a network thread and has changed nothing yet.
    static MOVABLE: Cell<bool> = const { Cell::new(false) };
    /// What commands may spend here while they can move.
    static MOST: Cell<i64> = const { Cell::new(QUICK) };
    /// The number of the collection whose lock the command could not wait for.
    static HELD_UP: Cell<u32> = const { Cell::new(0) };
    /// What this network thread has saved up, and when that was last worked out.
    static SAVINGS: Cell<(i64, Option<Instant>)> = const { Cell::new((SAVED, None)) };
    static ENDS: RefCell<Ends> = const { RefCell::new((None, vec![])) };
    /// Whether the command waits for a transaction, as currentOp shows it.
    static WAITS: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
    /// The command makes one change at most.
    static LONE: Cell<bool> = const { Cell::new(false) };
    /// The command asks for MongoDB's stable API only.
    static STRICT: Cell<bool> = const { Cell::new(false) };
    /// It is counted in ROUND.
    static ROUNDS: Cell<bool> = const { Cell::new(false) };
    /// Counts the commands this thread has started, from a number of the thread's own.
    static SERIAL: Cell<u64> = Cell::new(THREADS.fetch_add(1 << 40, Relaxed));
}
thread_local! {
    /// When the running command came, if it has waited for a thread.
    static SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// This thread has written to the log since the last question.
    static WROTE: Cell<bool> = const { Cell::new(false) };
    /// The command that is to move to the pool shows or ends others.
    static URGENT: Cell<bool> = const { Cell::new(false) };
}
#[inline]
pub fn wrote() {
    WROTE.set(true);
}
pub fn has_written() -> bool {
    WROTE.replace(false)
}
/// Time limits of the commands that follow count from then.
pub fn since(t: Option<Instant>) {
    SINCE.set(t);
}
pub fn came() -> Instant {
    SINCE.get().unwrap_or_else(Instant::now)
}
/// Says whether the command has to get a thread even when others have taken all.
pub fn urgent(yes: bool) {
    URGENT.set(yes);
}
pub fn is_urgent() -> bool {
    URGENT.get()
}
static THREADS: AtomicU64 = AtomicU64::new(0);
/// Commands on network threads that are in the middle of several changes. They cannot move any more, and must not come upon
/// what a transaction has claimed either: the command that ends the transaction may have to come through the same thread. So
/// while there are transactions, such commands move to the pool before their first change, and a transaction begins only when
/// those that did not have ended.
static ROUND: AtomicUsize = AtomicUsize::new(0);
static OPEN: AtomicUsize = AtomicUsize::new(0);
/// With 'apiStrict', refuses what is not in MongoDB's stable API.
pub fn stable(name: &str) -> Res<()> {
    if STRICT.get() { err(323, format!("{name} is not allowed with 'apiStrict: true' in API Version 1")) } else { Ok(()) }
}
pub fn strict() -> bool {
    STRICT.get()
}
pub fn set_strict(on: bool) {
    STRICT.set(on);
}
type Ends = (Option<Instant>, Vec<Arc<AtomicBool>>);

/// Starts the account of a command. Any of the flags ends it early.
pub fn begin(movable: bool, deadline: Option<Instant>, flags: Vec<Arc<AtomicBool>>) {
    KEYED.set([0; 2]);
    let n = if movable { SLICE.min(MOST.get()) } else { SLICE };
    LEFT.set(n);
    GIVEN.set(n);
    STOP.set(0);
    MOVABLE.set(movable);
    LONE.set(false);
    STRICT.set(false);
    end();
    ENDS.set((deadline, flags));
    SERIAL.set(SERIAL.get() + 1);
}
/// The command may run until then.
pub fn until(deadline: Option<Instant>) {
    ENDS.with_borrow_mut(|e| e.0 = deadline);
}
/// Set while the command waits for a transaction to end.
pub fn waits() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    WAITS.set(Some(flag.clone()));
    flag
}
pub fn waiting(yes: bool) {
    WAITS.with_borrow(|w| w.iter().for_each(|w| w.store(yes, Relaxed)));
}
/// The command is over.
#[inline]
pub fn end() {
    if ROUNDS.replace(false) {
        ROUND.fetch_sub(1, SeqCst);
    }
}
/// Counts index keys that came and went.
#[inline]
pub fn keyed(new: usize, gone: usize) {
    let [a, b] = KEYED.get();
    KEYED.set([a + new as i64, b + gone as i64]);
}
/// How many keys came and went since the last call.
pub fn keys() -> [i64; 2] {
    KEYED.replace([0; 2])
}
/// Runs a command that gives up early, and makes one change at most.
pub fn briefly<T>(f: impl FnOnce() -> T) -> T {
    MOST.set(BRIEF);
    let r = f();
    MOST.set(QUICK);
    r
}
/// Settles what the next command may spend on this network thread. `alone`: it has only one client, whom nobody waits for.
#[inline]
pub fn allow(alone: bool) {
    HELD_UP.set(0);
    let (mut have, at) = SAVINGS.get();
    if alone || have >= SAVED {
        return MOST.set(QUICK);
    }
    let now = Instant::now();
    have = (have + at.map_or(0, |t| (now - t).as_micros().min(1 << 30) as i64 * REFILL)).min(SAVED);
    SAVINGS.set((have, Some(now)));
    MOST.set(have.clamp(LEAST, QUICK));
}
/// Counts what the command has spent. Work that a pool thread does once more was in vain and counts more.
#[inline]
pub fn paid(moved: bool) {
    let n = done();
    if n > LEAST || moved {
        let (have, at) = SAVINGS.get();
        let cost = n.saturating_mul(if moved { 4 } else { 1 });
        SAVINGS.set((have.saturating_sub(cost).max(-SAVED), Some(at.unwrap_or_else(Instant::now))));
    }
}
/// The command moves because too many others are at that collection.
pub fn held_up(at: u32) {
    HELD_UP.set(at);
}
pub fn held_up_at() -> u32 {
    HELD_UP.get()
}
/// Is the command one of those, and may it still move?
pub fn brief() -> bool {
    MOST.get() == BRIEF && MOVABLE.get()
}
/// What such a command may have of something that others on network threads have this much of.
pub fn share(n: i64) -> i64 {
    if MOST.get() == BRIEF { n / 10 } else { n }
}
/// The command will make one change at most, so that it waits before that or not at all.
pub fn lone() {
    LONE.set(true);
}
/// It may make several.
pub fn several() -> Res<()> {
    if brief() { err(OFFLOAD, "") } else { Ok(()) }
}
/// The command is about to change something, outside a transaction.
#[inline]
pub fn change() -> Res<()> {
    if MOVABLE.get() {
        if !LONE.get() {
            several()?;
            ROUNDS.set(true);
            ROUND.fetch_add(1, SeqCst);
            if OPEN.load(SeqCst) > 0 {
                end();
                return err(OFFLOAD, "");
            }
        }
        MOVABLE.set(false);
    }
    Ok(())
}
/// Are there transactions?
pub fn claims() -> bool {
    OPEN.load(Relaxed) > 0
}
/// Exists as long as a transaction that may claim something.
pub struct Claims(());
impl Claims {
    pub fn new() -> Claims {
        OPEN.fetch_add(1, SeqCst);
        while ROUND.load(SeqCst) > ROUNDS.get() as usize {
            std::thread::sleep(std::time::Duration::from_micros(20));
        }
        Claims(())
    }
}
impl Drop for Claims {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, SeqCst);
    }
}
/// Runs something that has to be done even if the command is to stop, but not for longer than this.
pub fn aside<T>(most: std::time::Duration, f: impl FnOnce() -> T) -> T {
    let was = (STOP.replace(0), ENDS.replace((Some(Instant::now() + most), vec![])));
    let r = f();
    STOP.set(was.0);
    ENDS.set(was.1);
    r
}
/// Tells commands apart.
pub fn serial() -> u64 {
    SERIAL.get()
}
/// The time the running command has left, if there is a limit.
pub fn left() -> Option<std::time::Duration> {
    ENDS.with_borrow(|e| e.0.map(|t| t.saturating_duration_since(Instant::now())))
}
/// From here on the command cannot start over on another thread.
pub fn pin() {
    MOVABLE.set(false);
}
/// May the command still start over on another thread?
pub fn movable() -> bool {
    MOVABLE.get()
}
/// For commands that ask other servers or sleep: the network threads must not wait for that.
pub fn pool() -> Res<()> {
    if movable() { err(OFFLOAD, "") } else { Ok(()) }
}
/// Work done by the running command so far.
#[inline]
pub fn done() -> i64 {
    GIVEN.get() - LEFT.get()
}
/// Reports n units of work. False: stop, and let check() say why.
#[inline]
pub fn more(n: usize) -> bool {
    let left = LEFT.get() - n as i64;
    LEFT.set(left);
    left >= 0 && STOP.get() == 0 || ask()
}
#[inline]
pub fn spend(n: usize) -> Res<()> {
    if more(n) { Ok(()) } else { check() }
}
/// Looks at the clock and the flags now.
pub fn look() -> Res<()> {
    ask();
    check()
}
#[cold]
fn ask() -> bool {
    if STOP.get() != 0 {
        return false;
    }
    let spent = done();
    let most = if MOVABLE.get() { MOST.get() } else { i64::MAX };
    let n = SLICE.min(most.saturating_sub(spent).max(0));
    LEFT.set(n);
    GIVEN.set(spent + n);
    let why = ENDS.with_borrow(|(deadline, flags)| {
        if spent > most {
            OFFLOAD
        } else if deadline.is_some_and(|d| Instant::now() >= d) {
            TIMEOUT
        } else if flags.iter().any(|f| f.load(Relaxed)) {
            INTERRUPTED
        } else {
            0
        }
    });
    STOP.set(why);
    why == 0
}
/// Gives the command up for a reason found where no error can be returned.
pub fn stop(code: i32) {
    if STOP.get() == 0 {
        STOP.set(code);
    }
}
#[inline]
pub fn check() -> Res<()> {
    if STOP.get() == 0 { Ok(()) } else { stopped() }
}
#[cold]
fn stopped() -> Res<()> {
    let c = STOP.get();
    err(
        c,
        match c {
            TIMEOUT => "operation exceeded time limit",
            INTERRUPTED => "operation was interrupted",
            REGEX_LIMIT => "Error occurred while executing the regular expression. Result code: match limit exceeded",
            _ => "",
        },
    )
}

// ---- memory ----

/// Largest value an expression may make on its way to a result.
pub const MAX_VALUE: usize = 64 << 20;
/// What one stage of a pipeline may hold.
const MAX_STAGE: usize = 512 << 20;
static HELD: AtomicUsize = AtomicUsize::new(0);
/// Memory of one stage that is worth handing back to the system.
const MUCH: usize = 16 << 20;
static WAS_BIG: AtomicBool = AtomicBool::new(false);
/// Has a command used much memory since this was last asked? Not as long as one still does: handing memory back takes
/// long when much is in use, and whoever needs some has to wait meanwhile.
pub fn was_big() -> bool {
    HELD.load(Relaxed) < MUCH && WAS_BIG.swap(false, Relaxed)
}

pub fn room(n: usize) -> Res<()> {
    if n > MAX_VALUE { err(13548, format!("BufBuilder attempted to grow() to {n} bytes, past the 64MB limit.")) } else { Ok(()) }
}
/// Memory this process can count on: the machine's, or its container's when that is less.
pub fn machine() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        // SAFETY: plain queries.
        let all = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) as u64 * libc::sysconf(libc::_SC_PAGESIZE) as u64 };
        // a limit may be set on any of the groups that the process is in, such as one that systemd made for it
        let mut files = vec!["/sys/fs/cgroup/memory.max".to_string(), "/sys/fs/cgroup/memory/memory.limit_in_bytes".into()];
        for l in std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default().lines() {
            let mut l = l.splitn(3, ':').skip(1);
            let (Some(kind), Some(path)) = (l.next(), l.next()) else { continue };
            let (root, name) = if kind.is_empty() { ("", "memory.max") } else { ("/memory", "memory.limit_in_bytes") };
            if kind.is_empty() || kind.split(',').any(|k| k == "memory") {
                files.extend(std::path::Path::new(path).ancestors().map(|p| format!("/sys/fs/cgroup{root}{}/{name}", p.display())));
            }
        }
        // SAFETY: getrlimit fills it.
        let own = unsafe {
            let mut r: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_DATA, &mut r) == 0 { r.rlim_cur } else { u64::MAX }
        };
        files.iter().filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse::<u64>().ok()).fold(all.min(own), u64::min)
    })
}
/// Memory of its own that this process has, in bytes: what the system cannot take back by itself, unlike the data files.
fn own() -> u64 {
    let s = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let mut v = s.split(' ').skip(1).map(|x| x.parse::<u64>().unwrap_or(0));
    let (all, files) = (v.next().unwrap_or(0), v.next().unwrap_or(0));
    all.saturating_sub(files) * 4096
}
/// What was counted falls short of what is used: the allocator keeps some of what others have given back, and small pieces cost more than
/// their size. So whenever this much more has been taken, a 64th of the machine, look at what the process really has.
static TAKEN: AtomicUsize = AtomicUsize::new(0);
/// The process has nearly all of the memory it may have.
static SCARCE: AtomicBool = AtomicBool::new(false);
/// Most of the memory is in use by what stays, which is indexes above all.
static FULL: AtomicBool = AtomicBool::new(false);
/// Notes that n bytes more were taken. Is memory about to run out?
fn took(n: usize) -> bool {
    let step = (machine() / 64) as usize;
    if TAKEN.fetch_add(n, Relaxed) + n >= step {
        TAKEN.store(0, Relaxed);
        measure();
    }
    SCARCE.load(Relaxed)
}
#[cold]
fn measure() {
    let most = machine() / 4 * 3;
    let mut o = own();
    if o > most {
        crate::net::trim();
        o = own();
    }
    SCARCE.store(o > most, Relaxed);
    let full = o.saturating_sub(HELD.load(Relaxed) as u64) > machine() / 10 * 7;
    if full != FULL.swap(full, Relaxed) && full {
        crate::server::say('W', "CONTROL", "indexes and what else has to stay in memory take up 70% of it. New documents and indexes are refused until there is more memory, or until documents, indexes or collections are removed");
    }
}
/// Before `n` bytes of new documents or keys go in. They are refused while there is still room for reading, for removing and for the next start.
pub fn grows(n: usize) -> Res<()> {
    took(n);
    if FULL.load(Relaxed) {
        measure(); // (some may have been removed)
    }
    if FULL.load(Relaxed) { err(146, "Memory is full: indexes must fit in it, and they take up 70% of it already. Remove documents or indexes, or give the server more memory") } else { Ok(()) }
}
/// Memory held by a part of a command, given back when it goes.
#[derive(Default)]
pub struct Mem(usize, isize);
impl Mem {
    /// Counts small changes and reports them once they add up.
    #[inline]
    pub fn grow(&mut self, n: isize) -> Res<()> {
        self.1 += n;
        if self.1.abs() < 1 << 16 {
            return Ok(());
        }
        let n = self.0.saturating_add_signed(self.1);
        self.1 = 0;
        self.set(n)
    }
    pub fn add(&mut self, n: usize) -> Res<()> {
        self.set(self.0 + n)
    }
    /// Counts what a client has sent. Is there room for more than this?
    pub fn input(&mut self, n: usize) -> bool {
        if n == self.0 {
            return true;
        }
        let all = if n > self.0 { HELD.fetch_add(n - self.0, Relaxed) + n - self.0 } else { HELD.fetch_sub(self.0 - n, Relaxed) };
        let grew = n > self.0;
        self.0 = n;
        !(grew && n > 1 << 20 && all as u64 > machine() / 2)
    }
    pub fn set(&mut self, n: usize) -> Res<()> {
        let more = n.saturating_sub(self.0);
        let all = if n > self.0 { HELD.fetch_add(n - self.0, Relaxed) + n - self.0 } else { HELD.fetch_sub(self.0 - n, Relaxed) };
        let grew = n > self.0;
        self.0 = n;
        if grew && n > MUCH {
            WAS_BIG.store(true, Relaxed);
        }
        if grew && n > MAX_STAGE {
            return err(292, format!("Exceeded memory limit of {MAX_STAGE} bytes, and writing to disk is not supported."));
        }
        let scarce = more > 0 && took(more);
        if grew && n > 1 << 20 && (scarce || all as u64 > machine() / 3) {
            return err(292, "The server has too little memory left for this operation; try again when fewer large ones are running.");
        }
        Ok(())
    }
}
impl Drop for Mem {
    fn drop(&mut self) {
        HELD.fetch_sub(self.0, Relaxed);
    }
}
