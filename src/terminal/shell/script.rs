//! The bridge between the shell's scripts and the program: what src/terminal/shell/lib.js finds under names with two underscores.
use super::{CLEAR, ask_password, edit, put_text, show, tame};
use crate::base::err::*;
use crate::base::work;
use crate::types::ejson;
use crate::scripts::library::{self, Class, Spec, array, f, global};
use crate::scripts::parse::Parser;
use crate::scripts::program;
use crate::scripts::to_bson::{BAD, to_bson};
use crate::scripts::vm::name::Key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, CF, DATA, Kind, Src, W};
use crate::scripts::vm::{Js, R, Stop, Vm};
use crate::terminal::client::{Client, Options};
use crate::types::bson::*;
use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const LIB: &str = include_str!("lib.js");
/// Most of a command's documents that are sent at once, and most bytes of them.
const PART: usize = 100_000;
const PART_BYTES: usize = 16 << 20;
// Scripts call plain functions, which get nothing but their arguments. The shell is one thread and has one session.
thread_local! {
    /// The connections that scripts have made; the first is the shell's own.
    static LINKS: RefCell<Vec<Option<Client>>> = const { RefCell::new(vec![]) };
    /// Whether what scripts print may have colors.
    static COLORS: Cell<bool> = const { Cell::new(false) };
    /// Scripts being loaded, one by another
    static LOADING: Cell<u32> = const { Cell::new(0) };
}
/// Set by Ctrl-C, whose handler gets no argument.
static ENDED: OnceLock<Arc<AtomicBool>> = OnceLock::new();
fn ended() -> &'static Arc<AtomicBool> {
    ENDED.get_or_init(Arc::default)
}
/// Ctrl-C from now on ends what is running, and not the shell.
pub fn catch_signals() {
    ended();
    crate::base::sys::terminal::on_interrupt(|| _ = ENDED.get().inspect(|e| e.store(true, Relaxed)));
}
fn go_on() -> bool {
    !ended().load(Relaxed)
}

