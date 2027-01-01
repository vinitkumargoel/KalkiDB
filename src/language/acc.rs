//! Accumulators: what $group, $bucket and the windows of $setWindowFields make of many values.
//!
//! MongoDB has two engines for them, which agree except for the order among equal values, which of several equal numbers
//! $min and $max give, the last digit of a few averages, and the text of errors. `AccDef::slots` tells which one it uses.
use crate::types::show::computed;
use crate::language::acc_parse::{fixed, ranks};
use crate::base::hash::ByHash;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::sort_key::sort_key;
use crate::language::expr::{self, Ctx, Ex, SortSpec};
use crate::base::heap;
use crate::language::js_use;
use crate::types::pack::{self, Unpack};
use crate::types::percentile::Digest;
use crate::types::sum::{Spread, Sum};
use crate::base::work;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Sum,
    Avg,
    /// The same of sums that others have begun, which `AccDef::part` gives.
    SumOf,
    AvgOf,
    Min,
    Max,
    First,
    Last,
    Push,
    AddToSet,
    SetUnion,
    Concat,
    DevPop,
    DevSamp,
    Merge,
    Js,
    FirstN,
    LastN,
    MinN,
    MaxN,
    Top,
    TopN,
    Bottom,
    BottomN,
    Median,
    Percentile,
}
#[derive(Clone)]
pub struct AccDef {
    pub name: String,
    pub op: Op,
    pub arg: Ex,
    /// How many values to keep, for $firstN and others like it.
    pub n: Option<Ex>,
    pub sort: SortSpec,
    /// Fractions for $percentile; `late` when they come from a variable with no value yet.
    pub ps: Vec<f64>,
    pub late: Option<Ex>,
    pub slots: bool,
    /// A sum or an average that is a part of a larger one: it gives all there is to know, for SumOf and AvgOf.
    pub part: bool,
}

/// Stands for the type of a value that could not be computed.
const FAILED: u8 = 0xFE;
/// What one accumulator may hold for one group.
const MAX_HELD: usize = 100 << 20;
/// What each value costs next to its bytes.
const EACH: usize = 64;
fn size(v: &V) -> usize {
    v.b.len() + EACH
}

/// An array being made.
pub struct Items {
    b: Vec<u8>,
    n: usize,
}
impl Items {
    fn new() -> Items {
        Items { b: vec![0; 4], n: 0 }
    }
    fn push(&mut self, e: &El) {
        self.b.raw(if e.t == MISSING { NULL } else { e.t }, &idx(self.n), e.v);
        self.n += 1;
    }
    fn array(&self) -> V<'static> {
        let mut b = Vec::with_capacity(self.b.len() + 1);
        b.extend_from_slice(&self.b);
        b.end(0);
        V::own(ARRAY, b)
    }
}
/// Different values, in the order they came.
#[derive(Default)]
pub struct Set {
    list: Vec<V<'static>>,
    find: ByHash,
}
impl Set {
    /// Gives the bytes it grew by.
    fn add(&mut self, e: &El) -> usize {
        let new = self.list.len() as u32;
        match self.find.entry(e.hash()) {
            std::collections::hash_map::Entry::Vacant(x) => drop(x.insert(new)),
            // two values with one hash are next to impossible, but must not be taken for one
            std::collections::hash_map::Entry::Occupied(x) => {
                if self.list[*x.get() as usize].el().same(e) || self.list.iter().any(|v| v.el().same(e)) {
                    return 0;
                }
            }
        }
        self.list.push(V::new(e.t, e.v));
        e.v.len() + EACH
    }
}

