//! Running $setWindowFields: functions over the rows around each row of a sorted partition.
use crate::language::{acc::{AccDef, Op, St}, expr::{Ctx, Ex, SortSpec, add, multiply, subtract}, meta, rewrite::made};
use crate::pipeline::{docs::order_key, env::Env, spool::Spool, stage::{Sink, Step}, stages::slide::{Pair, Slide, pair}, stages::window_parse::{Bound, Fun, Rows, Win, array_partition}};
use crate::types::{bson::*, date::{self, Unit}, dec::Dec, zone::Zone};
use crate::storage::runs::{Row, group_share};
use crate::base::{err::*, work::{self, Mem}};
use std::cell::Cell;
use std::cmp::Ordering;

#[derive(Clone)]
pub struct Window {
    pub(in crate::pipeline) by: Ex,
    pub(in crate::pipeline) sort: SortSpec,
    pub(in crate::pipeline) out: Vec<Win>,
    /// All documents by partition and order, as each may count for any other of its partition.
    docs: Spool,
}
impl Window {
    pub(super) fn new(by: Ex, sort: SortSpec, out: Vec<Win>) -> Window {
        Window { by, sort, out, docs: Spool::new(group_share()) }
    }
}
/// The key of a document is that of its partition, that of the order in it, and in the last bytes how long the first one is.
const LAST: usize = 4;
fn partition(key: &[u8]) -> usize {
    key.last_chunk::<LAST>().map_or(0, |n| u32::from_be_bytes(*n) as usize)
}
fn order<'d>(r: &Row<'d>) -> &'d [u8] {
    let k = r.key();
    &k[partition(k)..k.len() - LAST]
}
impl Step for Window {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.by.bind(vars);
        self.out.iter_mut().for_each(|w| w.bind(vars));
    }
    fn spills(&self) -> bool {
        true
    }
    fn full(&self, mem: &mut Mem) -> bool {
        self.docs.full(mem)
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let mut k = vec![];
        let v = self.by.eval(&Ctx::new(doc))?;
        match v.t {
            ARRAY => return array_partition(),
            MISSING => encode(&V::null().el(), &mut k),
            _ => encode(&v.el(), &mut k),
        }
        let n = k.len() as u32;
        order_key(doc, &self.sort, &mut k)?;
        k.extend_from_slice(&n.to_be_bytes());
        work::spend(doc.len() / 64 + 1)?;
        self.docs.add(&k, doc, meta::keep, mem)?;
        self.docs.relieve(mem, env)?;
        Ok(true)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let docs = std::mem::replace(&mut self.docs, Spool::new(group_share()));
        let decs: Vec<Cell<bool>> = self.out.iter().map(|_| Cell::new(false)).collect();
        // MongoDB sorts only when there is something to sort by
        let sorted = !self.sort.is_empty() || !matches!(self.by, Ex::Const(_));
        docs.parts(sorted, partition, mem, env, &mut |rows, env| windows(rows, &self.out, &decs, sink, env))
    }
}
/// Gives the documents of a partition with what the functions make of them.
fn windows(rows: &[Row], out: &[Win], decs: &[Cell<bool>], sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
    let p = Part { rows };
    let mut runs = out.iter().zip(decs).map(|(w, d)| Run::new(w, &p, d)).collect::<Res<Vec<_>>>()?;
    for i in 0..rows.len() {
        let mut d = p.doc(i).to_vec();
        for r in &mut runs {
            work::spend(1)?;
            let v = r.next(i)?;
            let v = if v.t == MISSING { V::null() } else { v };
            let mut o = Vec::with_capacity(d.len() + v.b.len() + r.w.to.s.len() + 16);
            put(&El { t: DOC, key: b"", v: &d }, &r.w.to.segs, &v.el(), &mut o);
            d = o;
        }
        made(&d)?;
        if !meta::give(p.held(i), |_| sink(&d, env))? {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Writes a document or array with a value set at a path, in all documents of an array on the way.
fn put(e: &El, segs: &[Box<[u8]>], v: &El, o: &mut Vec<u8>) {
    let Some((s, rest)) = segs.split_first() else { return o.extend_from_slice(v.v) };
    let below = |x: &El, key: &[u8], o: &mut Vec<u8>| {
        o.raw(
            if rest.is_empty() {
                v.t
            } else if x.t == ARRAY {
                ARRAY
            } else {
                DOC
            },
            key,
            &[],
        );
        put(x, rest, v, o);
    };
    let a = o.begin();
    if e.t == ARRAY {
        for x in iter(e.v) {
            o.raw(if x.t == ARRAY { ARRAY } else { DOC }, x.key, &[]);
            put(&x, segs, v, o);
        }
        return o.end(a);
    }
    let mut new = true;
    for x in if e.t == DOC { iter(e.v) } else { iter(EMPTY) } {
        if *x.key == **s {
            new = false;
            below(&x, x.key, o);
        } else {
            o.el(&x);
        }
    }
    if new {
        below(&El::MISSING, s, o);
    }
    o.end(a);
}
/// Rows of one partition, in order.
struct Part<'d> {
    rows: &'d [Row<'d>],
}
impl<'d> Part<'d> {
    fn doc(&self, i: usize) -> &'d [u8] {
        let d = self.held(i);
        &d[..rd32(d) as usize]
    }
    /// The same with what is known of it.
    fn held(&self, i: usize) -> &'d [u8] {
        self.rows[i].doc()
    }
    fn eval(&self, e: &'d Ex, i: usize) -> Res<V<'d>> {
        meta::give(self.held(i), |_| e.eval(&Ctx::new(self.doc(i))))
    }
}
/// What a function remembers between rows.
enum State<'d> {
    None,
    /// The rows so far, and their result as long as no other is added.
    Grow(St, Option<V<'static>>),
    Slide(Box<Slide<'d>>),
    /// The lowest and highest values.
    Ends(Box<(Slide<'d>, Slide<'d>)>),
    Rank(i64, i64),
    /// The average, and whether there was a decimal: in this or, as MongoDB has it, an earlier partition.
    Moving(Option<Dec>, &'d Cell<bool>),
    Last(V<'d>),
    /// The last known point and the next one.
    Line(Option<[V<'d>; 2]>, Option<(usize, [V<'d>; 2])>),
}
struct Run<'d> {
    w: &'d Win,
    p: &'d Part<'d>,
    s: State<'d>,
    /// The window: rows from the first to before the second.
    lo: usize,
    hi: usize,
    /// How many rows have been in it, or have been looked at because they never will be.
    seen: usize,
    mem: Mem,
}
/// Finds what $minMaxScaler needs.
static LOW: std::sync::LazyLock<[AccDef; 2]> = std::sync::LazyLock::new(|| [Op::Min, Op::Max].map(|op| AccDef::new("", op, Ex::Const(V::null()))));

impl<'d> Run<'d> {
    fn new(w: &'d Win, p: &'d Part<'d>, decs: &'d Cell<bool>) -> Res<Run<'d>> {
        Ok(Run { w, p, s: Run::start(w, Some(decs))?, lo: 0, hi: 0, seen: 0, mem: Mem::default() })
    }
    /// What it remembers of an empty window.
    fn start(w: &'d Win, decs: Option<&'d Cell<bool>>) -> Res<State<'d>> {
        Ok(match w.fun {
            Fun::Acc if w.grows() => State::Grow(w.acc.start(&V::null()), None),
            Fun::Acc => State::Slide(Box::new(Slide::new(&w.acc, None, false)?)),
            Fun::Pair(k) => State::Slide(Box::new(Slide::new(&w.acc, Some(k), w.grows())?)),
            Fun::Scale(..) => State::Ends(Box::new((Slide::new(&LOW[0], None, w.grows())?, Slide::new(&LOW[1], None, w.grows())?))),
            Fun::Rank | Fun::DenseRank => State::Rank(0, 0),
            Fun::Moving(_) => decs.map_or(State::None, |d| State::Moving(None, d)),
            Fun::Keep => State::Last(V::null()),
            Fun::Fill => State::Line(None, None),
            Fun::Number | Fun::Shift(..) | Fun::Edge { .. } | Fun::Derivative(_) => State::None,
        })
    }
    /// The result for row i; called for all rows in turn.
    fn next(&mut self, i: usize) -> Res<V<'d>> {
        let (w, p) = (self.w, self.p);
        match (&w.fun, &mut self.s) {
            (Fun::Number, _) => return Ok(V::int(i as i64 + 1)),
            (Fun::Rank | Fun::DenseRank, State::Rank(rank, dense)) => {
                if i == 0 || order(&p.rows[i]) != order(&p.rows[i - 1]) {
                    *rank = i as i64 + 1;
                    *dense += 1;
                }
                return Ok(V::int(if matches!(w.fun, Fun::Rank) { *rank } else { *dense }));
            }
            (Fun::Shift(by, default), _) => {
                let at = usize::try_from(i as i64 + by).ok().filter(|j| *j < p.rows.len());
                let v = at.map_or(Ok(V::missing()), |j| p.eval(&w.acc.arg, j))?;
                return Ok(if v.t == MISSING { default.clone() } else { v });
            }
            (Fun::Moving(a), State::Moving(cur, dec)) => return moving(&p.eval(&w.acc.arg, i)?, *a, cur, dec),
            (Fun::Keep, State::Last(last)) => {
                let v = p.eval(&w.acc.arg, i)?;
                if !v.is_nullish() {
                    *last = v;
                }
                return Ok(last.clone());
            }
            (Fun::Fill, _) => return self.fill(i),
            _ => {}
        }
        let (lo, hi) = self.bounds(i)?;
        self.go(lo, hi)?;
        if i + 1 == self.p.rows.len() && matches!(self.s, State::Slide(_)) {
            self.pass(i + 1)?;
        }
        self.value(i)
    }
    /// The first row of the window for row i, and the one after its last.
    fn bounds(&self, i: usize) -> Res<(usize, usize)> {
        let (w, n) = (self.w, self.p.rows.len());
        let at = |x: i64| (i as i64).saturating_add(x).clamp(0, n as i64) as usize;
        let Some(r) = &w.range else {
            let Rows::Docs(lo, hi) = w.rows else { return Ok((0, n)) };
            let hi = hi.map_or(n, |h| at(h + 1));
            return Ok((lo.map_or(0, at).min(hi), hi));
        };
        let x = self.p.eval(&w.key, i)?;
        match (r.unit, x.t) {
            (None, DATE) => return err(5429413, "Invalid range: For windows that involve date or time ranges, a unit must be provided."),
            (None, _) if !x.el().is_num() => return err(5429414, format!("Invalid range: Expected the sortBy field to be a number, but it was {}", type_name(x.t))),
            (Some(_), t) if t != DATE => return err(5429513, format!("Invalid range: Expected the sortBy field to be a Date, but it was {}", type_name(t))),
            _ => {}
        }
        let end = |by: &V| match r.unit {
            Some(u) => Res::Ok(V::date(date::add(x.el().millis(), u, by.el().as_i64().unwrap_or(0), &Zone::Utc)?)),
            None => Ok(add(&x.el(), &by.el())),
        };
        // Both ends only move on, but for one thing: the 30th and the 31st are the same day a month later, or not even that, so what is
        // earlier then can belong to a later row.
        let months = matches!(r.unit, Some(Unit::Month | Unit::Quarter | Unit::Year));
        let skip = |mut at: usize, to: &V, past: Ordering| {
            while months && at > 0 {
                let y = self.p.eval(&w.key, at - 1)?;
                let c = y.el().cmp(&to.el());
                if c == Ordering::Less || c == past {
                    break;
                }
                at -= 1;
                work::spend(1)?;
            }
            while at < n {
                let y = self.p.eval(&w.key, at)?;
                let c = y.el().cmp(&to.el());
                if c != Ordering::Less && c != past {
                    break;
                }
                at += 1;
                work::spend(1)?;
            }
            Res::Ok(at)
        };
        let hi = match &r.hi {
            Bound::Open => n,
            Bound::Current => i + 1,
            Bound::By(h) => skip(self.hi, &end(h)?, Ordering::Equal)?,
        };
        let lo = match &r.lo {
            Bound::Open => 0,
            Bound::Current => i,
            Bound::By(l) => skip(self.lo, &end(l)?, Ordering::Less)?,
        };
        Ok((lo.min(hi), hi))
    }
    /// Moves the window. New rows come in before the old ones go, which can be seen in the last digit of a sum.
    fn go(&mut self, lo: usize, hi: usize) -> Res<()> {
        let (w, p) = (self.w, self.p);
        let arg = |i: usize| {
            let v = p.eval(&w.acc.arg, i)?;
            w.check(&v)?;
            Res::Ok(v)
        };
        // nothing comes back in at the front or goes out at the end
        if lo < hi && self.lo < self.hi && (lo < self.lo || hi < self.hi) {
            self.s = Run::start(w, None)?;
            self.mem = Mem::default();
            self.hi = self.lo;
        }
        if self.lo == self.hi {
            (self.lo, self.hi) = (lo, lo); // otherwise rows that are skipped come in and go again
        }
        // nor do they when nothing is left in the end
        let come = if lo < hi { self.hi..hi } else { 0..0 };
        // MongoDB works out the values of all rows that the window has passed, and finds the errors in them
        if matches!(self.s, State::Slide(_)) {
            self.pass(if lo < hi { lo } else { 0 })?;
            self.seen = self.seen.max(come.end);
        }
        let go = self.lo..if lo < hi { lo } else { self.hi };
        for i in come {
            work::spend(1)?;
            let grew = match &mut self.s {
                State::Grow(st, last) => {
                    *last = None;
                    meta::give(p.held(i), |d| w.acc.add(st, &Ctx::new(d), d))?
                }
                // what it sorts by can be a text score
                State::Slide(s) => {
                    let v = arg(i)?;
                    meta::give(p.held(i), |d| s.add(v, d))?
                }
                State::Ends(e) => {
                    let v = arg(i)?;
                    e.0.add(v.clone(), EMPTY)? + e.1.add(v, EMPTY)?
                }
                _ => 0,
            };
            self.mem.grow(grew)?;
        }
        for _ in go {
            work::spend(1)?;
            let grew = match &mut self.s {
                State::Slide(s) => s.remove()?,
                State::Ends(e) => e.0.remove()? + e.1.remove()?,
                _ => 0,
            };
            self.mem.grow(grew)?;
        }
        (self.lo, self.hi) = (lo, hi);
        Ok(())
    }
    /// Works out the values of the rows up to this one that have not been in the window.
    fn pass(&mut self, until: usize) -> Res<()> {
        if matches!(self.w.acc.arg, Ex::Const(_) | Ex::Path(..)) {
            // nothing can go wrong in these
            return Ok(());
        }
        while self.seen < until {
            work::spend(1)?;
            self.p.eval(&self.w.acc.arg, self.seen)?;
            self.seen += 1;
        }
        Ok(())
    }
    fn value(&mut self, i: usize) -> Res<V<'d>> {
        let (w, p) = (self.w, self.p);
        let v = match (&w.fun, &mut self.s) {
            (Fun::Edge { last }, _) if self.lo < self.hi => p.eval(&w.acc.arg, if *last { self.hi - 1 } else { self.lo })?,
            (Fun::Derivative(unit), _) if self.lo < self.hi => {
                let ends = [self.lo, self.hi - 1].map(|i| p.eval(&w.acc.arg, i));
                let [a, b] = ends;
                slope(&a?, &b?, *unit)?
            }
            (_, State::Grow(st, last)) => match last {
                Some(v) => v.clone(),
                None => last.insert(w.acc.finish(st)?).clone(),
            },
            (_, State::Slide(s)) => s.value(),
            (Fun::Scale(min, max), State::Ends(e)) => {
                let (lo, hi, v) = (e.0.value(), e.1.value(), p.eval(&w.acc.arg, i)?);
                scalable(&v, 10487000)?;
                if !lo.el().is_num() || !hi.el().is_num() {
                    return err(9522903, "min_max_scaler::MinAndMax must be provided with numeric Value types upon construction");
                }
                if lo.el().cmp(&hi.el()).is_eq() {
                    return Ok(min.clone());
                }
                // numbers of two types can differ and still have nothing between them
                let width = subtract(&hi.el(), &lo.el());
                if width.el().as_f64() == 0.0 {
                    return bad("can't $divide by zero");
                }
                let part = divide(&subtract(&v.el(), &lo.el()), &width);
                add(&multiply(&part.el(), &subtract(&max.el(), &min.el()).el()).el(), &min.el())
            }
            _ => V::null(),
        };
        work::spend(v.b.len() / 16)?;
        work::large(v.b.len())?;
        Ok(v)
    }
    /// The value of a row, or the one on the line between its known neighbours.
    fn fill(&mut self, i: usize) -> Res<V<'d>> {
        let (w, p) = (self.w, self.p);
        let State::Line(left, right) = &mut self.s else { return Ok(V::null()) };
        let y = p.eval(&w.acc.arg, i)?;
        let place = |i| {
            let x = p.eval(&w.key, i)?;
            let ok = x.el().is_num() || x.t == DATE;
            if ok { Ok(x) } else { err(TYPE, format!("Value of the sortBy field must be numeric or a date, but found {}", type_name(x.t))) }
        };
        let x = place(i)?;
        if !y.is_nullish() && !y.el().is_num() {
            return err(TYPE, format!("Value to be filled must be numeric or nullish, but found {}", type_name(y.t)));
        }
        if i > 0 {
            let before = p.eval(&w.key, i - 1)?;
            if before.el().cmp(&x.el()).is_eq() {
                return err(6050106, "There can be no repeated values in the sort field in the same partition");
            }
            if (before.t == DATE) != (x.t == DATE) {
                return err(TYPE, format!("Conflicting sort value types, previously received type {}, but found {}", type_name(before.t), type_name(x.t)));
            }
        }
        if !y.is_nullish() {
            *left = Some([x, y.clone()]);
            return Ok(y);
        }
        let Some([x1, y1]) = left else { return Ok(V::null()) };
        if right.as_ref().is_none_or(|r| r.0 < i) {
            let mut next = (p.rows.len(), [V::null(), V::null()]);
            for j in i + 1..p.rows.len() {
                work::spend(1)?;
                let y = p.eval(&w.acc.arg, j)?;
                if !y.is_nullish() {
                    next = (j, [place(j)?, y]);
                    break;
                }
            }
            *right = Some(next);
        }
        let Some((_, [x2, y2])) = right.as_ref().filter(|r| r.0 < p.rows.len()) else { return Ok(V::null()) };
        if x2.el().cmp(&x1.el()).is_eq() {
            return err(6050106, "There can be no repeated values in the sort field in the same partition");
        }
        let rise = divide(&minus(y2, y1)?, &minus(x2, x1)?);
        Ok(add(&y1.el(), &multiply(&minus(&x, x1)?.el(), &rise.el()).el()))
    }
}
impl Win {
    /// Refuses values that a function does not take.
    fn check(&self, v: &V) -> Res<()> {
        match self.fun {
            Fun::Scale(..) if self.grows() => scalable(v, if self.range.is_some() { 10487004 } else { 10487001 }),
            Fun::Pair(Pair::Integral { unit }) => {
                let Some((x, y)) = pair(v) else { return Ok(()) };
                match (x.t, unit) {
                    (DATE, _) | (I32 | I64 | DOUBLE | DEC, _) if !y.is_num() => {
                        err(5423900, "The input value of $integral window function must be a vector of 2 value, the first value must be numeric or date type and the second must be numeric.")
                    }
                    (DATE, None) => err(5423902, "$integral (with no 'unit') expects the sortBy field to be numeric"),
                    (I32 | I64 | DOUBLE | DEC, Some(_)) => err(5423901, "$integral with 'unit' expects the sortBy field to be a Date"),
                    (DATE | I32 | I64 | DOUBLE | DEC, _) => Ok(()),
                    _ => err(5423900, "The input value of $integral window function must be a vector of 2 value, the first value must be numeric or date type and the second must be numeric."),
                }
            }
            _ => Ok(()),
        }
    }
}
/// $minMaxScaler takes only numbers.
fn scalable(v: &V, code: i32) -> Res<()> {
    if v.el().is_num() { Ok(()) } else { err(code, format!("'input' argument to $minMaxScaler must evaluate to a numeric type, got: {}", type_name(v.t))) }
}
/// One step of $expMovingAvg, which counts in decimals. The answer is a double until a decimal comes.
fn moving(v: &V, a: Dec, cur: &mut Option<Dec>, dec: &Cell<bool>) -> Res<V<'static>> {
    let e = v.el();
    if e.is_num() {
        dec.set(dec.get() || e.t == DEC);
        *cur = Some(match cur {
            None => e.as_dec(),
            Some(c) => e.as_dec().mul(a).add(c.mul(Dec::int(1).sub(a))),
        });
    }
    Ok(match cur {
        None => V::null(),
        Some(c) if dec.get() => V::dec(*c),
        Some(c) => V::f64(c.to_f64()),
    })
}
/// a - b as $subtract has it: also between dates.
fn minus(a: &V, b: &V) -> Res<V<'static>> {
    match (a.t, b.t) {
        (DATE, DATE) => Ok(V::i64(a.el().millis().wrapping_sub(b.el().millis()))),
        _ if a.el().is_num() && b.el().is_num() => Ok(subtract(&a.el(), &b.el())),
        _ => err(TYPE, format!("can't $subtract {} from {}", type_name(b.t), type_name(a.t))),
    }
}
/// The quotient of two numbers, the second not zero.
fn divide(a: &V, b: &V) -> V<'static> {
    let (a, b) = (a.el(), b.el());
    if a.t == DEC || b.t == DEC { V::dec(a.as_dec().div(b.as_dec())) } else { V::f64(a.as_f64() / b.as_f64()) }
}
/// $derivative between two points; null when they are at the same place.
fn slope(a: &V, b: &V, unit: Option<i64>) -> Res<V<'static>> {
    let (Some((x1, y1)), Some((x2, y2))) = (pair(a), pair(b)) else { return Ok(V::null()) };
    for x in [&x1, &x2] {
        match unit {
            Some(_) if x.t != DATE => return err(5624900, "$derivative with 'unit' expects the sortBy field to be a Date"),
            None if x.t == DATE => return err(5624901, "$derivative where the sortBy is a Date requires an 'unit'"),
            None if !x.is_num() => return err(5624902, "$derivative (with no 'unit') expects the sortBy field to be numeric"),
            _ => {}
        }
    }
    if y1.is_nullish() || y2.is_nullish() {
        return err(5624903, "$derivative input must not be null or missing");
    }
    let (dx, dy) = (minus(&V::of(x2), &V::of(x1))?, minus(&V::of(y2), &V::of(y1))?);
    if dx.el().as_f64() == 0.0 {
        return Ok(V::null());
    }
    let v = divide(&dy, &dx);
    Ok(unit.map_or(v.clone(), |ms| multiply(&v.el(), &V::i64(ms).el())))
}
