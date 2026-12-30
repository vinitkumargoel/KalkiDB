//! The groups of a $group. When they outgrow their share of memory, half of them go to disk with what they have so far:
//! those with the highest hashes. From then on, what a document adds to a group with such a hash goes to disk as well,
//! behind the group. When memory is full again, half of the rest follows. In the end everything on disk is read in the
//! order of the hashes, so that each group goes on where it stopped, with its documents in the order they came in, and
//! only one has to be in memory at a time.
use crate::base::{err::*, hash::ByHash, work::{self, Mem}};
use crate::language::{acc::{AccDef, St}, expr::{Ctx, Ex}};
use crate::pipeline::env::Env;
use crate::storage::runs::{self, Items, Runs};
use crate::types::bson::*;
use crate::types::pack::{self, Unpack};
use std::collections::hash_map::Entry;

#[derive(Clone)]
pub enum Key {
    Ex(Ex),
    /// A document of one field, which is null when its value is missing. With more fields it is left out.
    Field(Box<[u8]>, Ex),
    Bucket(Ex, Vec<V<'static>>, Option<V<'static>>),
}
impl Key {
    pub fn deps(&self, out: &mut Vec<String>) -> bool {
        match self {
            Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e.deps(out),
        }
    }
    pub fn ex(&self) -> &Ex {
        match self {
            Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
        }
    }
    pub fn ex_mut(&mut self) -> &mut Ex {
        match self {
            Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
        }
    }
    pub(super) fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.ex_mut().bind(vars);
    }
    #[inline(always)]
    pub fn of<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        let v = match self {
            Key::Ex(e) => e.eval(c)?,
            Key::Field(k, e) => {
                let v = e.eval(c)?;
                let mut o = Vec::with_capacity(v.b.len() + k.len() + 8);
                let d = o.begin();
                o.raw(if v.t == MISSING { NULL } else { v.t }, k, &v.b);
                o.end(d);
                V::own(DOC, o)
            }
            Key::Bucket(e, bounds, default) => {
                let v = e.eval(c)?;
                let k = bounds.partition_point(|b| b.el().cmp(&v.el()).is_le());
                match default {
                    _ if v.t != MISSING && k > 0 && k < bounds.len() => bounds[k - 1].clone(),
                    Some(d) => d.clone(),
                    None => return err(7158303, "$switch could not find a matching branch for an input, and no default was specified."),
                }
            }
        };
        Ok(if v.t == MISSING { V::null() } else { v })
    }
}
pub struct Group {
    pub id: V<'static>,
    /// The next one with the same hash.
    next: u32,
    pub st: Vec<St>,
}
const NONE: u32 = u32::MAX;
impl Group {
    fn new(id: V, next: u32, accs: &[AccDef]) -> Group {
        Group { st: accs.iter().map(|a| a.start(&id)).collect(), id: id.owned(), next }
    }
    /// Memory for a group before anything is added to it.
    fn bare(id: &V, accs: usize) -> usize {
        id.b.len() + 100 + accs * std::mem::size_of::<St>()
    }
    fn held(&self) -> usize {
        Group::bare(&self.id, self.st.len()) + self.st.iter().map(St::held).sum::<usize>()
    }
}
pub struct Groups {
    find: ByHash,
    pub list: Vec<Group>,
    /// What the list may hold, as of the last time it was full.
    room: usize,
    /// Groups with a higher hash are on disk.
    most: u64,
    /// What goes to disk next: with the hash as key, the id of a group and what it has so far or what a document adds.
    wait: Items,
    n: u64,
    runs: Option<Runs>,
}
/// Stand in `wait` behind the id.
const GROUP: u8 = 0;
const ADDED: u8 = 1;

