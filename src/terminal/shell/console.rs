//! The shell behind the dashboard's page Console. It is the same language and the same lib.js as `kalkidb shell`, but it runs inside the
//! server, so it has none of the functions that reach the machine: no files, no environment, no other connections, no signing in. Each
//! command runs as whoever has sent the line, as a command of the dashboard's other pages does, and with nothing more.
//!
//! A console is a thread with an engine of its own, so that variables, `use` and `it` last from one line to the next.
use super::script::{Engine, Form, NATIVES, Out, to_doc_value, unfinished};
use crate::base::err::*;
use crate::base::{threads, work};
use crate::commands::cmd::Server;
use crate::doors::dashboard::{Console, Line};
use crate::doors::run::{self, Known};
use crate::doors::web_server::Peer;
use crate::scripts::library::{self, Class, Spec, f};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Src};
use crate::scripts::vm::{Js, R};
use crate::types::bson::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::*;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The name of its sessions, as other tools show it.
const NAME: &str = "KalkiDB console";
/// How long a line may run.
const LONGEST: Duration = Duration::from_secs(60);
/// A console that nobody has used for so long is closed, and its variables are gone.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// Consoles at a time, of all users and of one.
const MOST: usize = 8;
const MOST_OF_ONE: usize = 3;
/// Most bytes the variables of a console may hold.
const HEAP: usize = 128 << 20;
/// Most bytes of an answer, and of a line.
const TEXT: usize = 512 << 10;
const CODE: usize = 256 << 10;
/// What of the shell's own functions a console may have: they work on values only.
const SHARED: [&str; 9] = ["__parts", "__inspect", "__ejson", "__unjson", "__double", "__number", "__settle", "__open", "__version"];

/// Who a console belongs to, and which of their pages.
type Key = ([u8; 16], String);
type All = Arc<Mutex<HashMap<Key, Open>>>;
/// One console, as those who send lines to it see it.
struct Open {
    jobs: SyncSender<Job>,
    stop: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    used: Instant,
}
/// A line on its way to the thread of its console.
struct Job {
    at: At,
    code: String,
    /// The line is not to be run, but its end completed.
    complete: bool,
    answer: SyncSender<Done>,
}
/// For whom commands run. Each line brings its own: a right that was taken away is gone with the next one.
struct At {
    srv: Arc<Server>,
    peer: Peer,
    user: Option<Known>,
    stop: Arc<AtomicBool>,
}
#[derive(Default)]
struct Done {
    text: String,
    failed: bool,
    db: String,
    /// The page is to be cleared.
    clear: bool,
    /// The console can't go on, and the next line gets a new one.
    closed: bool,
    start: String,
    names: Vec<String>,
}
thread_local! {
    static AT: RefCell<Option<At>> = const { RefCell::new(None) };
    /// What the line has printed so far, and whether it asked to clear the page.
    static PRINTED: RefCell<(String, bool)> = const { RefCell::new((String::new(), false)) };
}

