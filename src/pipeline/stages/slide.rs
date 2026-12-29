//! Functions over a window whose start moves: values are taken in at one end and out at the other.
use crate::language::acc::{AccDef, Op};
use crate::types::bson::*;
use crate::types::dec::Dec;
use crate::base::err::*;
use crate::language::expr::{add, multiply, subtract};
use crate::types::sum::{Moving, Sum};
use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};

/// What each value costs next to its bytes.
const EACH: isize = 64;
fn size(v: &V) -> isize {
    v.b.len() as isize + EACH
}

/// The functions that only windows have, and that work like accumulators.
#[derive(Clone, Copy, PartialEq)]
pub enum Pair {
    Covariance {
        sample: bool,
    },
    /// The area under the line through [x, y]; x is a date when there is a unit, whose length is given.
    Integral {
        unit: Option<i64>,
    },
}

/// Numbers in order, in parts of limited length.
#[derive(Default)]
pub struct Sorted(Vec<Vec<f64>>);
impl Sorted {
    const PART: usize = 1024;
    /// The first part that can hold x.
    fn part(&self, x: f64) -> usize {
        self.0.partition_point(|p| p.last().is_some_and(|l| *l < x))
    }
    fn insert(&mut self, x: f64) {
        let i = self.part(x).min(self.0.len().saturating_sub(1));
        let Some(p) = self.0.get_mut(i) else { return self.0.push(vec![x]) };
        p.insert(p.partition_point(|y| *y <= x), x);
        if p.len() > Self::PART {
            let half = p.split_off(Self::PART / 2);
            self.0.insert(i + 1, half);
        }
    }
    fn remove(&mut self, x: f64) {
        let i = self.part(x);
        let Some(p) = self.0.get_mut(i) else { return };
        let at = p.partition_point(|y| *y < x);
        if at < p.len() {
            p.remove(at);
        }
        if p.is_empty() {
            self.0.remove(i);
        }
    }
    fn at(&self, ps: &[f64]) -> Option<Vec<f64>> {
        let n = self.0.iter().map(Vec::len).sum();
        let one = |p: f64| {
            let mut r = crate::types::percentile::rank(n, p);
            let part = self.0.iter().find(|x| {
                let here = r < x.len();
                r -= if here { 0 } else { x.len() };
                here
            });
            part.map_or(f64::NAN, |x| x[r])
        };
        (n > 0).then(|| ps.iter().map(|&p| one(p)).collect())
    }
}

