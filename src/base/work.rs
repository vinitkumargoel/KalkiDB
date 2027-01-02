//! Limits on what one command may use. Loops whose length a client controls report their work here, so that a command can
//! move off a network thread, run out of time, be killed, or end when its client has left. work/memory.rs has the other limit,
//! which is offered here too, since a command that takes too much ends in the same way.
mod memory;

use crate::base::err::*;
use crate::base::fail;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};
#[cfg(not(feature = "embed"))]
pub use memory::limit_indexes;
pub use memory::{threads,
    Bulky, Idle, MAX_VALUE, Mem, Share, beside_unpacked, bulky, columns, crowded, fits, free, freed, grow, grow_much, handed, holds, idle_too_much, in_columns, indexed, keep, large, machine, mine, on_crowd, on_shortage, part, relief, room, room_for_thread, scarce, shrunk, spare, threads_at_most, threads_to_come, trim, unpacked, value, value_gone, was_big, window,
};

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

/// What one command may still do and what it has done. `begin` starts it and `end` ends it.
struct Command {
    /// Units left until the next look at the clock.
    left: Cell<i64>,
    /// Units given out so far, those in `left` included.
    given: Cell<i64>,
    /// Why the command has to stop; 0 while it may go on.
    stop: Cell<i32>,
    /// Index keys the command has added and removed.
    keyed: Cell<[i64; 2]>,
    /// The command is on a network thread and has changed nothing yet.
    movable: Cell<bool>,
    /// While it can move, it does not wait for locks.
    hasty: Cell<bool>,
    /// The command makes one change at most.
    lone: Cell<bool>,
    /// The command asks for MongoDB's stable API only.
    strict: Cell<bool>,
    /// It ends when it takes too much memory. Work that has to be finished does not.
    capped: Cell<bool>,
    /// The command read a view that may show something else each time.
    varies: Cell<bool>,
    /// It is counted in ROUND.
    rounds: Cell<bool>,
    /// Memory that the command keeps until it is over and counts all at once.
    kept: Cell<usize>,
}
/// What a thread knows beyond the command that it runs.
struct Host {
    /// What commands may spend here while they can move.
    most: Cell<i64>,
    /// The number of the collection whose lock the last command could not wait for.
    held_up: Cell<u32>,
    /// What this network thread has saved up, and when that was last worked out.
    savings: Cell<(i64, Option<Instant>)>,
    /// The connection whose command this network thread had last, and how many of its commands came one after the other.
    last: Cell<(usize, u32)>,
    /// The last command was a long list. Another kind has come since the one before, and when that was last noticed.
    listed: Cell<bool>,
    others: Cell<bool>,
    noticed: Cell<Option<Instant>>,
    /// How often something was worked out that may be different the next time.
    chances: Cell<u64>,
    /// When the command that runs next came, if it has waited for a thread.
    since: Cell<Option<Instant>>,
    /// This thread has written to the log since the last question.
    wrote: Cell<bool>,
    /// Changes that this thread has added to the log which the members of a set share.
    changes: Cell<u32>,
    /// The command that is to move to the pool shows or ends others.
    urgent: Cell<bool>,
    /// The collection for which the running command has one of the pool's places.
    place: Cell<u32>,
}
// These belong to a thread because every loop asks for them, down to those that know nothing of commands: handing them through
// would cost more than looking. The first two have no destructor and begin with constants, so that a look is a single access.
thread_local! {
    static COMMAND: Command = const {
        Command {
            left: Cell::new(0),
            given: Cell::new(0),
            stop: Cell::new(0),
            keyed: Cell::new([0; 2]),
            movable: Cell::new(false),
            hasty: Cell::new(false),
            lone: Cell::new(false),
            strict: Cell::new(false),
            capped: Cell::new(false),
            varies: Cell::new(false),
            rounds: Cell::new(false),
            kept: Cell::new(0),
        }
    };
    static HOST: Host = const {
        Host {
            most: Cell::new(QUICK),
            held_up: Cell::new(0),
            savings: Cell::new((SAVED, None)),
            last: Cell::new((usize::MAX, 0)),
            listed: Cell::new(false),
            others: Cell::new(true),
            noticed: Cell::new(None),
            chances: Cell::new(0),
            since: Cell::new(None),
            wrote: Cell::new(false),
            changes: Cell::new(0),
            urgent: Cell::new(false),
            place: Cell::new(0),
        }
    };
    /// When the command ends at the latest, and flags that end it.
    static ENDS: RefCell<Ends> = const { RefCell::new((None, vec![])) };
    /// Counts the commands this thread has started, from a number of the thread's own.
    static SERIAL: Cell<u64> = Cell::new(THREADS.fetch_add(1 << 40, Relaxed));
}
#[inline]
fn now<T>(f: impl FnOnce(&Command) -> T) -> T {
    COMMAND.with(f)
}
#[inline]
fn here<T>(f: impl FnOnce(&Host) -> T) -> T {
    HOST.with(f)
}
#[inline]
pub fn wrote() {
    here(|h| h.wrote.set(true));
}
/// This thread added a change of data to the log that the members of a set share. A note that changes none is not counted: a read may
/// need one, to be sure of the time.
pub fn changed() {
    here(|h| h.changes.set(h.changes.get().wrapping_add(1)));
}
/// How many it has added so far. (How far the log has got says nothing about one thread: others add to it as well.)
pub fn changes() -> u32 {
    here(|h| h.changes.get())
}
pub fn has_written() -> bool {
    here(|h| h.wrote.replace(false))
}
/// Time limits of the commands that follow count from then.
pub fn since(t: Option<Instant>) {
    here(|h| h.since.set(t));
}
pub fn came() -> Instant {
    here(|h| h.since.get()).unwrap_or_else(Instant::now)
}
/// Says whether the command has to get a thread even when others have taken all.
pub fn urgent(yes: bool) {
    here(|h| h.urgent.set(yes));
}
pub fn is_urgent() -> bool {
    here(|h| h.urgent.get())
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
    if now(|c| c.strict.get()) { err(API_STRICT_ERROR, format!("{name} is not allowed with 'apiStrict: true' in API Version 1")) } else { Ok(()) }
}
pub fn strict() -> bool {
    now(|c| c.strict.get())
}
pub fn set_strict(on: bool) {
    now(|c| c.strict.set(on));
}
pub fn varied() -> bool {
    now(|c| c.varies.get())
}
pub fn vary() {
    now(|c| c.varies.set(true));
    chance();
}
thread_local! {
    /// Where the running command has met a damaged record, plus one. For each thread, because a command runs on one and takes over what its helpers
    /// have found (crew.rs). hurt() clears it.
    static HURT: Cell<u64> = const { Cell::new(0) };
}
/// The running command has read a damaged record at this offset of the log, so that nobody may see what comes of it.
#[cold]
pub fn met_hurt(off: u64) {
    HURT.set(off + 1);
}
/// Has this thread met a damaged record since it was last asked? And where?
pub fn hurt() -> Option<u64> {
    HURT.take().checked_sub(1)
}
thread_local! {
    /// What this thread reads is stored elsewhere under a checksum of its own, or tells what may be deleted.
    static CAREFUL: Cell<bool> = const { Cell::new(false) };
}
#[inline]
pub fn careful() -> bool {
    CAREFUL.get()
}
/// Every document that this thread reads is compared with its checksum while this lives, also in files that have been checked before.
#[must_use]
pub struct Careful(bool);
impl Careful {
    pub fn on() -> Careful {
        Careful::is(true)
    }
    /// For a thread that helps one that is, or a command that goes on.
    pub fn is(yes: bool) -> Careful {
        Careful(CAREFUL.replace(yes))
    }
}
impl Drop for Careful {
    fn drop(&mut self) {
        CAREFUL.set(self.0);
    }
}
/// From here on the running command is careful until it ends.
pub fn be_careful() {
    CAREFUL.set(true);
}
/// An error if it has, for whoever is about to store what comes of what this thread has read: that would get a checksum of its own, go to all
/// members, and pass for intact from then on.
pub fn intact() -> Res<()> {
    match HURT.get() {
        0 => Ok(()),
        _ => err(DAMAGED, "a document that was read is damaged, so nothing is made of it"),
    }
}
thread_local! {
    /// What the running change takes away was named by its _id, or is all there is, so nothing that is damaged has told to take it.
    static NAMED: Cell<bool> = const { Cell::new(false) };
}
pub fn named() -> bool {
    NAMED.get()
}
/// While this lives, damaged documents may go: whoever deletes or replaces them has named them by what is not damaged.
#[must_use]
pub struct Named(bool);
impl Named {
    pub fn is(yes: bool) -> Named {
        Named(NAMED.replace(yes))
    }
}
impl Drop for Named {
    fn drop(&mut self) {
        NAMED.set(self.0);
    }
}
type Ends = (Option<Instant>, Vec<Arc<AtomicBool>>);