pub(super) static NATIVES: &[Spec] = &[
    f("__run", 3, run),
    f("__info", 1, info),
    f("__connect", 1, connect),
    f("__close", 1, |js, _, a| {
        let n = index(js, a)?;
        LINKS.with_borrow_mut(|l| l.get_mut(n).map(Option::take));
        Ok(Undef)
    }),
    f("__auth", 5, |js, _, a| {
        let n = index(js, a)?;
        let mut t = vec![];
        for i in 1..4 {
            let v = a.at(js, i);
            t.push(js.display(v)?);
        }
        let m = a.at(js, 4);
        let m = if m == Undef { None } else { Some(js.display(m)?) };
        let r = with(n, |c| c.sign_in(&t[0], &t[1], &t[2], m));
        r.or_else(|e| failed(js, e))?;
        Ok(Undef)
    }),
    f("__logout", 1, |js, _, a| {
        let n = index(js, a)?;
        with(n, |c| {
            c.forget();
            Ok(())
        })
        .or_else(|e| failed(js, e))?;
        Ok(Undef)
    }),
    f("__parts", 1, parts),
    f("__inspect", 2, |js, _, a| {
        let compact = js.to_int(a.at(js, 1))? as usize;
        let t = show::inspect(js, a.at(js, 0), show::Look { colors: COLORS.get() && compact > 0, compact })?;
        js.str(&t)
    }),
    f("__print", 1, |js, _, a| {
        let t = js.display(a.at(js, 0))?;
        put_text(&t);
        Ok(Undef)
    }),
    f("__warn", 1, |js, _, a| {
        let t = js.display(a.at(js, 0))?;
        std::eprintln!("{}", tame(&t));
        Ok(Undef)
    }),
    f("__ejson", 3, |js, _, a| {
        let v = to_doc_value(js, a.at(js, 0))?;
        let (relaxed, by) = (js.truthy(a.at(js, 1)), js.display(a.at(js, 2))?);
        let t = ejson_text(&v, relaxed).or_else(|e| failed(js, e))?;
        js.str(&if by.is_empty() { t } else { show::spread(&t, &by) })
    }),
    f("__unjson", 1, |js, _, a| {
        let t = js.display(a.at(js, 0))?;
        // any value may stand there, not only a document
        match ejson::read_document(format!("{{\"v\":{t}}}").as_bytes()) {
            Ok(d) => {
                let d: Arc<[u8]> = d.into();
                match get(&d, b"v") {
                    Some(e) => js.value(&e, &Src::Own(d.clone()), 0, &d),
                    None => Ok(Undef),
                }
            }
            Err(e) => js.throw(Class::SyntaxError, e.msg),
        }
    }),
    f("__double", 2, |js, _, a| {
        let d = js.to_number(a.at(js, 0))?;
        let Obj(p) = a.at(js, 1) else { return Ok(Num(d)) };
        Ok(Obj(js.make(Kind::Mongo(DOUBLE, Box::new(d.to_le_bytes())), p)?))
    }),
    f("__number", 1, |js, _, a| match a.at(js, 0) {
        Obj(o) => match &js.o(o).kind {
            Kind::Mongo(DOUBLE, b) => Ok(Num(f64::from_bits(rd64(b)))),
            _ => js.type_error("not a Double"),
        },
        v => Ok(v),
    }),
    f("__settle", 0, |js, _, _| program::settle(js).map(|_| Undef)),
    f("__open", 2, |js, _, a| {
        let Obj(l) = a.at(js, 0) else { return Ok(Undef) };
        if let Kind::Array(v) = &js.o(l).kind {
            let ids = v.iter().filter_map(|x| if let Obj(o) = x { Some(*o) } else { None }).collect();
            js.vm.open = (ids, a.at(js, 1));
        }
        Ok(Undef)
    }),
    f("__load", 1, |js, _, a| {
        let p = js.display(a.at(js, 0))?;
        let t = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) => return js.throw(Class::Error, format!("{p}: {e}")),
        };
        if LOADING.get() > 50 {
            return js.throw(Class::Error, format!("{p}: too many files load each other"));
        }
        LOADING.set(LOADING.get() + 1);
        let r = program::program(js, source(&t), false);
        LOADING.set(LOADING.get() - 1);
        r.map(|_| Undef)
    }),
    f("__password", 1, |js, _, a| {
        let t = js.display(a.at(js, 0))?;
        match ask_password(&t) {
            Ok(p) => js.str(&p),
            Err(e) => js.throw(Class::Error, e),
        }
    }),
    f("__env", 0, |js, _, _| {
        let o = js.plain()?;
        for (k, v) in std::env::vars_os() {
            let k = js.key_from(&k.to_string_lossy());
            let v = js.str(&v.to_string_lossy())?;
            js.define(o, k, v, DATA)?;
        }
        Ok(Obj(o))
    }),
    f("__quit", 1, |js, _, a| {
        let n = js.to_int(a.at(js, 0))? as i32;
        edit::restore();
        std::process::exit(n)
    }),
    f("__cls", 0, |_, _, _| {
        put_text(CLEAR);
        Ok(Undef)
    }),
    library::w("__version", library::What::Str(env!("CARGO_PKG_VERSION"))),
];
/// The program of a file, without a first line for the operating system.
pub fn source(t: &str) -> &str {
    let t = t.strip_prefix('\u{FEFF}').unwrap_or(t);
    if t.starts_with("#!") { t.find('\n').map_or("", |i| &t[i..]) } else { t }
}
fn index(js: &mut Js, a: &Args) -> R<usize> {
    Ok(js.to_int(a.at(js, 0))? as usize)
}
fn with<T>(n: usize, f: impl FnOnce(&mut Client) -> Res<T>) -> Res<T> {
    LINKS.with_borrow_mut(|l| match l.get_mut(n) {
        Some(Some(c)) => f(c),
        _ => err(HOST_UNREACHABLE, "this connection has been closed"),
    })
}
/// Throws what went wrong with a server, unless it was Ctrl-C.
fn failed<T>(js: &mut Js, e: Err) -> R<T> {
    if !go_on() {
        return Err(Err { code: INTERRUPTED, ..e }.into());
    }
    let class = if e.code == HOST_UNREACHABLE { "MongoNetworkError" } else { "MongoServerError" };
    let (k, g) = (js.key_from(class), js.vm.global);
    let c = js.get(Obj(g), k)?;
    let m = if e.code == HOST_UNREACHABLE {
        js.str(&e.msg)?
    } else {
        let d: Arc<[u8]> = doc(|o| {
            o.str("errmsg", &e.msg);
            o.i32("code", e.code);
            o.str("codeName", &code_text(e.code));
        })
        .into();
        js.value(&El { t: DOC, key: b"", v: &d }, &Src::Own(d.clone()), 0, &d)?
    };
    let x = js.construct(c, &[m], c)?;
    Err(Stop::Throw(x))
}
/// A value as BSON. What can't be that is an error that scripts can catch.
pub(super) fn to_doc_value(js: &mut Js, v: Val) -> R<V<'static>> {
    match to_bson(js, v) {
        Err(Stop::Fatal(e)) if e.msg.starts_with(BAD) => {
            let m = e.msg[BAD.len()..].split("', file :").next().unwrap_or("").to_string();
            js.throw(Class::TypeError, m)
        }
        r => r,
    }
}
fn ejson_text(v: &V, relaxed: bool) -> Res<String> {
    let (d, mut o) = (doc_of("v", v.t, &v.b), vec![]);
    if relaxed {
        ejson::write_document(&d, &mut o)?
    } else {
        ejson::write_canonical(&d, &mut o)?
    }
    let t = String::from_utf8_lossy(&o);
    let t = t.trim();
    // the value without the document around it
    Ok(t[t.find(':').map_or(0, |i| i + 1)..t.len() - 1].trim().to_string())
}
/// __run(connection, database, command): the server's answer.
fn run(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let n = index(js, a)?;
    let db = js.display(a.at(js, 1))?;
    let c = to_doc_value(js, a.at(js, 2))?;
    if c.t != DOC {
        return js.type_error("a command has to be an object");
    }
    match with(n, |l| l.run(&db, &c.b)) {
        Ok(d) => {
            let d: Arc<[u8]> = d.into();
            js.grow(d.len())?;
            js.value(&El { t: DOC, key: b"", v: &d }, &Src::Own(d.clone()), 0, &d)
        }
        Err(e) => failed(js, e),
    }
}
/// How many of the documents of a list go into each command.
fn parts(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let Obj(l) = a.at(js, 0) else { return js.type_error("not a list") };
    let list = array::items(js, l)?;
    let (mut out, mut n, mut size) = (vec![], 0, 0);
    for v in list {
        let len = to_doc_value(js, v)?.b.len();
        if n > 0 && (n == PART || size + len > PART_BYTES) {
            out.push(Num(n as f64));
            (n, size) = (0, 0);
        }
        (n, size) = (n + 1, size + len);
    }
    out.push(Num(n as f64));
    js.array(out)
}
/// Whose turn it is, for the prompt: the set and what this server is in it.
fn role(c: &Client) -> String {
    let set = opt_str(&c.hello, "setName");
    if opt_str(&c.hello, "msg") == Some("isdbgrid") {
        return "[mongos]".into();
    }
    let Some(set) = set else { return String::new() };
    let what = if opt_bool(&c.hello, "isWritablePrimary", false) {
        "primary"
    } else if opt_bool(&c.hello, "secondary", false) {
        "secondary"
    } else {
        "other"
    };
    format!("{set} [{what}]")
}
fn info(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let n = index(js, a)?;
    // who is the primary may have changed
    let d = with(n, |c| {
        Ok(doc(|o| {
            o.str("uri", &c.opts.shown());
            o.str("db", c.opts.db.as_deref().unwrap_or("test"));
            o.str("role", &role(c));
            if let Some(l) = &c.opts.level {
                o.str("level", l);
            }
            if let Some(w) = &c.opts.concern {
                o.doc("concern", w);
            }
        }))
    });
    let d: Arc<[u8]> = match d {
        Ok(d) => d.into(),
        Err(e) => return failed(js, e),
    };
    js.value(&El { t: DOC, key: b"", v: &d }, &Src::Own(d.clone()), 0, &d)
}
fn connect(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let t = js.display(a.at(js, 0))?;
    let mut o = Options::default();
    o.app = "kalkidb shell".into();
    let r = o.address(&t).and_then(|_| o.done());
    if let Err(e) = r {
        return js.throw(Class::Error, e);
    }
    let c = Client::connect(o);
    match c {
        Ok(c) => Ok(Num(link(c) as f64)),
        Err(e) => failed(js, e),
    }
}
fn link(mut c: Client) -> usize {
    c.go = go_on;
    LINKS.with_borrow_mut(|l| {
        l.push(Some(c));
        l.len() - 1
    })
}