/// Deviation from sums, as numbers come and go.
struct Dev {
    n: u64,
    /// Values that are not finite. Can be below zero: like MongoDB, this forgets them with the last finite one.
    odd: i64,
    sum: Sum,
    sq: Sum,
}
impl Dev {
    const ZERO: Dev = Dev { n: 0, odd: 0, sum: Sum::ZERO, sq: Sum::ZERO };
    fn change(&mut self, e: &El, add: bool) {
        let x = e.as_f64();
        if !e.is_num() {
            return;
        }
        if !finite(e) {
            self.odd += if add { 1 } else { -1 };
            return;
        }
        if self.n == 0 {
            // a value goes out that was forgotten
            if !add {
                return;
            }
            self.n = 1;
            self.sum.add(e);
        } else if self.n == 1 && !add {
            *self = Dev::ZERO;
        } else {
            let (n, sign) = (self.n as f64, if add { 1.0 } else { -1.0 });
            let d = n * x - self.sum.f64();
            self.n = if add { self.n + 1 } else { self.n - 1 };
            self.sum.add_f64(x * sign);
            self.sq.add_f64(d * d * sign / (self.n as f64 * n));
        }
    }
    fn value(&mut self, sample: bool) -> V<'static> {
        let n = self.n.saturating_sub(sample as u64);
        let sq = self.sq.f64();
        match n {
            _ if self.odd > 0 => V::null(),
            0 => V::null(),
            _ if sq < 0.0 || !sample && self.n == 1 => {
                self.sq = Sum::ZERO; // below zero only by what rounding lost
                V::i32(0)
            }
            _ => V::f64((sq / n as f64).sqrt()),
        }
    }
}
/// Covariance from sums.
struct Together {
    n: u64,
    x: Moving,
    y: Moving,
    both: Moving,
    /// Pairs with a value that is not finite.
    odd: Moving,
}
impl Together {
    const ZERO: Together = Together { n: 0, x: Moving::ZERO, y: Moving::ZERO, both: Moving::ZERO, odd: Moving::ZERO };
    fn means(&self) -> (V<'static>, V<'static>) {
        (self.x.mean(self.n), self.y.mean(self.n))
    }
    fn change(&mut self, x: &El, y: &El, add: bool) {
        let nan = V::f64(f64::NAN);
        let nan = nan.el();
        if !finite(x) || !finite(y) {
            for e in [x, y] {
                // a NaN does not make the answer a decimal
                self.odd.change(if e.as_f64().is_nan() { &nan } else { e }, add);
            }
            return;
        }
        if !add && self.n <= 1 {
            // like the deviation, this forgets everything with the last finite pair
            *self = Together::ZERO;
            return;
        }
        let old = self.means();
        self.x.change(x, add);
        self.y.change(y, add);
        self.n = if add { self.n + 1 } else { self.n.saturating_sub(1) };
        let new = self.means();
        let (with, without) = if add { (new, old) } else { (old, new) };
        if without.0.t != NULL {
            let part = multiply(&subtract(x, &without.0.el()).el(), &subtract(y, &with.1.el()).el());
            self.both.change(&part.el(), add);
        }
    }
}
/// Is a number neither infinite nor NaN? A finite decimal can be too large for a double.
fn finite(e: &El) -> bool {
    if e.t == DEC { matches!(Dec::read(e.v), Dec::Num { .. }) } else { e.as_f64().is_finite() }
}
/// The area of the strip between two points.
fn strip(a: &V, b: &V) -> Option<V<'static>> {
    let ((x, y), (x2, y2)) = (pair(a)?, pair(b)?);
    let wide = match (x.t, x2.t) {
        (DATE, DATE) => V::i64(x2.millis().wrapping_sub(x.millis())),
        _ if x.is_num() && x2.is_num() => subtract(&x2, &x),
        _ => return None,
    };
    Some(ratio(&multiply(&add(&y, &y2).el(), &wide.el()), 2.0))
}
/// A number divided by a double, which makes a difference for the zeros at the end of a decimal.
fn ratio(v: &V, by: f64) -> V<'static> {
    let e = v.el();
    if e.t == DEC { V::dec(e.as_dec().div(Dec::from_f64(by))) } else { V::f64(e.as_f64() / by) }
}
/// Is a number of a point NaN?
fn nan(v: &V) -> bool {
    pair(v).is_some_and(|(x, y)| x.is_num() && x.as_f64().is_nan() || y.is_num() && y.as_f64().is_nan())
}
/// The two items of an array.
pub fn pair<'x>(v: &'x V) -> Option<(El<'x>, El<'x>)> {
    let mut i = v.el().items();
    let two = (i.next()?, i.next()?);
    (v.t == ARRAY && i.next().is_none()).then_some(two)
}