/// Starts the account of a command. Any of the flags ends it early.
pub fn begin(movable: bool, deadline: Option<Instant>, flags: Vec<Arc<AtomicBool>>) {
    end();
    let n = if movable { SLICE.min(here(|h| h.most.get())) } else { SLICE };
    now(|c| {
        // (names all, so that none is forgotten)
        let Command { left, given, stop, keyed, movable: moves, hasty, lone, strict, capped, varies, rounds: _, kept: _ } = c;
        left.set(n);
        given.set(n);
        stop.set(0);
        keyed.set([0; 2]);
        moves.set(movable);
        [hasty, lone, strict, capped, varies].iter().for_each(|x| x.set(false));
    });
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
    if now(|c| c.rounds.replace(false)) {
        ROUND.fetch_sub(1, SeqCst);
    }
    crate::base::turns::leave();
    let kept = now(|c| c.kept.replace(0));
    if kept > 0 {
        memory::value_gone(kept);
    }
}
/// The command that just began may be ended for the memory it takes.
pub fn capped() {
    now(|c| c.capped.set(true));
}
/// Counts index keys that came and went.
#[inline]
pub fn keyed(new: usize, gone: usize) {
    now(|c| {
        let [a, b] = c.keyed.get();
        c.keyed.set([a + new as i64, b + gone as i64]);
    });
}
/// How many keys came and went since the last call.
pub fn keys() -> [i64; 2] {
    now(|c| c.keyed.replace([0; 2]))
}
/// Runs a command that gives up early, and makes one change at most.
#[cfg(feature = "embed")]
pub fn briefly<T>(f: impl FnOnce() -> T) -> T {
    here(|h| h.most.set(BRIEF));
    let r = f();
    here(|h| h.most.set(QUICK));
    r
}
/// Settles what the next command may spend on this network thread. `alone`: it has only one client, whom nobody waits for.
#[inline]
pub fn allow(alone: bool) {
    here(|h| {
        h.held_up.set(0);
        let (mut have, at) = h.savings.get();
        if alone || have >= SAVED {
            return h.most.set(QUICK);
        }
        let now = Instant::now();
        have = (have + at.map_or(0, |t| (now - t).as_micros().min(1 << 30) as i64 * REFILL)).min(SAVED);
        h.savings.set((have, Some(now)));
        h.most.set(have.clamp(FLOOR, QUICK));
    });
}
/// Takes note of whose command is next on this network thread.
#[inline]
pub fn from(conn: usize) {
    here(|h| {
        let (last, n) = h.last.get();
        h.last.set((conn, if last == conn { n.saturating_add(1) } else { 0 }));
        if !h.listed.replace(false) {
            h.others.set(true);
        }
    });
}
/// The same for a thread of an application, which waits for the command alone, unless `quick`: then it has other things to do.
#[inline]
#[cfg(any(test, feature = "embed"))]
pub fn from_app(quick: bool) {
    here(|h| {
        h.last.set((0, if quick { 0 } else { OWN }));
        h.others.set(true);
    });
}
/// Notes a long list. Have there been only such for a while?
fn only_lists() -> bool {
    let now = Instant::now();
    here(|h| {
        h.listed.set(true);
        if h.others.replace(false) {
            h.noticed.set(Some(now));
        }
        h.noticed.get().is_some_and(|t| now - t >= LISTS)
    })
}
/// A list of `n` changes, which cannot move once it has begun, moves now if it would keep others on this network thread waiting:
/// from `most` on. One client that writes while the others say nothing would only lose by that, and so would several that all send
/// such lists: theirs stay up to `long`.
/// They stay too when no pool thread is free: behind many heavy queries they would wait for seconds.
pub fn listed(n: usize, most: usize, long: usize) -> Res<()> {
    let moves = now(|c| c.movable.get()) && n >= most && {
        let only = only_lists();
        n > long || here(|h| h.last.get()).1 < OWN && !only && !BUSY.load(Relaxed)
    };
    if moves { err(OFFLOAD, "") } else { Ok(()) }
}
/// Lets go of a place at a collection. The pool sets it, of which a process has one; the library has none.
static LEAVE: OnceLock<Box<dyn Fn(u32) + Send + Sync>> = OnceLock::new();
pub fn on_settled(f: impl Fn(u32) + Send + Sync + 'static) {
    _ = LEAVE.set(Box::new(f));
}
/// The command that runs next has one of the places at that collection.
pub fn takes_place(at: u32) {
    here(|h| h.place.set(at));
}
/// The place that the command has not let go of itself, or 0.
pub fn leaves_place() -> u32 {
    here(|h| h.place.replace(0))
}
/// The running command got into its collection and has worked for a while, so its place goes to the next one: slow reports would keep
/// those who want to write waiting for as long as they run.
fn settled() {
    let at = leaves_place();
    if at != 0
        && let Some(f) = LEAVE.get()
    {
        f(at);
    }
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
        let (have, at) = here(|h| h.savings.get());
        let cost = n.saturating_mul(if moved { 4 } else { 1 });
        here(|h| h.savings.set((have.saturating_sub(cost).max(-SAVED), Some(at.unwrap_or_else(Instant::now)))));
    }
}
/// The command would rather move than wait for a lock, from here on.
pub fn hurry() {
    now(|c| c.hasty.set(true));
}
pub fn hurries() -> bool {
    now(|c| c.hasty.get())
}
/// The command moves because too many others are at that collection.
pub fn held_up(at: u32) {
    here(|h| h.held_up.set(at));
}
pub fn held_up_at() -> u32 {
    here(|h| h.held_up.get())
}
/// Is the command one of those, and may it still move?
pub fn brief() -> bool {
    here(|h| h.most.get()) == BRIEF && now(|c| c.movable.get())
}
/// What such a command may have of something that others on network threads have this much of.
pub fn share(n: i64) -> i64 {
    if here(|h| h.most.get()) == BRIEF { n / 10 } else { n }
}
/// The command will make one change at most, so that it waits before that or not at all.
pub fn lone() {
    now(|c| c.lone.set(true));
}
/// It may make several.
pub fn several() -> Res<()> {
    if brief() { err(OFFLOAD, "") } else { Ok(()) }
}
/// The command is about to change something, outside a transaction.
#[inline]
pub fn change() -> Res<()> {
    if now(|c| c.movable.get()) {
        if !now(|c| c.lone.get()) {
            several()?;
            now(|c| c.rounds.set(true));
            ROUND.fetch_add(1, SeqCst);
            if OPEN.load(SeqCst) > 0 {
                end();
                return err(OFFLOAD, "");
            }
        }
        now(|c| c.movable.set(false));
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
        while ROUND.load(SeqCst) > now(|c| c.rounds.get()) as usize {
            std::thread::sleep(Duration::from_micros(20));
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
pub fn aside<T>(most: Duration, f: impl FnOnce() -> T) -> T {
    let was = (now(|c| c.stop.replace(0)), ENDS.replace((Some(Instant::now() + most), vec![])));
    let r = f();
    now(|c| c.stop.set(was.0));
    ENDS.set(was.1);
    r
}
/// Something gives a value that may be another one the next time, though it is asked the same: chance, a clock, a script.
#[inline]
pub fn chance() {
    here(|h| h.chances.set(h.chances.get() + 1));
}
/// How often that was so in this thread.
pub fn chances() -> u64 {
    here(|h| h.chances.get())
}
/// Tells commands apart.
pub fn serial() -> u64 {
    SERIAL.get()
}
/// The time the running command has left, if there is a limit.
pub fn left() -> Option<Duration> {
    ENDS.with_borrow(|e| e.0.map(|t| t.saturating_duration_since(Instant::now())))
}
/// From here on the command cannot start over on another thread.
pub fn pin() {
    now(|c| c.movable.set(false));
}
/// May the command still start over on another thread?
pub fn movable() -> bool {
    now(|c| c.movable.get())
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
    now(|c| c.given.get() - c.left.get())
}
/// Reports n units of work. False: stop, and let check() say why.
#[inline]
pub fn more(n: usize) -> bool {
    let goes = now(|c| {
        let left = c.left.get() - n as i64;
        c.left.set(left);
        left >= 0 && c.stop.get() == 0
    });
    goes || ask()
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
    if now(|c| c.stop.get()) != 0 {
        return false;
    }
    let spent = done();
    let most = if now(|c| c.movable.get()) { here(|h| h.most.get()) } else { i64::MAX };
    let n = SLICE.min(most.saturating_sub(spent).max(0));
    now(|c| {
        c.left.set(n);
        c.given.set(spent + n);
    });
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
    now(|c| c.stop.set(why));
    if why == 0 && now(|c| c.capped.get()) {
        settled();
        crate::base::turns::due();
    }
    why == 0
}
/// Gives the command up for a reason found where no error can be returned.
pub fn stop(code: i32) {
    now(|c| {
        if c.stop.get() == 0 {
            c.stop.set(code);
        }
    });
}
/// Was a regular expression just given up? Then the command goes on as if it had not been tried.
pub fn forgive_regex() -> bool {
    let it = now(|c| c.stop.get()) == REGEX_LIMIT;
    if it {
        now(|c| c.stop.set(0));
    }
    it
}
#[inline]
pub fn check() -> Res<()> {
    if now(|c| c.stop.get()) == 0 { Ok(()) } else { stopped() }
}
#[cold]
fn stopped() -> Res<()> {
    let c = now(|c| c.stop.get());
    if c == FILE_STREAM_FAILED {
        return fail::check();
    }
    err(
        c,
        match c {
            TIMEOUT => "operation exceeded time limit",
            INTERRUPTED => "operation was interrupted",
            memory::MEMORY => memory::FULL,
            REGEX_LIMIT => "Error occurred while executing the regular expression. Result code: match limit exceeded",
            _ => "",
        },
    )
}
/// After a fork: what was under way in the other process does not count in the new one.
#[cfg(feature = "embed")]
pub fn forked() {
    [&ROUND, &OPEN].iter().for_each(|n| n.store(0, SeqCst));
    memory::uncounted();
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Long lists always move, shorter ones only where other clients use the thread too, and nothing moves in the pool.
    #[test]
    fn lists_move_out_of_the_way_of_others() {
        let moves = |n| listed(n, 100, 1000).is_err();
        now(|c| c.movable.set(true));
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
        now(|c| c.movable.set(false));
        assert!(!moves(100) && !moves(1001));
    }
}
