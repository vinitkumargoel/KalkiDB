//! What the dashboard shows of the past: a month of the server's counters, kept in a file, and the last slow operations, in memory only.
use crate::commands::admin;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::diary;
use crate::commands::past_file::{History, Point};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::sys;
use crate::commands::waiting;
use crate::commands::status::{self, BYTES_IN, DOCS, DOCS_SEEN, FAILED, OPS, TIME};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering::*};
use std::time::{Duration, Instant};

// ---- the counters ----

/// insert, query, update, delete, getmore, command, aggregate; microseconds and number of reads, then of writes; bytes in
/// and out; microseconds of processor time; documents returned, looked at, and written; commands that failed. After these, what is no
/// sum: connections, and kilobytes of own memory. src/doors/web/charts.js reads them in this order.
const N: usize = 20;
pub const SUMS: usize = 18;
pub const CONNECTIONS: usize = SUMS;
pub const MEMORY: usize = SUMS + 1;
pub type Values = [f64; N];
pub fn values(srv: &Server) -> Values {
    let n = |what| status::count(srv, what) as f64;
    let r = sys::usage();
    let cpu = (r.user + r.system) as f64;
    let mut v = [0.0; N];
    (0..7).for_each(|i| v[i] = n(OPS + i));
    v[7..].copy_from_slice(&[
        n(TIME + 1),
        status::ran(srv, status::READS) as f64,
        n(TIME + 2),
        status::ran(srv, status::WRITES) as f64,
        n(BYTES_IN),
        n(BYTES_IN + 1),
        cpu,
        n(DOCS + 3),
        n(DOCS_SEEN),
        n(DOCS) + n(DOCS + 1) + n(DOCS + 2),
        n(FAILED),
        srv.clients.now() as f64,
        sys::own_kb() as f64,
    ]);
    v
}
/// The counters as they are, from which the dashboard works out what happens each second.
pub fn now(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    o.raw(BIN, b"v", &binary(values(srv).iter().flat_map(|x| x.to_le_bytes())));
    o.i64("up", srv.db.started.elapsed().as_millis() as i64);
    o.i64("most", srv.clients.most);
    o.i64("made", srv.clients.came());
    o.i64("refused", srv.clients.refused());
    o.i64("file", sys::file_kb());
    o.i32("cores", std::thread::available_parallelism().map_or(1, |n| n.get()) as i32);
    Ok(())
}
fn binary(bytes: impl Iterator<Item = u8>) -> Vec<u8> {
    let mut o = vec![0; 5];
    o.extend(bytes);
    let n = o.len() as u32 - 5;
    o[..4].copy_from_slice(&n.to_le_bytes());
    o
}

