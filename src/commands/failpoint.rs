//! Fail points: errors and delays on demand, for tests of drivers and applications. The command that sets them exists
//! only on a server started with --setParameter enableTestCommands=true.
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Need, Spec};
use crate::base::err::*;
use crate::base::chance::random_u64;
use crate::commands::params;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::time::Duration;

pub fn spec(name: &str) -> Option<Spec> {
    let run = match name {
        "configureFailPoint" => configure,
        "testVersion2" => version_2,
        _ => return None,
    };
    params::on("enableTestCommands").then_some(Spec(run, Need::None, true))
}
/// Does nothing, and is not in version 1 of the API: drivers test with it what a strict client is told.
fn version_2(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    iter(cx.body).filter(|e| matches!(e.key, b"apiVersion" | b"apiStrict")).for_each(|e| o.el(&e));
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    Always,
    Times(i64),
    Skip(i64),
    Chance(f64),
}
struct Point {
    name: &'static str,
    mode: Mode,
    data: Vec<u8>,
    /// How often it was met since the server started.
    met: i64,
}
const COMMANDS: usize = 0;
const WRITES: usize = 1;
const CURSORS: usize = 2;
const fn point(name: &'static str) -> Mutex<Point> {
    Mutex::new(Point { name, mode: Mode::Off, data: vec![], met: 0 })
}
const TIMEOUT_NOW: usize = 3;
static POINTS: [Mutex<Point>; 4] = [point("failCommand"), point("onPrimaryTransactionalWrite"), point("failGetMoreAfterCursorCheckout"), point("maxTimeAlwaysTimeOut")];
/// One bit for each point that is not off.
static SET: AtomicU32 = AtomicU32::new(0);

/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    POINTS.iter().for_each(|p| crate::base::fork::renew(p, Point { name: "", mode: Mode::Off, data: vec![], met: 0 }));
}

/// Is any point set? Otherwise there is nothing else to ask here.
#[inline]
pub fn any() -> bool {
    SET.load(Relaxed) != 0
}
/// The data of a point, if this is one of the times it acts.
fn meet(i: usize, fits: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    if SET.load(Acquire) & 1 << i == 0 {
        return None;
    }
    let mut p = POINTS[i].lock().unwrap();
    if p.mode == Mode::Off || !fits(&p.data) {
        return None;
    }
    let acts = match &mut p.mode {
        Mode::Off => false,
        Mode::Always => true,
        Mode::Times(n) => {
            *n -= 1;
            *n >= 0
        }
        Mode::Skip(n) if *n > 0 => {
            *n -= 1;
            false
        }
        Mode::Skip(_) => true,
        Mode::Chance(c) => (random_u64() as f64 / u64::MAX as f64) < *c,
    };
    if matches!(p.mode, Mode::Times(n) if n <= 0) {
        p.mode = Mode::Off;
        SET.fetch_and(!(1 << i), Release);
    }
    p.met += acts as i64;
    acts.then(|| p.data.clone())
}

fn mode(e: &El) -> Res<Mode> {
    let of = || bad("'mode' must be one of 'off', 'alwaysOn', '{times:n}', '{skip:n}' or '{activationProbability:p}'");
    if let Some(s) = e.as_str() {
        return match s {
            "off" => Ok(Mode::Off),
            "alwaysOn" => Ok(Mode::Always),
            _ => bad(format!("unknown mode: {s}")),
        };
    }
    if e.t != DOC {
        return err(TYPE, "'mode' must be a string or JSON object");
    }
    for key in ["times", "skip", "activationProbability"] {
        let Some(n) = get(e.v, key.as_bytes()) else { continue };
        if !n.is_num() {
            return err(TYPE, format!("Expected field \"{key}\" to have numeric type, but found {}", type_name(n.t)));
        }
        if key == "activationProbability" {
            let p = n.as_f64();
            return if (0.0..=1.0).contains(&p) { Ok(Mode::Chance(p)) } else { bad(format!("activationProbability must be between 0.0 and 1.0; found {}", crate::types::show::general(p, 6))) };
        }
        let n = n.whole();
        if n < 0 {
            return bad(format!("'{key}' option to 'mode' must be positive"));
        }
        return Ok(if key == "skip" { Mode::Skip(n) } else if n == 0 { Mode::Off } else { Mode::Times(n) });
    }
    of()
}
/// configureFailPoint. The reply counts how often the point has acted before.
fn configure(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.db != "admin" {
        return err(UNAUTHORIZED, "configureFailPoint may only be run against the admin database.");
    }
    let name = cx.arg.as_str().unwrap_or("");
    let Some(i) = POINTS.iter().position(|p| p.lock().unwrap().name == name) else { return err(FAIL_POINT_SET_FAILED, format!("{name} not found")) };
    let Some(m) = get(cx.body, b"mode") else { return err(ILLEGAL_OPERATION, "When setting a failpoint, you must supply a 'mode'") };
    let mode = mode(&m)?;
    let data = match get(cx.body, b"data") {
        Some(d) if d.t != DOC => return err(TYPE, "the 'data' option must be a JSON object"),
        d => d.map_or(vec![], |d| d.v.to_vec()),
    };
    let mut p = POINTS[i].lock().unwrap();
    (p.mode, p.data) = (mode, data);
    if mode == Mode::Off {
        SET.fetch_and(!(1 << i), Release);
    } else {
        SET.fetch_or(1 << i, Release);
    }
    o.int("count", p.met);
    Ok(())
}

