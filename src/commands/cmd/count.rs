//! What is counted and noted of a command once it is over: serverStatus, top, the profiler and the list of slow commands.
use crate::commands::table::{Op, Sort};
use crate::base::events;
use crate::base::events::Event;
use crate::base::chance;
use crate::commands::admin;
use crate::types::bson::*;
use crate::base::err::*;
use crate::commands::seen;
use crate::commands::state;
use crate::commands::status;
use crate::storage::store::{USED, USES};
use crate::base::waits;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::dispatch::Turn;
use crate::commands::recent;
/// One of so many short commands is timed for all of them.
const ONE_IN: u64 = 16;
/// When a command began, and for how many its time counts.
pub(super) struct Clock {
    /// None: nobody wants to know.
    start: Option<Instant>,
    /// How long it had waited for a thread.
    pub(super) before: Duration,
    /// The time by a clock that is cheap to read and less exact.
    about: i64,
    /// Its time stands for that of so many commands; 0: it is not timed.
    weight: u64,
    profiling: bool,
}
impl Clock {
    pub(super) fn start(cx: &Cx, pooled: bool) -> Clock {
        let profiling = cx.srv.db.profiling.load(Relaxed);
        let weight = if pooled { 1 } else { ONE_IN * (cx.stats.get(status::REQUESTS) % ONE_IN == 0) as u64 };
        let before = waits::begin(cx.name);
        crate::base::lock::begin();
        let start = (profiling || weight > 0).then(Instant::now);
        Clock { start, before, about: recent::clock(), weight, profiling }
    }
    /// How long it has taken in microseconds, if its time counts, and for how many commands.
    fn took(&self) -> Option<(u64, u64)> {
        self.start.filter(|_| self.weight > 0).map(|t| (t.elapsed().as_micros() as u64, self.weight))
    }
}
/// Counts a command that is over, and shows it to those who watch. `len`: the size of its reply.
pub(super) fn note(turn: &Turn, cx: &mut Cx, failed: Option<&Err>, len: usize) {
    count_kind(cx, failed);
    if cx.run.new.is_some() && failed.is_none() {
        seen::plan(cx);
    }
    count_reading(turn, cx, failed);
    count_api(cx, failed);
    if let Some(e) = failed {
        count_error(cx, e);
    }
    count_work(cx);
    if let Some((took, weight)) = turn.clock.took() {
        cx.stats.add(status::TIME + cx.command.sort as usize, took * weight);
    }
    count_usage(turn, cx, failed);
    let clock = &turn.clock;
    if clock.profiling && !crate::storage::gate::shut() {
        admin::profile(cx, clock.start.unwrap().elapsed() + clock.before, len, failed);
    }
    if let Some(took) = recent::slow_since(clock.about, clock.start, clock.before) {
        recent::keep(cx, took, len, failed);
    }
}
/// The counters of operations and of commands by name.
fn count_kind(cx: &Cx, failed: Option<&Err>) {
    if cx.name != "bulkWrite" {
        cx.stats.add(status::OPS + cx.command.op as usize, cx.parts.max(1));
    }
    match failed {
        // what isn't well formed was never the command it names
        Some(e) if matches!(e.code, TYPE | 40413..=IDL_UNKNOWN_FIELD) => cx.stats.add(status::FAILED, 1),
        _ => cx.stats.command(cx.command.place, failed.is_some()),
    }
}
/// The shapes of queries, and what they ask for as readConcern.
fn count_reading(turn: &Turn, cx: &Cx, failed: Option<&Err>) {
    if cx.command.sort != Sort::Read {
        return;
    }
    let sampled = if turn.pooled { chance::random_u64() % seen::ONE_IN == 0 } else { turn.clock.weight > 0 && cx.stats.get(status::REQUESTS) % (seen::ONE_IN / ONE_IN * ONE_IN) == 0 };
    if let Some(t) = turn.clock.start.filter(|_| sampled && failed.is_none()) {
        seen::query(cx, t.elapsed().as_micros() as i64);
    }
    if cx.command.op == Op::GetMore {
        return;
    }
    // only the first statement of a transaction says how all of it reads
    let level = cx.asks.concern.filter(|_| cx.asks.txn != 1).unwrap_or(0);
    let in_txn = cx.asks.txn > 0;
    cx.stats.add(status::LEVEL + level + if in_txn { status::IN_TXN } else { 0 }, 1);
    if level == 0 && state::has_read_default() {
        events::note(if in_txn { Event::TxnReadDefault } else { Event::ReadDefault }, 1);
    }
}
/// Which programs use the versioned API, and which don't.
fn count_api(cx: &mut Cx, failed: Option<&Err>) {
    let api = if cx.asks.api { 1 } else { 2 };
    if cx.sess.apis & api == 0 && failed.is_none() {
        cx.sess.apis |= api;
        status::note_api(cx.sess.who.app(), api);
    }
}
fn count_error(cx: &Cx, e: &Err) {
    match e.code {
        TIMEOUT if get(cx.body, b"maxTimeMS").is_none() => events::note(Event::DefaultTimeout, 1),
        WRITE_CONFLICT => events::note(Event::Conflict, 1),
        INTERRUPTED if cx.sess.gone.load(Relaxed) => events::note(Event::Left, 1),
        _ => {}
    }
    if e.code == TIMEOUT {
        cx.stats.add(status::TIMEOUTS, 1);
    }
}
/// The documents and keys that it read and changed.
fn count_work(cx: &Cx) {
    if cx.name != "explain" {
        cx.stats.add(status::SCANS, cx.run.scans);
        cx.stats.add(status::SORTS, cx.run.sorts);
    }
    if cx.command.sort == Sort::Command {
        return;
    }
    for (i, n) in cx.did.into_iter().enumerate().filter(|x| x.1 > 0) {
        cx.stats.add(status::DOCS + i, n as u64);
    }
    if cx.command.sort == Sort::Read || cx.command.op == Op::Other {
        cx.stats.add(status::DOCS + 3, cx.nret as u64);
    }
    cx.stats.add(status::KEYS_SEEN, cx.run.keys);
    cx.stats.add(status::DOCS_SEEN, cx.run.docs);
}
/// How much each collection is used, for top.
fn count_usage(turn: &Turn, cx: &Cx, failed: Option<&Err>) {
    let Some(kind) = cx.command.usage else { return };
    if kind == 7
        && failed.is_none()
        && let Ok(ns) = cx.ns()
    {
        _ = cx.srv.db.any(&ns); // it may be new
    }
    let each = match kind {
        3 | 4 => cx.parts.max(1),
        _ if cx.name == "mapReduce" => 2, // MongoDB counts the aggregate that it runs too
        _ => 1,
    };
    USED.with_borrow(|u| {
        let Some(u) = u else { return };
        u.count(kind, each, turn.clock.took());
        if cx.run.scans > 0 {
            u.add(2 * USES.len(), cx.run.scans);
        }
    });
}
