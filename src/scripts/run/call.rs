//! Calls of functions: those of scripts, which get a frame, and those of the library.
use crate::base::threads::deep;
use crate::scripts::compile::code::{Code, Lit, Module};
use crate::scripts::library::{Class, What, array};
use crate::scripts::run::{Frame, MAX_FRAMES, MAX_NEST, MAX_STACK, code};
use crate::scripts::vm::name::{ITERATOR, Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, Args, CF, Closure, DATA, Id, KEEP, Kind, Native, Prop, W};
use crate::scripts::vm::{Js, Loaded, R, Stop};
use std::sync::Arc;

impl<'a> Js<'a> {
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
        if self.vm.nest >= MAX_NEST || deep() {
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
    pub(super) fn go(&mut self, first: Option<Stop>) -> R<Val> {
        let (native, quiet) = (std::mem::replace(&mut self.vm.in_native, false), std::mem::replace(&mut self.vm.quiet, false));
        let r = self.run(self.vm.frames.len(), first);
        (self.vm.in_native, self.vm.quiet) = (native, quiet);
        if let Some(f) = self.vm.frames.last() {
            self.vm.pc = f.pc;
        }
        r
    }
    /// Does something that may run scripts while it holds values nothing else refers to.
    pub(super) fn hold<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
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
    pub(super) fn invoke(&mut self, n: usize, target: Val) -> R<bool> {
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
                Kind::Bound(_) => {
                    (n, target) = self.unbind(id, at, n, target)?;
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
                this = self.made(c, id, at, target)?;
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
    /// Puts the function, `this` and the arguments that a bound function holds in its place: how many arguments there are
    /// then, and the target of `new`.
    #[inline(always)] // every call comes by here, and as a call of its own this took 2 % of a script with many
    fn unbind(&mut self, id: Id, at: usize, n: usize, target: Val) -> R<(usize, Val)> {
        let Kind::Bound(b) = &self.o(id).kind else { unreachable!() };
        let (f, this) = (b.0, b.1);
        let args = b.2.clone();
        let mut target = target;
        if target == Obj(id) {
            target = f;
        }
        self.vm.stack[at] = f;
        if target == Undef {
            self.vm.stack[at + 1] = this;
        }
        let n = n + args.len();
        self.work(n)?;
        if self.vm.stack.len() + n > MAX_STACK {
            return self.too_deep();
        }
        self.vm.stack.splice(at + 2..at + 2, args);

        Ok((n, target))
    }
    /// The object that `new` makes, before the body of the constructor runs. A derived class with a body has none yet: it
    /// comes from super().
    #[inline(always)] // as `unbind`
    fn made(&mut self, c: &Code, id: Id, at: usize, target: Val) -> R<Val> {
        let mut this = self.vm.stack[at + 1];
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
        Ok(this)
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
        let next = array::array_values(self)?;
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
    pub(super) fn init_fields(&mut self, this: Val, f: Id) -> R<()> {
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
}
