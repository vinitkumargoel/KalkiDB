//! Runs compiled JavaScript: calls, iteration, generators and the instruction loop. Script functions calling each other
//! use no stack of the thread; only library functions that call scripts do, and how deep those go is limited.
use crate::scripts::js_comp::{Code, Def, Lit, Module, Op};
use crate::scripts::js_lib::{self, Class, What};
use crate::scripts::js_num::int32;
use crate::scripts::js_parse::{Bin, Text};
use crate::scripts::js_vm::{Val::*, *};
use std::sync::Arc;

/// A function at work.
#[derive(Clone, Debug)]
pub struct Frame {
    pub func: Id,
    pub module: u32,
    pub code: u32,
    /// Where its variables start on the stack, and where everything of the call starts.
    pub base: usize,
    pub bottom: usize,
    pub pc: usize,
    pub this: Val,
    pub target: Val,
    /// The generator it is the body of.
    pub gener: Id,
}
/// Calls inside calls of script functions.
const MAX_FRAMES: usize = 20_000;
/// Values on the stack.
const MAX_STACK: usize = 2 << 20;
/// Library functions inside script functions inside library functions. A thread's stack has room for several times this.
const MAX_NEST: u32 = 1000;
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Next,
    Throw,
    Return,
}

impl Args {
    #[inline]
    pub fn at(&self, js: &Js, i: usize) -> Val {
        if i < self.1 { js.vm.stack[self.0 + i] } else { Undef }
    }
    pub fn from(&self, js: &Js, i: usize) -> Vec<Val> {
        js.vm.stack[self.0 + i.min(self.1)..self.0 + self.1].to_vec()
    }
}
fn code(m: &Loaded, i: u32) -> &Code {
    &m.m.codes[i as usize]
}

impl<'a> Js<'a> {
    // ---- where a script is ----

    fn place_of(m: &Module, c: &Code, pc: usize) -> (u32, u32) {
        let i = c.pos.partition_point(|p| (p.0 as usize) < pc.max(1));
        let at = c.pos.get(i.wrapping_sub(1)).map_or(0, |p| p.1) as usize;
        let before = &m.src.as_bytes()[..at.min(m.src.len())];
        let line = before.iter().filter(|b| **b == b'\n').count();
        let col = before.iter().rev().take_while(|b| **b != b'\n').count();
        // MongoDB puts a parenthesis in front of the source
        (line as u32 + 1, col as u32 + 1 + (line == 0) as u32)
    }
    /// The line and column being run.
    pub fn place(&self) -> (u32, u32) {
        let last = self.vm.frames.len().wrapping_sub(1);
        for (i, f) in self.vm.frames.iter().enumerate().rev() {
            let m = &self.vm.mods[f.module as usize];
            if !m.m.hidden {
                return Self::place_of(&m.m, code(m, f.code), if i == last { self.vm.pc } else { f.pc });
            }
        }
        (0, 0)
    }
    /// Where an error comes from. Scripts can fail and go on for ever, so this counts as work.
    pub fn trace(&mut self, code_no: i32) -> Trace {
        let mut t = Trace { code: code_no, ..Default::default() };
        let mut n = 0;
        let last = self.vm.frames.len().wrapping_sub(1);
        for (i, f) in self.vm.frames.iter().enumerate().rev() {
            n += 1;
            let m = &self.vm.mods[f.module as usize];
            if m.m.hidden {
                continue;
            }
            let c = code(m, f.code);
            let (line, col) = Self::place_of(&m.m, c, if i == last { self.vm.pc } else { f.pc });
            if t.stack.is_empty() {
                (t.line, t.col) = (line, col);
            }
            n += 100 + m.m.src.len() / 32;
            t.stack.push_str(&format!("{}@wasm:function:{line}:{col}\n", c.path));
            if last - i >= 127 {
                break;
            }
        }
        self.vm.ticks = self.vm.ticks.saturating_add(n as u32);
        t
    }
    /// What the current instruction works on, in words.
    pub fn about(&self) -> String {
        if self.vm.quiet {
            return String::new();
        }
        let Some(f) = self.vm.frames.last() else { return String::new() };
        let c = code(&self.vm.mods[f.module as usize], f.code);
        let at = self.vm.pc.wrapping_sub(1) as u32;
        match c.desc.binary_search_by_key(&at, |d| d.0) {
            Ok(i) => c.desc[i].1.to_string(),
            Err(_) => String::new(),
        }
    }
    fn name_it(&mut self, v: Val) -> String {
        let a = self.about();
        if a.is_empty() { self.show(v) } else { a }
    }
    fn too_deep<T>(&mut self) -> R<T> {
        self.throw(Class::InternalError, "too much recursion")
    }

    // ---- calls ----

