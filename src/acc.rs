//! Accumulators: what $group, $bucket and the windows of $setWindowFields make of many values.
//!
//! MongoDB has two engines for them, which agree except for the order among equal values, which of several equal numbers
//! $min and $max give, the last digit of a few averages, and the text of errors. `AccDef::slots` tells which one it uses.
use crate::acc_parse::{fixed, ranks};
use crate::agg::ByHash;
use crate::bson::*;
use crate::err::*;
use crate::exec::sort_key;
use crate::expr::{self, Ctx, Ex, SortSpec};
use crate::heap;
use crate::js_use;
use crate::pack::{self, Unpack};
use crate::percentile::Digest;
use crate::sum::{Spread, Sum};
use crate::work;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Sum,
    Avg,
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

/// What the values of $top and others like it are ordered by.
enum By<'a> {
    /// Fields of this document.
    Doc(&'a [u8]),
    /// This, as `AccDef::key` gave it before.
    Key(&'a [u8]),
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
    Doc(Vec<u8>),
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
            St::Doc(d) => d.len(),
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
            St::Doc(d) => put.extend_from_slice(d),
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
            St::Doc(d) => *d = r.0.to_vec(),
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
            St::Bad(_) => {}
        }
    }
}
impl AccDef {
    pub fn new(name: &str, op: Op, arg: Ex) -> AccDef {
        AccDef { name: name.into(), op, arg, n: None, sort: vec![], ps: vec![], late: None, slots: false }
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
            Op::Sum | Op::Avg => St::Sum(Sum::ZERO),
            Op::Min | Op::Max | Op::First | Op::Last => St::One(None),
            Op::Push | Op::Concat => St::List(Items::new()),
            Op::AddToSet | Op::SetUnion => St::Set(Set::default(), 0),
            Op::DevPop | Op::DevSamp => St::Dev(Spread::default()),
            Op::Merge => St::Doc(EMPTY.to_vec()),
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
            return Ok(0);
        }
        self.value(s, v()?, doc)
    }
    pub fn value(&self, s: &mut St, v: V, doc: &[u8]) -> Res<isize> {
        self.enter(s, v, By::Doc(doc))
    }
    /// Writes what `take` would take in from this document, for `retake`.
    pub fn put<'v>(&self, v: impl FnOnce() -> Res<V<'v>>, doc: &[u8], o: &mut Vec<u8>) -> Res<()> {
        let v = match v() {
            Ok(v) => v,
            // only the first document's value counts, and whether this is the first is not known here
            Err(e) if self.op == Op::First && e.code > 0 => {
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
        self.enter(s, v, By::Key(r.bytes()))
    }
    fn enter(&self, s: &mut St, v: V, by: By) -> Res<isize> {
        match s {
            St::Sum(s) => {
                let had = s.held();
                s.add(&v.el());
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
            St::Doc(d) => return self.merge(d, &v),
            St::Js(s) => return self.js().add(s.get_mut(), v),
            St::Bad(e) => return Err(e.as_ref().clone()),
            _ => return self.keep(s, v, by),
        }
        Ok(0)
    }
    fn merge(&self, d: &mut Vec<u8>, v: &V) -> Res<isize> {
        match v.t {
            NULL | MISSING | UNDEF => return Ok(0),
            DOC => {}
            _ if self.slots => return err(5911200, "$mergeObjects only supports objects"),
            _ => return err(40400, format!("$mergeObjects requires object inputs, but input {} is of type {}", show(&v.el()), type_name(v.t))),
        }
        work::spend((d.len() + v.b.len()) / 64)?;
        let new = expr::merge(d, &v.b);
        work::room(new.len())?;
        let grew = new.len() as isize - d.len() as isize;
        *d = new;
        Ok(grew)
    }
    /// The accumulators that hold several values, whose number is limited.
    fn keep(&self, s: &mut St, v: V, by: By) -> Res<isize> {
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
            St::Heap(..) | St::Tree(..) => match self.rank(s, v, by)? {
                Some(x) => x,
                None => return Ok(0),
            },
            _ => return Ok(0),
        };
        if held > MAX_HELD && grew > 0 {
            return self.full(held);
        }
        Ok(grew)
    }
    /// Keeps a value that is among the best few: what is held now, and how much more that is. None when it is not.
    fn rank(&self, s: &mut St, v: V, by: By) -> Res<Option<(usize, isize)>> {
        let k = match by {
            By::Doc(doc) => self.key(&v, doc)?,
            By::Key(k) => Some(k.to_vec()),
        };
        let Some(k) = k else { return Ok(None) };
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
            _ if !self.slots => return err(146, format!("{} needs too much memory. Needs: {held} bytes. Local memory limit: {MAX_HELD} bytes.", crate::acc_parse::name(self.op))),
            Op::Push | Op::Concat | Op::SetUnion => "Used too much memory for a single array.",
            Op::AddToSet => "Used too much memory for a single set.",
            _ => "Accumulator used too much memory and spilling to disk cannot reduce memory consumption any further.",
        };
        err(146, format!("{what} Memory limit: {MAX_HELD} bytes"))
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
            _ => err(TYPE, format!("{name} requires array inputs, but input {} is of type {}", show(&v.el()), type_name(v.t))),
        }
    }
    pub fn finish(&self, s: &mut St) -> Res<V<'static>> {
        Ok(match s {
            St::Js(s) => self.js().finish(&mut s.borrow_mut())?,
            St::Bad(e) => return Err(e.as_ref().clone()),
            St::Sum(s) => {
                if self.op == Op::Avg {
                    s.mean(self.slots)
                } else {
                    s.total()
                }
            }
            St::One(v) => v.clone().filter(|v| v.t != MISSING).unwrap_or(V::null()),
            St::List(l) | St::First(l, _) => l.array(),
            St::Set(l, _) => V::array(l.list.iter().map(|v| V::of(v.el()))),
            St::Dev(s) => s.deviation(self.op == Op::DevSamp),
            St::Doc(d) => V::new(DOC, d),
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
        match (self.op, v) {
            (Op::Median, v) => v.map_or(V::null(), |v| V::f64(v[0])),
            (_, Some(v)) => V::array(v.into_iter().map(V::f64)),
            (_, None) => V::array(self.ps.iter().map(|_| V::null())),
        }
    }
}
/// The 'n' of $firstN and others like it.
pub fn many(e: &El) -> Res<usize> {
    in_range(e)?;
    match e.as_i64() {
        Some(n) if n > 0 => Ok(n as usize),
        Some(n) => err(5787908, format!("'n' must be greater than 0, found {n}")),
        None => err(if e.is_num() { 5787903 } else { 5787902 }, format!("Value for 'n' must be of integral type, but found {}", show(e))),
    }
}
/// Refuses numbers that are too large for a long.
pub fn in_range(e: &El) -> Res<()> {
    if matches!(e.t, DOUBLE | DEC) && e.as_i64().is_none() && !(-9223372036854775808.0..9223372036854775808.0).contains(&e.as_f64()) {
        return err(31109, format!("Can't coerce out of range {} {} to long", if e.t == DEC { "decimal value" } else { "value" }, show(e)));
    }
    Ok(())
}

/// A computed value as errors show it.
pub fn show(e: &El) -> String {
    let list = |names: bool, open: &str, close: &str| {
        let one = |x: El| if names { format!("{}: {}", String::from_utf8_lossy(x.key), show(&x)) } else { show(&x) };
        format!("{open}{}{close}", e.items().map(one).collect::<Vec<_>>().join(", "))
    };
    match e.t {
        MISSING => "MISSING".into(),
        DOC => list(true, "{", "}"),
        ARRAY => list(false, "[", "]"),
        STR => format!("\"{}\"", String::from_utf8_lossy(e.str_bytes())),
        DOUBLE => expr::general(e.as_f64(), 6),
        DATE | OID => expr::to_string(e).unwrap_or("illegal date".into()),
        BIN => format!("BinData({}, \"{}\")", e.v[4], e.v[5..].iter().map(|b| format!("{b:02X}")).collect::<String>()),
        CODE => format!("Code(\"{}\")", String::from_utf8_lossy(e.str_bytes())),
        _ => expr::json(e),
    }
}