#[derive(Default)]
pub struct Consoles {
    all: All,
}
impl Console for Consoles {
    fn run(&self, line: Line, o: &mut Vec<u8>) -> Res<()> {
        if crate::scripts::function::OFF.load(Relaxed) {
            return bad("Scripts are switched off on this server (--noscripting), so the console is too.");
        }
        let text = |k| opt_str(line.body, k).unwrap_or("");
        let (id, code, complete) = (text("id"), text("code"), opt_bool(line.body, "complete", false));
        if id.is_empty() || id.len() > 64 {
            return bad("The page sent no console.");
        }
        let owner = line.user.map_or([0; 16], |u| u.1);
        let key = (owner, id.to_string());
        if opt_bool(line.body, "close", false) {
            if let Some(c) = self.all.lock().unwrap_or_else(PoisonError::into_inner).remove(&key) {
                c.stop.store(true, Relaxed);
            }
            return Ok(());
        }
        if code.len() > CODE {
            return bad("This is longer than the console takes.");
        }
        if !complete && unfinished(code) {
            o.bool("more", true);
            return Ok(());
        }
        let (jobs, stop, busy, fresh) = self.open(&key, text("db"))?;
        if busy.swap(true, SeqCst) {
            return bad("This console still runs the line before.");
        }
        let (answer, done) = sync_channel(1);
        let at = At { srv: line.srv.clone(), peer: line.peer.clone(), user: line.user.cloned(), stop: stop.clone() };
        let sent = jobs.send(Job { at, code: code.to_string(), complete, answer });
        let d = loop {
            if sent.is_err() {
                break None;
            }
            match done.recv_timeout(Duration::from_millis(50)) {
                Ok(d) => break Some(d),
                Err(RecvTimeoutError::Disconnected) => break None,
                // the person has pressed Stop, or has gone: said again and again, as a run that just begins forgets it
                Err(RecvTimeoutError::Timeout) if (line.gone)() => stop.store(true, Relaxed),
                Err(RecvTimeoutError::Timeout) => {}
            }
        };
        busy.store(false, SeqCst);
        let Some(d) = d else {
            self.all.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
            return bad("The console stopped. The next line gets a new one.");
        };
        if d.closed {
            self.all.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
        }
        if complete {
            o.str("start", &d.start);
            o.raw(ARRAY, b"names", &V::array(d.names.iter().map(|n| V::str(n))).b);
        } else {
            o.str("out", &d.text);
            o.bool("failed", d.failed);
            o.str("db", &d.db);
            o.bool("fresh", fresh);
            o.bool("clear", d.clear);
            o.bool("closed", d.closed);
        }
        Ok(())
    }
}
type Ways = (SyncSender<Job>, Arc<AtomicBool>, Arc<AtomicBool>, bool);
impl Consoles {
    /// The console of this key, which is made if there is none. The last part: it is new.
    fn open(&self, key: &Key, db: &str) -> Res<Ways> {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = all.get_mut(key) {
            c.used = Instant::now();
            return Ok((c.jobs.clone(), c.stop.clone(), c.busy.clone(), false));
        }
        // room is made by closing the one that was used longest ago: of this user's first
        let one = all.keys().filter(|k| k.0 == key.0).count() >= MOST_OF_ONE;
        if one || all.len() >= MOST {
            let idle = all.iter().filter(|(k, c)| (!one || k.0 == key.0) && !c.busy.load(SeqCst));
            let Some(old) = idle.min_by_key(|(_, c)| c.used).map(|(k, _)| k.clone()) else {
                return bad("Too many consoles are running a line. Try again when one is done.");
            };
            all.remove(&old);
        }
        let (jobs, take) = sync_channel(1);
        let (stop, busy) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let db = if db.is_empty() { "test" } else { db }.to_string();
        let (s, a, k) = (stop.clone(), Arc::downgrade(&self.all), key.clone());
        let t = std::thread::Builder::new().name("console".into()).stack_size(threads::STACK);
        t.spawn(move || {
            serve(take, &db, s);
            // (it has been idle: unless another has its place by now, it is taken out of the list)
            if let Some(all) = a.upgrade() {
                let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
                if all.get(&k).is_some_and(|c| c.used.elapsed() >= IDLE && !c.busy.load(SeqCst)) {
                    all.remove(&k);
                }
            }
        })
        .map_err(|e| Err { code: INTERNAL_ERROR, msg: format!("no thread for a console: {e}"), extra: vec![] })?;
        all.insert(key.clone(), Open { jobs: jobs.clone(), stop: stop.clone(), busy: busy.clone(), used: Instant::now() });
        Ok((jobs, stop, busy, true))
    }
}

/// The thread of one console: one line after the other, until it is closed or idle.
fn serve(jobs: Receiver<Job>, db: &str, stop: Arc<AtomicBool>) {
    let mut engine: Option<Engine> = None;
    while let Ok(job) = jobs.recv_timeout(IDLE) {
        let Job { at, code, complete, answer } = job;
        AT.set(Some(at));
        PRINTED.set(Default::default());
        let d = one(&mut engine, db, &stop, &code, complete);
        AT.set(None);
        work::end();
        let closed = d.closed;
        let _ = answer.send(d);
        if closed {
            return;
        }
    }
}
fn one(engine: &mut Option<Engine>, db: &str, stop: &Arc<AtomicBool>, code: &str, complete: bool) -> Done {
    let mut d = Done::default();
    let e = match engine {
        Some(e) => e,
        None => {
            let shared = NATIVES.iter().filter(|s| SHARED.contains(&s.name));
            match Engine::with(&mut shared.chain(HERE), db, 0, HEAP, stop.clone(), Some(LONGEST)) {
                Ok(e) => engine.insert(e),
                Err(e) => return Done { text: e, failed: true, closed: true, ..d },
            }
        }
    };
    if complete {
        (d.start, d.names) = e.names(code);
        d.names.truncate(200);
        return d;
    }
    let began = Instant::now();
    let r = e.run(code, Form::Shell, None);
    let late = began.elapsed() >= LONGEST;
    let (mut text, clear) = PRINTED.take();
    let mut add = |t: &str| {
        if !t.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(t);
        }
    };
    match r {
        Out::Done(t) => add(&t.unwrap_or_default()),
        Out::Failed(m) => {
            d.failed = true;
            // what holds too much stays full, so the next line begins afresh
            d.closed = m.contains("out of memory");
            add(&m);
        }
        Out::Ended => {
            d.failed = true;
            add("Stopped.");
        }
    }
    if late && d.failed {
        add("A line may run for 60 seconds. For longer work, use kalkidb shell.");
    }
    if text.len() > TEXT {
        let mut end = TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n… the rest is left out. Ask for less, with a filter or .limit().");
    }
    (d.text, d.clear) = (text, clear);
    if let Out::Done(Some(name)) = e.run("String(db)", Form::Shell, None) {
        d.db = name;
    }
    d
}