    /// Brings a program into this Vm.
    pub fn load_module(&mut self, m: &Arc<Module>) -> R<u32> {
        let keys = m.names.iter().map(|n| self.key_from(n)).collect();
        let mut lits = vec![];
        for l in &m.lits {
            let v = match l {
                Lit::Num(d) => Num(*d),
                Lit::Str(t) => Str(self.text(t.clone())?),
                _ => Undef,
            };
            self.keep(v);
            lits.push(v);
        }
        // programs stay until the query ends
        let ops: usize = m.codes.iter().map(|c| size_of_val(&c.ops[..]) + size_of_val(&c.pos[..]) + 200).sum();
        self.vm.hold_bytes(m.src.len() + ops + (m.names.len() + m.lits.len()) * 40);
        self.vm.mods.push(Arc::new(Loaded { m: m.clone(), keys, lits: lits.into() }));
        Ok(self.vm.mods.len() as u32 - 1)
    }
    /// The value of a program, which is one expression.
    pub fn evaluate(&mut self, module: u32) -> R<Val> {
        let c = Closure { module, code: 0, ups: Box::new([]), this: Undef, target: Undef, home: 0, fields: vec![] };
        let f = self.make(Kind::Func(Box::new(c)), 0)?;
        self.call(Obj(f), Undef, &[])
    }
    pub fn call(&mut self, f: Val, this: Val, args: &[Val]) -> R<Val> {
        self.vm.stack.push(f);
        self.vm.stack.push(this);
        self.vm.stack.extend_from_slice(args);
        self.call_top(args.len(), Undef)
    }
    pub fn construct(&mut self, f: Val, args: &[Val], target: Val) -> R<Val> {
        self.vm.stack.push(f);
        self.vm.stack.push(Hole);
        self.vm.stack.extend_from_slice(args);
        self.call_top(args.len(), target)
    }
    /// Calls the function below n arguments on the stack, to its end.
    fn call_top(&mut self, n: usize, target: Val) -> R<Val> {
        let at = self.vm.stack.len() - n - 2;
        if self.vm.nest >= MAX_NEST {
            self.vm.stack.truncate(at);
            return self.too_deep();
        }
        if let Some(f) = self.vm.frames.last_mut() {
            f.pc = self.vm.pc;
        }
        self.vm.nest += 1;
        let r = match self.invoke(n, target) {
            Ok(true) => self.go(None),
            Ok(false) => Ok(self.vm.stack.pop().unwrap()),
            Err(e) => Err(e),
        };
        self.vm.nest -= 1;
        self.vm.stack.truncate(at);
        if let Ok(v) = r
            && self.vm.in_native
        {
            self.vm.temp.push(v);
        }
        r
    }
    /// Runs the function on top until it ends.
    fn go(&mut self, first: Option<Stop>) -> R<Val> {
        let (native, quiet) = (std::mem::replace(&mut self.vm.in_native, false), std::mem::replace(&mut self.vm.quiet, false));
        let r = self.run(self.vm.frames.len(), first);
        (self.vm.in_native, self.vm.quiet) = (native, quiet);
        if let Some(f) = self.vm.frames.last() {
            self.vm.pc = f.pc;
        }
        r
    }
    /// Does something that may run scripts while it holds values nothing else refers to.
    fn hold<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let mark = self.vm.temp.len();
        let old = std::mem::replace(&mut self.vm.in_native, true);
        let r = f(self);
        self.vm.in_native = old;
        self.vm.temp.truncate(mark);
        r
    }
    fn bad_call<T>(&mut self, f: Val, what: &str) -> R<T> {
        let s = self.name_it(f);
        self.type_error(format!("{s} is not a {what}"))
    }
    /// Starts a call of what lies on the stack as function, this, arguments. True: a frame was made and has to run.
    /// False: it is done, and its result is on the stack instead.
    fn invoke(&mut self, n: usize, target: Val) -> R<bool> {
        let mut n = n;
        let mut target = target;
        self.vm.ticks += 8;
        let at = self.vm.stack.len() - n - 2;
        loop {
            let f = self.vm.stack[at];
            let Obj(id) = f else { return self.bad_call(f, if target == Undef { "function" } else { "constructor" }) };
            let (module, ci) = match &self.vm.objs[id as usize].kind {
                Kind::Func(c) => (c.module, c.code),
                Kind::Native(s, class) => {
                    let (What::Fn(f) | What::Get(f)) = s.what else { unreachable!() };
                    if target != Undef && class.is_none() {
                        return self.bad_call(Obj(id), "constructor");
                    }
                    self.native(f, at, n, target)?;
                    if target != Undef
                        && target != Obj(id)
                        && let Some(&Obj(o)) = self.vm.stack.last()
                        && self.o(o).flags & KEEP == 0
                    {
                        self.vm.objs[o as usize].proto = self.proto_for(target)?;
                    }
                    return Ok(false);
                }
                Kind::Bound(b) => {
                    let (f, this) = (b.0, b.1);
                    let args = b.2.clone();
                    if target == Obj(id) {
                        target = f;
                    }
                    self.vm.stack[at] = f;
                    if target == Undef {
                        self.vm.stack[at + 1] = this;
                    }
                    n += args.len();
                    self.work(n)?;
                    if self.vm.stack.len() + n > MAX_STACK {
                        return self.too_deep();
                    }
                    self.vm.stack.splice(at + 2..at + 2, args);
                    continue;
                }
                _ => return self.bad_call(f, if target == Undef { "function" } else { "constructor" }),
            };
            let m = self.vm.mods[module as usize].clone();
            let c = code(&m, ci);
            let mut this = self.vm.stack[at + 1];
            if target != Undef {
                if c.arrow || c.method && c.ctor == 0 || c.gener || c.is_async {
                    return self.bad_call(f, "constructor");
                }
                if matches!(c.ctor, 0 | 1 | 3) {
                    let p = self.proto_for(target)?;
                    this = Obj(self.make(Kind::Plain, p)?);
                    self.vm.stack[at + 1] = this;
                    if c.ctor > 0 {
                        self.init_fields(this, id)?;
                    }
                } else if c.ctor == 4 {
                    let args = self.vm.stack[at + 2..].to_vec();
                    let parent = Obj(self.o(id).proto);
                    this = self.construct(parent, &args, target)?;
                    self.vm.stack[at + 1] = this;
                    self.init_fields(this, id)?;
                }
                if c.ctor > 2 {
                    self.vm.stack.truncate(at);
                    self.vm.stack.push(this);
                    return Ok(false);
                }
            } else if c.ctor > 0 {
                return self.type_error("class constructors must be invoked with 'new'");
            } else if c.arrow {
                let Kind::Func(x) = &self.o(id).kind else { unreachable!() };
                (this, target) = (x.this, x.target);
            } else if !matches!(this, Obj(_)) && !c.strict {
                this = if matches!(this, Undef | Null) { Obj(self.vm.global) } else { Obj(self.to_object(this)?) };
                self.vm.stack[at + 1] = this;
            }
            if self.vm.frames.len() >= MAX_FRAMES || self.vm.stack.len() + c.locals as usize > MAX_STACK {
                return self.too_deep();
            }
            let (base, params) = (at + 2, c.params as usize);
            let rest = match c.rest {
                Some(s) => {
                    let v = self.vm.stack[base + n.min(params)..].to_vec();
                    Some((s, self.array(v)?))
                }
                None => None,
            };
            let args = match c.args {
                Some(s) => Some((s, self.arguments(base, n, id, c.strict)?)),
                None => None,
            };
            self.vm.stack.truncate(base + params.min(n));
            self.vm.stack.resize(base + c.locals as usize, Undef);
            for (s, v) in rest.into_iter().chain(args) {
                self.vm.stack[base + s as usize] = v;
            }
            if let Some(f) = self.vm.frames.last_mut() {
                f.pc = self.vm.pc;
            }
            self.vm.frames.push(Frame { func: id, module, code: ci, base, bottom: at, pc: 0, this, target, gener: 0 });
            return Ok(true);
        }
    }
    fn native(&mut self, f: Native, at: usize, n: usize, target: Val) -> R<()> {
        let this = if target == Undef { self.vm.stack[at + 1] } else { Hole };
        let mark = self.vm.temp.len();
        let (native, quiet) = (std::mem::replace(&mut self.vm.in_native, true), std::mem::replace(&mut self.vm.quiet, true));
        let r = f(self, this, &Args(at + 2, n));
        (self.vm.in_native, self.vm.quiet) = (native, quiet);
        self.vm.temp.truncate(mark);
        let v = r?;
        self.vm.stack.truncate(at);
        self.vm.stack.push(v);
        Ok(())
    }
    fn arguments(&mut self, base: usize, n: usize, f: Id, strict: bool) -> R<Val> {
        let p = self.proto(Class::Object)?;
        let o = self.make(Kind::Args, p)?;
        let v = self.vm.stack[base..base + n].to_vec();
        self.grow(n * 32)?;
        for (i, v) in v.into_iter().enumerate() {
            self.o_mut(o).push(Prop { key: Key::index(i as u32), flags: DATA, val: v });
        }
        self.o_mut(o).push(Prop { key: key::LENGTH, flags: W | CF, val: Num(n as f64) });
        if !strict {
            self.o_mut(o).push(Prop { key: key::CALLEE, flags: W | CF, val: Obj(f) });
        }
        let next = js_lib::array_values(self)?;
        self.o_mut(o).push(Prop { key: ITERATOR, flags: W | CF, val: next });
        Ok(Obj(o))
    }
    /// What an object made by `new target` inherits from.
    fn proto_for(&mut self, target: Val) -> R<Id> {
        match self.get(target, key::PROTOTYPE)? {
            Obj(p) => Ok(p),
            _ => self.proto(Class::Object),
        }
    }
    fn init_fields(&mut self, this: Val, f: Id) -> R<()> {
        let Kind::Func(c) = &self.o(f).kind else { return Ok(()) };
        if c.fields.is_empty() {
            return Ok(());
        }
        let Obj(o) = this else { return Ok(()) };
        for (k, f) in c.fields.clone() {
            let v = if f == Undef { Undef } else { self.call(f, this, &[])? };
            self.define(o, k, v, DATA)?;
        }
        Ok(())
    }
    pub fn define_accessor(&mut self, o: Id, k: Key, f: Val, getter: bool, flags: u8) -> R<()> {
        // the items of an array are plain values: the pair that holds the functions would be read back as the item
        if matches!(self.o(o).kind, Kind::Array(_)) && k.as_index().is_some() {
            return self.type_error("can't define an accessor on an array index");
        }
        let old = self.own(o, k)?.filter(|p| p.flags & ACC != 0).and_then(|p| if let Obj(x) = p.val { Some(x) } else { None });
        let (mut g, mut s) = match old.map(|x| &self.o(x).kind) {
            Some(Kind::Pair(g, s)) => (*g, *s),
            _ => (Undef, Undef),
        };
        *if getter { &mut g } else { &mut s } = f;
        let p = self.make(Kind::Pair(g, s), 0)?;
        self.define(o, k, Obj(p), (flags & !W) | ACC)
    }

    // ---- iteration ----

    pub fn new_iter(&mut self, of: Val, part: Part) -> R<Id> {
        let p = self.proto(Class::Iterator)?;
        self.make(Kind::Iter(Box::new(Iter { of, at: 0, part, round: 0 })), p)
    }
    /// Starts walking a value. What the library made is walked without calling anything.
    pub fn iter_of(&mut self, v: Val) -> R<Id> {
        let plain = match v {
            Str(_) => Some(Part::Values),
            Obj(o) => match &self.o(o).kind {
                Kind::Array(_) if self.o(o).proto == self.vm.protos[Class::Array as usize] && self.o(o).props.is_empty() => Some(Part::Values),
                Kind::Map(_) if self.o(o).props.is_empty() && self.o(o).proto == self.vm.protos[Class::Map as usize] => Some(Part::Both),
                Kind::Set(_) if self.o(o).props.is_empty() && self.o(o).proto == self.vm.protos[Class::Set as usize] => Some(Part::Values),
                Kind::Gen(_) if self.o(o).props.is_empty() => Some(Part::Values),
                Kind::Iter(i) if self.o(o).props.is_empty() && !matches!(i.part, Part::Js(_)) => return Ok(o),
                _ => None,
            },
            _ => None,
        };
        if let Some(p) = plain {
            return self.new_iter(v, p);
        }
        let f = if matches!(v, Undef | Null) { return self.no_prop(v, ITERATOR) } else { self.get(v, ITERATOR)? };
        if !self.callable(f) {
            let s = self.name_it(v);
            return self.type_error(format!("{s} is not iterable"));
        }
        let it = self.call(f, v, &[])?;
        let Obj(o) = it else {
            let s = self.name_it(v);
            return self.type_error(format!("{s}[Symbol.iterator]() returned a non-object value"));
        };
        if let Kind::Iter(i) = &self.o(o).kind
            && self.o(o).props.is_empty()
            && !matches!(i.part, Part::Js(_))
        {
            return Ok(o);
        }
        if matches!(self.o(o).kind, Kind::Gen(_)) && self.o(o).props.is_empty() {
            return self.new_iter(it, Part::Values);
        }
        let next = self.get(it, key::NEXT)?;
        self.new_iter(it, Part::Js(next))
    }
    fn type_or_null(&self, v: Val) -> &'static str {
        if v == Null { "null" } else { self.type_of(v) }
    }
    pub fn iter_next(&mut self, it: Id) -> R<Option<Val>> {
        let Kind::Iter(i) = &mut self.vm.objs[it as usize].kind else { return Ok(None) };
        let (of, at, part) = (i.of, i.at as usize, i.part);
        i.at += 1;
        self.vm.ticks += 2;
        let pair = match (of, part) {
            (Undef, _) => return Ok(None),
            (_, Part::Js(next)) => {
                let r = self.call(next, of, &[])?;
                if !matches!(r, Obj(_)) {
                    return self.type_error("iterator.next() returned a non-object value");
                }
                let d = self.get(r, key::DONE)?;
                let v = self.get(r, key::VALUE)?;
                if !self.truthy(d) {
                    return Ok(Some(v));
                }
                self.vm.ended = v;
                None
            }
            (Str(s), _) if at < self.len(s) => {
                let n = self.len(s);
                let t = self.flat(s);
                let two = (t.at(at) & 0xFC00) == 0xD800 && at + 1 < n && (t.at(at + 1) & 0xFC00) == 0xDC00;
                if two && let Kind::Iter(i) = &mut self.vm.objs[it as usize].kind {
                    i.at += 1;
                }
                return self.slice(s, at, at + 1 + two as usize).map(Some);
            }
            (Obj(o), _) => match &self.o(o).kind {
                Kind::Array(a) => a.get(at).map(|v| (Num(at as f64), if *v == Hole { Undef } else { *v })),
                Kind::Map(t) | Kind::Set(t) => {
                    let round = t.round;
                    let at = match &self.vm.objs[it as usize].kind {
                        Kind::Iter(i) if i.round != round => 0,
                        _ => at,
                    };
                    let found = (at..t.list.len()).find(|i| t.list[*i].0 != Hole);
                    let pair = found.map(|j| t.list[j]);
                    if let Some(j) = found {
                        if let Kind::Map(t) | Kind::Set(t) = &mut self.vm.objs[o as usize].kind {
                            t.walked = t.walked.max(j as u32 + 1);
                        }
                        if let Kind::Iter(i) = &mut self.vm.objs[it as usize].kind {
                            (i.at, i.round) = (j as u32 + 1, round);
                        }
                    }
                    pair
                }
                Kind::Gen(_) => {
                    let v = self.resume(o, Mode::Next, Undef)?;
                    if !self.gen_done(o) {
                        return Ok(Some(v));
                    }
                    self.vm.ended = v;
                    None
                }
                _ => {
                    // like an array
                    let l = self.get(of, key::LENGTH)?;
                    if (at as f64) < self.to_number(l)? { Some((Num(at as f64), self.get(of, Key::index(at as u32))?)) } else { None }
                }
            },
            _ => None,
        };
        let Some((k, v)) = pair else {
            if let Kind::Iter(i) = &mut self.vm.objs[it as usize].kind {
                i.of = Undef;
            }
            return Ok(None);
        };
        match part {
            Part::Keys => Ok(Some(k)),
            Part::Values => Ok(Some(v)),
            _ => self.array(vec![k, v]).map(Some),
        }
    }
    /// Ends a walk before its end.
    pub fn iter_close(&mut self, it: Id) -> R<()> {
        let Kind::Iter(i) = &mut self.vm.objs[it as usize].kind else { return Ok(()) };
        let (of, part) = (std::mem::replace(&mut i.of, Undef), i.part);
        match (of, part) {
            (_, Part::Js(_)) if of != Undef => {
                let f = self.get(of, key::RETURN)?;
                if !matches!(f, Undef | Null) {
                    self.call(f, of, &[])?;
                }
            }
            (Obj(o), _) if matches!(self.o(o).kind, Kind::Gen(_)) => {
                self.resume(o, Mode::Return, Undef)?;
            }
            _ => {}
        }
        Ok(())
    }
    /// Every value of something that can be walked.
    pub fn collect_iter(&mut self, v: Val) -> R<Vec<Val>> {
        let it = self.iter_of(v)?;
        let mut o = vec![];
        while let Some(v) = self.iter_next(it)? {
            o.push(v);
            // the values are in nobody's hands yet
            if self.vm.in_native {
                self.vm.temp.push(v);
            }
            if o.len().is_power_of_two() {
                self.grow(o.len() * size_of::<Val>())?;
            }
            self.work(2)?;
        }
        Ok(o)
    }

    // ---- generators ----

    pub fn gen_done(&self, g: Id) -> bool {
        matches!(&self.o(g).kind, Kind::Gen(g) if g.frame.is_none())
    }
    pub fn resume(&mut self, g: Id, mode: Mode, v: Val) -> R<Val> {
        let Kind::Gen(x) = &mut self.vm.objs[g as usize].kind else { return self.type_error("next method called on incompatible Object") };
        if x.running {
            return self.type_error("already executing generator");
        }
        let fresh = x.frame.as_ref().is_some_and(|f| f.pc <= 1);
        if x.frame.is_none() || fresh && mode != Mode::Next {
            x.frame = None;
            x.stack = vec![];
            return match mode {
                Mode::Next => Ok(Undef),
                Mode::Throw => Err(Stop::Throw(v)),
                Mode::Return => Ok(v),
            };
        }
        if self.vm.nest >= MAX_NEST || self.vm.frames.len() >= MAX_FRAMES {
            return self.too_deep();
        }
        if let Some(f) = self.vm.frames.last_mut() {
            f.pc = self.vm.pc;
        }
        let Kind::Gen(x) = &mut self.vm.objs[g as usize].kind else { unreachable!() };
        x.running = true;
        let mut f = x.frame.take().unwrap();
        let kept = std::mem::take(&mut x.stack);
        let bottom = self.vm.stack.len();
        self.vm.stack.extend(kept);
        (f.base, f.bottom) = (f.base + bottom, bottom);
        self.vm.pc = f.pc;
        self.vm.frames.push(f);
        let first = match mode {
            Mode::Next => {
                if !fresh {
                    self.vm.stack.push(v);
                }
                None
            }
            Mode::Throw => Some(Stop::Throw(v)),
            Mode::Return => {
                self.vm.ended = v;
                Some(Stop::Throw(Hole))
            }
        };
        self.vm.nest += 1;
        let r = self.go(first);
        self.vm.nest -= 1;
        self.vm.stack.truncate(bottom);
        if let Kind::Gen(x) = &mut self.vm.objs[g as usize].kind {
            x.running = false;
        }
        let r = match r {
            Err(Stop::Throw(Hole)) => Ok(std::mem::take(&mut self.vm.ended)),
            r => r,
        };
        if let Ok(v) = r
            && self.vm.in_native
        {
            self.vm.temp.push(v);
        }
        r
    }

    // ---- instructions ----

    #[inline]
    fn push(&mut self, v: Val) {
        self.vm.stack.push(v);
    }
    #[inline]
    fn pop(&mut self) -> Val {
        self.vm.stack.pop().unwrap_or(Undef)
    }
    /// The value i places below the top.
    #[inline]
    fn top(&self, i: usize) -> Val {
        self.vm.stack[self.vm.stack.len() - 1 - i]
    }
    /// Replaces the n values on top by one.
    #[inline]
    fn give(&mut self, n: usize, v: Val) {
        let l = self.vm.stack.len() - n;
        self.vm.stack.truncate(l);
        self.vm.stack.push(v);
    }
    fn cell_at(&mut self, at: usize) -> R<usize> {
        match self.vm.stack[at] {
            Cell(c) => Ok(c as usize),
            v => {
                let c = self.cell(v)?;
                self.vm.stack[at] = c;
                let Cell(c) = c else { unreachable!() };
                Ok(c as usize)
            }
        }
    }
    #[inline]
    fn up_at(&self, func: Id, i: u32) -> usize {
        let Kind::Func(c) = &self.o(func).kind else { return 0 };
        c.ups[i as usize] as usize
    }
    #[cold]
    fn too_early<T>(&mut self) -> R<T> {
        let n = self.about();
        self.throw(Class::ReferenceError, format!("can't access lexical declaration '{n}' before initialization"))
    }
    fn global_var(&mut self, k: Key) -> R<Option<Val>> {
        if k == key::OBJ && self.vm.doc != Undef {
            return Ok(Some(self.vm.doc));
        }
        let g = self.vm.global;
        if let Some(i) = self.o(g).find(k) {
            let p = self.o(g).props[i];
            if p.flags & ACC == 0 && p.val != Hole {
                return Ok(Some(p.val));
            }
        }
        if self.has(g, k)? { self.get(Obj(g), k).map(Some) } else { Ok(None) }
    }
    fn closure(&mut self, m: &Loaded, module: u32, i: u32, f: &Frame) -> R<Id> {
        let c = code(m, i);
        let mut ups = Vec::with_capacity(c.ups.len());
        for (local, i) in &c.ups {
            ups.push(if *local { self.cell_at(f.base + *i as usize)? } else { self.up_at(f.func, *i) } as Id);
        }
        let home = match &self.o(f.func).kind {
            Kind::Func(x) if c.arrow => x.home,
            _ => 0,
        };
        let (this, target) = if c.arrow { (self.vm.frames.last().unwrap().this, f.target) } else { (Undef, Undef) };
        let p = self.proto(Class::Function)?;
        self.grow(96 + ups.len() * 4)?;
        self.make(Kind::Func(Box::new(Closure { module, code: i, ups: ups.into(), this, target, home, fields: vec![] })), p)
    }
    /// Makes a function know the object it is a method of, and its name.
    fn method_of(&mut self, f: Val, o: Id, k: Key, def: Def) -> R<()> {
        let Obj(i) = f else { return Ok(()) };
        let Kind::Func(c) = &mut self.vm.objs[i as usize].kind else { return Ok(()) };
        c.home = o;
        let (m, ci) = (c.module, c.code);
        if code(&self.vm.mods[m as usize], ci).name.is_none_or(|n| n == 0) || matches!(def, Def::Get | Def::Set) {
            let n = self.key_str(k);
            let n = if k.is_symbol() { format!("[{n}]") } else { n };
            let n = self.str(&match def {
                Def::Get => format!("get {n}"),
                Def::Set => format!("set {n}"),
                _ => n,
            })?;
            self.define(i, key::NAME, n, CF)?;
        }
        Ok(())
    }
    fn put_member(&mut self, o: Id, k: Val, f: Val, def: Def, flags: u8) -> R<()> {
        let k = self.to_key(k)?;
        if def != Def::Value {
            self.method_of(f, o, k, def)?;
        }
        match def {
            Def::Get => self.define_accessor(o, k, f, true, flags),
            Def::Set => self.define_accessor(o, k, f, false, flags),
            _ => {
                // functions written as the value of a computed name are called that
                if def == Def::Value
                    && let Obj(i) = f
                    && let Kind::Func(c) = &self.o(i).kind
                    && code(&self.vm.mods[c.module as usize], c.code).name.is_none()
                    && self.o(i).find(key::NAME).is_none()
                {
                    let n = self.key_str(k);
                    let n = self.str(&n)?;
                    self.define(i, key::NAME, n, CF)?;
                }
                self.define(o, k, f, flags)
            }
        }
    }
    fn make_class(&mut self, m: &Loaded, i: u32, derived: bool, f: &Frame) -> R<()> {
        let (mut up, mut up_proto) = (self.proto(Class::Function)?, self.proto(Class::Object)?);
        if derived {
            match self.top(0) {
                Null => up_proto = 0,
                b => {
                    let Obj(o) = b else {
                        let s = self.show(b);
                        return self.type_error(format!("{s} is not an object or null"));
                    };
                    let ok = match &self.o(o).kind {
                        Kind::Func(c) => {
                            let c = code(&self.vm.mods[c.module as usize], c.code);
                            !(c.arrow || c.method && c.ctor == 0 || c.gener || c.is_async)
                        }
                        Kind::Native(_, c) => c.is_some(),
                        Kind::Bound(_) => true,
                        _ => false,
                    };
                    if !ok {
                        let s = self.show(b);
                        return self.type_error(format!("{s} is not a constructor"));
                    }
                    up = o;
                    up_proto = match self.get(b, key::PROTOTYPE)? {
                        Obj(p) => p,
                        Null => 0,
                        p => {
                            let s = self.show(p);
                            return self.type_error(format!("{s} is not an object or null"));
                        }
                    };
                }
            }
            self.pop();
        }
        let p = self.make(Kind::Plain, up_proto)?;
        let c = self.closure(m, f.module, i, f)?;
        self.o_mut(c).proto = up;
        let Kind::Func(x) = &mut self.o_mut(c).kind else { unreachable!() };
        x.home = p;
        self.o_mut(c).push(Prop { key: key::PROTOTYPE, flags: 0, val: Obj(p) });
        self.o_mut(p).push(Prop { key: key::CONSTRUCTOR, flags: W | CF, val: Obj(c) });
        self.push(Obj(c));
        self.push(Obj(p));
        Ok(())
    }
    /// Copies an object's own visible properties, but for some.
    pub fn copy_props(&mut self, to: Id, from: Val, but: &[Key]) -> R<()> {
        if matches!(from, Undef | Null) {
            return Ok(());
        }
        let o = self.to_object(from)?;
        for k in self.keys(o, false, true)? {
            if !but.contains(&k) {
                let v = self.get(Obj(o), k)?;
                self.define(to, k, v, DATA)?;
                self.work(2)?;
            }
        }
        Ok(())
    }
    /// The object above the one a method belongs to.
    fn above(&self, func: Id) -> Id {
        let Kind::Func(c) = &self.o(func).kind else { return 0 };
        self.o(c.home).proto
    }
    fn elem_key(&mut self, v: Val) -> R<Key> {
        match v {
            Num(d) if (0.0..1e9).contains(&d) && d.fract() == 0.0 => Ok(Key::index(d as u32)),
            v => self.hold(|s| s.to_key(v)),
        }
    }
    fn get_elem(&mut self) -> R<Val> {
        let (o, k) = (self.top(1), self.top(0));
        if let (Obj(i), Num(d)) = (o, k)
            && let Kind::Array(a) = &self.o(i).kind
            && let Some(v) = a.get(d as usize)
            && d as usize as f64 == d
            && *v != Hole
        {
            return Ok(*v);
        }
        if matches!(o, Undef | Null) {
            // the key's own words serve here
            let k = self.elem_key(k)?;
            return self.no_prop(o, k);
        }
        let k = self.elem_key(k)?;
        self.get(o, k)
    }
    fn arith_slow(&mut self, k: Bin) -> R<()> {
        let (a, b) = (self.top(1), self.top(0));
        let v = self.hold(|s| s.binary(k, a, b))?;
        self.give(2, v);
        Ok(())
    }
    /// Goes to the place that catches what was thrown. Without one down to the depth given, throws on.
    fn unwind(&mut self, depth: usize, e: Stop) -> R<()> {
        let Stop::Throw(v) = e else { return Err(e) };
        while self.vm.frames.len() >= depth {
            let f = self.vm.frames.last().unwrap();
            let c = code(&self.vm.mods[f.module as usize], f.code);
            let at = self.vm.pc.wrapping_sub(1) as u32;
            if let Some(t) = c.tries.iter().find(|t| t.0 <= at && at < t.1) {
                let (top, to) = (f.base + c.locals as usize, t.2 as usize);
                self.vm.stack.truncate(top);
                self.vm.stack.push(v);
                self.vm.pc = to;
                return Ok(());
            }
            let f = self.vm.frames.pop().unwrap();
            self.vm.stack.truncate(f.bottom);
            if let Some(f) = self.vm.frames.last() {
                self.vm.pc = f.pc;
            }
        }
        Err(Stop::Throw(v))
    }
    fn run(&mut self, depth: usize, first: Option<Stop>) -> R<Val> {
        if let Some(e) = first {
            self.unwind(depth, e)?;
        } else {
            self.vm.pc = self.vm.frames.last().unwrap().pc;
        }
        loop {
            match self.steps(depth) {
                Ok(v) => return Ok(v),
                Err(e) => self.unwind(depth, e)?,
            }
        }
    }
    /// Ends the function on top. Some: it was the one that had to run.
    fn leave(&mut self, v: Val, depth: usize) -> Option<Val> {
        let f = self.vm.frames.pop().unwrap();
        self.vm.stack.truncate(f.bottom);
        if self.vm.frames.len() < depth {
            return Some(v);
        }
        self.vm.pc = self.vm.frames.last().unwrap().pc;
        self.vm.stack.push(v);
        None
    }
    /// Runs until something is thrown or the frame at the given depth ends.
    fn steps(&mut self, depth: usize) -> R<Val> {
        loop {
            let f = self.vm.frames.last().unwrap().clone();
            let m = self.vm.mods[f.module as usize].clone();
            let c = code(&m, f.code);
            let ops = &c.ops[..];
            let (base, func) = (f.base, f.func);
            let mut pc = self.vm.pc;
            // goes on elsewhere; going back is where endless loops can be stopped
            macro_rules! jump {
                ($t:expr) => {{
                    let t = $t as usize;
                    if t < pc {
                        self.vm.ticks += (pc - t) as u32;
                        if self.vm.ticks > TICKS || self.vm.bytes > self.vm.gc_at {
                            self.safe_point()?;
                        }
                    }
                    pc = t;
                }};
            }
            macro_rules! local {
                ($i:expr) => {
                    self.vm.stack[base + $i as usize]
                };
            }
            loop {
                let op = ops[pc];
                pc += 1;
                self.vm.pc = pc;
                match op {
                    Op::Undef => self.push(Undef),
                    Op::Ended => {
                        let v = std::mem::take(&mut self.vm.ended);
                        self.push(v);
                    }
                    Op::Null => self.push(Null),
                    Op::Bool(b) => self.push(Bool(b)),
                    Op::Int(i) => self.push(Num(i as f64)),
                    Op::Num(l) | Op::Str(l) => self.push(m.lits[l as usize]),
                    Op::Big(l) => {
                        let Lit::Str(t) = &m.m.lits[l as usize] else { unreachable!() };
                        let v = self.new_big(js_lib::read_big(&t.string()))?;
                        self.push(v);
                    }
                    Op::Regex(l) => {
                        let Lit::Regex(b, f) = &m.m.lits[l as usize] else { unreachable!() };
                        let v = crate::scripts::js_text::new_regex(self, b, f)?;
                        self.push(v);
                    }
                    Op::Tpl(l) => {
                        let Lit::Tpl(t) = &m.m.lits[l as usize] else { unreachable!() };
                        let v = self.hold(|s| {
                            let (mut a, mut r) = (vec![], vec![]);
                            for (x, y) in t {
                                a.push(match x {
                                    Some(x) => Str(s.text(x.clone())?),
                                    None => Undef,
                                });
                                r.push(Str(s.text(y.clone())?));
                            }
                            let (a, r) = (s.array(a)?, s.array(r)?);
                            if let (Obj(a), Obj(r)) = (a, r) {
                                s.define(a, key::RAW, Obj(r), 0)?;
                                for x in [a, r] {
                                    s.o_mut(x).flags |= FIXED | FROZEN;
                                }
                            }
                            Ok(a)
                        })?;
                        self.push(v);
                    }
                    Op::This => {
                        let v = self.vm.frames.last().unwrap().this;
                        if v == Hole {
                            return self.throw(Class::ReferenceError, "must call super constructor before using 'this' in derived class constructor");
                        }
                        self.push(v);
                    }
                    Op::Obj => match self.global_var(key::OBJ)? {
                        Some(v) => self.push(v),
                        None => return self.throw(Class::ReferenceError, "obj is not defined"),
                    },
                    Op::Callee => self.push(Obj(func)),
                    Op::NewTarget => self.push(f.target),
                    Op::Pop => {
                        self.vm.stack.pop();
                    }
                    Op::Dup => self.push(self.top(0)),
                    Op::Dup2 => {
                        self.push(self.top(1));
                        self.push(self.top(1));
                    }
                    Op::Swap => {
                        let n = self.vm.stack.len();
                        self.vm.stack.swap(n - 1, n - 2);
                    }
                    Op::Nip => {
                        let v = self.top(0);
                        self.give(2, v);
                    }
                    Op::Ins2 => {
                        let n = self.vm.stack.len();
                        let v = self.top(0);
                        self.vm.stack.insert(n - 2, v);
                    }
                    Op::Ins3 => {
                        let n = self.vm.stack.len();
                        let v = self.top(0);
                        self.vm.stack.insert(n - 3, v);
                    }
                    Op::Get(i) => {
                        let v = local!(i);
                        self.push(v);
                    }
                    Op::Set(i) => local!(i) = self.top(0),
                    Op::Put(i) => local!(i) = self.pop(),
                    Op::GetCk(i) => {
                        let v = local!(i);
                        if v == Hole {
                            return self.too_early();
                        }
                        self.push(v);
                    }
                    Op::SetCk(i) => {
                        if local!(i) == Hole {
                            return self.too_early();
                        }
                        local!(i) = self.top(0);
                    }
                    Op::GetCell(i) | Op::GetCellCk(i) => {
                        let c = self.cell_at(base + i as usize)?;
                        let v = self.vm.cells[c];
                        if v == Hole {
                            return self.too_early();
                        }
                        self.push(v);
                    }
                    Op::SetCell(i) => {
                        let c = self.cell_at(base + i as usize)?;
                        self.vm.cells[c] = self.top(0);
                    }
                    Op::SetCellCk(i) => {
                        let c = self.cell_at(base + i as usize)?;
                        if self.vm.cells[c] == Hole {
                            return self.too_early();
                        }
                        self.vm.cells[c] = self.top(0);
                    }
                    Op::GetUp(i) | Op::GetUpCk(i) => {
                        let v = self.vm.cells[self.up_at(func, i)];
                        if v == Hole {
                            return self.too_early();
                        }
                        self.push(v);
                    }
                    Op::SetUp(i) | Op::SetUpCk(i) => {
                        let c = self.up_at(func, i);
                        if self.vm.cells[c] == Hole {
                            return self.too_early();
                        }
                        self.vm.cells[c] = self.top(0);
                    }
                    Op::Hole(i) => local!(i) = Hole,
                    Op::Box(i) => {
                        let v = local!(i);
                        local!(i) = self.cell(v)?;
                    }
                    Op::BoxHole(i) => local!(i) = self.cell(Hole)?,
                    Op::CopyCell(i) => {
                        let c = self.cell_at(base + i as usize)?;
                        let v = self.vm.cells[c];
                        local!(i) = self.cell(v)?;
                    }
                    Op::GetGlobal(n) => match self.global_var(m.keys[n as usize])? {
                        Some(v) => self.push(v),
                        None => {
                            let n = self.key_str(m.keys[n as usize]);
                            return self.throw(Class::ReferenceError, format!("{n} is not defined"));
                        }
                    },
                    Op::TypeofGlobal(n) => {
                        let v = self.global_var(m.keys[n as usize])?.unwrap_or(Undef);
                        let t = self.type_of(v);
                        let v = self.str(t)?;
                        self.push(v);
                    }
                    Op::SetGlobal(n) => {
                        let (k, g) = (m.keys[n as usize], self.vm.global);
                        if k == key::OBJ && self.vm.doc != Undef {
                            self.vm.doc = self.top(0);
                            continue;
                        }
                        if c.strict && !self.has(g, k)? {
                            let n = self.key_str(k);
                            return self.throw(Class::ReferenceError, format!("assignment to undeclared variable {n}"));
                        }
                        self.set(Obj(g), k, self.top(0), c.strict)?;
                    }
                    Op::ConstErr(n) => {
                        let n = self.key_str(m.keys[n as usize]);
                        return self.type_error(format!("invalid assignment to const '{n}'"));
                    }
                    Op::GetProp(n) => {
                        let v = self.get(self.top(0), m.keys[n as usize])?;
                        self.give(1, v);
                    }
                    Op::GetMethod(n) => {
                        let o = self.top(0);
                        let v = self.get(o, m.keys[n as usize])?;
                        self.give(1, v);
                        self.push(o);
                    }
                    Op::PeekProp(n) => {
                        let v = self.get(self.top(0), m.keys[n as usize])?;
                        self.push(v);
                    }
                    Op::SetProp(n) => {
                        let v = self.top(0);
                        self.set(self.top(1), m.keys[n as usize], v, c.strict)?;
                        self.give(2, v);
                    }
                    Op::GetElem => {
                        let v = self.get_elem()?;
                        self.give(2, v);
                    }
                    Op::GetElemMethod => {
                        let v = self.get_elem()?;
                        let o = self.top(1);
                        self.give(2, v);
                        self.push(o);
                    }
                    Op::SetElem => {
                        let (o, k, v) = (self.top(2), self.top(1), self.top(0));
                        let k = self.elem_key(k)?;
                        self.set(o, k, v, c.strict)?;
                        self.give(3, v);
                    }
                    Op::DelElem => {
                        let (o, k) = (self.top(1), self.top(0));
                        let k = self.elem_key(k)?;
                        if matches!(o, Undef | Null) {
                            return self.no_prop(o, k);
                        }
                        let ok = if let Obj(o) = o { self.delete(o, k)? } else { true };
                        if !ok && c.strict {
                            let k = self.key_str(k);
                            return self.type_error(format!("property \"{k}\" is non-configurable and can't be deleted"));
                        }
                        self.give(2, Bool(ok));
                    }
                    Op::GetSuper => {
                        let k = self.elem_key(self.top(0))?;
                        let v = self.get_above(func, k)?;
                        self.give(1, v);
                    }
                    Op::SetSuper => {
                        let (k, v) = (self.elem_key(self.top(1))?, self.top(0));
                        let this = self.vm.frames.last().unwrap().this;
                        self.set(this, k, v, true)?;
                        self.give(2, v);
                    }
                    Op::NewObj => {
                        let o = self.plain()?;
                        self.push(Obj(o));
                    }
                    Op::InitProp(n) => {
                        let (Obj(o), v, k) = (self.top(1), self.top(0), m.keys[n as usize]) else { unreachable!() };
                        if k == key::PROTO {
                            match v {
                                Obj(p) => self.o_mut(o).proto = p,
                                Null => self.o_mut(o).proto = 0,
                                _ => {}
                            }
                        } else {
                            self.define(o, k, v, DATA)?;
                        }
                        self.pop();
                    }
                    Op::InitElem(d) => {
                        let (Obj(o), k, v) = (self.top(2), self.top(1), self.top(0)) else { unreachable!() };
                        self.hold(|s| s.put_member(o, k, v, d, DATA))?;
                        self.give(3, Obj(o));
                    }
                    Op::CopyProps => {
                        let (Obj(o), v) = (self.top(1), self.top(0)) else { unreachable!() };
                        self.hold(|s| s.copy_props(o, v, &[]))?;
                        self.pop();
                    }
                    Op::ObjRest(n) => {
                        let n = n as usize;
                        let v = self.top(n);
                        let r = self.hold(|s| {
                            let o = s.plain()?;
                            let but = (0..n).map(|i| s.to_key(s.top(i))).collect::<R<Vec<_>>>()?;
                            s.copy_props(o, v, &but)?;
                            Ok(Obj(o))
                        })?;
                        self.give(n, r);
                    }
                    Op::NewArr => {
                        let v = self.array(vec![])?;
                        self.push(v);
                    }
                    Op::ArrPush | Op::ArrHole => {
                        let v = if let Op::ArrPush = op { self.pop() } else { Hole };
                        let Obj(o) = self.top(0) else { unreachable!() };
                        self.append(o, v)?;
                    }
                    Op::ArrSpread => {
                        let v = self.top(0);
                        let Obj(o) = self.top(1) else { unreachable!() };
                        let all = self.hold(|s| s.collect_iter(v))?;
                        self.grow(all.len() * size_of::<Val>())?;
                        let Kind::Array(a) = &mut self.vm.objs[o as usize].kind else { unreachable!() };
                        a.extend(all);
                        self.pop();
                    }
                    Op::Bin(k) => {
                        if let (Num(x), Num(y)) = (self.top(1), self.top(0)) {
                            let v = match k {
                                Bin::Add => Num(x + y),
                                Bin::Sub => Num(x - y),
                                Bin::Mul => Num(x * y),
                                Bin::Div => Num(x / y),
                                Bin::Lt => Bool(x < y),
                                Bin::Le => Bool(x <= y),
                                Bin::Gt => Bool(x > y),
                                Bin::Ge => Bool(x >= y),
                                Bin::Eq | Bin::Seq => Bool(x == y),
                                Bin::Ne | Bin::Sne => Bool(x != y),
                                Bin::And => Num((int32(x) & int32(y)) as f64),
                                Bin::Or => Num((int32(x) | int32(y)) as f64),
                                Bin::Mod if x >= 0.0 && y > 0.0 && x < 9e15 && y < 9e15 && x.fract() == 0.0 && y.fract() == 0.0 => Num((x as u64 % y as u64) as f64),
                                _ => {
                                    self.arith_slow(k)?;
                                    continue;
                                }
                            };
                            self.give(2, v);
                        } else {
                            self.arith_slow(k)?;
                        }
                    }
                    Op::Neg | Op::BitNot => {
                        let v = self.numeric()?;
                        let r = match v {
                            Big(b) => {
                                let b = self.big(b);
                                self.new_big(if let Op::Neg = op { b.checked_neg() } else { Some(!b) })?
                            }
                            Num(d) => Num(if let Op::Neg = op { -d } else { !int32(d) as f64 }),
                            _ => unreachable!(),
                        };
                        self.give(1, r);
                    }
                    Op::Plus => {
                        let v = self.top(0);
                        let d = self.hold(|s| s.to_number(v))?;
                        self.give(1, Num(d));
                    }
                    Op::Not => {
                        let b = !self.truthy(self.top(0));
                        self.give(1, Bool(b));
                    }
                    Op::Typeof => {
                        let t = self.type_of(self.top(0));
                        let v = self.str(t)?;
                        self.give(1, v);
                    }
                    Op::Inc | Op::Dec => {
                        let by = if let Op::Inc = op { 1 } else { -1 };
                        let v = match self.numeric()? {
                            Big(b) => {
                                let b = self.big(b);
                                self.new_big(b.checked_add(by))?
                            }
                            Num(d) => Num(d + by as f64),
                            _ => unreachable!(),
                        };
                        self.give(1, v);
                    }
                    Op::ToNumeric => {
                        let v = self.numeric()?;
                        self.give(1, v);
                    }
                    Op::ToStr => {
                        let v = self.top(0);
                        if !matches!(v, Str(_)) {
                            let s = self.hold(|s| s.to_string(v))?;
                            self.give(1, Str(s));
                        }
                    }
                    Op::ToKey => {
                        let v = self.top(0);
                        if !matches!(v, Str(_) | Sym(_) | Num(_)) {
                            let k = self.elem_key(v)?;
                            let v = self.key_val(k)?;
                            self.give(1, v);
                        }
                    }
                    Op::Jmp(t) => jump!(t),
                    Op::JmpF(t) => {
                        let v = self.pop();
                        if !self.truthy(v) {
                            jump!(t);
                        }
                    }
                    Op::JmpT(t) => {
                        let v = self.pop();
                        if self.truthy(v) {
                            jump!(t);
                        }
                    }
                    Op::JmpFKeep(t) | Op::JmpTKeep(t) | Op::JmpValKeep(t) | Op::JmpDef(t) => {
                        let v = self.top(0);
                        let go = match op {
                            Op::JmpFKeep(_) => !self.truthy(v),
                            Op::JmpTKeep(_) => self.truthy(v),
                            Op::JmpValKeep(_) => !matches!(v, Undef | Null),
                            _ => v != Undef,
                        };
                        if go {
                            pc = t as usize;
                        } else {
                            self.vm.stack.pop();
                        }
                    }
                    Op::JmpNone(t) => {
                        if matches!(self.top(0), Undef | Null) {
                            self.give(1, Undef);
                            pc = t as usize;
                        }
                    }
                    Op::JmpNone2(t) => {
                        if matches!(self.top(1), Undef | Null) {
                            self.give(2, Undef);
                            pc = t as usize;
                        }
                    }
                    Op::Call(n) => {
                        if self.vm.bytes > self.vm.gc_at || self.vm.ticks > TICKS {
                            self.safe_point()?;
                        }
                        if self.invoke(n as usize, Undef)? {
                            self.vm.pc = 0;
                            break;
                        }
                    }
                    Op::New(n) => {
                        let at = self.vm.stack.len() - n as usize;
                        let f = self.vm.stack[at - 1];
                        self.vm.stack.insert(at, Hole);
                        if self.vm.bytes > self.vm.gc_at || self.vm.ticks > TICKS {
                            self.safe_point()?;
                        }
                        // undefined as the target would make this a call
                        if self.invoke(n as usize, if f == Undef { Null } else { f })? {
                            self.vm.pc = 0;
                            break;
                        }
                    }
                    Op::CallArr | Op::NewSpread => {
                        let Obj(a) = self.pop() else { unreachable!() };
                        let Kind::Array(a) = &self.o(a).kind else { unreachable!() };
                        let args = a.clone();
                        if self.vm.stack.len() + args.len() > MAX_STACK {
                            return self.too_deep();
                        }
                        let mut target = Undef;
                        if let Op::NewSpread = op {
                            target = if self.top(0) == Undef { Null } else { self.top(0) };
                            self.push(Hole);
                        }
                        self.vm.stack.extend_from_slice(&args);
                        if self.invoke(args.len(), target)? {
                            self.vm.pc = 0;
                            break;
                        }
                    }
                    Op::SuperCall => {
                        let Obj(a) = self.top(0) else { unreachable!() };
                        let Kind::Array(a) = &self.o(a).kind else { unreachable!() };
                        let args = a.clone();
                        if c.ctor != 2 {
                            return self.throw(Class::SyntaxError, "super() is only valid in derived class constructors");
                        }
                        let parent = Obj(self.o(func).proto);
                        let this = self.construct(parent, &args, f.target)?;
                        self.give(1, this);
                        if self.vm.frames.last().unwrap().this != Hole {
                            return self.throw(Class::ReferenceError, "super() called twice in derived class constructor");
                        }
                        self.vm.frames.last_mut().unwrap().this = this;
                        self.init_fields(this, func)?;
                    }
                    Op::Ret | Op::RetUndef => {
                        let mut v = if let Op::Ret = op { self.pop() } else { Undef };
                        if f.target != Undef && !c.arrow && !matches!(v, Obj(_)) {
                            v = self.vm.frames.last().unwrap().this;
                            if v == Hole {
                                return self.throw(Class::ReferenceError, "must call super constructor before using 'this' in derived class constructor");
                            }
                        }
                        if let Some(v) = self.leave(v, depth) {
                            return Ok(v);
                        }
                        break;
                    }
                    Op::Throw => {
                        let v = self.pop();
                        if !matches!(v, Obj(o) if matches!(self.o(o).kind, Kind::Error(_))) && v != Hole {
                            let (line, col) = self.place();
                            self.vm.thrown = Trace { line, col, ..Default::default() };
                        }
                        return Err(Stop::Throw(v));
                    }
                    Op::Catch => {
                        if self.top(0) == Hole {
                            return Err(Stop::Throw(Hole));
                        }
                    }
                    Op::Gosub(s, t) => {
                        local!(s) = Num(pc as f64);
                        pc = t as usize;
                    }
                    Op::RetSub(s) => {
                        let Num(t) = local!(s) else { unreachable!() };
                        pc = t as usize;
                    }
                    Op::GetIter(s) => {
                        let v = self.top(0);
                        let it = self.hold(|s| s.iter_of(v))?;
                        self.pop();
                        local!(s) = Obj(it);
                    }
                    Op::ForIn(s) => {
                        let v = self.top(0);
                        let it = self.hold(|s| {
                            let keys = if matches!(v, Undef | Null) { vec![] } else { s.all_keys(v)? };
                            let mut names = Vec::with_capacity(keys.len());
                            for k in keys {
                                names.push(s.key_val(k)?);
                            }
                            let a = s.array(names)?;
                            s.new_iter(a, Part::Values)
                        })?;
                        self.pop();
                        local!(s) = Obj(it);
                    }
                    Op::IterNext(s, t) => {
                        let Obj(it) = local!(s) else { unreachable!() };
                        match self.hold(|s| s.iter_next(it))? {
                            Some(v) => self.push(v),
                            None => pc = t as usize,
                        }
                    }
                    Op::IterStep(s) => {
                        let Obj(it) = local!(s) else { unreachable!() };
                        let v = self.hold(|s| s.iter_next(it))?.unwrap_or(Undef);
                        self.push(v);
                    }
                    Op::IterRest(s) => {
                        let Obj(it) = local!(s) else { unreachable!() };
                        let v = self.hold(|s| {
                            let mut o = vec![];
                            while let Some(v) = s.iter_next(it)? {
                                s.vm.temp.push(v);
                                o.push(v);
                                s.grow(size_of::<Val>())?;
                                s.work(2)?;
                            }
                            s.array(o)
                        })?;
                        self.push(v);
                    }
                    Op::IterClose(s) => {
                        let Obj(it) = local!(s) else { continue };
                        self.hold(|s| s.iter_close(it))?;
                    }
                    Op::IterAbort(s) => {
                        // the first error counts, not one from closing
                        let v = self.top(0);
                        if let Obj(it) = local!(s)
                            && let Err(e @ Stop::Fatal(_)) = self.hold(|s| s.iter_close(it))
                        {
                            return Err(e);
                        }
                        return Err(Stop::Throw(v));
                    }
                    Op::Closure(i) => {
                        let o = self.closure(&m, f.module, i, &f)?;
                        self.push(Obj(o));
                    }
                    Op::Class(i, derived) => self.make_class(&m, i, derived, &f)?,
                    Op::Member(d, is_static) => {
                        let Obj(o) = self.top(if is_static { 3 } else { 2 }) else { unreachable!() };
                        let (k, v) = (self.top(1), self.top(0));
                        self.hold(|s| s.put_member(o, k, v, d, W | CF))?;
                        self.pop();
                        self.pop();
                    }
                    Op::Field(is_static) => {
                        let (Obj(class), Obj(proto), k, v) = (self.top(3), self.top(2), self.top(1), self.top(0)) else { unreachable!() };
                        let k = self.elem_key(k)?;
                        if let Obj(i) = v
                            && let Kind::Func(x) = &mut self.vm.objs[i as usize].kind
                        {
                            x.home = if is_static { class } else { proto };
                        }
                        if is_static {
                            let v = if v == Undef { v } else { self.call(v, Obj(class), &[])? };
                            self.define(class, k, v, DATA)?;
                        } else if let Kind::Func(x) = &mut self.vm.objs[class as usize].kind {
                            x.fields.push((k, v));
                        }
                        self.pop();
                        self.pop();
                    }
                    Op::Static => {
                        let (this, v) = (self.top(2), self.top(0));
                        if let (Obj(i), Obj(home)) = (v, this)
                            && let Kind::Func(x) = &mut self.vm.objs[i as usize].kind
                        {
                            x.home = home;
                        }
                        self.call(v, this, &[])?;
                        self.pop();
                    }
                    Op::NeedObj => {
                        let v = self.top(0);
                        if matches!(v, Undef | Null) {
                            let (a, w) = (self.about(), self.type_or_null(v));
                            return self.type_error(if a.is_empty() || a == w { format!("{w} has no properties") } else { format!("{a} is {w}") });
                        }
                    }
                    Op::GenStart => {
                        let mut f = self.vm.frames.pop().unwrap();
                        f.pc = pc;
                        let stack = self.vm.stack.split_off(f.bottom);
                        let p = if c.is_async { 0 } else { self.proto_of_gen(func)? };
                        self.grow(stack.len() * size_of::<Val>() + 64)?;
                        f.base -= f.bottom;
                        let g = self.make(Kind::Gen(Box::new(Gen { frame: Some(f), stack, running: false })), p)?;
                        if let Kind::Gen(x) = &mut self.vm.objs[g as usize].kind
                            && let Some(f) = &mut x.frame
                        {
                            f.gener = g;
                        }
                        if let Some(f) = self.vm.frames.last() {
                            self.vm.pc = f.pc;
                        }
                        let mut v = Obj(g);
                        if c.is_async {
                            self.vm.objs[g as usize].proto = self.proto(Class::Generator)?;
                            self.push(v);
                            v = self.hold(|s| js_lib::run_async(s, v))?;
                            self.pop();
                        }
                        if self.vm.frames.len() < depth {
                            return Ok(v);
                        }
                        self.push(v);
                        break;
                    }
                    Op::Yield | Op::Await => {
                        let v = self.pop();
                        let mut f = self.vm.frames.pop().unwrap();
                        f.pc = pc;
                        let stack = self.vm.stack.split_off(f.bottom);
                        f.base -= f.bottom;
                        self.grow(stack.len() * size_of::<Val>())?;
                        let Kind::Gen(g) = &mut self.vm.objs[f.gener as usize].kind else { unreachable!() };
                        g.frame = Some(f);
                        g.stack = stack;
                        return Ok(v);
                    }
                }
            }
        }
    }
    fn proto_of_gen(&mut self, func: Id) -> R<Id> {
        match self.get(Obj(func), key::PROTOTYPE)? {
            Obj(p) => Ok(p),
            _ => self.proto(Class::Generator),
        }
    }
    fn get_above(&mut self, func: Id, k: Key) -> R<Val> {
        let this = self.vm.frames.last().unwrap().this;
        let mut o = self.above(func);
        while o != 0 {
            if let Some(p) = self.own(o, k)? {
                if p.flags & ACC == 0 {
                    return Ok(p.val);
                }
                if let Obj(x) = p.val
                    && let Kind::Pair(g, _) = self.o(x).kind
                    && g != Undef
                {
                    return self.call(g, this, &[]);
                }
                return Ok(Undef);
            }
            o = self.o(o).proto;
        }
        Ok(Undef)
    }
    /// The top of the stack as a number or BigInt.
    fn numeric(&mut self) -> R<Val> {
        match self.top(0) {
            v @ (Num(_) | Big(_)) => Ok(v),
            v => self.hold(|s| {
                let p = s.primitive(v, "number")?;
                if let Big(_) = p {
                    s.vm.stack.pop();
                    s.vm.stack.push(p);
                    return Ok(p);
                }
                s.to_number(p).map(Num)
            }),
        }
    }
    pub fn append(&mut self, o: Id, v: Val) -> R<()> {
        let Kind::Array(a) = &mut self.vm.objs[o as usize].kind else { return Ok(()) };
        let cap = a.capacity();
        a.push(v);
        let grown = a.capacity() - cap;
        if grown > 0 { self.grow(grown * size_of::<Val>()) } else { Ok(()) }
    }
    /// Text made by the library.
    pub fn new_text(&mut self, t: Vec<u16>) -> R<Val> {
        Ok(Str(self.text(Text::wide(t))?))
    }
}