/// A large document that $mergeObjects goes on adding to: finding a field and putting another value there takes as long as
/// in a small one.
#[derive(Default)]
pub struct Fields {
    /// Fields as they are in a document, one after another. The place of a value that was replaced is not used again.
    b: Vec<u8>,
    /// Where they are, in the order they have in the document, and when each was last written.
    list: Vec<(u32, u32, u32)>,
    find: ByHash,
    /// How many documents came so far.
    turn: u32,
    /// The size of the document.
    size: usize,
    /// Some name is there more than once.
    twins: bool,
}
impl Fields {
    /// What a field costs next to its bytes.
    const EACH: usize = 40;
    fn of(d: &[u8]) -> Fields {
        let mut f = Fields { size: 5, ..Default::default() };
        f.add(d);
        f
    }
    fn at(&self, i: usize) -> El<'_> {
        let (from, n, _) = self.list[i];
        elements(&self.b[from as usize..][..n as usize]).next().unwrap_or(El::MISSING)
    }
    fn held(&self) -> usize {
        self.b.len() + self.list.len() * Self::EACH
    }
    /// The same as expr::merge.
    fn add(&mut self, d: &[u8]) {
        let had = self.list.len();
        self.turn += 1;
        for e in iter(d) {
            let h = hash_secret(0, e.key);
            let new = self.list.len() as u32;
            let i = match self.find.get(&h) {
                Some(i) if self.at(*i as usize).key == e.key => Some(*i as usize),
                // two names with one hash are next to impossible, but must not be taken for one
                Some(_) => (0..self.list.len()).find(|i| self.at(*i).key == e.key),
                None => {
                    self.find.insert(h, new);
                    None
                }
            };
            match i {
                Some(i) if i < had => {
                    // of several with one name in the new document the first counts, for all with it in the old one
                    if self.list[i].2 != self.turn {
                        let more = if self.twins { had } else { i + 1 };
                        for i in i..more {
                            if self.at(i).key == e.key {
                                self.size -= self.list[i].1 as usize;
                                self.list[i] = self.write(&e);
                            }
                        }
                    }
                }
                _ => {
                    self.twins |= i.is_some();
                    let at = self.write(&e);
                    self.list.push(at);
                }
            }
        }
        if self.b.len() > self.size * 2 {
            let mut b = Vec::with_capacity(self.size);
            for x in &mut self.list {
                let from = b.len() as u32;
                b.extend_from_slice(&self.b[x.0 as usize..][..x.1 as usize]);
                x.0 = from;
            }
            self.b = b;
        }
    }
    fn write(&mut self, e: &El) -> (u32, u32, u32) {
        let from = self.b.len();
        self.b.el(e);
        let n = self.b.len() - from;
        self.size += n;
        (from as u32, n as u32, self.turn)
    }
    fn doc(&self) -> V<'static> {
        let mut o = Vec::with_capacity(self.size);
        let d = o.begin();
        self.list.iter().for_each(|x| o.extend_from_slice(&self.b[x.0 as usize..][..x.1 as usize]));
        o.end(d);
        V::own(DOC, o)
    }
}

