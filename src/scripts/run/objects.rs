//! What the instructions about objects, functions and classes do.
use crate::scripts::compile::code::{Def, Lit};
use crate::scripts::library::Class;
use crate::scripts::run::{Frame, code};
use crate::scripts::vm::name::{Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, CF, Closure, DATA, FIXED, FROZEN, Id, Kind, Prop, W};
use crate::scripts::vm::{Js, Loaded, R};

impl<'a> Js<'a> {
    pub(super) fn closure(&mut self, m: &Loaded, module: u32, i: u32, f: &Frame) -> R<Id> {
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
    pub(super) fn put_member(&mut self, o: Id, k: Val, f: Val, def: Def, flags: u8) -> R<()> {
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
    /// What a pattern has left of an object: the n keys on top are taken.
    #[inline(never)]
    pub(super) fn obj_rest(&mut self, n: usize) -> R<()> {
        let v = self.top(n);
        let r = self.hold(|s| {
            let o = s.plain()?;
            let but = (0..n).map(|i| s.to_key(s.top(i))).collect::<R<Vec<_>>>()?;
            s.copy_props(o, v, &but)?;
            Ok(Obj(o))
        })?;
        self.give(n, r);
        Ok(())
    }
    /// A name and its value in an object that is written out.
    #[inline(always)]
    pub(super) fn init_prop(&mut self, k: Key) -> R<()> {
        let (Obj(o), v) = (self.top(1), self.top(0)) else { unreachable!() };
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
        Ok(())
    }
    #[inline(never)]
    pub(super) fn del_elem(&mut self, strict: bool) -> R<()> {
        let (o, k) = (self.top(1), self.top(0));
        let k = self.elem_key(k)?;
        if matches!(o, Undef | Null) {
            return self.no_prop(o, k);
        }
        let ok = if let Obj(o) = o { self.delete(o, k)? } else { true };
        if !ok && strict {
            let k = self.key_str(k);
            return self.type_error(format!("property \"{k}\" is non-configurable and can't be deleted"));
        }
        self.give(2, Bool(ok));
        Ok(())
    }
    /// The object above the one a method belongs to.
    fn above(&self, func: Id) -> Id {
        let Kind::Func(c) = &self.o(func).kind else { return 0 };
        self.o(c.home).proto
    }
    #[inline(never)]
    pub(super) fn get_above(&mut self, func: Id, k: Key) -> R<Val> {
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
    #[inline(never)]
    pub(super) fn make_class(&mut self, m: &Loaded, i: u32, derived: bool, f: &Frame) -> R<()> {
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
    /// A method or accessor of the class that is being made.
    #[inline(never)]
    pub(super) fn class_member(&mut self, d: Def, is_static: bool) -> R<()> {
        let Obj(o) = self.top(if is_static { 3 } else { 2 }) else { unreachable!() };
        let (k, v) = (self.top(1), self.top(0));
        self.hold(|s| s.put_member(o, k, v, d, W | CF))?;
        self.pop();
        self.pop();
        Ok(())
    }
    /// A field: one of the class gets its value now, one of its objects when they are made.
    #[inline(never)]
    pub(super) fn class_field(&mut self, is_static: bool) -> R<()> {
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
        Ok(())
    }
    #[inline(never)]
    pub(super) fn static_block(&mut self) -> R<()> {
        let (this, v) = (self.top(2), self.top(0));
        if let (Obj(i), Obj(home)) = (v, this)
            && let Kind::Func(x) = &mut self.vm.objs[i as usize].kind
        {
            x.home = home;
        }
        self.call(v, this, &[])?;
        self.pop();
        Ok(())
    }
    #[inline(never)]
    pub(super) fn super_call(&mut self, func: Id, ctor: u8, target: Val) -> R<()> {
        let Obj(a) = self.top(0) else { unreachable!() };
        let Kind::Array(a) = &self.o(a).kind else { unreachable!() };
        let args = a.clone();
        if ctor != 2 {
            return self.throw(Class::SyntaxError, "super() is only valid in derived class constructors");
        }
        let parent = Obj(self.o(func).proto);
        let this = self.construct(parent, &args, target)?;
        self.give(1, this);
        if self.vm.frames.last().unwrap().this != Hole {
            return self.throw(Class::ReferenceError, "super() called twice in derived class constructor");
        }
        self.vm.frames.last_mut().unwrap().this = this;
        self.init_fields(this, func)?;
        Ok(())
    }
    /// The pieces of a tagged template, as an array that cannot change.
    #[inline(never)]
    pub(super) fn template(&mut self, m: &Loaded, l: u32) -> R<()> {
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
        Ok(())
    }
}