/// Seconds between two points, and how many are kept: an hour of short steps, a day of minutes and a month of quarters of an hour.
const STEPS: [(u32, usize); 3] = [(5, 720), (60, 1440), (900, 2880)];
struct Past {
    last: (Instant, Values),
    kept: [VecDeque<Point<N>>; 3],
    file: History<N>,
}
/// Only the server with a dashboard keeps these, and a process has one of those at most.
static PAST: Mutex<Option<Past>> = Mutex::new(None);
/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&PAST, None);
    crate::base::fork::renew(&SLOW, VecDeque::new());
}
fn seconds() -> u32 {
    (now_ms() / 1000) as u32
}
/// Is a point of this tier too old to be kept? Or from a clock that was ahead?
fn gone(tier: usize, at: u32, now: u32) -> bool {
    let (step, most) = STEPS[tier];
    at > now + 60 || now.saturating_sub(at) > step * most as u32
}
impl Past {
    fn put(&mut self, tier: usize, p: Point<N>) {
        let (step, most) = STEPS[tier];
        let all = &mut self.kept[tier];
        // (a clock that was set back)
        while all.back().is_some_and(|x| x.0 > p.0) {
            all.pop_back();
        }
        while all.front().is_some_and(|x| all.len() >= most || p.0 - x.0 > step * most as u32) {
            all.pop_front();
        }
        all.push_back(p);
    }
    fn add(&mut self, tier: usize, p: Point<N>) {
        // the first point of a new minute, or quarter of an hour, ends the one before: its mean goes to the next tier
        if let Some(step) = STEPS.get(tier + 1).map(|s| s.0)
            && let Some(was) = self.kept[tier].back().map(|x| x.0)
            && was / step != p.0 / step
        {
            let (mut mean, mut n) = ([0.0; N], 0);
            for x in self.kept[tier].iter().rev().take_while(|x| x.0 / step == was / step) {
                (0..N).for_each(|i| mean[i] += x.1[i]);
                n += 1;
            }
            mean.iter_mut().for_each(|x| *x /= n as f32);
            self.add(tier + 1, (was, mean));
        }
        self.put(tier, p);
        self.file.add(tier, &p);
    }
    fn rewrite(&mut self) {
        let all = self.kept.iter().enumerate().flat_map(|(t, k)| k.iter().map(move |p| (t, p)));
        self.file.rewrite(all);
    }
}
/// Starts keeping both, unless that has been done, with what an earlier run has left in the data folder. The system gives the
/// rings memory only as they fill.
pub fn start(srv: &Server) {
    let mut p = PAST.lock().unwrap();
    if p.is_some() {
        return;
    }
    let file = History::new(&srv.db.dir);
    let kept = STEPS.map(|s| VecDeque::with_capacity(s.1));
    let mut past = Past { last: (Instant::now(), values(srv)), kept, file };
    let now = seconds();
    for (tier, point) in past.file.read() {
        if tier < STEPS.len() && !gone(tier, point.0, now) {
            past.put(tier, point);
        }
    }
    past.rewrite();
    *p = Some(past);
}
/// Called every second or so: notes the counters when it is time.
pub fn tick(srv: &Server) {
    let mut p = PAST.lock().unwrap();
    let Some(p) = p.as_mut() else { return };
    let secs = p.last.0.elapsed().as_secs_f64();
    if secs < STEPS[0].0 as f64 - 0.5 {
        return;
    }
    let v = values(srv);
    let mut point = [0.0; N];
    (0..N).for_each(|i| point[i] = if i < SUMS { (v[i] - p.last.1[i]).max(0.0) / secs } else { v[i] } as f32);
    p.last = (Instant::now(), v);
    p.add(0, (seconds(), point));
    // more of the file is old than not, or writing to it failed
    let most: usize = STEPS.iter().map(|s| s.1).sum();
    if p.file.points > 2 * most || p.file.lost() && p.file.points % 12 == 0 {
        p.rewrite();
    }
}
/// The mean of each value over the last seconds, or as many as are known, and how many those are.
pub fn lately(secs: u64) -> Option<(u64, Values)> {
    let p = PAST.lock().unwrap();
    let all = &p.as_ref()?.kept[0];
    let (now, step) = (seconds(), STEPS[0].0 as u64);
    let recent = |x: &&Point<N>| now.saturating_sub(x.0) as u64 <= secs + step;
    let n = all.iter().rev().take_while(recent).count().min((secs / step) as usize);
    let mut mean = [0.0; N];
    all.iter().rev().take(n).for_each(|x| (0..N).for_each(|i| mean[i] += x.1[i] as f64 / n as f64));
    (n > 0).then_some((n as u64 * step, mean))
}
/// The points of an hour, of a day with {day: true}, or of a month with {month: true}: 32-bit fractions, N for each point, the
/// newest last. `ago` says how many seconds old each one is, as there are gaps where the server did not run.
pub fn past(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let i = if opt_bool(cx.body, "month", false) { 2 } else { opt_bool(cx.body, "day", false) as usize };
    let p = PAST.lock().unwrap();
    let now = seconds();
    let shown = || p.iter().flat_map(|p| p.kept[i].iter()).filter(move |x| !gone(i, x.0, now));
    o.i32("step", STEPS[i].0 as i32);
    o.i32("most", STEPS[i].1 as i32);
    o.raw(BIN, b"v", &binary(shown().flat_map(|x| x.1).flat_map(|x| x.to_le_bytes())));
    o.raw(BIN, b"ago", &binary(shown().flat_map(|x| (now.saturating_sub(x.0) as f32).to_le_bytes())));
    Ok(())
}

// ---- slow operations ----

/// Microseconds from which on an operation is slow. -1: nobody wants to know. It holds for all databases of the process, as in MongoDB.
static LIMIT: AtomicI64 = AtomicI64::new(-1);
const KEPT: usize = 200;
static SLOW: Mutex<VecDeque<Box<[u8]>>> = Mutex::new(VecDeque::new());

