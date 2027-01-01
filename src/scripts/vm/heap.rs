//! Makes values, counts what they take, and frees those that nothing refers to.
use crate::base::err::{Err, JS_INTERPRETER_FAILURE};
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::text::{Chars, StrSlot};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::name::Key;
use crate::scripts::vm::value::{Closure, FREE, Gen, Id, KEEP, Kind, MARK, Obj, Part, Prop, Re, Src, Table, Trace};
use crate::scripts::vm::{FIRST_GC, JOB, R, Stop, Vm};
use std::collections::HashSet;
use std::sync::Arc;

/// Which places of a list are free, and which hold something that stays between calls.
#[derive(Default)]
pub(super) struct Slots {
    free: Vec<Id>,
    /// The first so many of `free` are, the rest were handed out since the last sweep.
    left: usize,
    kept: Vec<Id>,
    /// How long the list was after the last sweep, if every place in it was free or in `kept` then, or 0.
    known: usize,
}
impl Slots {
    #[inline]
    fn take(&mut self) -> Option<Id> {
        self.left = self.left.checked_sub(1)?;
        Some(self.free[self.left])
    }
    /// Empties what need not stay, and leaves the rest in `kept`. After a call this looks only at what the call was given:
    /// one large document can leave many free places in front of something that is kept.
    fn sweep<T>(&mut self, list: &mut Vec<T>, marked: bool, stays: impl Fn(&T) -> bool, empty: impl Fn(&mut T)) {
        if marked || self.known == 0 {
            *self = Slots { free: std::mem::take(&mut self.free), ..Default::default() };
            self.free.clear();
        }
        while list.len() > self.known && !stays(&list[list.len() - 1]) {
            list.pop();
        }
        let (from, mut n) = (self.left, self.left);
        for at in from..self.free.len() {
            let i = self.free[at];
            if stays(&list[i as usize]) {
                self.kept.push(i);
            } else {
                empty(&mut list[i as usize]);
                self.free[n] = i;
                n += 1;
            }
        }
        self.free.truncate(n);
        for (i, x) in list.iter_mut().enumerate().skip(self.known) {
            if stays(x) {
                self.kept.push(i as u32);
            } else {
                empty(x);
                self.free.push(i as u32);
            }
        }
        self.left = self.free.len();
        // what a collection in the middle of a call leaves need not stay when the call ends
        self.known = if marked { 0 } else { list.len() };
        debug_assert!({
            let mut seen = vec![0; list.len()];
            self.free.iter().for_each(|i| seen[*i as usize] += 1);
            self.kept.iter().for_each(|i| seen[*i as usize] += 2);
            list.iter().zip(seen).all(|(x, n)| n == 1 + stays(x) as u8)
        });
    }
}
impl Kind {
    /// Memory that belongs to this value alone, beside its place in the list: what `make` counts, and `sweep` again. There is no arm for
    /// "the others" on purpose, so that whoever adds a kind has to say what it holds.
    fn holds(&self) -> usize {
        match self {
            Kind::Plain | Kind::Args | Kind::Native(..) | Kind::Pair(..) | Kind::Boxed(_) | Kind::Date(_) => 0,
            Kind::Array(a) => a.capacity() * size_of::<Val>(),
            Kind::Func(c) => size_of::<Closure>() + c.ups.len() * size_of::<Id>() + c.fields.capacity() * size_of::<(Key, Val)>(),
            Kind::Bound(b) => size_of_val(&**b) + b.2.capacity() * size_of::<Val>(),
            Kind::Big(b) => size_of_val(&**b),
            Kind::Regex(r) => size_of::<Re>() + r.src.len() + r.flags.len(),
            Kind::Map(t) | Kind::Set(t) => size_of::<Table>() + t.list.capacity() * 80 + t.bytes,
            Kind::Iter(i) => size_of_val(&**i),
            Kind::Gen(g) => size_of::<Gen>() + g.stack.capacity() * size_of::<Val>(),
            Kind::Error(t) => size_of::<Trace>() + t.stack.capacity(),
            // (its bytes can be those of others too: whoever makes them counts them)
            Kind::Bson(b) => size_of_val(&**b),
            Kind::Mongo(_, b) => b.len(),
        }
    }
}
impl Vm {
    /// Counts memory that a value takes.
    pub fn grow(&mut self, n: usize) -> R<()> {
        self.bytes += n;
        // garbage of one instruction or library call can pass the limit for a moment
        if self.bytes > 2 * self.most { Err(self.full()) } else { Ok(()) }
    }
    /// Counts memory that stays for as long as the Vm. `work` and `safe_point` see when it is too much.
    pub fn hold_bytes(&mut self, n: usize) {
        self.held += n;
        self.bytes += n;
    }
    /// May so much more be taken at once?
    pub fn fits(&self, n: usize) -> R<()> {
        if self.bytes.saturating_add(n) > 2 * self.most { Err(self.full()) } else { Ok(()) }
    }
    pub fn full(&self) -> Stop {
        Err { code: JS_INTERPRETER_FAILURE, msg: "e-runtime message : 'uncaught exception: out of memory', file : 'none', line : 0, column : 1".into(), extra: vec![] }.into()
    }
    pub fn make(&mut self, kind: Kind, proto: Id) -> R<Id> {
        self.grow(size_of::<Obj>() + 16 + kind.holds())?;
        let o = Obj { proto, flags: 0, kind, props: vec![], find: None };
        let id = match self.free_objs.take() {
            Some(i) => {
                self.objs[i as usize] = o;
                i
            }
            None => {
                self.objs.push(o);
                self.objs.len() as u32 - 1
            }
        };
        if self.in_native {
            self.temp.push(Obj(id));
        }
        Ok(id)
    }
    pub fn text(&mut self, t: Text) -> R<Id> {
        self.grow(48 + if let Text::W(w) = &t { w.len() * 2 } else { t.len() })?;
        // whoever made it went through all of it: the next look at the time knows
        self.ticks = self.ticks.saturating_add((t.len() / 16) as u32);
        Ok(self.string_slot(Chars::Flat(t)))
    }
    pub(super) fn string_slot(&mut self, s: Chars) -> Id {
        let s = StrSlot { s, keep: false, mark: false };
        let id = match self.free_strs.take() {
            Some(i) => {
                self.strs[i as usize] = s;
                i
            }
            None => {
                self.strs.push(s);
                self.strs.len() as u32 - 1
            }
        };
        if self.in_native {
            self.temp.push(Str(id));
        }
        id
    }
    pub fn str(&mut self, s: &str) -> R<Val> {
        Ok(Str(self.text(Text::new(s))?))
    }
    pub fn cell(&mut self, v: Val) -> R<Val> {
        self.grow(17)?;
        Ok(Cell(match self.free_cells.pop() {
            Some(i) => {
                self.cells[i as usize] = v;
                i
            }
            None => {
                self.cells.push(v);
                self.cells.len() as u32 - 1
            }
        }))
    }
    pub fn keep(&mut self, v: Val) {
        match v {
            Obj(o) => self.objs[o as usize].flags |= KEEP,
            Str(s) => self.strs[s as usize].keep = true,
            _ => {}
        }
    }
    /// Frees what cannot be reached. With the call's documents given, objects that stay get copies of what they need.
    pub fn collect(&mut self, detach: Option<&[&[u8]]>) {
        self.cell_marks.resize(self.cells.len(), false);
        let mut todo: Vec<Val> = self.stack.clone();
        todo.extend_from_slice(&self.temp);
        todo.extend([self.ended, self.doc, self.open.1]);
        todo.extend(self.made.values());
        for f in &self.frames {
            todo.extend([f.this, f.target, Obj(f.func), Obj(f.gener)]);
        }
        todo.extend(self.jobs.iter().flatten());
        todo.extend(self.objs.iter().enumerate().filter(|o| o.1.flags & KEEP != 0).map(|o| Obj(o.0 as u32)));
        while let Some(v) = todo.pop() {
            match v {
                Str(i) => {
                    let s = &mut self.strs[i as usize];
                    if !s.mark {
                        s.mark = true;
                        if let Chars::Cat(a, b, _) = s.s {
                            todo.extend([Str(a), Str(b)]);
                        }
                    }
                }
                Cell(i) => {
                    if !std::mem::replace(&mut self.cell_marks[i as usize], true) {
                        todo.push(self.cells[i as usize]);
                    }
                }
                Big(i) | Obj(i) => {
                    let o = &mut self.objs[i as usize];
                    if o.flags & (MARK | FREE) != 0 {
                        continue;
                    }
                    o.flags |= MARK;
                    todo.push(Obj(o.proto));
                    todo.extend(o.props.iter().map(|p| p.val));
                    match &mut o.kind {
                        Kind::Array(a) => todo.extend_from_slice(a),
                        Kind::Func(c) => {
                            todo.extend([c.this, c.target, Obj(c.home)]);
                            todo.extend(c.ups.iter().map(|u| Cell(*u)));
                            todo.extend(c.fields.iter().map(|f| f.1));
                        }
                        Kind::Bound(b) => {
                            todo.extend([b.0, b.1]);
                            todo.extend_from_slice(&b.2);
                        }
                        Kind::Pair(a, b) => todo.extend([*a, *b]),
                        Kind::Boxed(v) => todo.push(*v),
                        Kind::Map(t) | Kind::Set(t) => t.list.iter().for_each(|x| todo.extend([x.0, x.1])),
                        Kind::Iter(i) => {
                            todo.push(i.of);
                            if let Part::Js(f) = i.part {
                                todo.push(f);
                            }
                        }
                        Kind::Gen(g) => {
                            todo.extend_from_slice(&g.stack);
                            if let Some(f) = &g.frame {
                                todo.extend([f.this, f.target, Obj(f.func)]);
                            }
                        }
                        Kind::Bson(b) => {
                            if let (Src::Arg(i), Some(docs)) = (&b.src, detach) {
                                let own = &docs[*i as usize][b.at as usize..(b.at + b.len) as usize];
                                (b.src, b.at) = (Src::Own(own.into()), 0);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        self.sweep(true);
        self.gc_at = (self.bytes * 2).max(FIRST_GC);
    }
    /// Frees what is not marked, or not to be kept when nothing was marked, and counts again what is held.
    pub fn sweep(&mut self, marked: bool) {
        let stay = if marked { KEEP | MARK } else { KEEP };
        self.bytes = self.held + self.jobs.len() * JOB;
        self.subject = None;
        self.free_objs.sweep(
            &mut self.objs,
            marked,
            |o| o.flags & stay != 0,
            |o| {
                if o.flags & FREE == 0 {
                    *o = Obj { proto: 0, flags: FREE, kind: Kind::Plain, props: vec![], find: None };
                }
            },
        );
        let mut shared = HashSet::new();
        for i in &self.free_objs.kept {
            let o = &mut self.objs[*i as usize];
            o.flags &= !MARK;
            self.bytes += size_of::<Obj>() + 16 + o.props.capacity() * size_of::<Prop>();
            self.bytes += o.kind.holds();
            // all objects of a document can be in the same bytes, which count once
            if let Kind::Bson(b) = &o.kind
                && let Src::Own(b) = &b.src
                && (Arc::strong_count(b) == 1 || shared.insert(b.as_ptr()))
            {
                self.bytes += b.len();
            }
        }
        self.free_strs.sweep(&mut self.strs, marked, |s| s.keep || marked && s.mark, |s| s.s = Chars::Flat(Text::A(Box::new([]))));
        for i in &self.free_strs.kept {
            let s = &mut self.strs[*i as usize];
            s.mark = false;
            self.bytes += 48
                + match &s.s {
                    Chars::Flat(Text::A(b)) => b.len(),
                    Chars::Flat(Text::W(b)) => b.len() * 2,
                    _ => 0,
                };
        }
        if marked {
            (self.free_objs.kept, self.free_strs.kept) = (vec![], vec![]);
        }
        self.free_cells.clear();
        if marked {
            for (i, m) in self.cell_marks.iter_mut().enumerate() {
                if !std::mem::take(m) {
                    self.cells[i] = Undef;
                    self.free_cells.push(i as u32);
                }
            }
        } else {
            self.cells.clear();
            self.cell_marks.clear();
        }
        self.bytes += self.cells.len() * 17;
        // one large document must not make every later sweep slow or keep its memory
        if self.objs.capacity() > 4096 && self.objs.len() < self.objs.capacity() / 8 {
            self.objs.shrink_to_fit();
        }
        if self.strs.capacity() > 4096 && self.strs.len() < self.strs.capacity() / 8 {
            self.strs.shrink_to_fit();
        }
        if self.cells.capacity() > 4096 && self.cells.len() < self.cells.capacity() / 8 {
            self.cells.shrink_to_fit();
        }
    }
}
