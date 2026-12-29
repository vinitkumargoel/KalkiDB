//! Server-side JavaScript: $where, $function and $accumulator. Source is compiled once per query (js_parse, js_comp) and
//! run by a small machine (js_run on the values of js_vm, with the library js_lib, js_text and js_types). Documents are
//! handed over as they are, and only the fields a script asks for are read.
use crate::types::bson::*;
use crate::base::err::*;
use crate::scripts::js_comp::{Module, compile};
use crate::scripts::js_lib::{self, Class};
use crate::scripts::js_parse::{Bad, E, Parser, S};
use crate::scripts::js_vm::{Val::*, *};
use crate::base::work;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex, Weak};

/// States that scripts of one command run in. They keep global variables from one document to the next.
type Pool = Mutex<(u64, Vec<Box<Vm>>)>;
thread_local! {
    /// Functions of one command share their global variables, so the newest pool is remembered with its command.
    static NEWEST: RefCell<(u64, Weak<Pool>)> = const { RefCell::new((0, Weak::new())) };
    /// The command in which a script last failed.
    static FAILED: Cell<u64> = const { Cell::new(0) };
}
/// A compiled function. Copies share all they have, and may be used by several threads at once.
#[derive(Clone)]
pub struct Func(Arc<Inner>);
struct Inner {
    m: Arc<Module>,
    /// The source is a function and nothing else, so it leaves nothing behind.
    plain: bool,
    what: &'static str,
    pool: Arc<Pool>,
    /// Global variables.
    scope: Box<[u8]>,
}
impl std::fmt::Debug for Func {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0.m.src)
    }
}

/// Notes that an error comes from running a script: those are reported with the command's name.
pub fn failed(e: &Err) {
    if !matches!(e.code, OFFLOAD | MOVED | TIMEOUT | INTERRUPTED) {
        FAILED.set(work::serial());
    }
}
/// Did the running command fail in a script since the last time somebody asked?
pub fn has_failed() -> bool {
    FAILED.replace(0) == work::serial()
}