/// Lists slow operations from now on.
pub fn watch(ms: i64) {
    STEP.store(sys::coarse_step(), Relaxed);
    limit(ms);
}
/// From how many milliseconds on an operation is slow.
pub fn limit(ms: i64) {
    LIMIT.store(ms * 1000, Relaxed);
}
pub fn slow_ms() -> i64 {
    LIMIT.load(Relaxed) / 1000
}
/// Is there a list of slow operations?
pub fn watched() -> bool {
    LIMIT.load(Relaxed) >= 0
}
/// Does this belong on it?
pub fn is_slow(took: Duration) -> bool {
    let limit = LIMIT.load(Relaxed);
    limit >= 0 && took.as_micros() as i64 >= limit
}
/// Microseconds of a clock that costs next to nothing to read and moves every few milliseconds only.
#[inline]
pub fn clock() -> i64 {
    sys::coarse_clock()
}
/// How far that clock moves at a time.
static STEP: AtomicI64 = AtomicI64::new(0);
/// How long an operation took that has just ended, if it was slow. Most short ones have no exact start, as that would cost them too much:
/// they count when they were slow for certain. `before`: how long it had waited for its thread.
#[inline]
pub fn slow_since(about: i64, start: Option<Instant>, before: Duration) -> Option<Duration> {
    let before = before.as_micros() as i64;
    let (limit, took) = (LIMIT.load(Relaxed), clock() - about + before);
    // (the clock may be a step ahead or behind)
    if limit < 0 || took + STEP.load(Relaxed) < limit {
        return None;
    }
    let took = start.map_or((took - STEP.load(Relaxed)).max(0), |t| t.elapsed().as_micros() as i64 + before);
    (took >= limit).then(|| Duration::from_micros(took as u64))
}
/// Keeps a slow operation that has just ended.
pub fn keep(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) {
    // members ask each other for news with commands that wait for it
    if cx.name.starts_with('_') || cx.name.starts_with("replSet") || matches!(cx.name, "hello" | "isMaster" | "shutdown") {
        return;
    }
    // updates and deletes bring a list of statements, of which the first has to do
    let first = match cx.name {
        "update" => cx.docs("updates").ok(),
        "delete" => cx.docs("deletes").ok(),
        _ => None,
    };
    let first = first.and_then(|mut d| Some(opt_doc(d.0.next()?, "q").to_vec()));
    let d = admin::record(cx, took, len, failed);
    diary::kept(cx, &d);
    add(brief(&d, first.as_deref()));
}
pub fn add(d: Box<[u8]>) {
    let mut all = SLOW.lock().unwrap();
    if all.len() == KEPT {
        all.pop_front();
    }
    all.push_back(d);
}
/// At most about a kilobyte of what the profiler would have written.
fn brief(d: &[u8], first: Option<&[u8]>) -> Box<[u8]> {
    let mut o = Vec::with_capacity(1024);
    let at = o.begin();
    for e in iter(d) {
        match e.key {
            b"_id" | b"opid" | b"allUsers" | b"protocol" | b"isFromPriorityPortConnection" | b"numYield" | b"nBatches" => {}
            b"command" => {
                let c = o.begin_el(DOC, b"command");
                let from = o.len();
                let first = first.map(|q| El { t: DOC, key: b"q", v: q });
                for x in iter(e.v).chain(first).filter(|x| x.key.len() < 64 && !matches!(x.key, b"updates" | b"deletes" | b"lsid" | b"$clusterTime" | b"$db" | b"txnNumber" | b"$readPreference")) {
                    if o.len() - from + x.v.len() < 640 {
                        o.el(&x);
                    } else if o.len() - from < 640 {
                        o.str(std::str::from_utf8(x.key).unwrap_or("?"), "(too long)");
                    }
                }
                o.end(c);
            }
            _ if e.t == STR && e.v.len() > 160 => {
                let s = e.as_str().unwrap_or("");
                let end = (0..=150.min(s.len())).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0);
                o.str(std::str::from_utf8(e.key).unwrap_or("?"), &format!("{}…", &s[..end]));
            }
            _ => o.el(&e),
        }
    }
    o.end(at);
    o.into()
}
/// The slow operations, the newest first, and from how many milliseconds on they are.
pub fn put_slow(o: &mut Vec<u8>) {
    o.i64("ms", LIMIT.load(Relaxed) / 1000);
    let a = o.begin_el(ARRAY, b"list");
    for (i, d) in SLOW.lock().unwrap().iter().rev().enumerate() {
        o.raw(DOC, &idx(i), d);
    }
    o.end(a);
}
/// The same for the dashboard, with what there was to wait for and what the server did by itself.
pub fn slow(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    put_slow(o);
    for (k, put) in [("waits", waiting::put_totals as fn(&mut Vec<u8>)), ("work", waiting::put_work)] {
        let d = o.begin_el(DOC, k.as_bytes());
        put(o);
        o.end(d);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slow_operations_stay_small() {
        let mut d = vec![];
        let at = d.begin();
        d.str("op", "query");
        d.str("planSummary", &"é".repeat(5000));
        let c = d.begin_el(DOC, b"command");
        d.str("find", "birds");
        (0..500).for_each(|i| d.str(&format!("field{i}"), &"x".repeat(i)));
        d.raw(DOC, "k".repeat(5000).as_bytes(), EMPTY);
        d.end(c);
        d.end(at);
        let b = brief(&d, Some(&d));
        assert!(b.len() < 1100 && validate(&b).is_ok(), "{} bytes", b.len());
        assert_eq!(get_path(&b, b"command.find").and_then(|e| e.as_str()), Some("birds"));
    }
}