/// A value with the key it is ordered by.
type Keyed = (Vec<u8>, V<'static>);
/// The state of an accumulator in one group.
pub enum St {
    Sum(Sum),
    One(Option<V<'static>>),
    List(Items),
    Set(Set, usize),
    Dev(Spread),
    /// And how many bytes were copied to make it.
    Doc(Vec<u8>, usize),
    Fields(Box<Fields>),
    /// The last few: how many, and their bytes.
    Last(VecDeque<V<'static>>, usize, usize),
    /// The first few.
    First(Items, usize),
    /// The best few as a heap, the worst of them first.
    Heap(Vec<Keyed>, usize, usize),
    /// The best few in order. A new one goes after those with the same key.
    Tree(BTreeMap<(Vec<u8>, u64), V<'static>>, usize, usize),
    Digest(Box<Digest>, usize),
    Js(Box<RefCell<js_use::State>>),
    /// The arguments were wrong for this group.
    Bad(Box<Err>),
}
impl St {
    /// Memory it holds, as `AccDef::take` counts it.
    pub fn held(&self) -> usize {
        match self {
            St::Sum(s) => s.held(),
            St::One(v) => v.as_ref().map_or(0, size),
            St::List(l) | St::First(l, _) => l.b.len(),
            St::Doc(d, _) => d.len(),
            St::Fields(f) => f.held(),
            St::Set(_, held) | St::Last(_, _, held) | St::Heap(_, _, held) | St::Tree(_, _, held) | St::Digest(_, held) => *held,
            St::Js(s) => s.borrow().size(),
            St::Dev(_) | St::Bad(_) => 0,
        }
    }
    /// Writes down what it is so far, so that a new one can go on from there with `load`.
    pub fn save(&self, o: &mut Vec<u8>) {
        let mut put = vec![];
        match self {
            St::Sum(s) => s.save(&mut put),
            St::One(v) => v.iter().for_each(|v| pack::value(&mut put, &v.el())),
            St::List(l) | St::First(l, _) => {
                pack::num(&mut put, l.n as u64);
                put.extend_from_slice(&l.b);
            }
            St::Set(l, _) => l.list.iter().for_each(|v| pack::value(&mut put, &v.el())),
            St::Dev(s) => s.save(&mut put),
            St::Doc(d, _) => put.extend_from_slice(d),
            St::Fields(f) => put.extend_from_slice(&f.doc().b),
            St::Last(l, ..) => l.iter().for_each(|v| pack::value(&mut put, &v.el())),
            St::Heap(l, ..) => l.iter().for_each(|(k, v)| {
                pack::bytes(&mut put, k);
                pack::value(&mut put, &v.el());
            }),
            St::Tree(l, ..) => l.iter().for_each(|((k, n), v)| {
                pack::bytes(&mut put, k);
                pack::num(&mut put, *n);
                pack::value(&mut put, &v.el());
            }),
            St::Digest(d, _) => d.save(&mut put),
            St::Js(s) => s.borrow().save(&mut put),
            St::Bad(_) => {}
        }
        pack::bytes(o, &put);
    }
    /// `self` is as `AccDef::start` made it for the same group.
    pub fn load(&mut self, r: &mut Unpack) {
        let mut r = Unpack(r.bytes());
        match self {
            St::Sum(s) => *s = Sum::load(&mut r),
            St::One(v) => *v = (!r.is_empty()).then(|| r.value().owned()),
            St::List(l) | St::First(l, _) => *l = Items { n: r.num() as usize, b: r.0.to_vec() },
            St::Set(l, held) => {
                while !r.is_empty() {
                    *held += l.add(&r.value().el());
                }
            }
            St::Dev(s) => *s = Spread::load(&mut r),
            St::Doc(d, _) => *d = r.0.to_vec(),
            St::Last(l, _, held) => {
                while !r.is_empty() {
                    let v = r.value().owned();
                    *held += size(&v);
                    l.push_back(v);
                }
            }
            St::Heap(l, _, held) => {
                while !r.is_empty() {
                    let (k, v) = (r.bytes().to_vec(), r.value().owned());
                    *held += k.len() + size(&v);
                    l.push((k, v));
                }
            }
            St::Tree(l, _, held) => {
                while !r.is_empty() {
                    let (k, n, v) = (r.bytes().to_vec(), r.num(), r.value().owned());
                    *held += k.len() + size(&v);
                    l.insert((k, n), v);
                }
            }
            St::Digest(d, held) => {
                **d = Digest::load(&mut r);
                *held = d.held();
            }
            St::Js(s) => s.get_mut().load(&mut r),
            St::Fields(_) | St::Bad(_) => {}
        }
    }
}
impl AccDef {
    pub fn new(name: &str, op: Op, arg: Ex) -> AccDef {
        AccDef { name: name.into(), op, arg, n: None, sort: vec![], ps: vec![], late: None, slots: false, part: false }
    }
    /// The accumulator that counts documents.
    pub fn count(name: &str) -> AccDef {
        AccDef::new(name, Op::Sum, Ex::Const(V::i32(1)))
    }
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.arg.bind(vars);
        if let Some(n) = &mut self.n {
            n.bind(vars);
        }
        if let Some(p) = &mut self.late {
            p.bind(vars);
            self.ps = p.run(EMPTY).and_then(|v| ranks(&v)).unwrap_or_default();
        }
    }
    /// Adds the fields it reads; false when it may need whole documents.
    pub fn deps(&self, o: &mut Vec<String>) -> bool {
        o.extend(self.sort.iter().map(|s| s.0.s.clone()));
        self.arg.deps(o)
    }
    pub fn start(&self, id: &V) -> St {
        self.begin(id).unwrap_or_else(|e| St::Bad(Box::new(e)))
    }
    fn begin(&self, id: &V) -> Res<St> {
        Ok(match self.op {
            Op::Sum | Op::Avg | Op::SumOf | Op::AvgOf => St::Sum(Sum::ZERO),
            Op::Min | Op::Max | Op::First | Op::Last => St::One(None),
            Op::Push | Op::Concat => St::List(Items::new()),
            Op::AddToSet | Op::SetUnion => St::Set(Set::default(), 0),
            Op::DevPop | Op::DevSamp => St::Dev(Spread::default()),
            Op::Merge => St::Doc(EMPTY.to_vec(), 0),
            Op::Js => St::Js(Box::new(RefCell::new(self.js().start(id)))),
            Op::FirstN => St::First(Items::new(), self.limit(id)?),
            Op::LastN => St::Last(VecDeque::new(), self.limit(id)?, 0),
            Op::Median | Op::Percentile if self.ps.is_empty() => {
                ranks(&self.late.as_ref().map_or(Ok(V::null()), |p| p.run(EMPTY))?)?;
                St::Digest(Box::default(), 0)
            }
            Op::Median | Op::Percentile => St::Digest(Box::default(), 0),
            Op::MinN | Op::MaxN => St::Heap(vec![], self.limit(id)?, 0),
            Op::Top | Op::TopN | Op::Bottom | Op::BottomN if self.slots => St::Heap(vec![], self.limit(id)?, 0),
            Op::Top | Op::TopN | Op::Bottom | Op::BottomN => St::Tree(BTreeMap::new(), self.limit(id)?, 0),
        })
    }
    fn js(&self) -> &js_use::Call {
        let Ex::Js(f) = &self.arg else { unreachable!() };
        f
    }
    /// How many values to keep in the group with this id.
    pub fn limit(&self, id: &V) -> Res<usize> {
        let Some(n) = &self.n else { return Ok(1) };
        // the fields of the id can be used, but not those of documents
        let v = n.run(if id.t == DOC { &id.b } else { EMPTY })?;
        let e = v.el();
        if self.slots {
            return match e.as_i64() {
                Some(n) if n > 0 => Ok(n as usize),
                _ => err(if fixed(n) { 7548606 } else { 7548607 }, "parameter 'n' must be coercible to a positive 64-bit integer"),
            };
        }
        many(&e)
    }
    /// Takes in one document. Gives how much more memory that holds.
    #[inline]
    pub fn add(&self, s: &mut St, c: &Ctx, doc: &[u8]) -> Res<isize> {
        self.take(s, || self.arg.eval(c), doc)
    }
    /// The same with a value that is only asked for when it matters.
    #[inline(always)]
    pub fn take<'v>(&self, s: &mut St, v: impl FnOnce() -> Res<V<'v>>, doc: &[u8]) -> Res<isize> {
        if self.op == Op::First
            && let St::One(Some(_)) = s
        {
            // the older engine is done with it, the newer one works out every value
            return if self.slots && !self.arg.safe() { v().map(|_| 0) } else { Ok(0) };
        }
        // what comes after the first few is not looked at
        if let St::First(l, n) = s
            && l.n >= *n
        {
            return Ok(0);
        }
        self.value(s, v()?, doc)
    }
    pub fn value(&self, s: &mut St, v: V, doc: &[u8]) -> Res<isize> {
        match s {
            St::Sum(s) => {
                let had = s.held();
                if matches!(self.op, Op::SumOf | Op::AvgOf) {
                    let part = Some(&v).filter(|v| v.t == BIN).and_then(|v| Sum::read(v.b.get(5..)?));
                    part.iter().for_each(|x| s.add_sum(x));
                } else {
                    s.add(&v.el());
                }
                return Ok(s.held() as isize - had as isize);
            }
            St::One(o) => {
                let better = match (self.op, &*o) {
                    (Op::Min | Op::Max, _) if v.is_nullish() => false,
                    (Op::Min | Op::Max, Some(x)) => match v.el().cmp(&x.el()) {
                        Ordering::Less => self.op == Op::Min,
                        Ordering::Greater => self.op == Op::Max,
                        Ordering::Equal => self.slots && (v.t != x.t || v.b != x.b),
                    },
                    _ => true,
                };
                if better {
                    let grew = size(&v) as isize - o.as_ref().map_or(0, |x| size(x) as isize);
                    *o = Some(v.owned());
                    return Ok(grew);
                }
            }
            St::Dev(s) => {
                if v.el().is_num() {
                    s.add(v.el().as_f64());
                }
            }
            St::Digest(d, held) => {
                if v.el().is_num() {
                    let grew = d.add(v.el().as_f64());
                    *held = held.saturating_add_signed(grew);
                    return Ok(grew);
                }
            }
            St::Doc(..) | St::Fields(_) => return self.merge(s, &v),
            St::Js(s) => return self.js().add(s.get_mut(), v),
            St::Bad(e) => return Err(e.as_ref().clone()),
            _ => return self.keep(s, v, doc),
        }
        Ok(0)
    }
    /// Writes what `take` would take in from this document, for `retake`.
    pub fn put<'v>(&self, v: impl FnOnce() -> Res<V<'v>>, doc: &[u8], o: &mut Vec<u8>) -> Res<()> {
        let v = match v() {
            Ok(v) => v,
            // only the values of the first documents count, and whether this is the first is not known here
            Err(e) if (self.op == Op::First && !self.slots || self.op == Op::FirstN) && e.code > 0 => {
                o.push(FAILED);
                pack::num(o, e.code as u64);
                pack::bytes(o, e.msg.as_bytes());
                pack::bytes(o, &e.extra);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        pack::value(o, &v.el());
        if !self.sort.is_empty() {
            pack::bytes(o, &self.key(&v, doc)?.unwrap_or_default());
        }
        Ok(())
    }
    /// Takes in what `put` wrote.
    pub fn retake(&self, s: &mut St, r: &mut Unpack) -> Res<isize> {
        if r.0[0] == FAILED {
            r.byte();
            let e = Err { code: r.num() as i32, msg: String::from_utf8_lossy(r.bytes()).into_owned(), extra: r.bytes().to_vec() };
            return self.take(s, || Err(e), EMPTY);
        }
        let v = r.value();
        if self.sort.is_empty() {
            return self.take(s, || Ok(v), EMPTY);
        }
        let k = r.bytes().to_vec();
        match s {
            St::Bad(e) => Err(e.as_ref().clone()),
            _ => match self.rank(s, v, k)? {
                Some((held, grew)) if held > MAX_HELD && grew > 0 => self.full(held),
                x => Ok(x.map_or(0, |x| x.1)),
            },
        }
    }
    fn merge(&self, s: &mut St, v: &V) -> Res<isize> {
        match v.t {
            NULL | MISSING | UNDEF => return Ok(0),
            DOC => {}
            _ if self.slots => return err(5911200, "$mergeObjects only supports objects"),
            _ => return err(40400, format!("$mergeObjects requires object inputs, but input {} is of type {}", computed(&v.el()), type_name(v.t))),
        }
        let mut grew = 0;
        if let St::Doc(d, copied) = s {
            // writing it anew each time is the fastest way only for a small one, or one that is not added to often
            if d.len() < 4096 || *copied < d.len() * 16 {
                work::spend((d.len() + v.b.len()) / 64)?;
                let new = expr::merge(d, &v.b);
                work::large(new.len())?;
                grew = new.len() as isize - d.len() as isize;
                *copied += new.len();
                *d = new;
                return Ok(grew);
            }
            let f = Fields::of(d);
            grew -= d.len() as isize;
            *s = St::Fields(Box::new(f));
        }
        let St::Fields(f) = s else { return Ok(0) };
        let had = if grew < 0 { 0 } else { f.held() };
        work::spend(v.b.len() / 16)?;
        f.add(&v.b);
        work::large(f.size)?;
        Ok(grew + f.held() as isize - had as isize)
    }
    /// The accumulators that hold several values, whose number is limited.
    fn keep(&self, s: &mut St, v: V, doc: &[u8]) -> Res<isize> {
        let new = size(&v) as isize;
        let (held, grew) = match s {
            St::List(l) => {
                let had = l.b.len();
                match self.op {
                    Op::Concat => self.items(&v)?.for_each(|x| l.push(&x)),
                    _ if v.t == MISSING => {}
                    _ => l.push(&v.el()),
                }
                (l.b.len(), (l.b.len() - had) as isize)
            }
            St::Set(l, held) => {
                let mut grew = 0;
                match self.op {
                    Op::SetUnion => self.items(&v)?.for_each(|x| grew += l.add(&x)),
                    _ if v.t == MISSING => {}
                    _ => grew = l.add(&v.el()),
                }
                *held += grew;
                (*held, grew as isize)
            }
            St::First(l, n) => {
                let had = l.b.len();
                if l.n < *n {
                    l.push(&v.el());
                }
                (l.b.len(), (l.b.len() - had) as isize)
            }
            St::Last(l, n, held) => {
                let mut grew = new;
                if l.len() == *n {
                    grew -= l.pop_front().map_or(0, |x| size(&x) as isize);
                }
                l.push_back(if v.t == MISSING { V::null() } else { v.owned() });
                *held = held.saturating_add_signed(grew);
                (*held, grew)
            }
            St::Heap(..) | St::Tree(..) => {
                let Some(k) = self.key(&v, doc)? else { return Ok(0) };
                match self.rank(s, v, k)? {
                    Some(x) => x,
                    None => return Ok(0),
                }
            }
            _ => return Ok(0),
        };
        if held > MAX_HELD && grew > 0 {
            return self.full(held);
        }
        Ok(grew)
    }
    /// Keeps a value that is among the best few by its key: what is held now, and how much more that is. None when it is not.
    fn rank(&self, s: &mut St, v: V, k: Vec<u8>) -> Res<Option<(usize, isize)>> {
        Ok(match s {
            St::Heap(l, n, held) => {
                let (up, mut grew) = (self.up(), (size(&v) + k.len()) as isize);
                let less = |a: &Keyed, b: &Keyed| if up { a.0 < b.0 } else { a.0 > b.0 };
                if l.len() < *n {
                    heap::push(l, (k, self.output(v)), &less);
                } else if if up { k < l[0].0 } else { k > l[0].0 } {
                    let old = heap::replace(l, (k, self.output(v)), &less);
                    grew -= (old.0.len() + size(&old.1)) as isize;
                } else {
                    return Ok(None);
                }
                *held = held.saturating_add_signed(grew);
                Some((*held, grew))
            }
            St::Tree(l, n, held) => {
                let (up, mut grew) = (self.up(), (size(&v) + k.len()) as isize);
                if l.len() == *n {
                    let worst = if up { l.last_entry() } else { l.first_entry() };
                    let Some(worst) = worst.filter(|w| if up { k < w.key().0 } else { k > w.key().0 }) else { return Ok(None) };
                    let ((k, _), v) = worst.remove_entry();
                    grew -= (k.len() + size(&v)) as isize;
                }
                let next = l.range((k.clone(), 0)..=(k.clone(), u64::MAX)).next_back().map_or(0, |x| x.0.1 + 1);
                l.insert((k, next), self.output(v));
                *held = held.saturating_add_signed(grew);
                Some((*held, grew))
            }
            _ => None,
        })
    }
    #[cold]
    fn full<T>(&self, held: usize) -> Res<T> {
        let what = match self.op {
            _ if !self.slots => return err(EXCEEDED_MEMORY_LIMIT, format!("{} needs too much memory. Needs: {held} bytes. Local memory limit: {MAX_HELD} bytes.", crate::language::acc_parse::name(self.op))),
            Op::Push | Op::Concat | Op::SetUnion => "Used too much memory for a single array.",
            Op::AddToSet => "Used too much memory for a single set.",
            _ => "Accumulator used too much memory and spilling to disk cannot reduce memory consumption any further.",
        };
        err(EXCEEDED_MEMORY_LIMIT, format!("{what} Memory limit: {MAX_HELD} bytes"))
    }
    /// Are the values with the lowest keys the ones to keep?
    fn up(&self) -> bool {
        matches!(self.op, Op::MinN | Op::Top | Op::TopN)
    }
    /// What a value is ordered by; None when it does not count.
    pub fn key(&self, v: &V, doc: &[u8]) -> Res<Option<Vec<u8>>> {
        let mut k = vec![];
        if matches!(self.op, Op::MinN | Op::MaxN) {
            if v.is_nullish() {
                return Ok(None);
            }
            encode(&v.el(), &mut k);
        } else {
            sort_key(doc, &self.sort, &mut k)?;
        }
        Ok(Some(k))
    }
    pub fn output(&self, v: V) -> V<'static> {
        if v.t == MISSING { V::null() } else { v.owned() }
    }
    /// The items of an array argument.
    pub fn items<'x>(&self, v: &'x V) -> Res<Iter<'x>> {
        let name = if self.op == Op::Concat { "$concatArrays" } else { "$setUnion" };
        match v.t {
            ARRAY => Ok(iter(&v.b)),
            MISSING => Ok(iter(EMPTY)),
            _ if self.slots => err(TYPE, format!("Expected new value for {name} to be an array")),
            _ => err(TYPE, format!("{name} requires array inputs, but input {} is of type {}", computed(&v.el()), type_name(v.t))),
        }
    }
    pub fn finish(&self, s: &mut St) -> Res<V<'static>> {
        Ok(match s {
            St::Js(s) => self.js().finish(&mut s.borrow_mut())?,
            St::Bad(e) => return Err(e.as_ref().clone()),
            St::Sum(s) => {
                if self.part {
                    V::own(BIN, binary(0, &s.bytes()))
                } else if matches!(self.op, Op::Avg | Op::AvgOf) {
                    s.mean(self.slots)
                } else {
                    s.total()
                }
            }
            St::One(v) => v.clone().filter(|v| v.t != MISSING).unwrap_or(V::null()),
            St::List(l) | St::First(l, _) => l.array(),
            St::Set(l, _) => V::array(l.list.iter().map(|v| V::of(v.el()))),
            St::Dev(s) => s.deviation(self.op == Op::DevSamp),
            St::Doc(d, _) => V::new(DOC, d),
            St::Fields(f) => f.doc(),
            St::Last(l, ..) => V::array(l.iter().map(|v| V::of(v.el()))),
            St::Digest(d, _) => self.fractions(d.percentiles(&self.ps)),
            St::Heap(l, ..) => {
                let up = self.up();
                let less = |a: &&Keyed, b: &&Keyed| if up { a.0 < b.0 } else { a.0 > b.0 };
                let mut all: Vec<&Keyed> = l.iter().collect();
                match self.op {
                    Op::MinN | Op::MaxN if !self.slots => heap::unheap(&mut all, &less),
                    Op::MinN | Op::MaxN => heap::sort(&mut all, &less),
                    _ => heap::sort(&mut all, &|a: &&Keyed, b: &&Keyed| a.0 < b.0),
                }
                self.some(all.into_iter().map(|x| &x.1))
            }
            St::Tree(l, ..) => self.some(l.values()),
        })
    }
    /// A list, or the only value when there is no 'n'.
    pub fn some<'x>(&self, mut l: impl Iterator<Item = &'x V<'static>>) -> V<'static> {
        if self.n.is_some() { V::array(l.map(|v| V::of(v.el()))) } else { l.next().map_or(V::null(), V::clone) }
    }
    /// The answer of $median or $percentile; there are no percentiles without a number.
    pub fn fractions(&self, v: Option<Vec<f64>>) -> V<'static> {
        fractions(self.op == Op::Median, &self.ps, v)
    }
}
/// What $median and $percentile answer: `v` has the number found for each of the fractions `ps`, if there were numbers.
pub fn fractions(median: bool, ps: &[f64], v: Option<Vec<f64>>) -> V<'static> {
    match v {
        v if median => v.map_or(V::null(), |v| V::f64(v[0])),
        Some(v) => V::array(v.into_iter().map(V::f64)),
        None => V::array(ps.iter().map(|_| V::null())),
    }
}
/// The 'n' of $firstN and others like it.
pub fn many(e: &El) -> Res<usize> {
    in_range(e)?;
    match e.as_i64() {
        Some(n) if n > 0 => Ok(n as usize),
        Some(n) => err(5787908, format!("'n' must be greater than 0, found {n}")),
        None => err(if e.is_num() { 5787903 } else { 5787902 }, format!("Value for 'n' must be of integral type, but found {}", computed(e))),
    }
}
/// Refuses numbers that are too large for a long.
pub fn in_range(e: &El) -> Res<()> {
    if matches!(e.t, DOUBLE | DEC) && e.as_i64().is_none() && !(-9223372036854775808.0..9223372036854775808.0).contains(&e.as_f64()) {
        return err(31109, format!("Can't coerce out of range {} {} to long", if e.t == DEC { "decimal value" } else { "value" }, computed(e)));
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_kept_apart_merge_as_documents_do() {
        let mut r = 7u64;
        let mut next = |n: u64| {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (r >> 33) % n
        };
        for names in [3, 40, 400] {
            // some documents have a name twice, which clients can send
            let mut doc = |n: u64| crate::types::bson::doc(|o| (0..n).for_each(|_| o.str(&format!("f{}", next(names)), &"x".repeat(next(30) as usize))));
            let mut whole = doc(names / 2);
            let mut apart = Fields::of(&whole);
            for i in 0..300 {
                let d = doc(i % 7);
                whole = expr::merge(&whole, &d);
                apart.add(&d);
                assert_eq!(apart.size, whole.len());
                assert!(apart.b.len() <= whole.len() * 2);
                assert!(apart.doc().b[..] == whole[..]);
            }
        }
    }
}