impl Groups {
    pub fn new() -> Groups {
        Groups { find: ByHash::default(), list: vec![], room: runs::group_share(), most: u64::MAX, wait: Items::default(), n: 0, runs: None }
    }
    /// Adds a document to the group with this id, or to the first one. Gives the bytes it took.
    #[inline(always)]
    pub fn add<'a>(&mut self, id: Option<V>, accs: &'a [AccDef], c: &Ctx<'a>, doc: &[u8]) -> Res<isize> {
        if let Some(id) = id.as_ref().filter(|id| self.away(id)) {
            return self.put(id, accs, &|i| accs[i].arg.eval(c), doc);
        }
        let (i, mut grew) = self.place(id, accs);
        for (a, s) in accs.iter().zip(&mut self.list[i].st) {
            grew += a.add(s, c, doc)?;
        }
        Ok(grew)
    }
    /// Takes a document that comes to the stage by itself.
    #[inline(always)]
    pub(super) fn take(&mut self, key: &Key, accs: &[AccDef], doc: &[u8], mem: &mut Mem) -> Res<()> {
        let c = Ctx::new(doc);
        // a constant puts every document in the first group
        let id = if self.list.is_empty() || !matches!(key, Key::Ex(Ex::Const(_))) { Some(key.of(&c)?) } else { None };
        mem.grow(self.add(id, accs, &c, doc)?)
    }
    /// The same with what gives the value for each accumulator.
    #[inline(always)]
    pub fn add_values<'v>(&mut self, id: Option<V>, accs: &[AccDef], value: impl Fn(usize) -> V<'v>) -> Res<isize> {
        if let Some(id) = id.as_ref().filter(|id| self.away(id)) {
            return self.put(id, accs, &|i| Ok(value(i)), EMPTY);
        }
        let (at, mut grew) = self.place(id, accs);
        for (i, (a, s)) in accs.iter().zip(&mut self.list[at].st).enumerate() {
            grew += a.take(s, || Ok(value(i)), EMPTY)?;
        }
        Ok(grew)
    }
    /// Are there groups on disk?
    pub fn spilled(&self) -> bool {
        self.most != u64::MAX
    }
    /// Is the group with this id on disk, or would be?
    #[inline(always)]
    fn away(&self, id: &V) -> bool {
        self.most != u64::MAX && id.el().hash() > self.most
    }
    /// Where the group with this id is, or the first one, and the bytes it took if it is new. It must not be `away`.
    #[inline(always)]
    pub fn place(&mut self, id: Option<V>, accs: &[AccDef]) -> (usize, isize) {
        let Some(id) = id else { return (0, 0) };
        let (had, size) = (self.list.len(), Group::bare(&id, accs.len()));
        let i = self.slot(id, accs);
        (i, if self.list.len() > had { size as isize } else { 0 })
    }
    fn slot(&mut self, id: V, accs: &[AccDef]) -> usize {
        let new = self.list.len() as u32;
        let next = match self.find.entry(id.el().hash()) {
            Entry::Vacant(e) => {
                e.insert(new);
                NONE
            }
            Entry::Occupied(mut e) => {
                let mut i = *e.get();
                while i != NONE {
                    let g = &self.list[i as usize];
                    if g.id.el().same(&id.el()) {
                        return i as usize;
                    }
                    i = g.next;
                }
                e.insert(new)
            }
        };
        self.list.push(Group::new(id, next, accs));
        new as usize
    }

    // ---- on disk ----

    /// Sets aside what a document adds to a group that is on disk. Gives the bytes it took.
    #[cold]
    fn put<'v>(&mut self, id: &V, accs: &[AccDef], value: &dyn Fn(usize) -> Res<V<'v>>, doc: &[u8]) -> Res<isize> {
        let mut o = vec![];
        pack::value(&mut o, &id.el());
        o.push(ADDED);
        for (i, a) in accs.iter().enumerate() {
            a.put(|| value(i), doc, &mut o)?;
            work::holds(o.len())?;
        }
        Ok(self.push(id.el().hash(), &o) as isize)
    }
    fn push(&mut self, hash: u64, what: &[u8]) -> usize {
        let had = self.wait.size();
        self.n += 1;
        self.wait.push(&hash.to_be_bytes(), self.n, what, |_| {});
        self.wait.size() - had
    }
    /// Has something to go to disk?
    #[inline(always)]
    pub fn full(&mut self, mem: &mut Mem) -> bool {
        mem.full(runs::group_share()) && self.over(mem)
    }
    fn over(&mut self, mem: &Mem) -> bool {
        // less than before when more large commands run by now
        self.room = work::part().min(runs::group_share());
        mem.held().saturating_sub(self.wait.size()) > self.room || self.wait.size() > self.buffer()
    }
    /// What may wait for the disk.
    fn buffer(&self) -> usize {
        (runs::share() / 2).min(self.room / 4)
    }
    /// Writes to disk what has to go there.
    #[cold]
    pub fn spill(&mut self, mem: &mut Mem, env: &mut Env) -> Res<()> {
        env.run.heavy()?;
        if mem.held().saturating_sub(self.wait.size()) > self.room {
            self.shed(mem, env)?;
        }
        let wait = self.wait.size();
        if wait > self.buffer() {
            self.write(env)?;
            mem.set(mem.held().saturating_sub(wait))?;
        }
        Ok(())
    }
    fn write(&mut self, env: &Env) -> Res<()> {
        self.wait.spill(&mut self.runs, &env.db.log)
    }
    /// Takes the groups with the highest hashes out of memory.
    fn shed(&mut self, mem: &mut Mem, env: &Env) -> Res<()> {
        let mut order: Vec<(u64, u32)> = self.list.iter().zip(0..).map(|(g, i)| (g.id.el().hash(), i)).collect();
        order.sort_unstable();
        work::spend(order.len())?;
        let size = |x: &(u64, u32)| self.list[x.1 as usize].held();
        let mut left: usize = order.iter().map(size).sum();
        let mut stay = order.len();
        // a group can be so large that half of them is not enough
        while left > self.room / 4 * 3 && self.most > 0 {
            self.most /= 2;
            while stay > 0 && order[stay - 1].0 > self.most {
                stay -= 1;
                left -= size(&order[stay]);
            }
        }
        let away = order.split_off(stay);
        let mut take = |i: u32| std::mem::replace(&mut self.list[i as usize], Group { id: V::null(), next: NONE, st: vec![] });
        let mut out = vec![];
        for (hash, i) in away {
            out.push((hash, take(i)));
        }
        // the others stay in the order they came in
        order.sort_unstable_by_key(|x| x.1);
        let mut list = Vec::with_capacity(stay);
        self.find.clear();
        for ((hash, i), new) in order.into_iter().zip(0..) {
            let next = self.find.insert(hash, new).unwrap_or(NONE);
            list.push(Group { next, ..take(i) });
        }
        self.list = list;
        let mut o = vec![];
        for (hash, g) in out {
            o.clear();
            pack::value(&mut o, &g.id.el());
            o.push(GROUP);
            g.st.iter().for_each(|s| s.save(&mut o));
            drop(g);
            work::spend(1 + o.len() / 64)?;
            self.push(hash, &o);
            if self.wait.size() > self.buffer() {
                self.write(env)?;
            }
        }
        mem.set(left + self.wait.size())
    }
    /// Gives all groups to `f`, some at a time, until it says stop.
    pub fn give(mut self, accs: &[AccDef], mem: &mut Mem, env: &mut Option<Env>, f: &mut dyn FnMut(Vec<Group>, &mut Option<Env>) -> Res<bool>) -> Res<()> {
        if self.most != u64::MAX
            && let Some(e) = env
        {
            if self.wait.len() > 0 {
                self.write(e)?;
            }
            e.run.count.spills += self.runs.as_ref().map_or(0, Runs::count);
        }
        mem.settle();
        if !f(std::mem::take(&mut self.list), env)? {
            return Ok(());
        }
        let Some(runs) = self.runs else { return Ok(()) };
        mem.set(0)?;
        let (mut g, mut last) = (Groups::new(), 0);
        runs.merge(&mut |_, _, item| {
            let mut r = Unpack(item);
            let id = r.value();
            let hash = id.el().hash();
            if hash != last && !g.list.is_empty() {
                g.find.clear();
                if !f(std::mem::take(&mut g.list), env)? {
                    return Ok(false);
                }
                mem.set(0)?;
            }
            last = hash;
            let (i, grew) = g.place(Some(id), accs);
            mem.grow(grew)?;
            let st = accs.iter().zip(&mut g.list[i].st);
            if r.byte() == GROUP {
                for (_, s) in st {
                    s.load(&mut r);
                    mem.grow(s.held() as isize)?;
                }
            } else {
                for (a, s) in st {
                    mem.grow(a.retake(s, &mut r)?)?;
                }
            }
            Ok(true)
        })?;
        f(g.list, env)?;
        Ok(())
    }
}
