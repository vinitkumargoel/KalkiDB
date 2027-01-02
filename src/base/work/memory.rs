//! Memory: what commands and indexes hold, and what there is. It has a limit per stage and one for all commands together.
//!
//! Most of this is counted for the whole process, as its memory is: the databases of an application share it.
use super::{look, now, stop};
use crate::base::err::*;
use crate::base::{sys, waits};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

pub(super) const MEMORY: i32 = 292;
pub(super) const FULL: &str = "The server has too little memory left for this operation; try again when fewer large ones are running.";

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
        drop(BULKY.1.wait_timeout(n, Duration::from_millis(100)).unwrap());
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
/// Largest text an expression may make on its way to a result.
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
/// The same when all of them together have too much.
const FLOOR: usize = LEAST / 8;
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
    if (took(n) && n > 1 << 20 || all > most() && !relieved()) && now(|c| c.capped.get()) {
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
    if now(|c| c.capped.get()) {
        now(|c| c.kept.set(c.kept.get() + n));
        value(n);
    }
}
pub fn room(n: usize) -> Res<()> {
    if n > MAX_VALUE { err(13548, format!("BufBuilder attempted to grow() to {n} bytes, past the 64MB limit.")) } else { Ok(()) }
}
/// May a document or an array have n bytes inside a pipeline? Only what leaves it has the limit of a document. Until then the memory
/// decides, as for all else that a stage holds. To be asked while it grows.
#[inline]
pub fn large(n: usize) -> Res<()> {
    if n > MAX_VALUE { very_large(n) } else { Ok(()) }
}
#[cold]
fn very_large(n: usize) -> Res<()> {
    /// So much may come between two looks at the memory.
    const STEP: usize = 4 << 20;
    thread_local! {
        static LOOKED: Cell<usize> = const { Cell::new(0) };
    }
    holds(n)?;
    if n.abs_diff(LOOKED.get()) >= STEP {
        LOOKED.set(n);
        fits(2 * STEP)?;
    }
    Ok(())
}
/// May one stage hold this much?
pub fn holds(n: usize) -> Res<()> {
    if n > MAX_STAGE { err(QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED, format!("Exceeded memory limit of {MAX_STAGE} bytes, and writing to disk is not supported.")) } else { Ok(()) }
}
/// Memory this process can count on: the machine's, or its container's when that is less.
pub fn machine() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| {
        let all = sys::memory();
        let group = ["/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"];
        group.iter().filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse::<u64>().ok()).fold(all.min(limit()), u64::min)
    })
}
/// Memory of its own that this process has, in bytes: without the pages of files, which the system takes back when it needs them.
fn own() -> u64 {
    beside_unpacked() + UNPACKED.load(Relaxed) as u64
}
/// The same without the unpacked blocks of compressed data files.
pub fn beside_unpacked() -> u64 {
    sys::own_memory() + WINDOW.load(Relaxed) as u64
}
/// Would less than `least` be left for this process with n bytes more? That goes by what it really has, and by its limit on data if it has one
/// (RLIMIT_DATA), which counts more: the stacks of all threads in full, and what the allocator keeps. What is beyond that limit isn't to be had at all.
/// Half of `least` is enough there: the threads alone may come near the rest, see room_for_thread, and with those nothing is wrong yet.
fn short_of(n: u64, least: u64) -> bool {
    own() + n + least > machine() || crate::base::sys::data_room().is_some_and(|room| room < n + least / 2)
}
/// What of a limit on data is gone without holding anything: reserved stacks, and what the allocator keeps. With a low limit that can be more than half.
static RESERVED: AtomicU64 = AtomicU64::new(0);
fn see_reserved() {
    if let Some(room) = crate::base::sys::data_room() {
        RESERVED.store(machine().saturating_sub(room).saturating_sub(own()), Relaxed);
    }
}
/// What machine() has for data.
fn usable() -> u64 {
    machine() - RESERVED.load(Relaxed).min(machine() / 8 * 7)
}
/// Is there room for n bytes that are needed at once?
pub fn fits(n: usize) -> Res<()> {
    let full = || short_of(n as u64, machine() / 16);
    if full() {
        trim();
        let_go();
        if full() {
            return err(MEMORY, FULL);
        }
    }
    Ok(())
}
/// Memory that is left for this process now: what the system can hand out, and what machine() has beside what is in use here.
pub fn free() -> u64 {
    machine().saturating_sub(own()).min(sys::free_memory().unwrap_or(u64::MAX)).min(crate::base::sys::data_room().unwrap_or(u64::MAX))
}
/// What was counted falls short of what is used: the allocator keeps some of what others have given back, and small pieces cost more than
/// their size. So whenever this much more has been taken, a 64th of the machine, look at what the process really has.
static TAKEN: AtomicUsize = AtomicUsize::new(0);
/// The process has nearly all of the memory it may have.
static SCARCE: AtomicBool = AtomicBool::new(false);
/// Bytes of the blocks of compressed data files that are unpacked. The storage counts them here.
static UNPACKED: AtomicUsize = AtomicUsize::new(0);
/// Counts them as they come and go.
pub fn unpacked(more: isize) {
    count(&UNPACKED, more);
}
/// Bytes of the log's window, which the system counts as a file's too, though there is no disk that they could go to.
static WINDOW: AtomicUsize = AtomicUsize::new(0);
/// Counts them as they come and go.
pub fn window(more: isize) {
    count(&WINDOW, more);
}
/// What all columns hold.
static COLUMNS: AtomicUsize = AtomicUsize::new(0);
/// Counts it as they grow and go.
pub fn columns(more: isize) {
    count(&COLUMNS, more);
}
pub fn in_columns() -> u64 {
    COLUMNS.load(Relaxed) as u64
}
fn count(n: &AtomicUsize, more: isize) {
    // (wraps round, which takes something off when `more` is negative)
    n.fetch_add(more as usize, Relaxed);
}
/// Lets go of memory that can be had again. For all databases of the process: whoever keeps such memory sets it, once.
static LET_GO: OnceLock<fn()> = OnceLock::new();
pub fn on_shortage(f: fn()) {
    _ = LET_GO.set(f);
}
fn let_go() {
    LET_GO.get().iter().for_each(|f| f());
}
/// Gives memory that big queries used back to the system.
pub fn trim() {
    let _work = waits::work(waits::Work::Trim);
    sys::trim_memory();
}
/// After a fork: what was open in the other process does not count in the new one.
#[cfg(feature = "embed")]
pub(super) fn uncounted() {
    [&HELD, &INPUT, &SHARERS, &SHARED, &TAKEN, &INDEXED, &GROWN, &COLUMNS, &PEAK, &BEFORE].iter().for_each(|n| n.store(0, SeqCst));
    RESERVED.store(0, Relaxed);
    crate::base::fork::renew(&BULKY.0, 0);
    *BULKY.0.lock().unwrap() = 0;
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
    let scarce = || short_of(0, least);
    if scarce() {
        trim();
        let_go();
    }
    SCARCE.store(scarce(), Relaxed);
    see_reserved();
}
/// Looks again whether memory is still scarce: maybe nobody takes any now.
pub fn relief() {
    see_reserved();
    if scarce() {
        SCARCE.store(short_of(0, machine() / 8), Relaxed);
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
        groups.lines().flat_map(|l| limits_of(l, "memory", "memory.max", "memory.limit_in_bytes")).filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse().ok()).min().unwrap_or(u64::MAX)
    })
}
/// How many threads and processes this one may have, with all of its group, if that is limited there.
pub fn threads() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let here = ["/sys/fs/cgroup/pids.max", "/sys/fs/cgroup/pids/pids.max"].map(String::from);
        groups.lines().flat_map(|l| limits_of(l, "pids", "pids.max", "pids.max")).chain(here).filter_map(|f| std::fs::read_to_string(f).ok()?.trim().parse().ok()).min().unwrap_or(usize::MAX)
    })
}
/// The files with the limits of this kind for a line of /proc/self/cgroup: number, kinds, path. `new`, `old`: what they are called in both versions.
fn limits_of(line: &str, kind: &str, new: &str, old: &str) -> Vec<String> {
    let mut f = line.splitn(3, ':').skip(1);
    let (Some(kinds), Some(path)) = (f.next(), f.next()) else { return vec![] };
    let (root, file) = match kinds {
        "" => ("/sys/fs/cgroup".into(), new),
        k if k.split(',').any(|k| k == kind) => (format!("/sys/fs/cgroup/{kind}"), old),
        _ => return vec![],
    };
    std::path::Path::new(path).ancestors().map(|p| format!("{root}{}/{file}", p.display().to_string().trim_end_matches('/'))).collect()
}
/// What all commands together may hold: a third of the memory, or half of what the indexes leave if that is less. The indexes
/// may have gone beyond their limit, so a little is there in any case.
fn most() -> usize {
    let all = usable() as usize;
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
    part.max((most / sharers.max(1)).clamp(FLOOR, LEAST))
}
/// Do the stages together hold so much that each has to do with less than LEAST?
fn tight() -> bool {
    scarce() || HELD.load(Relaxed) > most()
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
    crate::base::sys::data_room().is_none_or(|n| n >= beside_threads())
}
fn beside_threads() -> u64 {
    machine() / 8 + (machine() / 8).min(32 << 20)
}
/// How many such threads there is room for. Whoever gives out places that cost a thread goes by this too: else one who takes many has all the
/// stacks there can be long before he has his part of the places, and nobody else gets any.
pub fn threads_to_come() -> usize {
    stacks(beside_threads()).min(threads_left(threads() / 4))
}
/// The same for what is over soon, as an answer to a request is: with what otherwise stays free for the indexes.
pub fn threads_at_most() -> usize {
    stacks(0).min(threads_left(0))
}
fn stacks(beside: u64) -> usize {
    [sys::data_room(), sys::commit_room()].into_iter().flatten().min().map_or(usize::MAX, |n| (n.saturating_sub(beside) / crate::base::threads::STACK as u64) as usize)
}
/// How many more there may be by number, with so many left to others.
fn threads_left(beside: usize) -> usize {
    match threads() {
        usize::MAX => usize::MAX,
        n => n.saturating_sub(beside).saturating_sub(sys::threads().max(0) as usize),
    }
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
    usable().saturating_sub(indexed().0 + in_columns()) as usize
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
        trim();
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
/// What cursors hold that wait for their clients.
static IDLE: AtomicUsize = AtomicUsize::new(0);
/// The part of one such cursor.
#[derive(Default)]
pub struct Idle(usize);
impl Idle {
    /// So much more or less than before.
    pub fn grow(&mut self, n: isize) {
        let new = self.0.saturating_add_signed(n);
        count(&IDLE, new as isize - self.0 as isize);
        self.0 = new;
    }
    pub fn size(&self) -> usize {
        self.0
    }
}
impl Drop for Idle {
    fn drop(&mut self) {
        IDLE.fetch_sub(self.0, Relaxed);
    }
}
/// How much of that is beyond what may stay, which is half of what commands may hold.
pub fn idle_too_much() -> usize {
    IDLE.load(Relaxed).saturating_sub(most() / 2)
}
/// Ends idle cursors on a thread of its own, until they are within what may stay. The server sets it.
static END_IDLE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
pub fn on_crowd(f: impl Fn() + Send + Sync + 'static) {
    _ = END_IDLE.set(Box::new(f));
}
/// A command is about to fail for lack of memory. Is there enough once cursors that nobody reads have gone? They may be ended when they
/// have more than their half, and not before somebody needs it.
#[cold]
fn relieved() -> bool {
    let Some(end) = END_IDLE.get().filter(|_| idle_too_much() > 0) else { return false };
    end();
    // what they hold may wait for a lock of this very command, so there has to be an end to it
    for _ in 0..100 {
        if HELD.load(Relaxed) <= most() {
            return !scarce();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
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
        self.0 > most.min(FLOOR) && self.2 != Way::No && (self.0 > most.min(LEAST) || tight()) && self.over(most)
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
        if !grew {
            return true;
        }
        if n > 1 << 20 && took(n - old) {
            return false;
        }
        let free = spare().saturating_sub(32 << 20).max(16 << 20);
        // the short ones may come beside the long ones, which are what fills this as a rule
        !(all > free / 2 && INPUT.load(Relaxed) > if n <= 1 << 16 { free / 16 * 5 } else { free / 4 })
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
        // (a command may hold much in many small parts)
        if grew && (n > MUCH || HERE.get() > MUCH as isize) {
            WAS_BIG.store(true, Relaxed);
        }
        if grew {
            holds(n)?;
        }
        let scarce = more > 0 && took(more);
        // what can go to disk does that instead of failing
        if grew && n > 1 << 20 && (scarce || all > most()) && self.2 == Way::No && !relieved() {
            return err(MEMORY, FULL);
        }
        // but a command with a great many of them holds too much all the same
        if grew && HERE.get() > LEAST as isize && matches!(self.2, Way::Can | Way::Shares) && (scarce && all > most() / 2 || all > most() / 2 * 3) && !relieved() {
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
    #[test]
    fn finds_the_limits_of_its_groups() {
        let limits_of = |l| limits_of(l, "memory", "memory.max", "memory.limit_in_bytes");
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
        // so many that an equal part is below LEAST
        assert_eq!(part_of(most, 0, 10, 100_000), FLOOR);
    }
}