enum State {
    Sum(Moving, u64),
    Dev(Dev),
    Together(Box<Together>),
    /// The number of points with a NaN, too.
    Area(Moving, u64),
    /// Those that can still become the lowest or highest, the present one first.
    Peak(VecDeque<(V<'static>, u64)>),
    /// Everything, in order.
    All,
    /// By encoded value.
    Same(BTreeMap<Vec<u8>, VecDeque<V<'static>>>),
    Order(BTreeMap<(Vec<u8>, u64), V<'static>>, VecDeque<Option<Vec<u8>>>),
    Sorted(Sorted),
}
/// Counts a value in or out of a set. Of equal ones the oldest stands for all.
fn same(m: &mut BTreeMap<Vec<u8>, VecDeque<V<'static>>>, x: &El, add: bool) {
    let mut k = vec![];
    encode(x, &mut k);
    if add {
        return m.entry(k).or_default().push_back(V::new(x.t, x.v));
    }
    if let Some(l) = m.get_mut(&k) {
        l.pop_front();
        if l.is_empty() {
            m.remove(&k);
        }
    }
}
/// One function over a window.
pub struct Slide<'d> {
    acc: &'d AccDef,
    pair: Option<Pair>,
    n: usize,
    /// No value will leave.
    grows: bool,
    s: State,
    /// The values in the window that have to be known when they leave.
    all: VecDeque<V<'static>>,
    came: u64,
    gone: u64,
}
impl<'d> Slide<'d> {
    pub fn new(acc: &'d AccDef, pair: Option<Pair>, grows: bool) -> Res<Slide<'d>> {
        let s = match (pair, acc.op) {
            (Some(Pair::Covariance { .. }), _) => State::Together(Box::new(Together::ZERO)),
            (Some(Pair::Integral { .. }), _) => State::Area(Moving::ZERO, 0),
            (_, Op::Sum | Op::Avg) => State::Sum(Moving::ZERO, 0),
            (_, Op::DevPop | Op::DevSamp) => State::Dev(Dev::ZERO),
            (_, Op::Min | Op::Max) => State::Peak(VecDeque::new()),
            (_, Op::AddToSet | Op::SetUnion) => State::Same(BTreeMap::new()),
            (_, Op::MinN | Op::MaxN | Op::Top | Op::TopN | Op::Bottom | Op::BottomN) => State::Order(BTreeMap::new(), VecDeque::new()),
            (_, Op::Median | Op::Percentile) => State::Sorted(Sorted::default()),
            _ => State::All,
        };
        Ok(Slide { acc, pair, grows, n: acc.limit(&V::null())?, s, all: VecDeque::new(), came: 0, gone: 0 })
    }
    /// Takes in the next value. Gives how much more memory that holds.
    pub fn add(&mut self, v: V, doc: &[u8]) -> Res<isize> {
        let v = v.owned();
        let at = self.came;
        self.came += 1;
        match &mut self.s {
            State::Peak(_) => return Ok(self.climb(v, at)),
            State::Order(l, keys) => {
                let k = self.acc.key(&v, doc)?;
                let grew = k.as_ref().map_or(EACH, |k| 2 * k.len() as isize + EACH + size(&v));
                if let Some(k) = &k {
                    l.insert((k.clone(), at), self.acc.output(v));
                }
                keys.push_back(k);
                return Ok(grew);
            }
            State::Area(s, odd) => {
                *odd += nan(&v) as u64;
                if let Some(a) = self.all.back().and_then(|a| strip(a, &v)) {
                    s.change(&a.el(), true);
                }
            }
            State::All if self.acc.op == Op::Concat => drop(self.acc.items(&v)?),
            _ => self.change(&v, true)?,
        }
        let grew = self.held(&v);
        self.all.push_back(v);
        Ok(grew)
    }
    /// Takes out the value that came first.
    pub fn remove(&mut self) -> Res<isize> {
        let at = self.gone;
        self.gone += 1;
        match &mut self.s {
            State::Peak(q) => return Ok(if q.front().is_some_and(|x| x.1 == at) { -q.pop_front().map_or(0, |x| size(&x.0)) } else { 0 }),
            State::Order(l, keys) => {
                let Some(Some(k)) = keys.pop_front() else { return Ok(-EACH) };
                let len = 2 * k.len() as isize;
                return Ok(-l.remove(&(k, at)).map_or(0, |v| len + EACH + size(&v)));
            }
            _ => {}
        }
        let Some(v) = self.all.pop_front() else { return Ok(0) };
        if let State::Area(s, odd) = &mut self.s {
            *odd -= nan(&v) as u64;
            if let Some(a) = self.all.front().and_then(|b| strip(&v, b)) {
                s.change(&a.el(), false);
            }
        }
        self.change(&v, false)?;
        Ok(-self.held(&v))
    }
    fn held(&self, v: &V) -> isize {
        size(v) * if matches!(self.s, State::Same(_)) { 3 } else { 1 }
    }
    /// A new value for $min and $max: those it beats can never be the answer again.
    fn climb(&mut self, v: V<'static>, at: u64) -> isize {
        let State::Peak(q) = &mut self.s else { return 0 };
        if v.is_nullish() {
            return 0;
        }
        let min = self.acc.op == Op::Min;
        // of equal ones the first is the lowest and the last the highest, unless the window only grows
        let beats = |x: &V| match v.el().cmp(&x.el()) {
            Ordering::Less => min,
            Ordering::Greater => !min,
            Ordering::Equal => !min && !self.grows,
        };
        let mut grew = size(&v);
        while q.back().is_some_and(|x| beats(&x.0)) {
            grew -= q.pop_back().map_or(0, |x| size(&x.0));
        }
        q.push_back((v, at));
        grew
    }
    /// Counts a value in or out where that does not depend on its neighbours.
    fn change(&mut self, v: &V, add: bool) -> Res<()> {
        let e = v.el();
        match &mut self.s {
            State::Sum(s, n) => {
                if s.change(&e, add) {
                    *n = if add { *n + 1 } else { *n - 1 };
                }
            }
            State::Dev(s) => s.change(&e, add),
            State::Together(s) => {
                if let Some((x, y)) = pair(v).filter(|p| p.0.is_num() && p.1.is_num()) {
                    s.change(&x, &y, add);
                }
            }
            State::Sorted(s) if e.is_num() && !e.as_f64().is_nan() => {
                if add {
                    s.insert(e.as_f64());
                } else {
                    s.remove(e.as_f64());
                }
            }
            State::Same(m) => {
                let mut one = |x: El| same(m, &x, add);
                match self.acc.op {
                    Op::SetUnion => self.acc.items(v)?.for_each(one),
                    _ if v.t == MISSING => {}
                    _ => one(e),
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub fn value(&mut self) -> V<'static> {
        let acc = self.acc;
        if let State::Dev(s) = &mut self.s {
            return s.value(acc.op == Op::DevSamp);
        }
        match &self.s {
            State::Sum(s, n) => {
                if acc.op == Op::Avg {
                    s.mean(*n)
                } else {
                    s.total()
                }
            }
            State::Dev(_) => V::null(),
            State::Together(s) => {
                let sample = self.pair == Some(Pair::Covariance { sample: true });
                match s.n.saturating_sub(sample as u64) {
                    0 => V::null(),
                    _ if s.n == 1 => V::f64(0.0),
                    _ if s.odd.odd() => {
                        let v = s.odd.total();
                        if s.both.total().t == DEC { V::dec(v.el().as_dec()) } else { v }
                    }
                    n => ratio(&s.both.total(), n as f64),
                }
            }
            State::Area(_, 1..) => V::f64(f64::NAN),
            State::Area(s, _) => self.area(s),
            State::Peak(q) => q.front().map_or(V::null(), |x| x.0.clone()),
            State::Same(m) => V::array(m.values().filter_map(|l| l.front().map(|v| V::of(v.el())))),
            State::Order(l, _) if matches!(acc.op, Op::MaxN) => acc.some(l.values().rev().take(self.n)),
            State::Order(l, _) if matches!(acc.op, Op::Bottom | Op::BottomN) => acc.some(l.values().skip(l.len().saturating_sub(self.n))),
            State::Order(l, _) => acc.some(l.values().take(self.n)),
            State::Sorted(s) => acc.fractions(s.at(&acc.ps)),
            State::All => {
                let all = self.all.iter().map(|v| V::of(v.el()));
                match acc.op {
                    Op::FirstN => V::array(all.take(self.n)),
                    Op::LastN => V::array(all.skip(self.all.len().saturating_sub(self.n))),
                    Op::Concat => V::array(self.all.iter().flat_map(|v| v.el().items()).map(V::of)),
                    _ => V::array(all.filter(|v| v.t != MISSING)),
                }
            }
        }
    }
    fn area(&self, s: &Moving) -> V<'static> {
        if self.all.is_empty() {
            return V::null();
        }
        let v = s.total();
        match self.pair {
            Some(Pair::Integral { unit: Some(ms) }) if v.t == DEC => V::dec(v.el().as_dec().div(Dec::int(ms))),
            Some(Pair::Integral { unit: Some(ms) }) => ratio(&v, ms as f64),
            _ => v,
        }
    }
}