// ---- what lib.js finds in place of the functions of script.rs ----

static HERE: &[Spec] = &[
    library::w("__here", library::What::Str("dashboard")),
    f("__run", 3, command),
    f("__info", 1, info),
    f("__print", 1, print),
    f("__warn", 1, print),
    f("__env", 0, |js, _, _| Ok(Obj(js.plain()?))),
    f("__cls", 0, |_, _, _| {
        PRINTED.with_borrow_mut(|p| *p = (String::new(), true));
        Ok(Undef)
    }),
    f("__close", 1, |_, _, _| Ok(Undef)),
    f("__quit", 1, |js, _, _| js.throw(Class::Error, "There is nothing to leave here. Start afresh with the button New session.")),
    f("__load", 1, |js, _, _| js.throw(Class::Error, "The console reads no files. Use kalkidb shell for that.")),
    f("__connect", 1, |js, _, _| js.throw(Class::Error, "The console works with this server only.")),
    f("__auth", 5, other_user),
    f("__logout", 1, other_user),
    f("__password", 1, |js, _, _| js.throw(Class::Error, "The console can't ask for a password. Put it in the command, as pwd.")),
];
fn other_user(js: &mut Js, _: Val, _: &Args) -> R<Val> {
    js.throw(Class::Error, "The console runs as who is signed in to the dashboard. To be another user, sign out there.")
}
fn print(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let t = js.display(a.at(js, 0))?;
    PRINTED.with_borrow_mut(|p| {
        if p.0.len() <= TEXT {
            if !p.0.is_empty() {
                p.0.push('\n');
            }
            p.0.push_str(&t);
        }
    });
    Ok(Undef)
}
fn answered(js: &mut Js, d: Vec<u8>) -> R<Val> {
    let d: Arc<[u8]> = d.into();
    js.grow(d.len())?;
    js.value(&El { t: DOC, key: b"", v: &d }, &Src::Own(d.clone()), 0, &d)
}
fn info(js: &mut Js, _: Val, _: &Args) -> R<Val> {
    answered(js, doc(|o| o.str("uri", "")))
}
/// __run(connection, database, command): the server's answer, for the user who sent the line.
fn command(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let db = js.display(a.at(js, 1))?;
    let c = to_doc_value(js, a.at(js, 2))?;
    if c.t != DOC {
        return js.type_error("a command has to be an object");
    }
    // a loop of commands does little work of its own, so the clock is looked at here
    work::look()?;
    // (nor may a line go on with data where the page may not begin one)
    if AT.with_borrow(|at| at.as_ref().is_some_and(|at| at.srv.auth && crate::replication::files::too_old(&at.srv))) {
        return js.throw(Class::Error, "This member of the replica set has not had the newest data for a while. Ask another one.");
    }
    let body = doc(|o| {
        iter(&c.b).filter(|e| e.key != b"$db").for_each(|e| o.el(&e));
        o.str("$db", &db);
    });
    if body.len() > MAX_MSG {
        return js.throw(Class::Error, "This command is larger than the server takes.");
    }
    let left = Instant::now() + work::left().unwrap_or(LONGEST);
    // on a thread of its own, since commands begin and end an account of their work, and the script has one
    let reply = AT.with_borrow(|at| {
        let at = at.as_ref()?;
        let wanted = || !at.stop.load(Relaxed) && !at.srv.quit.load(Acquire) && Instant::now() < left;
        std::thread::scope(|s| {
            let t = std::thread::Builder::new().stack_size(threads::STACK).spawn_scoped(s, || {
                let mut sess = run::session(&at.srv, NAME, &at.peer, at.user.as_ref());
                sess.person = true;
                run::counted(&at.srv, |stats| run::command_while(&at.srv, &mut sess, stats, &body, &wanted))
            });
            t.ok()?.join().ok()?
        })
    });
    match reply {
        Some(d) => answered(js, d),
        None => {
            work::look()?;
            js.throw(Class::Error, "The command was not answered.")
        }
    }
}
