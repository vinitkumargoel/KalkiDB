//! The log files: what the server did, what went wrong and what was slow, for whoever has to find out later why. docs/logs.md.
//!
//! A line is JSON as MongoDB writes it, so programs that read its logs read these. The files are meant to be sent to others.
//! So the values of documents and queries never get into them ([shape]), only the names of fields, collections, users and addresses.
//!
//! Nothing here may hold up the database or stop it. Lines go to a queue, and one thread writes them. When the disk is full or too
//! slow, lines are dropped and counted. What happens again and again is written a few times a minute, and then counted.
use crate::base::report;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server, Session};
use crate::base::err::*;
use crate::base::clock::now_ms;
use crate::{commands::recent, base::sys, base::work};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub mod crash;
pub mod export;
pub mod shape;

/// The numbers of the lines that this file writes. docs/logs.md lists them. Other lines have 0, as they have in getLog.
pub mod id {
    /// The first line of each file: which program this is, on what machine, with which options.
    pub const RUN: i64 = 70001;
    pub const STOPPED: i64 = 70002;
    /// The run before this one ended without saying so.
    pub const CUT_SHORT: i64 = 70003;
    pub const FATAL: i64 = 70004;
    /// The server ended before it had opened its data.
    pub const NO_START: i64 = 70005;
    pub const ERROR: i64 = 70010;
    pub const WRITE_ERRORS: i64 = 70011;
    pub const PANIC: i64 = 70012;
    pub const BROKE: i64 = 70013;
    pub const SIGNAL: i64 = 70014;
    pub const STACK: i64 = 70015;
    /// MongoDB's number for the same.
    pub const SLOW: i64 = 51803;
    pub const COLLECTION: i64 = 70020;
    pub const MORE: i64 = 70021;
    pub const MINUTE: i64 = 70030;
    pub const DROPPED: i64 = 70031;
    /// A request at the door for files, with --s3Log.
    pub const FILE_REQUEST: i64 = 70040;
    /// The first line of an exported time frame.
    pub const FRAME: i64 = 70000;
}

/// The directory for the files inside the data directory.
pub const DIR: &str = "logs";
/// Bytes of lines that may wait to be written.
const QUEUE: usize = 4 << 20;
/// All files together take so much, unless --logSize says otherwise, and at most a fiftieth of the disk.
const SIZE: u64 = 200 << 20;
/// A longer line is cut by whoever makes it; this is for those that nobody thought of.
const LONGEST: usize = 32 << 10;

#[derive(Default)]
struct Queue {
    lines: Vec<u8>,
    lost: u64,
    ends: bool,
}
static WAITING: Mutex<Queue> = Mutex::new(Queue { lines: vec![], lost: 0, ends: false });
static NEWS: Condvar = Condvar::new();
/// Lines are kept, for files that are there or will be.
static ON: AtomicBool = AtomicBool::new(false);
static OPENED: AtomicBool = AtomicBool::new(false);
static SLOW: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);

struct Files {
    dir: PathBuf,
    file: File,
    len: u64,
    /// What each file may hold, and all of them.
    each: u64,
    all: u64,
    /// The attributes of the line that each file begins with.
    about: Vec<u8>,
}
static FILES: Mutex<Option<Files>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn on() -> bool {
    ON.load(Relaxed)
}

// ---- lines ----

