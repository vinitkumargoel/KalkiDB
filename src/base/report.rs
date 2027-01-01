//! What the database has to say to whoever runs it: on standard error, or to the application that it is inside of.
use crate::base::clock;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
#[cfg(feature = "embed")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// What was said, for the command getLog.
struct Said {
    /// All lines since the start.
    count: u64,
    /// The last KEPT of them.
    lines: VecDeque<String>,
    /// The warnings until the server took its first client.
    warnings: Vec<String>,
}
const NOTHING: Said = Said { count: 0, lines: VecDeque::new(), warnings: Vec::new() };
const KEPT: usize = 1024;
static SAID: Mutex<Said> = Mutex::new(NOTHING);
/// The server is up: what it warns of now is no warning of the start.
static STARTED: AtomicBool = AtomicBool::new(false);
pub fn started() {
    STARTED.store(true, Relaxed);
}

static INSIDE: AtomicBool = AtomicBool::new(false);
type Hears = Box<dyn Fn(&str) + Send>;
static HEARS: Mutex<Option<Hears>> = Mutex::new(None);
/// From here on the log goes to the application that the database runs in, if that wants it, and not to standard error.
#[cfg(feature = "embed")]
pub fn inside() {
    INSIDE.store(true, Relaxed);
}
/// Does the database run inside an application?
pub fn is_inside() -> bool {
    INSIDE.load(Relaxed)
}
/// Somebody hears the log, or is about to.
#[cfg(feature = "embed")]
static HEARD: AtomicBool = AtomicBool::new(false);
/// Commands that run while nobody does.
#[cfg(feature = "embed")]
static UNHEARD: AtomicUsize = AtomicUsize::new(0);
/// Changing who hears, one at a time.
#[cfg(feature = "embed")]
static ONE: Mutex<()> = Mutex::new(());
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    use crate::base::fork::renew;
    renew(&SAID, NOTHING);
    renew(&ONE, ());
    renew(&HEARS, None);
    UNHEARD.store(0, SeqCst); // those commands are not in this process
}
/// Who gets the lines of the log.
#[cfg(feature = "embed")]
pub fn hear(f: Option<Hears>) {
    inside();
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let some = f.is_some();
    if some {
        HEARD.store(true, SeqCst);
        while UNHEARD.load(SeqCst) > 0 {
            std::thread::sleep(std::time::Duration::from_micros(20));
        }
    }
    *HEARS.lock().unwrap_or_else(|e| e.into_inner()) = f;
    HEARD.store(some, SeqCst);
}
/// Runs a command whose caller has what a hearer may wait for, such as the lock of Python's interpreter. Any lock in here may
/// belong to a thread that is telling a line, so nobody may hear it before the command has ended. None: somebody does already.
#[cfg(feature = "embed")]
pub fn unheard<T>(f: impl FnOnce() -> T) -> Option<T> {
    UNHEARD.fetch_add(1, SeqCst);
    let r = (!HEARD.load(SeqCst)).then(f);
    UNHEARD.fetch_sub(1, SeqCst);
    r
}
/// The log files: they get all lines too, once they have said how. A server without them sets nothing here.
pub struct Files {
    /// A line for the operator's screen.
    pub tell: fn(&str),
    /// One with a severity and the part of the server that speaks.
    pub say: fn(char, &str, &str),
}
static FILES: OnceLock<Files> = OnceLock::new();
pub fn to_files(f: Files) {
    _ = FILES.set(f);
}
/// A text from a client, such as a name, must not begin a line of its own here, nor command the terminal.
fn plain(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains(|c: char| c.is_control()) {
        return s.into();
    }
    let mut o = String::with_capacity(s.len() + 16);
    s.chars().for_each(|c| if c.is_control() { o.extend(c.escape_default()) } else { o.push(c) });
    o.into()
}
/// Writes a line where the operator sees it.
pub fn tell(line: std::fmt::Arguments) {
    if let Some(f) = FILES.get() {
        (f.tell)(&line.to_string());
    }
    show(line);
}
/// The same for a line whose end holds data, which the log files go without.
pub fn tell_apart(line: &str, data: &str) {
    if let Some(f) = FILES.get() {
        (f.tell)(line);
    }
    show(format_args!("{line}{}", plain(data)));
}
/// What stands there may be a file on a full disk. Nobody can be told then, and the work goes on all the same.
fn put(line: std::fmt::Arguments) {
    use std::io::Write;
    _ = writeln!(std::io::stderr(), "{line}");
}
fn show(line: std::fmt::Arguments) {
    if !INSIDE.load(Relaxed) {
        return put(format_args!("{line}"));
    }
    match &*HEARS.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(f) => f(&line.to_string()),
        // the database has failed, and somebody will ask why
        None if line.to_string().starts_with("fatal") => put(format_args!("kalkidb: {line}")),
        None => {}
    }
}
/// Writes to the log: the severity (I, W, E), the part of the server that speaks, and what it has to say.
pub fn say(severity: char, part: &str, msg: &str) {
    if let Some(f) = FILES.get() {
        (f.say)(severity, part, msg);
    }
    show(format_args!("{}{}", if severity == 'W' { "WARNING: " } else { "" }, plain(msg)));
    let mut text = String::new();
    for c in msg.chars() {
        match c {
            '"' | '\\' => text.extend(['\\', c]),
            c if c < ' ' => text.push_str(&format!("\\u{:04x}", c as u32)),
            c => text.push(c),
        }
    }
    let at = clock::iso(clock::now_ms());
    let ctx = std::thread::current().name().unwrap_or("main").to_string();
    let line = format!(r#"{{"t":{{"$date":"{at}"}},"s":"{severity}","c":"{part}","id":0,"ctx":"{ctx}","msg":"{text}"}}"#);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    // an application never starts a server, so all its warnings are of the start: hence the limit
    if severity == 'W' && !STARTED.load(Relaxed) && said.warnings.len() < KEPT {
        said.warnings.push(line.clone());
    }
    said.count += 1;
    said.lines.push_back(line);
    if said.lines.len() > KEPT {
        said.lines.pop_front();
    }
}
/// How many lines there were since the start, and the last ones.
pub fn latest() -> (u64, Vec<String>) {
    let said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    (said.count, said.lines.iter().cloned().collect())
}
/// The warnings of the start, and how many there are.
pub fn warnings() -> (u64, Vec<String>) {
    let said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    (said.warnings.len() as u64, said.warnings.clone())
}
/// Why something cannot be had without a replica set: in MongoDB's words, or for an application.
pub fn no_set(theirs: &'static str) -> &'static str {
    if is_inside() { "transactions, retryable writes and change streams need a database that is opened with the option for transactions" } else { theirs }
}