/// Makes a function of whatever is written in place of one: a function, an expression, or statements.
fn as_function(src: &str) -> Result<String, Bad> {
    let src = src.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let mut p = Parser::new(src)?;
    let body = match p.program() {
        Ok(f) => f.body,
        Err(b) if b.msg == "function statement requires a name" => return Ok(src.into()),
        Err(b) if b.msg == "return not in function" => return Ok(format!("function() {{ {src} }}")),
        Err(b) => return Err(b),
    };
    Ok(match body.last() {
        None => return Err(Bad { msg: String::new(), pos: 0 }),
        Some(s) if matches!(&s.s, S::Expr(e) if matches!(&e.e, E::Func(f) if !f.arrow)) && body.len() == 1 => src.into(),
        Some(s) if matches!(s.s, S::Expr(_)) => format!("function() {{ {}return {} }}", &src[..s.pos as usize], &src[s.pos as usize..]),
        Some(s) if matches!(s.s, S::Func(_)) => src.into(),
        _ => format!("function() {{ {src} }}"),
    })
}
fn refused<T>(src: &str, msg: &str, place: &str) -> Res<T> {
    err(JS_INTERPRETER_FAILURE, format!("Failed to create JS function :: source = {src}: {msg}, {place}"))
}
impl Func {
    /// Compiles the function of a $function or $accumulator.
    pub fn new(src: &str) -> Res<Func> {
        Func::of(src, "function")
    }
    /// Compiles a $where, which may be a bare expression.
    pub fn predicate(src: &str) -> Res<Func> {
        Func::of(src, "predicate")
    }
    /// The same with global variables, which last for as long as the command runs.
    pub fn scoped(src: &str, scope: &[u8]) -> Res<Func> {
        let f = Func::of(src, "function")?;
        match Arc::try_unwrap(f.0) {
            Ok(i) => Ok(Func(Arc::new(Inner { scope: scope.into(), ..i }))),
            Err(f) => Ok(Func(f)),
        }
    }
    /// Gives a $where the global variables that the database's system.js holds.
    pub fn stock(&mut self, scope: &[u8]) {
        if let Some(i) = Arc::get_mut(&mut self.0) {
            i.scope = scope.into();
        }
    }
    fn of(src: &str, what: &'static str) -> Res<Func> {
        if src.is_empty() {
            return refused(src, "ok message : 'none'", "file : 'none', line : 0, column : 0");
        }
        let helper = |line: u32, col: u32| format!("file : 'common:parseHelper', line : {line}, column : {col}\nvalue@common:parseHelper:{line}:{col}\n");
        let text = as_function(src);
        work::check()?;
        let text = match text {
            Ok(t) => t,
            Err(b) if b.msg.is_empty() => return refused(src, "e-compile message : 'can't access property \"type\", parseTree.body[lastStatement] is undefined'", &helper(30, 33)),
            Err(b) => return refused(src, &format!("e-compile message : '{}'", b.msg), &helper(18, 34)),
        };
        let made = compile(&text, false);
        work::check()?;
        let (m, plain) = match made {
            Ok(m) => m,
            Err(mut b) => {
                // MongoDB puts the source in parentheses, so that is what follows its end
                if b.pos as usize >= text.len()
                    && let Err(x) = compile(&format!("{text})"), false)
                {
                    b = x;
                }
                let before = &text[..(0..=(b.pos as usize).min(text.len())).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)];
                let line = before.matches('\n').count() + 1;
                let col = (b.pos as usize).saturating_sub(text.len()) + before.chars().rev().take_while(|c| *c != '\n').count() + 1 + (line == 1) as usize;
                return refused(src, &format!("e-compile message : '{}'", b.msg), &format!("file : 'wasm:function', line : {line}, column : {col}"));
            }
        };
        let now = work::serial();
        let pool = NEWEST.with_borrow_mut(|n| match n.1.upgrade().filter(|_| n.0 == now) {
            Some(p) => p,
            None => {
                let p = Arc::new(Pool::default());
                *n = (now, Arc::downgrade(&p));
                p
            }
        });
        Ok(Func(Arc::new(Inner { m: Arc::new(m), plain, what, pool, scope: Box::default() })))
    }
    /// Calls the function. Without `this` it gets an empty object, as in $function.
    pub fn call(&self, this: Option<&El>, args: &[El]) -> Res<V<'static>> {
        self.run(this, args, None, None, |js, v| to_bson(js, v))
    }
    /// The same with a function `emit(key, value)` for the script.
    pub fn call_emit(&self, this: Option<&El>, args: &[El], emit: Emit) -> Res<V<'static>> {
        self.run(this, args, None, Some(emit), |js, v| to_bson(js, v))
    }
    /// Is what it returns for a document true? The document is `this` and `obj`.
    pub fn test(&self, doc: &[u8]) -> Res<bool> {
        self.run(Some(&El { t: DOC, key: b"", v: doc }), &[], None, None, |js, v| Ok(js.truthy(v)))
    }
    /// Calls the function for each list of arguments, with what it returned last time in front.
    pub fn fold(&self, state: &El, calls: &[V]) -> Res<V<'static>> {
        let Some(first) = calls.first() else { return Ok(V::new(state.t, state.v)) };
        let args: Vec<El> = std::iter::once(*state).chain(iter(&first.b)).collect();
        self.run(None, &args, Some(&calls[1..]), None, |js, v| to_bson(js, v))
    }
    fn run<T>(&self, this: Option<&El>, args: &[El], more: Option<&[V]>, emit: Option<Emit>, f: impl FnOnce(&mut Js, Val) -> R<T>) -> Res<T> {
        work::chance();
        let now = work::serial();
        let kept = {
            let mut p = self.0.pool.lock().unwrap_or_else(|e| e.into_inner());
            if p.0 != now {
                *p = (now, vec![]); // a cursor's next batch starts afresh
            }
            p.1.pop()
        };
        let mut vm = kept.unwrap_or_else(|| Box::new(Vm::new()));
        let mut js = Js { vm: &mut vm, docs: vec![], emit: emit.map(|e| e as _) };
        let r = match js.whole_call(&self.0, this, args, more.unwrap_or(&[])) {
            Ok(v) => f(&mut js, v),
            Err(e) => Err(e),
        };
        let id = |js: &Js| js.vm.used.iter().position(|m| m.src == self.0.m.src).unwrap_or(0) + 1;
        let r = match r {
            Ok(v) => Ok(v),
            Err(Stop::Throw(v)) => js.uncaught(v, &self.0, id(&js), more.is_some()),
            Err(Stop::Fatal(mut e)) => {
                if e.msg.starts_with("Failed to create") {
                    // as if found when the query was read
                } else if e.code == JS_INTERPRETER_FAILURE || e.msg.starts_with(BAD) {
                    e.msg = format!("Failed to invoke JS {} :: function id = {}: {}", self.0.what, id(&js), e.msg);
                }
                failed(&e);
                return Err(*e); // whatever state this left goes with it
            }
        };
        js.finish();
        drop(js);
        if !vm.bloated() {
            self.0.pool.lock().unwrap_or_else(|e| e.into_inner()).1.push(vm);
        }
        r
    }
}