/// What a line has come to.
pub enum Out {
    /// Text to show, if there is any
    Done(Option<String>),
    /// What went wrong, in words
    Failed(String),
    /// Ctrl-C
    Ended,
}
/// How the value of a line is shown.
#[derive(Clone, Copy, PartialEq)]
pub enum Form {
    Shell,
    Json { relaxed: bool },
    Nothing,
}
pub struct Engine {
    vm: Box<Vm>,
    /// Errors are shown as extended JSON too, relaxed or not.
    pub json: Option<bool>,
    /// Once set, what is running ends.
    pub stop: Arc<AtomicBool>,
    /// How long each run may take.
    limit: Option<Duration>,
}
impl Engine {
    pub fn new(c: Client, colors: bool) -> Engine {
        COLORS.set(colors);
        let db = c.opts.db.clone().unwrap_or("test".into());
        let n = link(c);
        let e = Engine::with(&mut NATIVES.iter(), &db, n, 4 << 30, ended().clone(), None);
        e.unwrap_or_else(|e| crate::base::stop::quit(format!("shell: {e}")))
    }
    /// An engine that reaches the world through these functions only, and holds `most` bytes at most.
    pub(super) fn with(natives: &mut dyn Iterator<Item = &'static Spec>, db: &str, n: usize, most: usize, stop: Arc<AtomicBool>, limit: Option<Duration>) -> Result<Engine, String> {
        let mut vm = Box::new(Vm::new());
        (vm.shell, vm.most) = (true, most);
        let mut e = Engine { vm, json: None, stop, limit };
        e.work(|js| {
            global::globals(js)?;
            for s in natives {
                let k = js.key_from(s.name);
                let p = library::make(js, s, k, true)?;
                js.define(js.vm.global, k, p.val, W | CF)?;
            }
            program::program(js, LIB, true)?;
            let db = js.str(db)?;
            js.global_call("__start", &[db, Num(n as f64)])
        })?;
        Ok(e)
    }
    /// Does something with the engine, and tidies up after it. An error is in words.
    fn work<T>(&mut self, f: impl FnOnce(&mut Js) -> R<T>) -> Result<T, String> {
        self.stop.store(false, Relaxed);
        work::begin(false, self.limit.map(|t| Instant::now() + t), vec![self.stop.clone()]);
        let mut js = Js { vm: &mut self.vm, docs: vec![], emit: None };
        let json = self.json;
        let r = f(&mut js).map_err(|e| match e {
            Stop::Throw(v) => {
                js.vm.temp.push(v);
                (js.vm.in_native, js.vm.quiet, js.vm.nest) = (false, false, 0);
                let place = match v {
                    Obj(o) => match &js.o(o).kind {
                        Kind::Error(t) if t.line > 0 => format!("\0{}:{}", t.line, t.col),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                let r = match json {
                    Some(relaxed) => js.global_call("__errorJson", &[v, Bool(relaxed)]),
                    None => js.global_call("__error", &[v]),
                };
                match r.and_then(|v| js.display(v)) {
                    Ok(t) => t + &place,
                    Err(_) => "an error that can't be shown".into(),
                }
            }
            Stop::Fatal(e) => e.msg.strip_prefix(BAD).map_or(e.msg.clone(), |m| m.split("', file :").next().unwrap_or(m).to_string()),
        });
        js.finish();
        r
    }
    /// Runs a program. `file`: it comes from one, so an error says where.
    pub fn run(&mut self, src: &str, form: Form, file: Option<&str>) -> Out {
        let words = word(src);
        let r = self.work(|js| {
            let v = match &words {
                Some(w) => {
                    let w = w.iter().map(|w| js.str(w)).collect::<R<Vec<_>>>()?;
                    w.iter().for_each(|w| js.vm.temp.push(*w));
                    js.global_call("__word", &w)?
                }
                None => program::program(js, src, false)?,
            };
            program::settle(js)?;
            js.vm.temp.push(v);
            let v = js.global_call("__await", &[v])?;
            js.vm.temp.push(v);
            let t = match form {
                Form::Shell => js.global_call("__show", &[v])?,
                Form::Json { relaxed } => js.global_call("__json", &[v, Bool(relaxed)])?,
                Form::Nothing => Undef,
            };
            if t == Undef { Ok(None) } else { js.display(t).map(Some) }
        });
        if self.stop.load(Relaxed) {
            return Out::Ended;
        }
        match r {
            Ok(t) => Out::Done(t),
            Err(m) => {
                let (m, place) = m.split_once('\0').unwrap_or((&m, ""));
                Out::Failed(match file {
                    Some(f) if !place.is_empty() => format!("{m}\n    at {f}:{place}"),
                    _ => m.to_string(),
                })
            }
        }
    }
    pub fn prompt(&mut self) -> String {
        self.work(|js| {
            let v = js.global_call("__prompt", &[])?;
            js.display(v)
        })
        .unwrap_or_else(|_| "> ".into())
    }
    /// What the end of a line can be completed to: what stands there of the name, and the names that begin like it.
    pub fn names(&mut self, line: &str) -> (String, Vec<String>) {
        self.work(|js| {
            let l = js.str(line)?;
            let v = js.global_call("__names", &[l])?;
            let (start, list) = (js.get(v, Key::index(0))?, js.get(v, Key::index(1))?);
            let start = js.display(start)?;
            let Obj(l) = list else { return Ok((start, vec![])) };
            let mut names = vec![];
            for n in array::items(js, l)? {
                let n = js.display(n)?;
                if n.starts_with(&start) {
                    names.push(n);
                }
            }
            names.sort();
            names.dedup();
            Ok((start, names))
        })
        .unwrap_or_default()
    }
}
impl Js<'_> {
    fn global_call(&mut self, name: &str, args: &[Val]) -> R<Val> {
        let (k, g) = (self.key_from(name), self.vm.global);
        let f = self.get(Obj(g), k)?;
        self.call(f, Undef, args)
    }
}
/// The shell's own words, which are no JavaScript: use shop, show dbs, it, exit.
fn word(src: &str) -> Option<Vec<String>> {
    let s = src.trim().trim_end_matches(';').trim_end();
    if s.contains('\n') {
        return None;
    }
    let mut all = s.split_whitespace();
    let first = all.next()?;
    let rest: Vec<String> = all.map(|w| w.trim_matches(['"', '\'']).to_string()).collect();
    let ok = match first {
        "use" | "show" => !rest.first().is_some_and(|r| r.starts_with(['=', '(', '.', '['])),
        "it" | "exit" | "quit" | "cls" => rest.is_empty(),
        "help" => rest.len() < 2 && !rest.first().is_some_and(|r| r.starts_with(['=', '(', '.'])),
        _ => false,
    };
    ok.then(|| std::iter::once(first.to_string()).chain(rest).collect())
}
/// Does this program go on in the next line?
pub fn unfinished(src: &str) -> bool {
    if word(src).is_some() {
        return false;
    }
    let read = Parser::new(src).and_then(|mut p| {
        p.shell = true;
        p.program()
    });
    matches!(read, Err(b) if program::unfinished(src, &b))
}
