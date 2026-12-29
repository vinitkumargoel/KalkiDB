//! Limits on what one command may use. Loops whose length a client controls report their work here, so that a command can
//! move off a network thread, run out of time, be killed, or end when its client has left. Memory has a limit per stage
//! and one for all commands together.
use crate::base::err::*;
use crate::base::fail;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

/// Units of work (a few nanoseconds each) between looks at the clock.
const SLICE: i64 = 200_000;
/// Units a network thread may spend on one command before it moves to the pool.
const QUICK: i64 = 1_000_000;
/// What it may always spend, and what it can save up. While many commands come that take longer, each gets less, so that
/// those behind them need not wait for one long try after the other.
const FLOOR: i64 = 20_000;
const SAVED: i64 = 3 * QUICK;
/// Units that a microsecond gives back: about half of what one can do in it.
const REFILL: i64 = 100;
/// After so many commands of one client in a row it has the network thread to itself.
const OWN: u32 = 4;
/// So long this thread has had nothing but long lists when they no longer move: they would only make way for each other, and more
/// threads that write to one collection get less done.
const LISTS: Duration = Duration::from_millis(100);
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
    /// While it can move, it does not wait for locks.
    static HASTY: Cell<bool> = const { Cell::new(false) };
    /// What commands may spend here while they can move.
    static MOST: Cell<i64> = const { Cell::new(QUICK) };
    /// The number of the collection whose lock the command could not wait for.
    static HELD_UP: Cell<u32> = const { Cell::new(0) };
    /// What this network thread has saved up, and when that was last worked out.
    static SAVINGS: Cell<(i64, Option<Instant>)> = const { Cell::new((SAVED, None)) };
    static ENDS: RefCell<Ends> = const { RefCell::new((None, vec![])) };
    /// The command makes one change at most.
    static LONE: Cell<bool> = const { Cell::new(false) };
    /// The command asks for MongoDB's stable API only.
    static STRICT: Cell<bool> = const { Cell::new(false) };
    /// What the command keeps until it is over and counts all at once.
    static KEPT: Cell<usize> = const { Cell::new(0) };
    /// It ends when it takes too much memory. Work that has to be finished does not.
    static CAPPED: Cell<bool> = const { Cell::new(false) };
    /// The command read a view that may show something else each time.
    static VARIES: Cell<bool> = const { Cell::new(false) };
    /// It is counted in ROUND.
    static ROUNDS: Cell<bool> = const { Cell::new(false) };
    /// How often something was worked out that may be different the next time.
    static CHANCES: Cell<u64> = const { Cell::new(0) };
    /// The connection whose command this network thread had last, and how many of its commands came one after the other.
    static LAST: Cell<(usize, u32)> = const { Cell::new((usize::MAX, 0)) };
    /// The last command was a long list. Another kind has come since the one before, and when that was last noticed.
    static LISTED: Cell<bool> = const { Cell::new(false) };
    static OTHERS: Cell<bool> = const { Cell::new(true) };
    static NOTICED: Cell<Option<Instant>> = const { Cell::new(None) };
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
    if STRICT.get() { err(API_STRICT_ERROR, format!("{name} is not allowed with 'apiStrict: true' in API Version 1")) } else { Ok(()) }
}
pub fn strict() -> bool {
    STRICT.get()
}
pub fn set_strict(on: bool) {
    STRICT.set(on);
}
pub fn varied() -> bool {
    VARIES.get()
}
pub fn vary() {
    VARIES.set(true);
    chance();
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
    HASTY.set(false);
    LONE.set(false);
    STRICT.set(false);
    CAPPED.set(false);
    VARIES.set(false);
    end();
    ENDS.set((deadline, flags));
    SERIAL.set(SERIAL.get() + 1);
}
/// The command may run until then.
pub fn until(deadline: Option<Instant>) {
    ENDS.with_borrow_mut(|e| e.0 = deadline);
}
/// The command is over.
#[inline]
pub fn end() {
    if ROUNDS.replace(false) {
        ROUND.fetch_sub(1, SeqCst);
    }
    crate::base::turns::leave();
    if KEPT.get() > 0 {
        value_gone(KEPT.replace(0));
    }
}
/// The command that just began may be ended for the memory it takes.
pub fn capped() {
    CAPPED.set(true);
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
#[cfg(feature = "embed")]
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
    MOST.set(have.clamp(FLOOR, QUICK));
}
/// Takes note of whose command is next on this network thread.
#[inline]
pub fn from(conn: usize) {
    let (last, n) = LAST.get();
    LAST.set((conn, if last == conn { n.saturating_add(1) } else { 0 }));
    if !LISTED.replace(false) {
        OTHERS.set(true);
    }
}
/// The same for a thread of an application, which waits for the command alone, unless `quick`: then it has other things to do.
#[inline]
#[cfg(any(test, feature = "embed"))]
pub fn from_app(quick: bool) {
    LAST.set((0, if quick { 0 } else { OWN }));
    OTHERS.set(true);
}
/// Notes a long list. Have there been only such for a while?
fn only_lists() -> bool {
    LISTED.set(true);
    let now = Instant::now();
    if OTHERS.replace(false) {
        NOTICED.set(Some(now));
    }
    NOTICED.get().is_some_and(|t| now - t >= LISTS)
}
/// A list of `n` changes, which cannot move once it has begun, moves now if it would keep others on this network thread waiting:
/// from `most` on. One client that writes while the others say nothing would only lose by that, and so would several that all send
/// such lists: theirs stay up to `long`.
/// They stay too when no pool thread is free: behind many heavy queries they would wait for seconds.
pub fn listed(n: usize, most: usize, long: usize) -> Res<()> {
    let moves = MOVABLE.get() && n >= most && {
        let only = only_lists();
        n > long || LAST.get().1 < OWN && !only && !BUSY.load(Relaxed)
    };
    if moves { err(OFFLOAD, "") } else { Ok(()) }
}
/// The disk holds up a network thread.
pub static STUCK: AtomicBool = AtomicBool::new(false);
/// All threads of the pool have work, and there may be no more of them.
static BUSY: AtomicBool = AtomicBool::new(false);
pub fn taken(yes: bool) {
    if BUSY.load(Relaxed) != yes {
        BUSY.store(yes, Relaxed);
    }
}
/// Counts what the command has spent. Work that a pool thread does once more was in vain and counts more.
#[inline]
pub fn paid(moved: bool) {
    let n = done();
    if n > FLOOR || moved {
        let (have, at) = SAVINGS.get();
        let cost = n.saturating_mul(if moved { 4 } else { 1 });
        SAVINGS.set((have.saturating_sub(cost).max(-SAVED), Some(at.unwrap_or_else(Instant::now))));
    }
}
/// The command would rather move than wait for a lock, from here on.
pub fn hurry() {
    HASTY.set(true);
}
pub fn hurries() -> bool {
    HASTY.get()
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
/// Something gives a value that may be another one the next time, though it is asked the same: chance, a clock, a script.
#[inline]
pub fn chance() {
    CHANCES.set(CHANCES.get() + 1);
}
/// How often that was so in this thread.
pub fn chances() -> u64 {
    CHANCES.get()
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
// not inline: a loop that may come by here would find out where MOVABLE is each time round
#[inline(never)]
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
        if fail::failed() {
            FILE_STREAM_FAILED
        } else if spent > most {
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
    if why == 0 && CAPPED.get() {
        crate::network::net::settled();
        crate::base::turns::due();
    }
    why == 0
}
/// Gives the command up for a reason found where no error can be returned.
pub fn stop(code: i32) {
    if STOP.get() == 0 {
        STOP.set(code);
    }
}
/// Was a regular expression just given up? Then the command goes on as if it had not been tried.
pub fn forgive_regex() -> bool {
    let it = STOP.get() == REGEX_LIMIT;
    if it {
        STOP.set(0);
    }
    it
}
#[inline]
pub fn check() -> Res<()> {
    if STOP.get() == 0 { Ok(()) } else { stopped() }
}
#[cold]
fn stopped() -> Res<()> {
    let c = STOP.get();
    if c == FILE_STREAM_FAILED {
        return fail::check();
    }
    err(
        c,
        match c {
            TIMEOUT => "operation exceeded time limit",
            INTERRUPTED => "operation was interrupted",
            MEMORY => FULL,
            REGEX_LIMIT => "Error occurred while executing the regular expression. Result code: match limit exceeded",
            _ => "",
        },
    )
}

// ---- memory ----

const MEMORY: i32 = 292;
const FULL: &str = "The server has too little memory left for this operation; try again when fewer large ones are running.";

/// Long replies that pool threads put together just now, or that leave without a pause. Each takes tens of MB, so only two
/// at once for each processor: with more, none would be done sooner.
static BULKY: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
pub struct Bulky;
thread_local! {
    static MINE: RefCell<Option<Bulky>> = const { RefCell::new(None) };
}
impl Drop for Bulky {
    fn drop(&mut self) {
        *BULKY.0.lock().unwrap() -= 1;
        BULKY.1.notify_one();
    }
}
/// Waits for the turn to put a long reply together, which lasts until handed() and what it gives is dropped. Not to be called
/// with a lock held.
pub fn bulky() -> Res<()> {
    static MOST: OnceLock<usize> = OnceLock::new();
    let most = *MOST.get_or_init(|| std::thread::available_parallelism().map_or(2, |n| 2 * n.get()));
    let mut n = BULKY.0.lock().unwrap();
    while *n >= most {
        drop(BULKY.1.wait_timeout(n, std::time::Duration::from_millis(100)).unwrap());
        look()?;
        n = BULKY.0.lock().unwrap();
    }
    *n += 1;
    drop(n);
    MINE.set(Some(Bulky));
    Ok(())
}
/// The reply is complete.
pub fn handed() -> Option<Bulky> {
    MINE.take()
}
/// Largest value an expression may make on its way to a result.
pub const MAX_VALUE: usize = 64 << 20;
/// What one stage of a pipeline may hold.
const MAX_STAGE: usize = 512 << 20;
static HELD: AtomicUsize = AtomicUsize::new(0);
/// How much of that is messages from clients.
static INPUT: AtomicUsize = AtomicUsize::new(0);
/// The stages that can go to disk and hold more than a little right now, and how much of HELD is theirs.
static SHARERS: AtomicUsize = AtomicUsize::new(0);
static SHARED: AtomicUsize = AtomicUsize::new(0);
/// What such a stage may hold however many there are: with less, sorting on disk takes ever more and shorter runs.
const LEAST: usize = if cfg!(feature = "tiny-segments") { 256 << 10 } else { 4 << 20 };
/// Memory of one stage that is worth handing back to the system.
const MUCH: usize = 16 << 20;
static WAS_BIG: AtomicBool = AtomicBool::new(false);
/// This much was in use and no longer is.
pub fn freed(n: usize) {
    if n > MUCH {
        WAS_BIG.store(true, Relaxed);
    }
}
/// Has a command used much memory since this was last asked? Not as long as one still does: handing memory back takes
/// long when much is in use, and whoever needs some has to wait meanwhile.
pub fn was_big() -> bool {
    HELD.load(Relaxed) < MUCH && WAS_BIG.swap(false, Relaxed)
}

/// A value of n bytes was made. The command ends soon if all together hold too much with it.
#[cold]
pub fn value(n: usize) {
    let all = HELD.fetch_add(n, Relaxed) + n;
    if (took(n) && n > 1 << 20 || all > most()) && CAPPED.get() {
        stop(MEMORY);
    }
}
#[cold]
pub fn value_gone(n: usize) {
    HELD.fetch_sub(n, Relaxed);
    freed(n);
}
/// The command keeps about n bytes more until it is over.
pub fn keep(n: usize) {
    if CAPPED.get() {
        KEPT.set(KEPT.get() + n);
        value(n);
    }
}
pub fn room(n: usize) -> Res<()> {
    if n > MAX_VALUE { err(13548, format!("BufBuilder attempted to grow() to {n} bytes, past the 64MB limit.")) } else { Ok(()) }
}
/// May one stage hold this much?
pub fn holds(n: usize) -> Res<()> {
    if n > MAX_STAGE { err(QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED, format!("Exceeded memory limit of {MAX_STAGE} bytes, and writing to disk is not supported.")) } else { Ok(()) }
}
/// Memory this process can count on: the machine's, or its container's when that is less.
pub fn machine() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        let all = crate::base::sys::memory();
        let group = ["/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"];
        group.iter().filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse::<u64>().ok()).fold(all.min(limit()), u64::min)
    })
}
/// Memory of its own that this process has, in bytes: without the pages of files, which the system takes back when it needs them.
fn own() -> u64 {
    crate::base::sys::own_memory() + crate::storage::log::held()
}
/// Is there room for n bytes that are needed at once, going by what the process really has?
pub fn fits(n: usize) -> Res<()> {
    let full = || own() + n as u64 > machine() / 16 * 15;
    if full() {
        crate::network::net::trim();
        crate::storage::log::let_go();
        if full() {
            return err(MEMORY, FULL);
        }
    }
    Ok(())
}
/// Memory that is left for this process now: what the system can hand out, and what machine() has beside what is in use here.
pub fn free() -> u64 {
    machine().saturating_sub(own()).min(crate::base::sys::free_memory().unwrap_or(u64::MAX))
}
/// What was counted falls short of what is used: the allocator keeps some of what others have given back, and small pieces cost more than
/// their size. So whenever this much more has been taken, a 64th of the machine, look at what the process really has.
static TAKEN: AtomicUsize = AtomicUsize::new(0);
/// The process has nearly all of the memory it may have.
static SCARCE: AtomicBool = AtomicBool::new(false);
/// After a fork: what was open and under way in the other process does not count in the new one.
#[cfg(feature = "embed")]
pub fn forked() {
    [&ROUND, &OPEN, &HELD, &INPUT, &SHARERS, &SHARED, &TAKEN, &INDEXED, &GROWN, &PEAK, &BEFORE].iter().for_each(|n| n.store(0, SeqCst));
    SCARCE.store(false, Relaxed);
    TIGHT.store(u64::MAX, Relaxed);
}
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
    // (the indexes alone may take three quarters)
    let least = machine() / 8;
    let scarce = || own() + least > machine();
    if scarce() {
        crate::network::net::trim();
        crate::storage::log::let_go();
    }
    SCARCE.store(scarce(), Relaxed);
}
/// Looks again whether memory is still scarce: maybe nobody takes any now.
pub fn relief() {
    if scarce() {
        SCARCE.store(own() + machine() / 8 > machine(), Relaxed);
    }
    if TIGHT.load(Relaxed) != u64::MAX && crate::base::sys::data_room().is_none_or(|n| n > machine() / 16 * 3) {
        TIGHT.store(u64::MAX, Relaxed);
    }
}
/// The least that this process's control group or one above it allows, such as a systemd service's.
fn limit() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        groups.lines().flat_map(limits_of).filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse().ok()).min().unwrap_or(u64::MAX)
    })
}
/// The files with the memory limits for a line of /proc/self/cgroup: number, kinds, path.
fn limits_of(line: &str) -> Vec<String> {
    let mut f = line.splitn(3, ':').skip(1);
    let (Some(kinds), Some(path)) = (f.next(), f.next()) else { return vec![] };
    let (root, file) = match kinds {
        "" => ("/sys/fs/cgroup", "memory.max"),
        k if k.split(',').any(|k| k == "memory") => ("/sys/fs/cgroup/memory", "memory.limit_in_bytes"),
        _ => return vec![],
    };
    std::path::Path::new(path).ancestors().map(|p| format!("{root}{}/{file}", p.display().to_string().trim_end_matches('/'))).collect()
}
/// What all commands together may hold: a third of the memory, or half of what the indexes leave if that is less. The indexes
/// may have gone beyond their limit, so a little is there in any case.
fn most() -> usize {
    let all = machine() as usize;
    (all / 3).min(spare() / 2).max(all / 32)
}
/// What each stage that can go to disk may hold now: an equal part of what the others leave. A quarter stays free, because
/// a stage only notices at its next document that its part has become smaller.
pub fn part() -> usize {
    part_of(most(), HELD.load(Relaxed), SHARED.load(Relaxed), SHARERS.load(Relaxed))
}
fn part_of(most: usize, held: usize, shared: usize, sharers: usize) -> usize {
    // the numbers are read one after the other, so they may not fit together for a moment
    let free = most.saturating_sub(held.saturating_sub(shared));
    let part = free / 4 * 3 / sharers.max(1);
    // others have not given back yet what is no longer theirs
    let part = if held > most { part / 2 } else { part };
    part.max(LEAST)
}
/// Whether a stage can go to disk.
#[derive(Default, PartialEq, Clone, Copy)]
enum Way {
    #[default]
    No,
    /// It can, but holds too little to count.
    Can,
    /// It is one of SHARERS.
    Shares,
    /// It counts what a client has sent.
    Input,
}
/// What all indexes and lookup tables hold.
static INDEXED: AtomicUsize = AtomicUsize::new(0);
/// What they may hold, in bytes. 0: not decided yet.
static MOST_INDEXED: AtomicU64 = AtomicU64::new(0);
/// What they may hold at most because the limit of the process on its data (RLIMIT_DATA) is near. That counts the stacks of all threads
/// in full, and what the allocator keeps, so it can be reached long before the indexes have what they may. u64::MAX: it is not near.
/// It is a size and not a flag, as the allocator does not hand back what goes: after deletes there is room again within what it has.
static TIGHT: AtomicU64 = AtomicU64::new(u64::MAX);
/// By how much the indexes have grown since someone looked at that limit.
static GROWN: AtomicUsize = AtomicUsize::new(0);
fn grew(n: usize) {
    if GROWN.fetch_add(n, Relaxed) + n >= 1 << 20 {
        GROWN.store(0, Relaxed);
        look_at_limit();
    }
}
#[cold]
fn look_at_limit() {
    // as much stays free as for `measure`
    if crate::base::sys::data_room().is_some_and(|n| n < machine() / 8) {
        TIGHT.fetch_min(INDEXED.load(Relaxed) as u64, Relaxed);
    }
}
/// Is there room below that limit for the stack of one more thread that others can do without? Some stays for the indexes beside
/// what they leave free: else clients that write at once would take it all with their stacks.
pub fn room_for_thread() -> bool {
    crate::base::sys::data_room().is_none_or(|n| n >= machine() / 8 + (machine() / 8).min(32 << 20))
}
/// Sets how much memory indexes may take before documents that need more are refused. 0: any amount.
pub fn limit_indexes(bytes: u64) {
    MOST_INDEXED.store(if bytes == 0 { u64::MAX } else { bytes }, Relaxed);
}
/// Bytes held by indexes and lookup tables, and how many they may hold. They are built again at every start, so what has
/// grown beyond the memory there is would keep the server from starting.
pub fn indexed() -> (u64, u64) {
    let most = match MOST_INDEXED.load(Relaxed) {
        0 => {
            // what the server needs besides does not shrink with the machine
            let n = (machine() / 4 * 3).min(machine().saturating_sub(128 << 20)).max(machine() / 2);
            MOST_INDEXED.store(n, Relaxed);
            n
        }
        n => n,
    };
    // (whoever turned the limit off wants none)
    let most = if most == u64::MAX { most } else { most.min(TIGHT.load(Relaxed)) };
    (INDEXED.load(Relaxed) as u64, most)
}
/// Memory that neither indexes nor columns take yet.
pub fn spare() -> usize {
    machine().saturating_sub(indexed().0 + crate::storage::cols::used()) as usize
}
/// Has the process nearly all of the memory it may have?
pub fn scarce() -> bool {
    SCARCE.load(Relaxed)
}
#[inline]
pub fn crowded() -> bool {
    let (n, most) = indexed();
    n >= most
}
/// Refuses what would make the indexes grow once they take all the memory they may.
#[inline]
pub fn grow() -> Res<()> {
    if crowded() { no_room() } else { Ok(()) }
}
/// The same for a document that brings a great many keys: is there room for n bytes of them, here and until they are in the indexes?
pub fn grow_much(n: usize) -> Res<()> {
    let (have, most) = indexed();
    if have + n as u64 >= most || took(n) { no_room() } else { Ok(()) }
}
#[cold]
fn no_room() -> Res<()> {
    let (n, most) = indexed();
    let more = if most == TIGHT.load(Relaxed) { "give the process more memory: its limit (RLIMIT_DATA, ulimit -d) is nearly reached" } else { "start the server with a higher --memoryLimit" };
    err(EXCEEDED_MEMORY_LIMIT, format!("The indexes take {} MB of memory, and the limit is {} MB: delete indexes or a large part of the documents, or {more}", n >> 20, most >> 20))
}
/// The most that INDEXED was since memory was last handed back because of it, and what it was a second ago.
static PEAK: AtomicUsize = AtomicUsize::new(0);
static BEFORE: AtomicUsize = AtomicUsize::new(0);
/// Hands back to the system what indexes held, which the allocator would keep: once a large part of them has gone, and no more goes
/// at the moment. Called once a second.
pub fn shrunk() {
    let n = INDEXED.load(Relaxed);
    let peak = PEAK.fetch_max(n, Relaxed).max(n);
    if BEFORE.swap(n, Relaxed).saturating_sub(n) <= peak / 256 && peak - n > (4 << 20).max(peak / 8) {
        PEAK.store(n, Relaxed);
        crate::network::net::trim();
    }
}
/// The part of INDEXED that one index or table has reported.
#[derive(Default)]
pub struct Share(usize);
impl Share {
    /// Reports what it holds now, unless that has hardly changed: all threads count in one place.
    #[inline]
    pub fn now(&mut self, n: usize) {
        if n.abs_diff(self.0) >= 1 << 14 {
            self.set(n);
        }
    }
    fn set(&mut self, n: usize) {
        if n > self.0 {
            INDEXED.fetch_add(n - self.0, Relaxed);
            grew(n - self.0);
        } else {
            INDEXED.fetch_sub(self.0 - n, Relaxed);
        }
        self.0 = n;
    }
}
impl Drop for Share {
    fn drop(&mut self) {
        freed(self.0);
        self.set(0);
    }
}
thread_local! {
    /// What this thread has reported by all of its `Mem`, less what it gave back.
    static HERE: Cell<isize> = const { Cell::new(0) };
}
/// By how much this grows during a command is what the command leaves behind: its cursor.
pub fn mine() -> isize {
    HERE.get()
}
/// Memory held by a part of a command, given back when it goes.
#[derive(Default)]
pub struct Mem(usize, isize, Way);
impl Mem {
    /// Its owner asks `full` after each document and goes to disk when told to. Nobody else may call this.
    #[inline]
    pub fn share(&mut self) {
        if self.2 == Way::No {
            self.2 = Way::Can;
        }
    }
    /// Its owner has all it needs and cannot give anything back until it is done, so others have to do with the rest.
    pub fn settle(&mut self) {
        if self.2 == Way::Shares {
            SHARED.fetch_sub(self.0, Relaxed);
            SHARERS.fetch_sub(1, Relaxed);
        }
        self.2 = Way::No;
    }
    /// Is it time to go to disk? That is so at `most` bytes, and earlier while other large commands need memory too.
    #[inline]
    pub fn full(&mut self, most: usize) -> bool {
        self.0 > most.min(LEAST) && self.2 != Way::No && self.over(most)
    }
    fn over(&mut self, most: usize) -> bool {
        self.0 > self.part().min(most)
    }
    /// The same as a number, for what decides once how much it takes. From here on the others have less.
    pub fn part(&mut self) -> usize {
        if self.2 != Way::Shares {
            self.2 = Way::Shares;
            SHARERS.fetch_add(1, Relaxed);
            SHARED.fetch_add(self.0, Relaxed);
        }
        part()
    }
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
    /// Memory counted so far, but for the last small changes.
    #[inline]
    pub fn held(&self) -> usize {
        self.0
    }
    pub fn add(&mut self, n: usize) -> Res<()> {
        self.set(self.0 + n)
    }
    /// Counts what a client has sent. Is there room for more than this?
    pub fn input(&mut self, n: usize) -> bool {
        if n == self.0 {
            return true;
        }
        HERE.set(HERE.get() + n as isize - self.0 as isize);
        let all = if n > self.0 { HELD.fetch_add(n - self.0, Relaxed) + n - self.0 } else { HELD.fetch_sub(self.0 - n, Relaxed) };
        self.2 = Way::Input;
        let old = self.0;
        let grew = n > self.0;
        if grew { INPUT.fetch_add(n - self.0, Relaxed) } else { INPUT.fetch_sub(self.0 - n, Relaxed) };
        self.0 = n;
        // what the commands themselves hold is limited elsewhere, and goes when they are done
        if !grew || n <= 1 << 16 {
            return true;
        }
        if n > 1 << 20 && took(n - old) {
            return false;
        }
        let free = spare().saturating_sub(32 << 20).max(16 << 20);
        !(all > free / 2 && INPUT.load(Relaxed) > free / 4)
    }
    pub fn set(&mut self, n: usize) -> Res<()> {
        let more = n.saturating_sub(self.0);
        HERE.set(HERE.get() + n as isize - self.0 as isize);
        let all = if n > self.0 { HELD.fetch_add(n - self.0, Relaxed) + n - self.0 } else { HELD.fetch_sub(self.0 - n, Relaxed) };
        let grew = n > self.0;
        if self.2 == Way::Shares {
            if grew { SHARED.fetch_add(n - self.0, Relaxed) } else { SHARED.fetch_sub(self.0 - n, Relaxed) };
        }
        self.0 = n;
        if grew && n > MUCH {
            WAS_BIG.store(true, Relaxed);
        }
        if grew {
            holds(n)?;
        }
        let scarce = more > 0 && took(more);
        // what can go to disk does that instead of failing
        if grew && n > 1 << 20 && (scarce || all > most()) && self.2 == Way::No {
            return err(MEMORY, FULL);
        }
        Ok(())
    }
}
impl Drop for Mem {
    fn drop(&mut self) {
        if self.2 == Way::Input {
            INPUT.fetch_sub(self.0, Relaxed);
        }
        self.settle();
        HERE.set(HERE.get() - self.0 as isize);
        HELD.fetch_sub(self.0, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Long lists always move, shorter ones only where other clients use the thread too, and nothing moves in the pool.
    #[test]
    fn lists_move_out_of_the_way_of_others() {
        let moves = |n| listed(n, 100, 1000).is_err();
        MOVABLE.set(true);
        from(1);
        assert!(!moves(99) && moves(100) && moves(1001));
        (0..OWN).for_each(|_| from(1));
        assert!(!moves(100) && !moves(1000) && moves(1001));
        from(2);
        assert!(moves(100));
        taken(true);
        assert!(!moves(100) && moves(1001));
        taken(false);
        // several clients that send only such lists, and then one that sends something else
        std::thread::sleep(LISTS);
        from(1);
        assert!(!moves(100) && moves(1001));
        from(2);
        assert!(!moves(100));
        from(3);
        from(1);
        assert!(moves(100));
        from_app(false);
        assert!(!moves(100));
        from_app(true);
        assert!(moves(100));
        MOVABLE.set(false);
        assert!(!moves(100) && !moves(1001));
    }
    #[test]
    fn finds_the_limits_of_its_groups() {
        assert_eq!(limits_of("0::/a.slice/b.service"), ["/sys/fs/cgroup/a.slice/b.service/memory.max", "/sys/fs/cgroup/a.slice/memory.max", "/sys/fs/cgroup/memory.max"]);
        assert_eq!(limits_of("4:cpu,memory:/x"), ["/sys/fs/cgroup/memory/x/memory.limit_in_bytes", "/sys/fs/cgroup/memory/memory.limit_in_bytes"]);
        assert!(limits_of("3:cpuset:/x").is_empty() && limits_of("").is_empty());
        assert!(free() > 0);
    }
    #[test]
    fn parts_shrink() {
        let (mb, most) = (1 << 20, 1200 << 20);
        assert_eq!(part_of(most, 0, 0, 0), 900 * mb);
        assert_eq!(part_of(most, 100 * mb, 100 * mb, 1), 900 * mb);
        assert_eq!(part_of(most, 600 * mb, 600 * mb, 3), 300 * mb);
        // what cannot go to disk comes off first
        assert_eq!(part_of(most, 1000 * mb, 600 * mb, 2), 300 * mb);
        // too much is in use, so all give back more
        assert_eq!(part_of(most, 1300 * mb, 1300 * mb, 3), 150 * mb);
        assert_eq!(part_of(most, 1300 * mb, 0, 3), LEAST);
        // so many that an equal part is below LEAST, also the lower one of tiny-segments
        assert_eq!(part_of(most, 0, 10, 10_000), LEAST);
    }
}