impl<'d> Js<'d> {
    /// A value handed to the script.
    fn hand(&mut self, e: &El<'d>) -> R<Val> {
        let v = if !matches!(e.t, DOC | ARRAY) {
            self.value(e, &Src::Arg(0), 0, e.v)?
        } else if self.vm.rooted {
            // what stays after the call must not point at documents that go
            self.grow(e.v.len())?;
            self.value(e, &Src::Own(e.v.into()), 0, e.v)?
        } else {
            self.docs.push(e.v);
            self.value(e, &Src::Arg(self.docs.len() as u32 - 1), 0, e.v)?
        };
        self.vm.temp.push(v);
        Ok(v)
    }
    fn whole_call(&mut self, f: &Inner, this: Option<&El<'d>>, args: &[El<'d>], more: &'d [V]) -> R<Val> {
        js_lib::globals(self)?;
        for e in iter(if self.vm.scoped || f.scope.is_empty() { EMPTY } else { &f.scope }).filter(|e| e.key != b"emit") {
            self.vm.rooted = true;
            let k = self.key_from(&String::from_utf8_lossy(e.key));
            let v = self.value(&e, &Src::Own(e.v.into()), 0, e.v)?;
            self.vm.temp.push(v);
            self.define(self.vm.global, k, v, DATA)?;
            self.vm.scoped = true;
        }
        if self.emit.is_some() {
            let k = self.key_from("emit");
            if self.o(self.vm.global).find(k).is_none() {
                let p = js_lib::make(self, &EMIT, k, true)?;
                self.define(self.vm.global, k, p.val, DATA)?;
            }
        }
        let id = Arc::as_ptr(&f.m) as usize;
        let func = match self.vm.made.get(&id) {
            Some(v) => *v,
            None => {
                let m = self.load_module(&f.m)?;
                let v = self.evaluate(m)?;
                if !self.callable(v) {
                    let e: Stop = Err {
                        code: JS_INTERPRETER_FAILURE,
                        msg: format!("Failed to create JS function :: source = {}: e-type message : 'createFunction: evaluated value is not a function', file : 'none', line : 0, column : 0", f.m.src),
                        extra: vec![],
                    }
                    .into();
                    return Err(e);
                }
                self.keep(v);
                self.vm.rooted |= !f.plain;
                self.vm.made.insert(id, v);
                if !self.vm.used.iter().any(|m| m.src == f.m.src) {
                    self.vm.used.push(f.m.clone());
                }
                v
            }
        };
        let mark = self.vm.temp.len();
        let me = match this {
            Some(e) => self.hand(e)?,
            None => Undef,
        };
        let args = args.iter().map(|e| self.hand(e)).collect::<R<Vec<_>>>()?;
        let me = match this {
            Some(_) => {
                if f.what == "predicate" {
                    self.vm.doc = me;
                }
                me
            }
            None => Obj(self.plain()?),
        };
        let mut r = self.call(func, me, &args)?;
        // called again and again with what it returned
        for c in more {
            self.vm.temp.truncate(mark);
            self.vm.temp.push(r);
            let mut args = vec![if r == Undef { Null } else { r }];
            for e in iter(&c.b) {
                args.push(self.hand(&e)?);
            }
            let this = Obj(self.plain()?);
            r = self.call(func, this, &args)?;
        }
        self.vm.temp.truncate(mark);
        self.vm.temp.push(r);
        settle(self)?;
        Ok(r)
    }
    /// The error of a command whose script threw something and did not catch it.
    fn uncaught<T>(&mut self, v: Val, f: &Inner, id: usize, folded: bool) -> Res<T> {
        let (mut code, mut t, mut text) = (139, self.vm.thrown.clone(), String::new());
        if let Obj(o) = v
            && let Kind::Error(e) = &self.o(o).kind
        {
            t = (**e).clone();
            let m = match self.get(v, key::MESSAGE) {
                Ok(m) => self.display(m).unwrap_or_default(),
                Err(_) => String::new(),
            };
            let m = if m.is_empty() { "none".into() } else { m };
            text = if t.code > 0 { format!("Error: {m}") } else { m };
            if t.code > 0 {
                code = t.code;
            }
        } else {
            if let Sym(_) = v {
                (t, text) = (Default::default(), "can't convert symbol to string".into());
            }
            let s = match v {
                Obj(_) if self.callable(v) => self.show(v),
                Sym(k) => format!("Symbol({})", self.key_str(k)),
                v => self.display(v).unwrap_or_else(|_| "unknown".into()),
            };
            if text.is_empty() {
                text = format!("uncaught exception: {s}");
            }
        }
        let file = if t.line > 0 { "wasm:function" } else { "none" };
        let mut msg =
            format!("Failed to invoke JS {} :: function id = {id}: e-runtime message : '{text}', file : '{file}', line : {}, column : {}{}{}", f.what, t.line, t.col, if t.stack.is_empty() { "" } else { "\n" }, t.stack);
        if folded && t.line > 0 {
            // MongoDB calls these from a script of its own
            msg = msg.replace("wasm:function", "wasm:newFunction") + "@wasm:function:1:185\n";
        }
        let e = Err { code, msg, extra: vec![] };
        failed(&e);
        Err(e)
    }
    /// Frees what the call has made.
    pub fn finish(&mut self) {
        let vm = &mut *self.vm;
        vm.stack.clear();
        vm.frames.clear();
        vm.temp.clear();
        vm.joining.clear();
        vm.subject = None;
        vm.jobs.clear();
        vm.jobs.shrink_to(1024);
        (vm.doc, vm.ended, vm.nest) = (Undef, Undef, 0);
        (vm.in_native, vm.quiet, vm.began) = (false, false, None);
        if vm.stack.capacity() > 1 << 16 {
            vm.stack = vec![];
        }
        if !vm.rooted {
            vm.sweep(false);
            vm.gc_at = vm.gc_at.min(vm.bytes * 2).max(4 << 20);
        } else if !self.docs.is_empty() {
            vm.collect(Some(&self.docs));
        } else if vm.bytes > vm.gc_at {
            vm.collect(None);
        }
        let _ = vm.mem.set(vm.bytes >> 20 << 20);
    }
}
// ---- code from text ----

/// Adds what one document of system.js defines to the global variables that scripts see.
pub fn stored(doc: &[u8], scope: &mut Vec<u8>) -> Res<()> {
    let id = get(doc, b"_id").unwrap_or(El::MISSING);
    let Some(name) = id.as_str() else { return err(10209, format!("name has to be a string: _id: {}", crate::types::show::json(&El { key: b"", ..id }))) };
    let Some(v) = get(doc, b"value") else { return err(10210, "value has to be set") };
    match v.t {
        CODEWS => return err(4546000, format!("BSON type 'CodeWithScope' not supported in system.js scripts. As an alternative use 'Code'. Script _id value: '{name}'")),
        // code that cannot be read is left out
        CODE if as_function(&String::from_utf8_lossy(v.str_bytes())).ok().and_then(|t| compile(&t, false).ok()).is_none() => work::check()?,
        _ => scope.raw(v.t, name.as_bytes(), v.v),
    }
    Ok(())
}