/// What a point does to the command that met it, beyond an error.
#[derive(Default)]
pub struct Failure {
    pub hit: bool,
    /// These labels, in the place of the usual ones.
    pub labels: Option<Vec<u8>>,
    pub concern: Option<Vec<u8>>,
    /// The connection ends without an answer.
    pub close: bool,
}
fn names(d: &[u8], key: &str, name: &str) -> bool {
    let same = |s: &str| s == name || s.eq_ignore_ascii_case(name) && matches!(name, "isMaster" | "ismaster" | "findAndModify" | "findandmodify" | "buildInfo" | "buildinfo" | "mapReduce" | "mapreduce");
    get(d, key.as_bytes()).is_some_and(|a| a.t == ARRAY && iter(a.v).any(|e| e.as_str().is_some_and(same)))
}
/// failCommand: the errors, delays and lost connections asked for commands like this one.
pub fn command(cx: &mut Cx) -> Res<()> {
    if get(cx.body, b"maxTimeMS").is_some_and(|m| m.is_num() && m.as_f64() > 0.0) {
        time()?;
    }
    let ns = cx.arg.as_str().map_or_else(|| format!("{}.$cmd", cx.db), |c| format!("{}.{c}", cx.db));
    let (name, who) = (cx.name, cx.sess.who.clone());
    // a client says who it is with the very command
    let says = get_path(cx.body, b"client.application.name").and_then(|n| n.as_str()).filter(|_| matches!(name, "hello" | "isMaster" | "ismaster"));
    let does = |d: &[u8]| ["closeConnection", "blockConnection"].iter().any(|k| opt_bool(d, k, false)) || ["errorCode", "writeConcernError"].iter().any(|k| get(d, k.as_bytes()).is_some());
    let fits = |d: &[u8]| {
        name != "configureFailPoint"
            && does(d)
            && get(d, b"appName").is_none_or(|a| a.as_str() == Some(says.unwrap_or(who.app())))
            && get(d, b"namespace").is_none_or(|n| n.as_str() == Some(&*ns))
            && get(d, b"threadName").is_none()
            && if opt_bool(d, "failAllCommands", false) { !names(d, "failCommandsExcept", name) } else { names(d, "failCommands", name) }
    };
    let Some(d) = meet(COMMANDS, fits) else { return Ok(()) };
    cx.fault.hit = true;
    if let Some(l) = get(&d, b"errorLabels").filter(|l| l.t == ARRAY) {
        cx.fault.labels = Some(l.v.to_vec());
    }
    if opt_bool(&d, "blockConnection", false) {
        let ms = opt_int(&d, "blockTimeMS", 0);
        if ms < 0 {
            return err(INVALID_OPTIONS, "'blockTimeMS' must be non-negative");
        }
        std::thread::sleep(Duration::from_millis(ms as u64));
        crate::base::work::check()?;
    }
    if let Some(w) = get(&d, b"writeConcernError").filter(|w| w.t == DOC) {
        cx.fault.concern = Some(w.v.to_vec());
    }
    if opt_bool(&d, "closeConnection", false) {
        cx.fault.close = true;
        return err(SOCKET_EXCEPTION, "the connection is closed on demand");
    }
    let Some(code) = get(&d, b"errorCode").and_then(|c| c.as_i64()).filter(|c| *c != 0) else { return Ok(()) };
    let mut e = Err { code: code as i32, msg: opt_str(&d, "errorMsg").unwrap_or("Failing command via 'failCommand' failpoint").into(), extra: vec![] };
    iter(opt_doc(&d, "errorExtraInfo")).for_each(|x| e.extra.el(&x));
    Err(e)
}
/// failGetMoreAfterCursorCheckout: an error of a getMore that has its cursor.
pub fn cursor() -> Res<()> {
    let Some(d) = meet(CURSORS, |_| true) else { return Ok(()) };
    match opt_int(&d, "errorCode", 0) {
        0 => Ok(()),
        code => err(code as i32, "Hit the 'failGetMoreAfterCursorCheckout' failpoint"),
    }
}

