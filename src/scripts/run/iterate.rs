//! Walks over values, and generators.
use crate::scripts::library::{Class, iterator};
use crate::scripts::run::{MAX_FRAMES, MAX_NEST, Mode};
use crate::scripts::vm::name::{ITERATOR, Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Gen, Id, Iter, Kind, Part};
use crate::scripts::vm::{Js, R, Stop};

impl<'a> Js<'a> {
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
    pub(super) fn type_or_null(&self, v: Val) -> &'static str {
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
    /// A walk over the names that the value on top has.
    #[inline(never)]
    pub(super) fn for_in(&mut self) -> R<Val> {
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
        Ok(Obj(it))
    }
    /// All that a walk still gives, as an array.
    #[inline(never)]
    pub(super) fn iter_rest(&mut self, it: Id) -> R<Val> {
        self.hold(|s| {
            let mut o = vec![];
            while let Some(v) = s.iter_next(it)? {
                s.vm.temp.push(v);
                o.push(v);
                s.grow(size_of::<Val>())?;
                s.work(2)?;
            }
            s.array(o)
        })
    }

    // ---- generators ----

    fn proto_of_gen(&mut self, func: Id) -> R<Id> {
        match self.get(Obj(func), key::PROTOTYPE)? {
            Obj(p) => Ok(p),
            _ => self.proto(Class::Generator),
        }
    }
    /// Puts the frame on top away as a generator, or starts it as an async function.
    #[inline(never)]
    pub(super) fn start_gen(&mut self, func: Id, is_async: bool) -> R<Val> {
        let mut f = self.vm.frames.pop().unwrap();
        f.pc = self.vm.pc;
        let stack = self.vm.stack.split_off(f.bottom);
        let p = if is_async { 0 } else { self.proto_of_gen(func)? };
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
        if is_async {
            self.vm.objs[g as usize].proto = self.proto(Class::Generator)?;
            self.push(v);
            v = self.hold(|s| iterator::run_async(s, v))?;
            self.pop();
        }
        Ok(v)
    }
    /// Puts the frame of a generator away until it goes on. What it hands out is on the stack.
    #[inline(never)]
    pub(super) fn pause(&mut self) -> R<Val> {
        let v = self.pop();
        let mut f = self.vm.frames.pop().unwrap();
        f.pc = self.vm.pc;
        let stack = self.vm.stack.split_off(f.bottom);
        f.base -= f.bottom;
        self.grow(stack.len() * size_of::<Val>())?;
        let Kind::Gen(g) = &mut self.vm.objs[f.gener as usize].kind else { unreachable!() };
        g.frame = Some(f);
        g.stack = stack;
        Ok(v)
    }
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
}