/// Throws what is wrong with a program, if it was read to there and not given up.
fn mistake<T>(js: &mut Js, b: Bad) -> R<T> {
    work::check()?;
    js.throw(Class::SyntaxError, b.msg)
}
/// The value of an expression in text.
pub fn value_of(js: &mut Js, src: &str) -> R<Val> {
    js.work(src.len())?;
    match compile(src, false) {
        Ok((m, plain)) => {
            let m = js.load_module(&Arc::new(m))?;
            js.vm.rooted |= !plain;
            js.evaluate(m)
        }
        Err(b) => mistake(js, b),
    }
}
/// Stored code, as a function that can be called.
pub fn code_value(js: &mut Js, src: &str) -> R<Val> {
    match as_function(src) {
        Ok(t) => value_of(js, &t),
        Err(b) => mistake(js, b),
    }
}
/// eval: runs a program where it sees global variables only. Its value is that of the last statement, if that is an
/// expression.
pub fn eval(js: &mut Js, this: Val, src: &str) -> R<Val> {
    let text = src.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let parsed = Parser::new(text).and_then(|mut p| p.program().map(|f| (f, p.solid)));
    let (body, solid) = match parsed {
        Ok((f, solid)) => (f.body, solid),
        Err(b) => return mistake(js, b),
    };
    let Some(last) = body.last() else { return Ok(Undef) };
    let at = last.pos as usize;
    let text = if matches!(last.s, S::Expr(_)) { format!("(function() {{ {}\nreturn (\n{}\n) }})", &text[..at], &text[at..solid]) } else { format!("(function() {{ {text}\n }})") };
    let f = value_of(js, &text)?;
    js.call(f, this, &[])
}

/// Runs a program in the global scope, as a line typed into the shell is: what it declares stays. Its value is that of the last
/// statement that has one.
pub fn program(js: &mut Js, src: &str, hidden: bool) -> R<Val> {
    let (m, names) = match crate::scripts::js_comp::compile_program(src, hidden) {
        Ok(m) => m,
        Err(b) => return mistake(js, b),
    };
    for n in names {
        let (k, g) = (js.key_from(&n), js.vm.global);
        if !js.has(g, k)? {
            js.define(g, k, Undef, DATA)?;
        }
    }
    let m = js.load_module(&Arc::new(m))?;
    js.vm.rooted = true;
    js.evaluate(m)
}
/// What promises have left to do.
pub fn settle(js: &mut Js) -> R<()> {
    while let Some([f, a]) = js.vm.jobs.pop_front() {
        match js.call(f, Undef, &[a]) {
            Err(e @ Stop::Fatal(_)) => return Err(e),
            _ => js.safe_point()?,
        }
    }
    Ok(())
}
/// Is a program that can't be read only not finished yet? `at` is where the reader gave up.
pub fn unfinished(src: &str, b: &Bad) -> bool {
    (b.pos as usize) >= src.trim_end().len() && b.msg != "unterminated regular expression literal" || b.msg.starts_with("unterminated comment") || b.msg.starts_with("`` literal")
}

// ---- values to BSON ----

/// Deepest nesting of what a script returns.
const DEEPEST: usize = 150;
/// Prefix of errors in values themselves; `run` puts the function in front.
pub const BAD: &str = "e-runtime message : '";

