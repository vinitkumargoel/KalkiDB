//! What the dashboard shows of the past, in memory only: a day of the server's counters, and the last slow operations.
use crate::admin;
use crate::bson::*;
use crate::cmd::{Cx, Server};
use crate::err::*;
use crate::server::proc_kb;
use crate::waits;
use crate::status::{self, BYTES_IN, OPS, TIME};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

// ---- the counters ----

/// insert, query, update, delete, getmore, command, aggregate; microseconds and number of reads, then of writes; bytes in
/// and out; microseconds of processor time. After these, what is no sum: connections, and kilobytes of own memory.
const N: usize = 16;
const SUMS: usize = 14;
pub type Values = [f64; N];
fn values(srv: &Server) -> Values {
    let n = |what| status::count(srv, what) as f64;
    // SAFETY: a plain query into a zeroed record.
    let cpu = unsafe {
        let mut r: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut r);
        (r.ru_utime.tv_sec + r.ru_stime.tv_sec) as f64 * 1e6 + (r.ru_utime.tv_usec + r.ru_stime.tv_usec) as f64
    };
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
        srv.conns.load(Relaxed) as f64,
        proc_kb("/proc/self/status", "RssAnon:") as f64,
    ]);
    v
}
/// The counters as they are, from which the dashboard works out what happens each second.
pub fn now(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    o.raw(BIN, b"v", &binary(values(srv).iter().flat_map(|x| x.to_le_bytes())));
    o.i64("up", srv.db.started.elapsed().as_millis() as i64);
    o.i64("most", srv.max_conns);
    o.i64("made", srv.conns_made.load(Relaxed));
    o.i64("refused", srv.refused.load(Relaxed));
    o.i64("file", proc_kb("/proc/self/status", "RssFile:"));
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

/// Seconds between two points, and how many are kept: an hour of short steps and a day of long ones.
const STEPS: [(u64, usize); 2] = [(5, 720), (60, 1440)];
struct Past {
    last: (Instant, Values),
    kept: [VecDeque<[f32; N]>; 2],
}
static PAST: Mutex<Option<Past>> = Mutex::new(None);
/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::embed::renew(&PAST, None);
    crate::embed::renew(&SLOW, VecDeque::new());
}
/// Starts keeping both, unless that has been done. The rings have their full size at once, but the system gives them memory only as they fill.
pub fn start(srv: &Server) {
    let mut p = PAST.lock().unwrap();
    if p.is_some() {
        return;
    }
    let kept = STEPS.map(|s| VecDeque::with_capacity(s.1));
    *p = Some(Past { last: (Instant::now(), values(srv)), kept });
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
    let add = |all: &mut VecDeque<[f32; N]>, most, x| {
        if all.len() == most {
            all.pop_front();
        }
        all.push_back(x);
    };
    add(&mut p.kept[0], STEPS[0].1, point);
    // every twelfth point ends a minute
    if COUNT.fetch_add(1, Relaxed) % 12 == 11 {
        let mut mean = [0.0; N];
        let short = &p.kept[0];
        short.iter().skip(short.len() - 12.min(short.len())).for_each(|x| (0..N).for_each(|i| mean[i] += x[i] / 12.0));
        add(&mut p.kept[1], STEPS[1].1, mean);
    }
}
/// The mean of each value over the last seconds, or as many as are known, and how many those are.
pub fn lately(secs: u64) -> Option<(u64, Values)> {
    let p = PAST.lock().unwrap();
    let all = &p.as_ref()?.kept[0];
    let n = all.len().min((secs / STEPS[0].0) as usize);
    let mut mean = [0.0; N];
    all.iter().rev().take(n).for_each(|x| (0..N).for_each(|i| mean[i] += x[i] as f64 / n as f64));
    (n > 0).then_some((n as u64 * STEPS[0].0, mean))
}
static COUNT: AtomicU64 = AtomicU64::new(0);
/// The points of an hour, or of a day with {day: true}: 32-bit fractions, N for each point, the newest last.
pub fn past(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let i = opt_bool(cx.body, "day", false) as usize;
    let p = PAST.lock().unwrap();
    o.i32("step", STEPS[i].0 as i32);
    o.i32("most", STEPS[i].1 as i32);
    o.raw(BIN, b"v", &binary(p.iter().flat_map(|p| p.kept[i].iter().flatten()).flat_map(|x| x.to_le_bytes())));
    Ok(())
}

// ---- slow operations ----

/// Microseconds from which on an operation is slow. -1: nobody wants to know.
static LIMIT: AtomicI64 = AtomicI64::new(-1);
const KEPT: usize = 200;
static SLOW: Mutex<VecDeque<Box<[u8]>>> = Mutex::new(VecDeque::new());

/// Lists slow operations from now on.
pub fn watch() {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_getres(libc::CLOCK_MONOTONIC_COARSE, &mut t) };
    STEP.store(t.tv_nsec as i64 / 1000, Relaxed);
    limit(100);
}
/// From how many milliseconds on an operation is slow.
pub fn limit(ms: i64) {
    LIMIT.store(ms * 1000, Relaxed);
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
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_COARSE, &mut t) };
    t.tv_sec as i64 * 1_000_000 + t.tv_nsec as i64 / 1000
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
    let took = start.map_or(took - STEP.load(Relaxed), |t| t.elapsed().as_micros() as i64 + before);
    (took >= limit).then(|| Duration::from_micros(took as u64))
}
/// Keeps a slow operation that has just ended.
pub fn keep(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) {
    // members ask each other for news with commands that wait for it
    if cx.name.starts_with('_') || cx.name.starts_with("replSet") || matches!(cx.name, "hello" | "isMaster" | "ismaster" | "shutdown") {
        return;
    }
    // updates and deletes bring a list of statements, of which the first has to do
    let first = match cx.name {
        "update" => cx.docs("updates").ok(),
        "delete" => cx.docs("deletes").ok(),
        _ => None,
    };
    let first = first.and_then(|mut d| Some(opt_doc(d.0.next()?, "q").to_vec()));
    add(brief(&admin::record(cx, took, len, failed), first.as_deref()));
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
    for (k, put) in [("waits", waits::put_totals as fn(&mut Vec<u8>)), ("work", waits::put_work)] {
        let d = o.begin_el(DOC, k.as_bytes());
        put(o);
        o.end(d);
    }
    Ok(())
}
pub fn set_limit(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ms = opt_int(cx.body, "ms", -1);
    if !(1..=3_600_000).contains(&ms) {
        return bad("The limit has to be from 1 to 3600000 milliseconds");
    }
    limit(ms);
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