/// For a command with a time limit: maxTimeAlwaysTimeOut says that it is over.
pub fn time() -> Res<()> {
    if any() && meet(TIMEOUT_NOW, |_| true).is_some() { err(TIMEOUT, "operation exceeded time limit") } else { Ok(()) }
}

/// What onPrimaryTransactionalWrite does to a retryable write.
pub enum Halt {
    /// Nothing.
    No,
    /// The first statements are carried out, then the connection ends.
    After(usize),
    /// None is carried out: the first fails with this code.
    Fails(i32),
}
/// Which statements of a retryable write are carried out? `done`: those an earlier copy of the command has carried out.
pub fn write(name: &str, body: &[u8], seqs: &[(&str, &[u8])], done: impl Fn(usize) -> bool) -> Halt {
    if SET.load(Acquire) & 1 << WRITES == 0 || get(body, b"txnNumber").is_none() || get(body, b"autocommit").is_some() {
        return Halt::No;
    }
    let list = match name {
        "insert" => "documents",
        "update" => "updates",
        "delete" => "deletes",
        "findAndModify" | "findandmodify" => "",
        _ => return Halt::No,
    };
    let n = if list.is_empty() { 1 } else { seqs.iter().find(|s| s.0 == list).map_or_else(|| get(body, list.as_bytes()).map_or(0, |a| iter(a.v).count()), |s| each(s.1).count()) };
    // the connection ends once the command is over, unless a statement fails
    let mut ends = Halt::No;
    for i in (0..n).filter(|i| !done(*i)) {
        let Some(d) = meet(WRITES, |_| true) else { continue };
        let code = opt_int(&d, "failBeforeCommitExceptionCode", 0);
        if !opt_bool(&d, "closeConnection", true) {
            return if code != 0 && i == 0 { Halt::Fails(code as i32) } else { Halt::No };
        }
        if code != 0 {
            return Halt::After(i);
        }
        ends = Halt::After(n);
    }
    ends
}
/// The documents of a sequence, as far as it holds whole ones.
fn each(mut s: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let n = s.get(..4).map(rd32)? as usize;
        let (d, rest) = s.split_at_checked(n.max(5))?;
        s = rest;
        Some(d)
    })
}
/// The sequences with their first `n` documents.
pub fn cut<'a>(seqs: &[(&'a str, &'a [u8])], n: usize) -> Vec<(&'a str, &'a [u8])> {
    seqs.iter().map(|s| (s.0, &s.1[..each(s.1).take(n).map(<[u8]>::len).sum()])).collect()
}

/// The values for getParameter: each point under its own name.
pub fn parameter(name: &str) -> Option<Vec<u8>> {
    let name = name.strip_prefix("failpoint.")?;
    let p = POINTS.iter().map(|p| p.lock().unwrap()).find(|p| p.name == name)?;
    Some(crate::types::bson::doc(|o| {
        o.i32("mode", match p.mode { Mode::Off => 0, Mode::Always => 1, Mode::Chance(_) => 2, Mode::Times(_) => 3, Mode::Skip(_) => 4 });
        o.doc("data", if p.data.is_empty() { EMPTY } else { &p.data });
        o.i64("timesEntered", p.met);
    }))
}