/// Text as it stands between the quotes of JSON.
fn quoted(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => o.extend(['\\', c]),
            '\n' => o.push_str("\\n"),
            c if c < ' ' => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
}
/// A value as JSON. The usual way (ejson) counts against the time and memory of the running command, which may have none left.
fn value(e: &El, deep: usize, o: &mut String) {
    match e.t {
        DOC | ARRAY if deep > 40 => o.push_str("\"?\""),
        DOC | ARRAY => {
            let (a, b) = if e.t == DOC { ('{', '}') } else { ('[', ']') };
            o.push(a);
            for (i, x) in iter(e.v).enumerate() {
                if i > 0 {
                    o.push(',');
                }
                if e.t == DOC {
                    quoted(&String::from_utf8_lossy(x.key), o);
                    o.push(':');
                }
                value(&x, deep + 1, o);
            }
            o.push(b);
        }
        STR => quoted(&e.text(), o),
        BOOL => o.push_str(if e.truthy() { "true" } else { "false" }),
        I32 | I64 => o.push_str(&e.whole().to_string()),
        DOUBLE if e.as_f64().is_finite() => o.push_str(&format!("{:?}", e.as_f64())),
        DATE => o.push_str(&format!("{{\"$date\":\"{}\"}}", time(e.millis()))),
        NULL => o.push_str("null"),
        t => quoted(&format!("?{}", type_name(t)), o),
    }
}
/// The same width for every moment there will be, so that times can be compared as text.
fn time(ms: i64) -> String {
    crate::types::date_format::iso(ms, "+00:00").unwrap_or_default()
}
fn line_of(severity: char, part: &str, id: i64, ctx: &str, msg: &str, attr: &[u8]) -> String {
    let mut l = String::with_capacity(256);
    l.push_str(&format!(r#"{{"t":{{"$date":"{}"}},"s":"{severity}","c":"{part}","id":{id},"ctx":"#, time(now_ms())));
    quoted(ctx, &mut l);
    l.push_str(",\"msg\":");
    let cut = (0..=msg.len().min(LONGEST / 2)).rev().find(|i| msg.is_char_boundary(*i)).unwrap_or(0);
    quoted(&msg[..cut], &mut l);
    if attr.len() > EMPTY.len() {
        let at = l.len();
        l.push_str(",\"attr\":");
        value(&El { t: DOC, key: b"", v: attr }, 0, &mut l);
        if l.len() > LONGEST * 2 {
            l.truncate(at);
            l.push_str(",\"attr\":{\"tooLong\":true}");
        }
    }
    l.push_str("}\n");
    l
}
fn put(line: &str) {
    let mut q = lock(&WAITING);
    if q.lines.len() + line.len() > QUEUE {
        q.lost += 1;
        return;
    }
    let first = q.lines.is_empty();
    q.lines.extend_from_slice(line.as_bytes());
    drop(q);
    if first {
        NEWS.notify_one();
    }
}
/// Writes one line, with what there is to know as a document.
pub fn line(severity: char, part: &str, id: i64, msg: &str, attr: &[u8]) {
    if on() {
        put(&line_of(severity, part, id, std::thread::current().name().unwrap_or("main"), msg, attr));
    }
}
/// A line of report::say.
pub fn say(severity: char, part: &str, msg: &str) {
    line(severity, part, 0, msg, EMPTY);
}
/// A line that was made for the operator's screen only. What it is about shows in how it begins.
pub fn tell(msg: &str) {
    if !on() {
        return;
    }
    let (head, rest) = msg.split_once(": ").unwrap_or(("", msg));
    if head == "fatal" {
        line('F', "CONTROL", id::FATAL, rest, EMPTY);
        return flush(); // the process ends next
    }
    let part = match head {
        "replication" => "REPL",
        "recovery" => "RECOVERY",
        "restore" => "BACKUP",
        "dbCheck" => "COMMAND",
        _ => "STORAGE",
    };
    let bad = ["cannot", "could not", "failed", "dropping", "not used", "full", "out of date", "damage"].iter().any(|w| msg.contains(w));
    line(if bad { 'W' } else { 'I' }, part, 0, msg, EMPTY);
}

// ---- files ----

fn name(ms: i64) -> String {
    format!("kalkidb-{}.log", crate::types::date_format::iso(ms, "Z").unwrap_or_default().replace(':', "-"))
}
/// The log files in a directory, the oldest first. Their names say when they begin.
pub fn files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut all: Vec<PathBuf> =
        std::fs::read_dir(dir)?.flatten().map(|f| f.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.len() == 36 && n.starts_with("kalkidb-2") && n.ends_with("Z.log"))).collect();
    all.sort();
    Ok(all)
}
impl Files {
    fn open(dir: &Path, about: &[u8]) -> io::Result<(File, u64)> {
        let now = now_ms();
        // (two servers may share a directory by mistake, and a clock may stand still)
        let mut tries = (now..now + 100).map(|ms| sys::private_to_add(&dir.join(name(ms))));
        let mut file = tries.find(|r| !matches!(r, Err(e) if e.kind() == io::ErrorKind::AlreadyExists)).unwrap_or_else(|| Err(io::ErrorKind::AlreadyExists.into()))?;
        let first = line_of('I', "CONTROL", id::RUN, "main", "KalkiDB log", about);
        file.write_all(first.as_bytes())?;
        Ok((file, first.len() as u64))
    }
    /// Begins a new file, and deletes the oldest ones when there is too much of them.
    fn turn(&mut self) -> io::Result<()> {
        let (file, len) = Files::open(&self.dir, &self.about)?;
        (self.file, self.len) = (file, len);
        crash::to(&self.file);
        self.tidy();
        Ok(())
    }
    fn tidy(&self) {
        let all = files(&self.dir).unwrap_or_default();
        let mut sum = self.each; // the newest will have it
        for f in all.iter().rev().skip(1) {
            sum += f.metadata().map_or(0, |m| m.len());
            if sum > self.all {
                _ = std::fs::remove_file(f);
            }
        }
    }
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        if self.len + b.len() as u64 > self.each && self.len > 0 {
            self.turn()?;
        }
        self.len += b.len() as u64;
        self.file.write_all(b)
    }
}
/// Begins to keep lines. They are written once [start] has said where.
pub fn expect() {
    report::to_files(report::Files { tell, say });
    ON.store(true, Relaxed);
}
/// There will be no files.
pub fn never() {
    ON.store(false, Relaxed);
    *lock(&WAITING) = Queue::default();
}
/// Opens the first file. `megabytes`: for all files together. Returns how many that are.
pub fn start(dir: &Path, megabytes: Option<u64>, options: &[u8]) -> io::Result<u64> {
    sys::private_dirs(dir)?;
    let all = megabytes.map_or_else(|| sys::disk(dir).map_or(SIZE, |d| (d.0 / 50).clamp(10 << 20, SIZE)), |m| m << 20);
    let about = doc(|o| {
        o.str("version", env!("CARGO_PKG_VERSION"));
        o.str("source", env!("KALKIDB_SOURCE"));
        o.i64("pid", std::process::id() as i64);
        o.date("started", now_ms());
        o.str("os", std::env::consts::OS);
        o.str("arch", std::env::consts::ARCH);
        o.i64("cores", std::thread::available_parallelism().map_or(1, |n| n.get()) as i64);
        o.i64("memoryMB", (work::machine() >> 20) as i64);
        if let Some(b) = boot() {
            o.str("boot", &b);
        }
        o.doc("options", options);
    });
    let (file, len) = Files::open(dir, &about)?;
    crash::to(&file);
    let f = Files { dir: dir.into(), file, len, each: (all / 10).clamp(1 << 20, 16 << 20), all, about };
    f.tidy();
    *lock(&FILES) = Some(f);
    std::thread::Builder::new().name("log".into()).stack_size(256 << 10).spawn(write)?;
    crash::watch();
    std::panic::set_hook(Box::new({
        let usual = std::panic::take_hook();
        move |p| {
            usual(p);
            panicked(p);
        }
    }));
    Ok(all >> 20)
}
/// Which start of the machine this is.
fn boot() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok().map(|s| s.trim().to_string())
}
fn write() {
    let mut said: Option<Instant> = None;
    loop {
        let mut q = lock(&WAITING);
        while q.lines.is_empty() && q.lost == 0 && !q.ends {
            q = NEWS.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        if q.ends {
            return;
        }
        drop(q);
        let done = drain(&mut lock(&FILES)); // (not in the condition: the lock would stay taken for as long as this sleeps)
        if let Err(e) = done {
            if said.is_none_or(|t| t.elapsed().as_secs() >= 600) {
                said = Some(Instant::now());
                _ = writeln!(std::io::stderr(), "WARNING: the log files can't be written: {e}. The database goes on without them");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
fn drain(files: &mut Option<Files>) -> io::Result<()> {
    let q = std::mem::take(&mut *lock(&WAITING));
    if q.ends {
        lock(&WAITING).ends = true;
    }
    let Some(f) = files else { return Ok(()) };
    let mut b = q.lines;
    if q.lost > 0 {
        b.extend_from_slice(line_of('W', "CONTROL", id::DROPPED, "log", "Lines are missing here: they came faster than they could be written, or the disk took none", &doc(|o| o.i64("lines", q.lost as i64))).as_bytes());
    }
    f.write(&b).inspect_err(|_| lock(&WAITING).lost += q.lost + bytes(&b, b'\n'))
}
fn bytes(b: &[u8], x: u8) -> u64 {
    b.iter().filter(|c| **c == x).count() as u64
}
/// Has all lines written now, by this thread. A disk that hangs is waited for a second at most.
pub fn flush() {
    for _ in 0..100 {
        match FILES.try_lock() {
            Ok(mut f) => {
                _ = drain(&mut f);
                return;
            }
            Err(std::sync::TryLockError::Poisoned(f)) => {
                _ = drain(&mut f.into_inner());
                return;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}
/// The command logRotate. None: there are no files.
pub fn rotate() -> Option<io::Result<()>> {
    let mut f = lock(&FILES);
    f.as_ref()?;
    Some(drain(&mut f).and_then(|_| f.as_mut().unwrap().turn()))
}
/// Where the files are.
pub fn place() -> Option<PathBuf> {
    lock(&FILES).as_ref().map(|f| f.dir.clone())
}

// ---- how a run begins and ends ----

/// The data has been opened, so no other server is at work on it. Says when the last run ended badly, as that one could not.
pub fn opened() {
    OPENED.store(true, Relaxed);
    let Some(dir) = place() else { return };
    let all = files(&dir).unwrap_or_default();
    for f in all.iter().rev().skip(1) {
        let Some((first, last)) = ends(f) else { continue };
        let of = |l: &str| crate::types::json_text::read(l.as_bytes(), DOC).map(|v| v.b.into_owned()).unwrap_or_default();
        work::begin(false, None, vec![]);
        let (first, last) = (of(&first), last.iter().map(|l| of(l)).filter(|l| l.len() > EMPTY.len()).collect::<Vec<_>>());
        work::end();
        let Some(end) = last.last() else { continue };
        let number = |l: &[u8]| opt_int(l, "id", 0);
        match number(end) {
            id::NO_START => continue, // that one had no data open
            id::STOPPED => return,
            _ => {}
        }
        let told = last.iter().rev().find(|l| matches!(number(l), id::FATAL | id::SIGNAL));
        let again = get_path(&first, b"attr.boot").and_then(|e| e.as_str()).zip(boot()).map(|(a, b)| a == b);
        let why = match (told, again) {
            (Some(_), _) => "it crashed, and its last lines say how",
            (_, Some(true)) => "it was killed: by the system when memory ran out, or by someone with kill -9",
            (_, Some(false)) => "the machine went down or was started again while it ran",
            _ => "it was killed, or the machine went down",
        };
        let attr = doc(|o| {
            o.str("why", why);
            get_path(end, b"t.$date").into_iter().for_each(|t| o.raw(t.t, b"lastLine", t.v));
            get_path(&first, b"attr.pid").into_iter().for_each(|e| o.el(&e));
            o.str("file", &f.file_name().unwrap_or_default().to_string_lossy());
        });
        return line('W', "CONTROL", id::CUT_SHORT, "The last run did not end in good order", &attr);
    }
}
/// The first line of a file, and its last ones.
fn ends(f: &Path) -> Option<(String, Vec<String>)> {
    const LAST: u64 = 64 << 10;
    let mut h = File::open(f).ok()?;
    let len = h.metadata().ok()?.len();
    let mut first = vec![];
    (&mut h).take(LAST).read_to_end(&mut first).ok()?;
    h.seek(SeekFrom::Start(len.saturating_sub(LAST))).ok()?;
    let mut last = vec![];
    h.take(LAST).read_to_end(&mut last).ok()?;
    let last = String::from_utf8_lossy(&last);
    let last = last.lines().rev().take(4).map(String::from).collect::<Vec<_>>();
    Some((String::from_utf8_lossy(&first).lines().next()?.into(), last.into_iter().rev().collect()))
}
/// The server ends in good order.
pub fn stop(why: &str) {
    if !on() {
        return;
    }
    settle(true);
    line('I', "CONTROL", id::STOPPED, why, EMPTY);
    flush();
    lock(&WAITING).ends = true;
    ON.store(false, Relaxed);
    NEWS.notify_all();
}
/// The server can't go on, and says why.
pub fn gave_up(why: &str) {
    if on() {
        line('F', "CONTROL", if OPENED.load(Relaxed) { id::FATAL } else { id::NO_START }, why, EMPTY);
        flush();
    }
}

// ---- bugs ----

fn panicked(p: &std::panic::PanicHookInfo) {
    let said = p.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
    let at = p.location().map_or(String::new(), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
    if !admit(&ERRORS, format!("panic {at}"), 0, || doc(|o| o.str("at", &at))) {
        return;
    }
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let attr = doc(|o| {
        // what it says may hold a piece of a document
        o.str("panic", &shape::scrub(&said, &Default::default(), &[], true));
        o.str("at", &at);
        let a = o.begin_el(ARRAY, b"backtrace");
        frames(&trace).into_iter().take(60).enumerate().for_each(|(i, f)| o.raw(STR, &idx(i), &V::str(&f).b));
        o.end(a);
    });
    line('E', "BUG", id::PANIC, "A bug in the server: a thread came to a state that must not be", &attr);
    flush();
}
/// "name (file:line)" for each function, from where the panic began.
fn frames(trace: &str) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    for l in trace.lines().map(str::trim) {
        if let Some(at) = l.strip_prefix("at ") {
            all.last_mut().into_iter().for_each(|f| f.push_str(&format!(" ({at})")));
        } else {
            all.push(l.split_once(": ").map_or(l, |x| x.1).into());
        }
    }
    // from the hook up to the function that panicked, all are the standard library's
    let begin = all.iter().position(|f| f.contains("panic_fmt")).unwrap_or(0);
    let begin = begin + all[begin..].iter().take_while(|f| ["panicking::", "option::", "result::", "slice::index", "str::"].iter().any(|w| f.starts_with(&format!("core::{w}")) || f.starts_with("std::panicking"))).count();
    all.drain(..begin);
    all
}
/// A command ended in a panic. Called where it was caught, which knows what the command was.
pub fn broke(sess: &Session, sent: Option<&[u8]>) {
    if let (true, Some(body)) = (on(), sent) {
        let attr = doc(|o| about(sess, body, o));
        put(&line_of('E', "BUG", id::BROKE, &ctx(sess), "The command that met the bug", &attr));
    }
}

// ---- commands that fail ----

/// The command that a thread runs, for a crash in the middle of it: where its message is, and when it began.
#[derive(Clone, Copy)]
struct Running {
    at: *const u8,
    len: usize,
    since: i64,
}
const NOTHING: Running = Running { at: std::ptr::null(), len: 0, since: 0 };
struct Met {
    e: Err,
    /// 0: the whole command failed. Else so many of its statements did, and this is the first one's error.
    some: usize,
}
thread_local! {
    static RUNNING: Cell<Running> = const { Cell::new(NOTHING) };
    /// The error in the reply that was just made.
    static MET: RefCell<Option<Met>> = const { RefCell::new(None) };
}
/// A command begins. The body has to stay where it is until [after].
#[inline]
pub fn before(body: &[u8]) {
    if on() {
        RUNNING.set(Running { at: body.as_ptr(), len: body.len(), since: recent::clock() });
    }
}
/// An error goes into a reply.
pub fn met(e: &Err, some: usize) {
    if on() {
        MET.with_borrow_mut(|m| {
            if m.is_none() || some == 0 {
                *m = Some(Met { e: Err { code: e.code, msg: e.msg.clone(), extra: vec![] }, some });
            }
        });
    }
}
/// So many statements of the write failed in the end.
pub fn count(n: usize) {
    MET.with_borrow_mut(|m| m.iter_mut().filter(|m| m.some > 0).for_each(|m| m.some = n));
}
/// The command is over, or `again`: it will begin anew on another thread or later.
#[inline]
pub fn after(sess: &Session, sent: Option<(&[u8], &[(&str, &[u8])])>, again: bool) {
    let r = RUNNING.replace(NOTHING);
    if on()
        && let Some(m) = MET.take()
        && !again
    {
        // (what could not be read has not run)
        let ms = if r.since == 0 { 0 } else { (recent::clock() - r.since) / 1000 };
        failed(sess, sent.unwrap_or((EMPTY, &[])), m, ms);
    }
}
fn ctx(sess: &Session) -> String {
    format!("conn{}", sess.id)
}
fn about(sess: &Session, body: &[u8], o: &mut Vec<u8>) {
    let first = iter(body).next().unwrap_or(El::MISSING);
    let db = opt_str(body, "$db").unwrap_or("");
    let coll = if first.key == b"getMore" { opt_str(body, "collection") } else { first.as_str() };
    o.str("ns", &coll.map_or(db.to_string(), |c| format!("{db}.{c}")));
    let name = String::from_utf8_lossy(first.key);
    o.doc("command", &shape::command(&crate::commands::cmd::shown(crate::commands::table::named(&name).unwrap_or(&crate::commands::table::NONE), body)));
    o.str("remote", &sess.who.addr);
    if !sess.who.app().is_empty() {
        o.str("appName", sess.who.app());
    }
    if let Some(u) = sess.users.first() {
        o.str("user", &format!("{}@{}", u.0, u.1));
    }
}
/// Errors that are the server's or the machine's fault, and not the request's.
fn grave(code: i32) -> bool {
    matches!(code, INTERNAL_ERROR | UNKNOWN_ERROR | FILE_STREAM_FAILED | LOG_WRITE_FAILED | INDEX_ALREADY_EXISTS | EXCEEDED_MEMORY_LIMIT | DAMAGED | OUT_OF_DISK_SPACE | LOCK_TIMEOUT | QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED)
}
fn failed(sess: &Session, (body, seqs): (&[u8], &[(&str, &[u8])]), m: Met, ms: i64) {
    FAILED.fetch_add(1, Relaxed);
    let first = iter(body).next().unwrap_or(El::MISSING);
    let name = String::from_utf8_lossy(first.key).into_owned();
    // (whoever has not signed in can make up any number of names, and must not use up the lines of the others)
    let stranger = sess.users.is_empty() && m.e.code == UNAUTHORIZED;
    let place = if stranger { String::new() } else { format!("{}.{}", opt_str(body, "$db").unwrap_or(""), first.as_str().or(opt_str(body, "collection")).unwrap_or("")) };
    let alike = || {
        doc(|o| {
            o.str("command", &name);
            o.str("ns", &place);
            o.i32("errCode", m.e.code);
            o.str("errName", &code_text(m.e.code));
        })
    };
    if !admit(if sess.users.is_empty() { &STRANGERS } else { &ERRORS }, format!("{name}\0{place}\0{}", m.e.code), ms, alike) {
        return;
    }
    let attr = doc(|o| {
        o.i32("errCode", m.e.code);
        o.str("errName", &code_text(m.e.code));
        o.str("errMsg", &shape::message(&m.e.msg, body, seqs));
        if m.some > 0 {
            o.i64("failedStatements", m.some as i64);
        }
        about(sess, body, o);
        o.i64("durationMillis", ms.max(0));
    });
    let (n, text) = if m.some > 0 { (id::WRITE_ERRORS, "Some statements of a write failed") } else { (id::ERROR, "Command failed") };
    put(&line_of(if grave(m.e.code) { 'E' } else { 'W' }, "COMMAND", n, &ctx(sess), text, &attr));
}

// ---- what comes too often ----

/// So many lines alike are written in a minute, and so many of all kinds; the rest is counted.
const ALIKE: u32 = 10;
const KINDS: usize = 1000;
struct Kind {
    since: Instant,
    written: u32,
    held: u64,
    /// Milliseconds: the longest that was written, and of those held back the sum and the longest.
    seen: i64,
    sum: i64,
    most: i64,
    what: Vec<u8>,
}
type Kinds = Mutex<Option<HashMap<String, Kind>>>;
static ERRORS: Kinds = Mutex::new(None);
/// Errors of those who have not signed in, where that is asked for or not.
static STRANGERS: Kinds = Mutex::new(None);
static SLOWS: Kinds = Mutex::new(None);
/// Is a line about this to be written? One that took twice as long as any before it always is.
fn admit(all: &Kinds, key: String, ms: i64, what: impl FnOnce() -> Vec<u8>) -> bool {
    let mut all = lock(all);
    let all = all.get_or_insert_default();
    // names can be made up, so there is an end to them
    let (key, what) = if all.len() < KINDS || all.contains_key(&key) { (key, Some(what)) } else { (String::new(), None) };
    let k = all.entry(key).or_insert_with(|| Kind { since: Instant::now(), written: 0, held: 0, seen: 0, sum: 0, most: 0, what: what.map_or_else(|| EMPTY.to_vec(), |w| w()) });
    if k.written < ALIKE || ms > 2 * k.seen.max(500) {
        k.written += 1;
        k.seen = k.seen.max(ms);
        return true;
    }
    k.held += 1;
    k.sum += ms;
    k.most = k.most.max(ms);
    false
}
/// Tells how many lines were held back, a minute after the first of their kind.
fn settle(now: bool) {
    for (all, msg) in [(&ERRORS, "More of the same error"), (&STRANGERS, "More of the same error"), (&SLOWS, "More of the same slow query")] {
        let mut done = vec![];
        if let Some(all) = &mut *lock(all) {
            all.retain(|_, k| {
                let keep = !now && k.since.elapsed().as_secs() < 60;
                if !keep && k.held > 0 {
                    done.push(doc(|o| {
                        o.i64("times", k.held as i64);
                        o.i64("seconds", k.since.elapsed().as_secs() as i64);
                        o.i64("averageMillis", k.sum / k.held as i64);
                        o.i64("longestMillis", k.most);
                        iter(&k.what).for_each(|e| o.el(&e));
                    }));
                }
                keep
            });
        }
        done.iter().for_each(|d| line('W', "COMMAND", id::MORE, msg, d));
    }
}

// ---- slow operations ----

/// Collections with slow operations, to be described: when each was last. None: not yet.
static PLACES: Mutex<Option<HashMap<String, Option<Instant>>>> = Mutex::new(None);

/// An operation was slow. `d`: what the profiler says of it; `first`: the first statement of an update or delete.
pub fn slow(d: &[u8], first: Option<&[u8]>, conn: i64) {
    if !on() {
        return;
    }
    SLOW.fetch_add(1, Relaxed);
    let (ns, ms) = (opt_str(d, "ns").unwrap_or(""), opt_int(d, "millis", 0));
    let mut c = shape::command(opt_doc(d, "command"));
    if let Some(f) = first {
        let f = shape::command(f);
        c = doc(|o| iter(&c).filter(|e| !matches!(e.key, b"updates" | b"deletes")).chain([El { t: DOC, key: b"first", v: &f }]).for_each(|e| o.el(&e)));
    }
    let plan = opt_str(d, "planSummary").unwrap_or("");
    let what = || {
        doc(|o| {
            o.str("ns", ns);
            o.doc("command", &c);
            o.str("planSummary", plan);
        })
    };
    let sort = |c: &[u8]| iter(c).filter(|e| !matches!(e.key, b"getMore" | b"limit" | b"skip" | b"batchSize")).fold(0, |h, e| h ^ hash_bytes(hash_bytes(1, e.key), e.v));
    if !admit(&SLOWS, format!("{ns}\0{plan}\0{:x}", sort(&c)), ms, what) {
        return;
    }
    if let Some(p) = Some(&mut *lock(&PLACES)).map(|p| p.get_or_insert_default()).filter(|p| p.len() < KINDS) {
        p.entry(ns.into()).or_insert(None);
    }
    let attr = doc(|o| {
        for e in iter(d) {
            match e.key {
                b"_id" | b"allUsers" | b"protocol" | b"isFromPriorityPortConnection" | b"numYield" | b"nBatches" | b"ts" | b"opid" | b"micros" | b"planRanker" | b"queryFramework" | b"cursorid" => {}
                b"op" => o.raw(e.t, b"type", e.v),
                b"command" => o.doc("command", &c),
                b"originatingCommand" => o.doc("originatingCommand", &shape::command(e.v)),
                b"errMsg" => o.str("errMsg", &shape::message(&e.text(), opt_doc(d, "command"), &[])),
                b"responseLength" => o.raw(e.t, b"reslen", e.v),
                b"client" => o.raw(e.t, b"remote", e.v),
                b"user" if e.text().is_empty() => {}
                b"planSummary" => o.str("planSummary", &shape::cut(plan, 600)),
                b"millis" => o.raw(e.t, b"durationMillis", e.v),
                _ => o.el(&e),
            }
        }
    });
    put(&line_of('I', "COMMAND", id::SLOW, &if conn > 0 { format!("conn{conn}") } else { "-".into() }, "Slow query", &attr));
}
/// Says of the collections with slow operations how large they are and which indexes they have, once an hour.
fn describe(srv: &Server) {
    let mut due = vec![];
    if let Some(all) = &mut *lock(&PLACES) {
        all.retain(|_, t| t.is_none_or(|t| t.elapsed().as_secs() < 3600));
        for (ns, t) in all.iter_mut().filter(|x| x.1.is_none()).take(5) {
            *t = Some(Instant::now());
            due.push(ns.clone());
        }
    }
    for ns in due {
        let Ok(Some(c)) = srv.db.any(&ns) else { continue };
        let Ok(d) = c.look() else { continue };
        let attr = doc(|o| {
            o.str("ns", &ns);
            o.i64("documents", d.ids.count as i64);
            let a = o.begin_el(ARRAY, b"indexes");
            for (i, x) in d.idx.iter().take(64).enumerate() {
                let at = o.begin_el(DOC, &idx(i));
                o.str("name", &x.def.name);
                o.doc("key", &x.def.key_doc);
                [("unique", x.def.unique), ("sparse", x.def.sparse), ("hidden", x.def.hidden), ("partial", x.def.partial.is_some()), ("ttl", x.def.ttl.is_some())].iter().filter(|f| f.1).for_each(|f| o.bool(f.0, true));
                o.end(at);
            }
            o.end(a);
        });
        drop(d);
        line('I', "INDEX", id::COLLECTION, "A collection with slow queries", &attr);
    }
}

// ---- every minute ----

struct Minute {
    at: Instant,
    was: recent::Values,
    made: i64,
}
static LAST: Mutex<Option<Minute>> = Mutex::new(None);
/// Called every second or so.
pub fn tick(srv: &Server) {
    if !on() {
        return;
    }
    settle(false);
    describe(srv);
    let mut last = lock(&LAST);
    let secs = match &*last {
        Some(m) if m.at.elapsed().as_secs() < 60 => return,
        Some(m) => m.at.elapsed().as_secs_f64(),
        None => 0.0,
    };
    let (now, made) = (recent::values(srv), srv.clients.came());
    let was = last.replace(Minute { at: Instant::now(), was: now, made });
    let Some(was) = was else { return };
    let did: Vec<f64> = (0..recent::SUMS).map(|i| (now[i] - was.was[i]).max(0.0)).collect();
    // Drivers ask every ten seconds whether the server is there. A server that does nothing else need not wake a disk for this
    let (slow, failed) = (SLOW.swap(0, Relaxed), FAILED.swap(0, Relaxed));
    let idle = did[..5].iter().sum::<f64>() + did[6] == 0.0 && did[5] < 200.0 && slow + failed == 0;
    static QUIET: AtomicU64 = AtomicU64::new(0);
    if idle && QUIET.fetch_add(1, Relaxed) % 60 != 0 {
        return;
    }
    if !idle {
        QUIET.store(0, Relaxed);
    }
    let attr = doc(|o| {
        o.i64("seconds", secs.round() as i64);
        let d = o.begin_el(DOC, b"operations");
        ["insert", "query", "update", "delete", "getmore", "command", "aggregate"].iter().zip(&did).filter(|x| *x.1 > 0.0).for_each(|(k, n)| o.i64(k, *n as i64));
        o.end(d);
        for (k, i) in [("averageReadMicros", 7), ("averageWriteMicros", 9)] {
            if did[i + 1] > 0.0 {
                o.i64(k, (did[i] / did[i + 1]) as i64);
            }
        }
        o.i64("slow", slow as i64);
        o.i64("failed", failed as i64);
        o.i64("bytesIn", did[11] as i64);
        o.i64("bytesOut", did[12] as i64);
        o.i64("processorPercent", (did[13] / secs / 10_000.0).round() as i64); // of one core
        o.i64("connections", now[recent::CONNECTIONS] as i64);
        o.i64("newConnections", made - was.made);
        o.i64("memoryMB", now[recent::MEMORY] as i64 >> 10);
        o.i64("indexMB", (work::indexed().0 >> 20) as i64);
        if let Some(d) = sys::disk(Path::new(&srv.db.dir)) {
            o.i64("diskFreeMB", (d.2 >> 20) as i64);
        }
    });
    line('I', "STATS", id::MINUTE, "The last minute", &attr);
}
/// What a command that just ended leaves for [slow], when it was slow.
pub fn kept(cx: &mut Cx, d: &[u8]) {
    if on() {
        let first = match cx.name {
            "update" => cx.docs("updates").ok().and_then(|mut d| d.0.next()),
            "delete" => cx.docs("deletes").ok().and_then(|mut d| d.0.next()),
            _ => None,
        };
        slow(d, first, cx.sess.id);
    }
}

// ---- the programs beside the server ----

/// In the user's home: what kept the shell, the operations of the command line, restore and backup from doing their work, where
/// no server could note it.
const TOOLS: &str = ".kalkidb_log";
pub fn tools() -> Option<PathBuf> {
    std::env::home_dir().filter(|h| h.is_dir()).map(|h| h.join(TOOLS))
}
pub fn tool(what: &str, msg: &str) {
    let Some(p) = tools() else { return };
    // the first line says it; a usage text may follow
    let msg = shape::scrub(msg.lines().next().unwrap_or(""), &HashSet::new(), &[], true);
    if p.metadata().is_ok_and(|m| m.len() > 1 << 20) {
        _ = std::fs::remove_file(&p);
    }
    let attr = doc(|o| o.str("version", env!("CARGO_PKG_VERSION")));
    // a home that can't be written to is no reason to say more than the user has been told
    _ = sys::private_to_append(&p).and_then(|mut f| f.write_all(line_of('E', "TOOL", 0, what, &msg, &attr).as_bytes()));
}
