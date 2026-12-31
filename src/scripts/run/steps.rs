//! The loop that runs instructions, one after the other.
use crate::scripts::compile::code::{Lit, Op};
use crate::scripts::library::{Class, bigint, regexp};
use crate::scripts::number_text::int32;
use crate::scripts::parse::tree::{Bin, Text};
use crate::scripts::run::{MAX_STACK, code};
use crate::scripts::vm::name::{Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, DATA, Id, Kind, Trace};
use crate::scripts::vm::{Js, R, Stop, TICKS};

impl<'a> Js<'a> {
    #[inline]
    pub(super) fn push(&mut self, v: Val) {
        self.vm.stack.push(v);
    }
    #[inline]
    pub(super) fn pop(&mut self) -> Val {
        self.vm.stack.pop().unwrap_or(Undef)
    }
    /// The value i places below the top.
    #[inline]
    pub(super) fn top(&self, i: usize) -> Val {
        self.vm.stack[self.vm.stack.len() - 1 - i]
    }
    /// Replaces the n values on top by one.
    #[inline]
    pub(super) fn give(&mut self, n: usize, v: Val) {
        if n == 0 {
            return self.vm.stack.push(v);
        }
        // written in place: no look whether the stack has room
        let l = self.vm.stack.len() - n;
        self.vm.stack[l] = v;
        self.vm.stack.truncate(l + 1);
    }
    pub(super) fn cell_at(&mut self, at: usize) -> R<usize> {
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
    pub(super) fn up_at(&self, func: Id, i: u32) -> usize {
        let Kind::Func(c) = &self.o(func).kind else { return 0 };
        c.ups[i as usize] as usize
    }
    #[cold]
    fn too_early<T>(&mut self) -> R<T> {
        let n = self.about();
        self.throw(Class::ReferenceError, format!("can't access lexical declaration '{n}' before initialization"))
    }
    #[inline(never)]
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
    pub(super) fn elem_key(&mut self, v: Val) -> R<Key> {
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
    pub(super) fn run(&mut self, depth: usize, first: Option<Stop>) -> R<Val> {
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
    ///
    /// It is long because each step out of it costs: the instructions that every script runs again and again are all here. The
    /// rare ones, and those that call back into scripts anyway, are methods, which must not be inlined: with their code between
    /// the others' a plain loop took 2 % longer.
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
                        let v = self.new_big(bigint::read_big(&t.string()))?;
                        self.push(v);
                    }
                    Op::Regex(l) => {
                        let Lit::Regex(b, f) = &m.m.lits[l as usize] else { unreachable!() };
                        let v = regexp::new_regex(self, b, f)?;
                        self.push(v);
                    }
                    Op::Tpl(l) => self.template(&m, l)?,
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
                    Op::SetGlobal(n) => self.set_global(m.keys[n as usize], c.strict)?,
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
                    Op::DelElem => self.del_elem(c.strict)?,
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
                    Op::InitProp(n) => self.init_prop(m.keys[n as usize])?,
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
                    Op::ObjRest(n) => self.obj_rest(n as usize)?,
                    Op::NewArr => {
                        let v = self.array(vec![])?;
                        self.push(v);
                    }
                    Op::ArrPush | Op::ArrHole => {
                        let v = if let Op::ArrPush = op { self.pop() } else { Hole };
                        let Obj(o) = self.top(0) else { unreachable!() };
                        self.append(o, v)?;
                    }
                    Op::ArrSpread => self.arr_spread()?,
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
                    Op::Neg | Op::BitNot => self.negate(matches!(op, Op::Neg))?,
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
                        if let Some(Num(d)) = self.vm.stack.last_mut() {
                            *d += by as f64;
                            continue;
                        }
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
                        if !matches!(self.top(0), Num(_)) {
                            let v = self.numeric()?;
                            self.give(1, v);
                        }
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
                    Op::SuperCall => self.super_call(func, c.ctor, f.target)?,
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
                    Op::Throw => return Err(self.thrown()),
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
                    Op::ForIn(s) => local!(s) = self.for_in()?,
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
                        let v = self.iter_rest(it)?;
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
                    Op::Member(d, is_static) => self.class_member(d, is_static)?,
                    Op::Field(is_static) => self.class_field(is_static)?,
                    Op::Static => self.static_block()?,
                    Op::NeedObj => self.need_obj()?,
                    Op::GenStart => {
                        let v = self.start_gen(func, c.is_async)?;
                        if self.vm.frames.len() < depth {
                            return Ok(v);
                        }
                        self.push(v);
                        break;
                    }
                    Op::Yield | Op::Await => return self.pause(),
                }
            }
        }
    }
    #[inline(never)]
    fn set_global(&mut self, k: Key, strict: bool) -> R<()> {
        let g = self.vm.global;
        if k == key::OBJ && self.vm.doc != Undef {
            self.vm.doc = self.top(0);
            return Ok(());
        }
        if strict && !self.has(g, k)? {
            let n = self.key_str(k);
            return self.throw(Class::ReferenceError, format!("assignment to undeclared variable {n}"));
        }
        self.set(Obj(g), k, self.top(0), strict)?;
        Ok(())
    }
    #[inline(never)]
    fn arr_spread(&mut self) -> R<()> {
        let v = self.top(0);
        let Obj(o) = self.top(1) else { unreachable!() };
        let all = self.hold(|s| s.collect_iter(v))?;
        self.grow(all.len() * size_of::<Val>())?;
        let Kind::Array(a) = &mut self.vm.objs[o as usize].kind else { unreachable!() };
        a.extend(all);
        self.pop();
        Ok(())
    }
    /// Throws the top of the stack. An error knows where it was made; for anything else this place counts.
    #[inline(never)]
    fn thrown(&mut self) -> Stop {
        let v = self.pop();
        if !matches!(v, Obj(o) if matches!(self.o(o).kind, Kind::Error(_))) && v != Hole {
            let (line, col) = self.place();
            self.vm.thrown = Trace { line, col, ..Default::default() };
        }
        Stop::Throw(v)
    }
    /// Only what has properties can be taken apart by a pattern.
    #[inline(never)]
    fn need_obj(&mut self) -> R<()> {
        let v = self.top(0);
        if matches!(v, Undef | Null) {
            let (a, w) = (self.about(), self.type_or_null(v));
            return self.type_error(if a.is_empty() || a == w { format!("{w} has no properties") } else { format!("{a} is {w}") });
        }
        Ok(())
    }
    /// `-` or `~` of the top.
    #[inline(always)]
    fn negate(&mut self, minus: bool) -> R<()> {
        let v = self.numeric()?;
        let r = match v {
            Big(b) => {
                let b = self.big(b);
                self.new_big(if minus { b.checked_neg() } else { Some(!b) })?
            }
            Num(d) => Num(if minus { -d } else { !int32(d) as f64 }),
            _ => unreachable!(),
        };
        self.give(1, r);
        Ok(())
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