pub fn to_bson(js: &mut Js, v: Val) -> R<V<'static>> {
    to_bson_at(js, v, 0)
}
/// The same for a value that lies this deep in another.
fn to_bson_at(js: &mut Js, v: Val, depth: usize) -> R<V<'static>> {
    let mut o = vec![];
    write(js, b"", v, None, depth, &mut o)?;
    let t = o[0];
    if matches!(t, DBPTR | CODEWS) {
        let e: Stop = Err { code: 10206, msg: format!("can't append type from: {t}"), extra: vec![] }.into();
        return Err(e);
    }
    o.drain(..2);
    Ok(V::own(t, o))
}
fn cannot<T>(code: i32, msg: String) -> R<T> {
    Err(Err { code, msg: format!("{BAD}{msg}', file : 'none', line : 0, column : 0"), extra: vec![] }.into())
}
fn write(js: &mut Js, name: &[u8], v: Val, was: Option<&El>, depth: usize, o: &mut Vec<u8>) -> R<()> {
    js.work(1)?;
    work::room(o.len())?;
    let id = match v {
        Undef | Null | Hole | Cell(_) => {
            o.raw(NULL, name, &[]);
            return Ok(());
        }
        Bool(b) => {
            o.raw(BOOL, name, &[b as u8]);
            return Ok(());
        }
        Num(d) => {
            // a field that held a 32 bit integer keeps its type
            let whole = d as i32 as f64 == d;
            if whole && (was.is_some_and(|w| w.t == I32) || js.vm.shell && !(d == 0.0 && d.is_sign_negative()) && was.is_none_or(|w| w.t != DOUBLE)) {
                o.raw(I32, name, &(d as i32).to_le_bytes());
            } else {
                o.raw(DOUBLE, name, &d.to_le_bytes());
            }
            return Ok(());
        }
        Str(s) => {
            let s = js.string(s);
            if s.len() > 16 << 20 {
                return Err(Err { code: BSON_OBJECT_TOO_LARGE, msg: format!("RCString too large. Size {} exceeds maximum 16777216", s.len()), extra: vec![] }.into());
            }
            o.raw(STR, name, &V::str(&s).b);
            return Ok(());
        }
        Big(b) if js.vm.shell && i64::try_from(js.big(b)).is_ok() => {
            o.raw(I64, name, &(js.big(b) as i64).to_le_bytes());
            return Ok(());
        }
        Sym(_) | Big(_) => {
            let n = if name.is_empty() && depth == 0 { "__returnValue".into() } else { String::from_utf8_lossy(name) };
            return cannot(16662, format!("unable to convert JavaScript property to mongo element {n}"));
        }
        Obj(id) => id,
    };
    if depth + 1 >= DEEPEST {
        return cannot(17279, format!("Exceeded depth limit of {DEEPEST} when converting js object to BSON. Do you have a cycle?"));
    }
    match &js.o(id).kind {
        Kind::Array(a) => {
            let a = a.clone();
            let at = o.begin_el(ARRAY, name);
            for (i, v) in a.into_iter().enumerate() {
                write(js, &idx(i), v, None, depth + 1, o)?;
            }
            o.end(at);
        }
        Kind::Native(_, Some(c @ (Class::MinKey | Class::MaxKey))) => o.raw(if *c == Class::MinKey { MINKEY } else { MAXKEY }, name, &[]),
        Kind::Func(_) | Kind::Native(..) | Kind::Bound(_) => {
            let t = js.fn_text(id);
            o.raw(CODE, name, &V::str(&t).b);
        }
        Kind::Date(d) => {
            let ms = *d as i64;
            o.raw(DATE, name, &ms.to_le_bytes());
        }
        Kind::Regex(r) => {
            if r.src.contains('\0') {
                return cannot(16985, "JavaScript regular expression contains a null char which is not allowed in BSON. ".into());
            }
            let flags: String = r.flags.chars().filter(|c| "imsu".contains(*c)).collect();
            let b = format!("{}\0{flags}\0", r.src);
            o.raw(REGEX, name, b.as_bytes());
        }
        Kind::Mongo(t, b) => {
            let (t, b) = (*t, b.clone());
            o.raw(t, name, &b);
        }
        Kind::Bson(b) => {
            let (full, d) = (b.full, js.bytes_of(b));
            let at = o.begin_el(DOC, name);
            if full {
                fields(js, id, Some(&d), depth, o)?;
            } else {
                for e in iter(&d) {
                    // a part the script has seen may have been changed
                    let k = js.key_from(&String::from_utf8_lossy(e.key));
                    match js.o(id).find(k).map(|i| js.o(id).props[i].val) {
                        Some(v @ Obj(_)) => write(js, e.key, v, None, depth + 1, o)?,
                        _ => copy(js, &e, false, o)?,
                    }
                }
            }
            o.end(at);
        }
        _ if js.o(id).proto == js.vm.protos[Class::Code as usize] && js.o(id).proto != 0 => {
            let (c, s) = (js.get(v, key::CODE)?, js.get(v, key::SCOPE)?);
            let c = js.display(c)?;
            let c = V::str(&c).b;
            if s == Undef {
                o.raw(CODE, name, &c);
            } else {
                let s = to_bson_at(js, s, depth + 1)?;
                if !matches!(s.t, DOC | ARRAY) {
                    return cannot(2, "JavaScript Code scope must be an object".into());
                }
                let mut b = ((4 + c.len() + s.b.len()) as u32).to_le_bytes().to_vec();
                b.extend_from_slice(&c);
                b.extend_from_slice(&s.b);
                o.raw(CODEWS, name, &b);
            }
        }
        _ => {
            let at = o.begin_el(DOC, name);
            fields(js, id, None, depth, o)?;
            o.end(at);
        }
    }
    Ok(())
}
fn fields(js: &mut Js, id: Id, was: Option<&[u8]>, depth: usize, o: &mut Vec<u8>) -> R<()> {
    for k in js.keys(id, false, false)? {
        let v = js.get(Obj(id), k)?;
        let n = js.key_str(k);
        if n.contains('\0') {
            return cannot(16985, "JavaScript property (name) contains a null char which is not allowed in BSON. ".into());
        }
        let was = if let Num(_) = v { was.and_then(|d| get(d, n.as_bytes())) } else { None };
        write(js, n.as_bytes(), v, was.as_ref(), depth + 1, o)?;
    }
    Ok(())
}
/// Copies a stored value the way it would have come back from the script.
fn copy(js: &mut Js, e: &El, listed: bool, o: &mut Vec<u8>) -> R<()> {
    match e.t {
        _ if js.vm.shell => o.el(e),
        I32 if listed => o.raw(DOUBLE, e.key, &e.as_f64().to_le_bytes()),
        UNDEF => o.raw(NULL, e.key, &[]),
        SYMBOL => o.raw(STR, e.key, e.v),
        DOC | ARRAY => {
            js.work(e.v.len() / 32)?;
            let at = o.begin_el(e.t, e.key);
            for x in iter(e.v) {
                copy(js, &x, e.t == ARRAY, o)?;
            }
            o.end(at);
        }
        _ => o.el(e),
    }
    Ok(())
}
/// The name `emit` in scripts of a mapReduce.
static EMIT: js_lib::Spec = js_lib::f("emit", 2, emit);
fn emit(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(31220, "emit takes 2 args");
    }
    let (k, v) = (to_bson(js, a.at(js, 0))?, to_bson(js, a.at(js, 1))?);
    match &mut js.emit {
        Some(f) => f(k, v)?,
        None => return js.throw(Class::ReferenceError, "emit is not defined"),
    }
    Ok(Undef)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::show::json;

    fn doc() -> Vec<u8> {
        let mut o = vec![];
        let at = o.begin();
        o.i32("qty", 6);
        o.str("name", "héllo");
        o.raw(I64, b"big", &(1i64 << 60).to_le_bytes());
        let l = o.begin_el(ARRAY, b"list");
        o.i32("0", 1);
        o.str("1", "x");
        o.end(l);
        o.end(at);
        o
    }
    /// What the body of a function gives, as JSON, with the document above as `d`.
    fn run(body: &str) -> Result<String, String> {
        work::begin(false, None, vec![]);
        let d = doc();
        let f = Func::new(&format!("function(d) {{ {body} }}")).map_err(|e| e.msg)?;
        f.call(None, &[El { t: DOC, key: b"", v: &d }]).map(|v| json(&v.el())).map_err(|e| e.msg)
    }
    /// Commands run with this much stack (see net.rs).
    fn deep<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new().stack_size(16 << 20).spawn(f).unwrap().join().unwrap()
    }
    #[test]
    fn language() {
        for (src, want) in [
            ("let r = []; for (let i = 0; i < 3; i++) r.push(() => i); return r.map(f => f()).join()", "\"0,1,2\""),
            ("const {a, ...b} = {a: 1, c: 2}, [x, , y = 5] = [7, 8]; return `${a}${b.c}${x}${y}`", "\"1275\""),
            ("class A { #p = 1; get p() { return this.#p } static s = 2 } class B extends A { q() { return super.p + B.s } } return '' + new B().q()", "\"3\""),
            ("function* g() { const x = yield 1; try { yield x } finally { yield 9 } } const i = g(); return [i.next().value, i.next(5).value, i.return(7).value, i.next().value].join()", "\"1,5,9,7\""),
            ("o: for (var i = 0; ; i++) { for (;;) { if (i > 4) break o; continue o } } return '' + i", "\"5\""),
            ("try { try { null.x } finally { d = 1 } } catch (e) { return e.message + d }", "\"can't access property \"x\" of null1\""),
            ("return [0.1 + 0.2, 1e21, 1 / 3, -0, 5e-324, 123456789012345680000].map(String).join()", "\"0.30000000000000004,1e+21,0.3333333333333333,0,5e-324,123456789012345680000\""),
            ("return 'a1b22'.replace(/(\\d+)/g, (m, p, i) => `<${p}@${i}>`)", "\"a<1@1>b<22@3>\""),
            ("return JSON.stringify(JSON.parse('{\"b\":[1,{\"a\":null}],\"1\":\"\\\\u0041\"}'))", "\"{\"1\":\"A\",\"b\":[1,{\"a\":null}]}\""),
            ("return new Date(Date.UTC(2024, 1, 29, 5)).toISOString()", "\"2024-02-29T05:00:00.000Z\""),
            ("return tojson({a: NumberLong(5), b: [ObjectId('5f5b5c5d5e5f606162636465')]})", "\"{ \"a\" : NumberLong(5), \"b\" : [ ObjectId(\"5f5b5c5d5e5f606162636465\") ] }\""),
        ] {
            assert_eq!(run(src).as_deref(), Ok(want), "{src}");
        }
    }
    #[test]
    fn documents() {
        // whole numbers of a document stay what they were, new ones are doubles
        let f = Func::new("function(d) { d.z = d.qty; d.list.push(2); delete d.name; return d }").unwrap();
        let d = doc();
        let r = f.call(None, &[El { t: DOC, key: b"", v: &d }]).unwrap();
        let types: Vec<_> = iter(&r.b).map(|e| (String::from_utf8_lossy(e.key).into_owned(), e.t)).collect();
        assert_eq!(types, [("qty".into(), I32), ("big".into(), I64), ("list".into(), ARRAY), ("z".into(), DOUBLE)]);
        let l = get(&r.b, b"list").unwrap();
        assert_eq!(iter(l.v).map(|e| e.t).collect::<Vec<_>>(), [DOUBLE, STR, DOUBLE]);
        for (w, want) in [("this.qty > 5", true), ("obj.qty < 5", false), ("return this.big == Math.pow(2, 60)", true), ("function() { return this.nope }", false), ("() => obj.name.length == 5", true)] {
            assert_eq!(Func::predicate(w).unwrap().test(&d).unwrap(), want, "{w}");
        }
    }
    #[test]
    fn globals_last_for_a_command() {
        work::begin(false, None, vec![]);
        let f = Func::new("function() { n = (typeof n == 'undefined' ? 0 : n) + 1; list = (typeof list == 'undefined' ? [] : list).concat(n); return list.length }").unwrap();
        let g = Func::new("function() { return n }").unwrap();
        for i in 1..=20 {
            assert_eq!(f.call(None, &[]).unwrap().el().as_f64(), i as f64);
            assert_eq!(g.call(None, &[]).unwrap().el().as_f64(), i as f64);
        }
        work::begin(false, None, vec![]);
        assert_eq!(f.call(None, &[]).unwrap().el().as_f64(), 1.0);
    }
    #[test]
    fn emits() {
        let f = Func::new("function() { for (const t of this.list) emit(t, {n: this.qty}) }").unwrap();
        let (d, mut out) = (doc(), vec![]);
        f.call_emit(Some(&El { t: DOC, key: b"", v: &d }), &[], &mut |k, v| {
            out.push(json(&k.el()) + &json(&v.el()));
            Ok(())
        })
        .unwrap();
        assert_eq!(out.len(), 2);
        assert!(out[1].starts_with("\"x\""));
        let stop = f.call_emit(Some(&El { t: DOC, key: b"", v: &d }), &[], &mut |_, _| err(QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED, "full"));
        assert_eq!(stop.unwrap_err().code, 292);
        assert!(run("emit(1, 2)").unwrap_err().contains("emit is not defined"));
    }
    #[test]
    fn many_threads() {
        let f = Func::new("function(a) { let s = 0; for (let i = 0; i < a; i++) s += i; return {s, t: [a]} }").unwrap();
        let t: Vec<_> = (0..4)
            .map(|_| {
                let f = f.clone();
                std::thread::spawn(move || {
                    for i in 0..500 {
                        let r = f.call(None, &[V::i32(i).el()]).unwrap();
                        assert_eq!(get(&r.b, b"s").unwrap().as_f64(), (i * (i - 1) / 2) as f64);
                    }
                })
            })
            .collect();
        t.into_iter().for_each(|t| t.join().unwrap());
    }
    #[test]
    fn nothing_overflows_the_stack() {
        deep(|| {
            for s in [
                "function f() { return f() + 1 } return f()",
                "function f() { return [1].map(f) } return f()",
                "function f() { return [2, 1].sort(f) } return f()",
                "function f() { return 'a'.replace(/a/, f) } return f()",
                "var o = {toString() { return '' + o }}; return '' + o",
                "var o = {get a() { return o.a }}; return o.a",
                "var o = {toJSON() { return JSON.stringify(o) }}; return JSON.stringify(o)",
                "function* g() { yield* g() } return g().next()",
                "function F() { return new F } return new F",
                "var A = class {}; for (let i = 0; i < 1e5; i++) { const B = A; A = class extends B {} } return typeof new A",
                "return JSON.parse('['.repeat(1e6))",
                "return Function('return ' + '('.repeat(1e5))",
                "var a = []; for (var i = 0; i < 1e5; i++) a = [a]; return a.flat(Infinity).length",
                "var a = []; for (var i = 0; i < 1e5; i++) a = [a]; return JSON.stringify(a)",
            ] {
                let e = run(s).unwrap_err();
                assert!(e.contains("too much recursion"), "{s}: {e}");
            }
            for (a, b, c) in [
                ("(", "1", ")"),
                ("[", "1", "]"),
                ("!", "1", ""),
                ("1+", "1", ""),
                ("1?", "1", ":1"),
                ("()=>", "1", ""),
                ("a.", "a", ""),
                ("`${", "1", "}`"),
                ("1**", "1", ""),
                ("function(){return ", "1", "}"),
                ("{a:", "1", "}"),
                ("a[", "1", "]"),
                ("new ", "a", ""),
            ] {
                assert!(run(&format!("return {}{b}{}", a.repeat(50_000), c.repeat(50_000))).is_err(), "{a}");
            }
            for s in ["{", "if (1) ", "while (0) ", "for (;;) ", "a: ", "try {", "do "] {
                assert!(run(&s.repeat(50_000)).is_err(), "{s}");
            }
        });
    }
    /// A document with this many nested ones in `items`, and `pad` bytes of text in each.
    fn items(n: i32, pad: usize) -> Vec<u8> {
        let mut o = vec![];
        let at = o.begin();
        let l = o.begin_el(ARRAY, b"items");
        for i in 0..n {
            let d = o.begin_el(DOC, i.to_string().as_bytes());
            o.i32("q", i);
            o.str("s", &"x".repeat(pad));
            o.end(d);
        }
        o.end(l);
        o.end(at);
        o
    }
    #[test]
    fn large_documents_leave_nothing_behind() {
        work::begin(false, None, vec![]);
        // the library's functions are first used behind the objects of a large document, and stay there
        let f = Func::new("function(d) { var t = typeof left; return [d.items.some(x => x.q > 1e6), d.items.map(x => x.s + x.q).pop(), t, /q(.)/.exec('aq' + d.items.length)[1], new Error('e').message + ''].join() }")
            .unwrap();
        for (i, n) in [3, 20_000, 1, 2, 3000, 2, 90_000, 1, 1, 7].into_iter().enumerate() {
            let d = items(n, 1);
            let r = f.call(None, &[El { t: DOC, key: b"", v: &d }]).unwrap();
            assert_eq!(json(&r.el()), format!("\"false,x{},undefined,{},e\"", n - 1, n.to_string().as_bytes()[0] as char), "{i}");
        }
    }
    #[test]
    fn shared_documents_count_once() {
        // a script with global variables gets copies of its documents, and all their objects are in the one copy
        let scope = {
            let mut o = vec![];
            let at = o.begin();
            let l = o.begin_el(ARRAY, b"all");
            o.end(l);
            o.end(at);
            o
        };
        let call = |f: &Func, d: &[u8]| f.call(Some(&El { t: DOC, key: b"", v: d }), &[]).map(|v| json(&v.el())).map_err(|e| e.msg);
        let d = items(2000, 100);
        let f = Func::scoped("function() { var s = 0; for (var i = 0; i < 3 * this.items.length; i++) s += this.items[i % 2000].q; for (i = 0; i < 1e5; i++) [i]; return '' + s }", &scope).unwrap();
        work::begin(false, None, vec![]);
        for _ in 0..30 {
            assert_eq!(call(&f, &d).as_deref(), Ok("\"5997000\""));
        }
        // but keeping them all is too much, also when nothing in them is looked at
        for s in ["all.push(this)", "all.push(this.items[5])"] {
            let f = Func::scoped(&format!("function() {{ {s}; return all.length }}"), &scope).unwrap();
            work::begin(false, None, vec![]);
            let n = (0..2000).take_while(|_| call(&f, &d).is_ok()).count();
            assert!((300..900).contains(&n), "{s}: {n} of {} bytes", d.len());
        }
    }
    #[test]
    fn deleted_properties_are_gone() {
        for (src, want) in [
            // from the front, from the back, from the middle, and added again: always in the order of adding
            ("for (i = 0; i < 100; i++) delete o['k' + i]; return Object.keys(o).length + ' ' + JSON.stringify(o)", "\"0 {}\""),
            ("for (i = 99; i > 1; i--) delete o['k' + i]; return Object.keys(o).join()", "\"k0,k1\""),
            (
                "for (i = 0; i < 100; i++) if (i % 9) delete o['k' + i]; o.k1 = 'x'; o.k9 = 'y'; delete o.k0; o.k0 = 'z'; return JSON.stringify(o)",
                "\"{\"k9\":\"y\",\"k18\":18,\"k27\":27,\"k36\":36,\"k45\":45,\"k54\":54,\"k63\":63,\"k72\":72,\"k81\":81,\"k90\":90,\"k99\":99,\"k1\":\"x\",\"k0\":\"z\"}\"",
            ),
            (
                "for (i = 0; i < 30; i++) delete o['k' + i]; var n = 0; for (var k in o) n++; return [n, 'k5' in o, o.k5, 'k30' in o, Object.keys({...o}).length, Object.isFrozen(Object.freeze(o))].join()",
                "\"70,false,,true,70,true\"",
            ),
            ("for (i = 0; i < 1000; i++) { delete o['k' + i]; o['k' + (i + 100)] = i + 100 } return Object.keys(o).length + Object.keys(o)[0] + o.k1050 + o.k999", "\"100k10001050undefined\""),
        ] {
            assert_eq!(run(&format!("var o = {{}}, i; for (i = 0; i < 100; i++) o['k' + i] = i; {src}")).as_deref(), Ok(want), "{src}");
        }
        // a name that is twice in a document shows again
        let mut d = vec![];
        let at = d.begin();
        (0..20).for_each(|i| d.i32(&format!("k{}", i % 19), i));
        d.end(at);
        let f = Func::new("function(d) { delete d.k3; delete d.k0; return '' + d.k0 + d.k3 + d.k4 }").unwrap();
        assert_eq!(json(&f.call(None, &[El { t: DOC, key: b"", v: &d }]).unwrap().el()), "\"19undefined4\"");
    }
    #[test]
    fn searches_mind_the_text() {
        for (src, want) in [
            ("var r = /b/g, a = 'ab b', b = 'bbbb', o = []; for (var i = 0; i < 4; i++) { var m = r.exec(i % 2 ? a : b); o.push(m && m.index, r.lastIndex) } return o.join()", "\"0,1,1,2,2,3,3,4\""),
            ("var r = /é(.)/g, s = '𝒳é1é2 é3'.repeat(3), m, o = []; while ((m = r.exec(s))) o.push(m.index + m[1]); return o.join()", "\"21,42,73,111,132,163,201,222,253\""),
            // the text's place in memory is used again while the pattern is the same
            (
                "var r = /\\d+/g, n = 0, m; for (var i = 0; i < 2e5; i++) { var s = 'n'.repeat(i % 7) + i; r.lastIndex = 0; m = r.exec(s); if (m[0] != i || m.input !== s || m.index != i % 7) return 'wrong ' + i + ' ' + m[0] } return '' + i",
                "\"200000\"",
            ),
        ] {
            assert_eq!(run(src).as_deref(), Ok(want), "{src}");
        }
    }
    #[test]
    fn nothing_eats_the_memory() {
        for s in [
            "var a = []; for (;;) a.push({x: 1})",
            "g = []; for (;;) g.push([1])",
            "var a = []; for (;;) a.push('abc'.repeat(1e6))",
            "var a = [1]; for (;;) a = a.concat(a)",
            "var m = new Map, i = 0; for (;;) m.set(i++, i)",
            "return new Array(4e9).fill(1)",
            "return 'x'.padEnd(1e9, 'ab')",
            "return 'a'.repeat(1e8).split('')",
            "var f = () => 0; for (;;) { let g = f; f = () => g }",
        ] {
            let e = run(s).unwrap_err();
            assert!(e.contains("out of memory"), "{s}: {e}");
        }
        // garbage, cycles too, does not add up
        assert!(run("for (var i = 0; i < 1e6; i++) { var a = {}; a.a = a; a.f = () => a } return 1").is_ok());
    }
    #[test]
    fn endless_scripts_end() {
        use std::time::{Duration, Instant};
        for s in [
            "for (;;) ;",
            "for (;;) try { for (;;) ; } catch (e) { } finally { continue }",
            "for (;;) try { null.x } catch (e) { }",
            "return /(a+)+b/.test('a'.repeat(1e5) + 'cb')",
            "[3, 2, 1].sort(() => { for (;;) ; })",
            "var a = []; for (;;) a = [a, a].flat()",
            "function f() { try { return f() } catch (e) { return f() } } return f()",
        ] {
            work::begin(false, Some(Instant::now() + Duration::from_millis(50)), vec![]);
            let t = Instant::now();
            let e = Func::new(&format!("function() {{ {s} }}")).unwrap().call(None, &[]).unwrap_err();
            assert!(matches!(e.code, TIMEOUT | REGEX_LIMIT), "{s}: {}", e.msg);
            assert!(t.elapsed() < Duration::from_secs(5), "{s}");
        }
        work::begin(false, None, vec![]);
    }
}
