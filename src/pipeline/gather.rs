//! $group over columns (see `cols`): which group each record belongs to and what its accumulators take in, without a look at the
//! documents. What an expression makes of numbered values is worked out once for each combination of them. Everything is taken in
//! in the order of the documents, so the result is, to the last digit and in the same order, what these give one by one.
mod leaders;
mod calc;
mod crowd;
mod kinds;
mod pairs;

pub use leaders::{leaders, order};
pub use crowd::{Crowd, Then};
pub use pairs::Pairs;

use crate::base::{err::*, work::{self, Mem}};
use crate::language::{acc::{AccDef, Op, St}, expr::{Ctx, Ex}};
use crate::pipeline::{gather::{calc::{Calc, Lapse}, kinds::{Kinds, Memo, grain}}, groups::{self, Groups, Key}};
use crate::types::{bson::*, dec::Dec, sum::{Few, Sum}};
use crate::storage::cols::{Field, Order, Table};
use std::sync::Arc;

/// Records that are taken through at a time.
pub const BATCH: usize = 4096;
/// Combinations of numbered values up to which each has a place in a table. When there are more, the documents are read instead:
/// that way counts its memory and can go on on disk.
const SPACE: usize = if cfg!(feature = "tiny-segments") { 1 << 9 } else { 1 << 20 };
/// With more groups than this, or than a sixteenth of the documents, threads that share the reading of the documents are faster.
const MANY: usize = 1 << 17;
/// Bytes that what an expression makes of all combinations may take.
const ROOM: usize = 16 << 20;
/// Stands for a combination that was not met yet.
const NEW: u32 = u32::MAX;

/// The fields that a $group reads, if it can be done here. There may be none.
pub fn fields(key: &Key, accs: &[AccDef]) -> Option<Vec<String>> {
    let ex = match key {
        Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
    };
    let mut o = vec![];
    let ok = ex.steady() && key.deps(&mut o) && accs.iter().all(|a| a.op != Op::Js && a.sort.is_empty() && a.arg.steady() && a.deps(&mut o));
    o.sort();
    o.dedup();
    ok.then_some(o)
}
/// Is it something that columns are nearly sure to be faster for? Others may turn out to have too many different values on the way.
pub fn easy(key: &Key, accs: &[AccDef]) -> bool {
    fn plain(e: &Ex) -> bool {
        match e {
            Ex::Path(None, _) => true,
            Ex::Obj(v) => v.iter().all(|x| plain(&x.1)),
            Ex::Call(c) => grain(c).is_some() || matches!(c.name(), "$add" | "$multiply" | "$subtract" | "$dateDiff") && c.args.iter().all(plain),
            _ => e.constant().is_some(),
        }
    }
    let bands = matches!(key, Key::Bucket(Ex::Path(None, _), b, _) if b.iter().all(|b| matches!(b.t, I32 | I64 | DOUBLE | DATE)));
    (bands || !matches!(key, Key::Bucket(..))) && plain(key.ex()) && accs.iter().all(|a| plain(&a.arg))
}
fn named(e: &Ex) -> Vec<String> {
    let mut o = vec![];
    e.deps(&mut o);
    o.sort();
    o.dedup();
    o
}

/// Rows to go through: so many in a row from one on, or the ones listed.
#[derive(Clone, Copy)]
pub enum Rows<'a> {
    Span(usize, usize),
    List(&'a [u32]),
}
impl<'a> Rows<'a> {
    pub fn len(&self) -> usize {
        match self {
            Rows::Span(_, n) => *n,
            Rows::List(l) => l.len(),
        }
    }
    #[inline]
    pub(super) fn at(&self, i: usize) -> usize {
        match self {
            Rows::Span(from, _) => from + i,
            Rows::List(l) => l[i] as usize,
        }
    }
    /// Gives what a column has in these rows, next to what a list has for them.
    #[inline(always)]
    pub(super) fn with<T: Copy, G: Copy>(&self, v: &[T], g: &[G], mut f: impl FnMut(G, T)) {
        match self {
            Rows::Span(from, n) => g.iter().zip(&v[*from..from + n]).for_each(|(g, x)| f(*g, *x)),
            Rows::List(l) => g.iter().zip(*l).for_each(|(g, r)| f(*g, v[*r as usize])),
        }
    }
    /// What a column has in these rows, changed by `f`.
    #[inline(always)]
    pub(super) fn copy<T: Copy, U>(&self, v: &[T], out: &mut Vec<U>, mut f: impl FnMut(T) -> U) {
        out.clear();
        match self {
            Rows::Span(from, n) => out.extend(v[*from..from + n].iter().map(|x| f(*x))),
            Rows::List(l) => out.extend(l.iter().map(|r| f(v[*r as usize]))),
        }
    }
    pub(super) fn each(&self, f: impl FnMut(usize)) {
        match self {
            Rows::Span(from, n) => (*from..from + n).for_each(f),
            Rows::List(l) => l.iter().map(|r| *r as usize).for_each(f),
        }
    }
}

/// Where an accumulator gets its values from.
enum From<'a> {
    Fixed(&'a V<'static>),
    Field(Field<'a>),
    /// Worked out once for each combination.
    Table(Kinds<'a>),
    Calc(Calc<'a>),
    Lapse(Lapse<'a>),
    /// One of two whole numbers, as in a $sum that counts: what each code adds.
    Either(Arc<Small<'a>>),
}
impl<'a> From<'a> {
    /// None: it would have to be worked out for so many rows that this is best left to the threads that read the documents.
    fn new(a: &'a AccDef, s: Table<'a>, old: &mut Memo) -> Option<From<'a>> {
        if let Ex::Const(v) = &a.arg {
            return Some(From::Fixed(v));
        }
        if let Ex::Path(None, _) = &a.arg {
            return s.field(&named(&a.arg)[0]).map(From::Field);
        }
        if matches!(a.op, Op::Sum | Op::Avg)
            && let Some(x) = Small::either(&a.arg, s, old.nulls)
        {
            return Some(From::Either(Arc::new(x)));
        }
        let k = Kinds::new(&a.arg, s, std::mem::take(old), None)?;
        if matches!(a.op, Op::Sum | Op::Avg)
            && k.space() > BATCH
            && let Some((c, true)) = Calc::new(&a.arg, s)
        {
            return Some(From::Calc(c));
        }
        if matches!(a.op, Op::Sum | Op::Avg)
            && k.space() > BATCH
            && let Some(l) = Lapse::new(&a.arg, s)
        {
            return Some(From::Lapse(l));
        }
        (!k.many()).then_some(From::Table(k))
    }
    /// The bytes it takes. The numbers that a column's values stand for take up to 24 each.
    fn held(&self) -> usize {
        match self {
            From::Table(k) => k.size(),
            From::Field(f) => f.numbered().unwrap_or(0) * 24,
            From::Calc(c) => c.held(),
            From::Lapse(l) => l.from.held() + l.to.held(),
            From::Either(x) => x.held(),
            From::Fixed(_) => 0,
        }
    }
    /// The value of one row, of a column or of one for all.
    fn value(&self, row: u32) -> V<'_> {
        match self {
            From::Fixed(v) => V::of(v.el()),
            From::Field(f) => f.value(row as usize),
            _ => V::missing(),
        }
    }
}
/// Whole numbers whose sum is so small that their order doesn't matter: for each code what it adds, with a count of 1 above 40 bits
/// of longs; or the column itself.
enum Small<'a> {
    Codes(&'a [u16], Vec<[i64; 2]>),
    /// With what each row adds to the count.
    Whole(&'a [u64], i64),
}
const LONGS: u32 = 40;
impl<'a> Small<'a> {
    fn new(f: Field<'a>, rows: usize) -> Option<Small<'a>> {
        const MOST: f64 = (1u64 << 51) as f64;
        if rows as f64 * f.size() > MOST || rows >= 1 << (62 - LONGS) {
            return None;
        }
        if let Some((v, long)) = f.wholes() {
            return Some(Small::Whole(v, 1 + ((long as i64) << LONGS)));
        }
        let t = (0..f.numbered()?).map(|c| f.of_code(c)).map(|v| match v.t {
            I32 | I64 => Some([v.el().as_i64()?, 1 + (((v.t == I64) as i64) << LONGS)]),
            DOUBLE | DEC => None,
            _ => Some([0, 0]),
        });
        let t = t.collect::<Option<Vec<[i64; 2]>>>()?;
        Some(Small::Codes(f.codes()?, t))
    }
    fn held(&self) -> usize {
        if let Small::Codes(_, of) = self { of.len() * 16 } else { 0 }
    }
    /// A $cond that compares a field with a constant, and gives one of two whole numbers.
    fn either(e: &Ex, s: Table<'a>, nulls: bool) -> Option<Small<'a>> {
        let Ex::Call(c) = e else { return None };
        let [Ex::Compare(rel, two), Ex::Const(yes), Ex::Const(no)] = &c.args[..] else { return None };
        let (path, than, first) = match &**two {
            [p @ Ex::Path(None, _), Ex::Const(v)] => (p, v, true),
            [Ex::Const(v), p @ Ex::Path(None, _)] => (p, v, false),
            _ => return None,
        };
        let adds = |v: &V| match v.t {
            I32 | I64 => v.el().as_i64().filter(|x| x.unsigned_abs() < 1 << 16).map(|x| [x, 1 + (((v.t == I64) as i64) << LONGS)]),
            _ => None,
        };
        let (yes, no) = (adds(yes)?, adds(no)?);
        if c.name() != "$cond" || s.rows() >= 1 << (62 - LONGS) {
            return None;
        }
        let f = s.field(named(path).first()?)?;
        let of = |c| {
            let v = f.of_code(c);
            let v = if nulls && v.t == MISSING { V::null() } else { v };
            let (x, y) = if first { (v.el(), than.el()) } else { (than.el(), v.el()) };
            if rel.holds(x.cmp(&y)) { yes } else { no }
        };
        Some(Small::Codes(f.codes()?, (0..f.numbered()?).map(of).collect()))
    }
    #[inline(never)]
    fn add(&self, rows: Rows, gs: &[u32], t: &mut [[i64; 2]]) {
        match self {
            Small::Codes(c, of) => {
                let of = &of[..];
                rows.with(c, gs, |g, c| {
                    let (t, x) = (&mut t[g as usize], of[c as usize]);
                    *t = [t[0] + x[0], t[1] + x[1]];
                });
            }
            Small::Whole(v, n) => rows.with(v, gs, |g, x| {
                let t = &mut t[g as usize];
                *t = [t[0] + x as i64, t[1] + *n];
            }),
        }
    }
}
/// Decimals that add up without losing a digit, so that their order doesn't matter: the numbers of the values, and what each adds.
struct Decimals<'a> {
    codes: &'a [u16],
    of: Arc<Worth>,
}
/// What the numbers of a column's values are worth. It takes a while to work out, and is kept from one part of the rows to the next.
struct Worth {
    /// Which column that was, how many values it had, and for how many rows.
    was: (u64, usize, usize),
    of: Vec<Exact>,
    least: i32,
}
/// So many decimals, in units of the least digit that any has, and the least exponent among them.
#[derive(Clone, Copy)]
struct Exact {
    sum: i64,
    n: u32,
    exp: i32,
}
impl Exact {
    const ZERO: Exact = Exact { sum: 0, n: 0, exp: i32::MAX };
}
impl<'a> Decimals<'a> {
    fn new(f: Field<'a>, rows: usize, kept: &mut Option<Arc<Worth>>) -> Option<Decimals<'a>> {
        let codes = f.codes()?;
        let was = (f.id(), f.numbered()?, rows.next_power_of_two());
        let of = match kept.take().filter(|k| k.was == was) {
            Some(k) => k,
            None => Arc::new(Worth::new(f, was)?),
        };
        *kept = Some(of.clone());
        Some(Decimals { codes, of })
    }
    #[inline(never)]
    fn add(&self, rows: Rows, gs: &[u32], t: &mut [Exact]) {
        let of = &self.of.of[..];
        rows.with(self.codes, gs, |g, c| {
            let (t, x) = (&mut t[g as usize], of[c as usize]);
            *t = Exact { sum: t.sum + x.sum, n: t.n + x.n, exp: t.exp.min(x.exp) };
        });
    }
}
impl Worth {
    fn new(f: Field, was: (u64, usize, usize)) -> Option<Worth> {
        let one = |c| {
            let v = f.of_code(c);
            match v.t {
                DEC => if let Dec::Num { neg, coef, exp } = v.el().as_dec() { Some(Some((neg, coef, exp))) } else { None },
                I32 | I64 | DOUBLE => None,
                _ => Some(None),
            }
        };
        let all = (0..was.1).map(one).collect::<Option<Vec<_>>>()?;
        let least = all.iter().flatten().map(|x| x.2).min()?;
        let most = (1u128 << 62) / was.2 as u128;
        let one = |x: &Option<(bool, u128, i32)>| {
            let Some((neg, coef, exp)) = *x else { return Some(Exact::ZERO) };
            let size = if exp == least { coef } else { coef.checked_mul(10u128.checked_pow((exp - least) as u32)?)? };
            let sum = size as i64;
            (size <= most).then_some(Exact { sum: if neg { -sum } else { sum }, n: 1, exp })
        };
        let of = all.iter().map(one).collect::<Option<Vec<_>>>()?;
        (was.2 <= 1 << 31).then_some(Worth { was, of, least })
    }
}
/// What the groups have of an accumulator, while it is kept beside them.
enum Beside<'a> {
    No,
    Sums(Vec<Sum>),
    /// How often a fixed whole number was added.
    Times,
    Small(Arc<Small<'a>>, Vec<[i64; 2]>),
    Exact(Decimals<'a>, Vec<Exact>),
    Last,
    First(Vec<u32>),
    /// The row with the least or greatest value, in numbers that have the same order.
    Reals(&'a [u64], Vec<(f64, u32)>),
    Wholes(&'a [u64], Vec<(i64, u32)>),
    Ranks(&'a [u16], Arc<Order>, Vec<(i64, u32)>),
}
// The loops over rows are functions of their own, and get slices: inside of `Taker::column` there are not enough registers for them, and
// where the values and the length of a `Vec` lie is read again for every row. A $group with five accumulators took 13% more instructions so.

/// Brings the least or greatest up to date.
#[inline(never)]
fn best<T: Copy>(rows: Rows, v: &[T], gs: &[u32], top: &mut [(f64, u32)], of: impl Fn(T) -> f64, better: impl Fn(f64, f64) -> bool) {
    let mut i = 0;
    rows.with(v, gs, |g, x| {
        let (x, t) = (of(x), &mut top[g as usize]);
        if t.1 == NEW || better(x, t.0) {
            *t = (x, rows.at(i) as u32);
        }
        i += 1;
    });
}
#[inline(never)]
fn best_whole<T: Copy>(rows: Rows, v: &[T], gs: &[u32], top: &mut [(i64, u32)], of: impl Fn(T) -> i64) {
    let mut i = 0;
    rows.with(v, gs, |g, x| {
        let (x, t) = (of(x), &mut top[g as usize]);
        if x > t.0 || t.1 == NEW {
            *t = (x, rows.at(i) as u32);
        }
        i += 1;
    });
}
/// What a $group keeps from one call of `group` to the next.
#[derive(Default)]
pub struct Way {
    key: Memo,
    args: Vec<Memo>,
    /// How many rows it has seen.
    pub rows: usize,
    /// The bytes of what it keeps. The groups have not grown by them.
    pub held: usize,
    /// Of each accumulator that sums up, the sums of all groups, and how many rows these got.
    sums: Vec<Option<Vec<Sum>>>,
    worth: Vec<Option<Arc<Worth>>>,
    count: Vec<Count>,
}
impl Way {
    /// `nulls`: a missing field is to count as null.
    pub fn new(nulls: bool) -> Way {
        Way { key: Memo::new(nulls), ..Way::default() }
    }
    /// Gives the groups what was kept for them, and says by how many bytes they grew.
    pub fn end(&mut self, accs: &[AccDef], g: &mut Groups) -> isize {
        let mut grew = 0;
        for ((k, a), t) in accs.iter().enumerate().zip(self.sums.drain(..)) {
            if let Some(t) = t {
                grew += put(&mut g.list, k, t);
            } else if matches!((a.op, &a.arg), (Op::Sum | Op::Avg, Ex::Const(v)) if matches!(v.t, I32 | I64)) {
                times(&mut g.list, k, a, &self.count);
            }
        }
        grew
    }
}
/// How many rows a group got, and the last of them.
#[derive(Clone, Copy, Default)]
struct Count {
    n: u64,
    last: u32,
}
/// Gives the groups sums that were kept for them, which began with those they have. Says by how many bytes they grew.
fn put(l: &mut [groups::Group], k: usize, sums: Vec<Sum>) -> isize {
    let mut grew = 0;
    for (g, n) in l.iter_mut().zip(sums) {
        if let St::Sum(s) = &mut g.st[k] {
            grew += n.held() as isize - s.held() as isize;
            *s = n;
        }
    }
    grew
}
/// Adds up a number that is the same for every row.
fn times(l: &mut [groups::Group], k: usize, a: &AccDef, count: &[Count]) {
    let Ex::Const(v) = &a.arg else { return };
    let x = v.el().as_i64().unwrap_or(0);
    for (g, c) in l.iter_mut().zip(count).filter(|x| x.1.n > 0) {
        if let St::Sum(s) = &mut g.st[k] {
            s.add_times(x, v.t == I64, c.n);
        }
    }
}
/// What one accumulator takes in.
struct Column<'a> {
    acc: &'a AccDef,
    from: From<'a>,
    beside: Beside<'a>,
    /// The numbers behind the values of a column that numbers them: the type, and the number as a double or as a whole one.
    table: Option<Vec<(u8, f64, i64)>>,
}
impl<'a> Column<'a> {
    /// `sums`: those of the groups so far, if they were kept beside them. They stay there if they can't go on in this column. `crowd`: there
    /// may be very many groups.
    fn new(acc: &'a AccDef, from: From<'a>, rows: usize, (sums, worth): (&mut Option<Vec<Sum>>, &mut Option<Arc<Worth>>), crowd: bool) -> Column<'a> {
        let beside = Beside::new(acc, &from, rows, (sums, worth), crowd);
        let table = match (&from, &beside) {
            (From::Field(f), Beside::Sums(_)) => f.numbered().map(|n| {
                let number = |v: V| (v.t, if v.t == DOUBLE { v.el().as_f64() } else { 0.0 }, if matches!(v.t, I32 | I64) { v.el().as_i64().unwrap_or(0) } else { 0 });
                (0..n).map(|c| number(f.of_code(c))).collect()
            }),
            _ => None,
        };
        Column { acc, from, beside, table }
    }
}
impl<'a> Beside<'a> {
    fn new(a: &AccDef, from: &From<'a>, rows: usize, (sums, worth): (&mut Option<Vec<Sum>>, &mut Option<Arc<Worth>>), crowd: bool) -> Beside<'a> {
        let sum = matches!(a.op, Op::Sum | Op::Avg);
        match (a.op, from) {
            (_, From::Fixed(v)) if sum && matches!(v.t, I32 | I64) => Beside::Times,
            // (small sums are put to those of the groups after each part, which takes long for many)
            (_, From::Field(f)) if sum && !crowd && sums.is_none() && let Some(x) = Small::new(*f, rows) => Beside::Small(Arc::new(x), vec![]),
            (_, From::Either(x)) if sum => Beside::Small(x.clone(), vec![]),
            (_, From::Field(f)) if sum && !crowd && sums.is_none() && let Some(x) = Decimals::new(*f, rows, worth) => Beside::Exact(x, vec![]),
            (_, From::Field(_) | From::Calc(_) | From::Lapse(_)) if sum => Beside::Sums(sums.take().unwrap_or_default()),
            (Op::First, From::Field(_)) => Beside::First(vec![]),
            (Op::Last, From::Field(_)) => Beside::Last,
            (Op::Min | Op::Max, From::Field(f)) => match (f.wholes(), f.reals(), f.codes()) {
                (Some((v, _)), ..) => Beside::Wholes(v, vec![]),
                (_, Some(v), _) => Beside::Reals(v, vec![]),
                (.., Some(c)) => f.ranks(a.slots).map_or(Beside::No, |r| Beside::Ranks(c, r, vec![])),
                _ => Beside::No,
            },
            _ => Beside::No,
        }
    }
}
/// Is it a field as it is?
fn bare(key: &Key) -> bool {
    matches!(key, Key::Ex(Ex::Path(None, _)))
}
/// A $group at work on the columns of one part of a collection.
struct Taker<'a> {
    key: &'a Key,
    accs: &'a [AccDef],
    kinds: Kinds<'a>,
    columns: Vec<Column<'a>>,
    /// The group of each row at hand, and what else is worked out for the rows.
    gs: Vec<u32>,
    nums: Vec<u32>,
    reals: Vec<f64>,
    /// Does some accumulator want the last row of each group?
    ends: bool,
    count: Vec<Count>,
    /// The bytes that the groups took and `mem` doesn't know of.
    grew: isize,
    /// The bytes of what is kept for combinations and numbers.
    held: usize,
    /// It can't go on.
    over: bool,
}
impl<'a> Taker<'a> {
    /// None: it is not for columns.
    fn new(s: Table<'a>, key: &'a Key, accs: &'a [AccDef], g: &mut Groups, way: &mut Way) -> Res<Option<Taker<'a>>> {
        let bounds = if let Key::Bucket(Ex::Path(None, _), b, _) = key { Some(&b[..]) } else { None };
        let Some(mut kinds) = Kinds::new(key.ex(), s, std::mem::take(&mut way.key), bounds) else { return Ok(None) };
        // Such a key is a place in a table, and what is summed up needs one more for each group: then threads gain nothing.
        let sums = accs.iter().all(|a| matches!(a.op, Op::Sum | Op::Avg) && matches!(a.arg, Ex::Path(None, _) | Ex::Const(_)));
        if bare(key) && sums && kinds.tabled() {
            kinds.few = (s.rows() / 2 + BATCH).min(2 * MANY);
        }
        // (a column may have come to number its values in another way meanwhile)
        kinds.met = kinds.met.max(g.list.len());
        if kinds.many() {
            return Ok(None);
        }
        work::check()?;
        let nulls = kinds.nulls;
        way.args.resize_with(accs.len(), || Memo::new(nulls));
        let (mut from, mut held) = (vec![], kinds.size());
        for (a, m) in accs.iter().zip(&mut way.args) {
            let Some(f) = From::new(a, s, m) else { return Ok(None) };
            held += f.held();
            if held > ROOM {
                return Ok(None);
            }
            from.push(f);
        }
        let crowd = kinds.few > MANY.min(s.rows() / 16 + BATCH);
        way.sums.resize_with(accs.len(), || None);
        way.worth.resize_with(accs.len(), || None);
        let (mut columns, mut grew) = (vec![], 0);
        for ((k, a), f) in accs.iter().enumerate().zip(from) {
            let mut sums = way.sums[k].take();
            columns.push(Column::new(a, f, s.rows(), (&mut sums, &mut way.worth[k]), crowd));
            // (a column may have come to hold other values, which are summed up in another way now)
            grew += sums.map_or(0, |t| put(&mut g.list, k, t));
        }
        let ends = columns.iter().any(|c| matches!(c.beside, Beside::Last));
        let count = if ends { vec![] } else { std::mem::take(&mut way.count) };
        Ok(Some(Taker { key, accs, kinds, columns, gs: vec![], nums: vec![], reals: vec![], ends, count, grew, held, over: false }))
    }
    /// Takes in some rows. `seen`: how many there were before. `most`: what `mem` may come to.
    fn take(&mut self, rows: Rows, g: &mut Groups, seen: &mut usize, mem: &mut Mem, most: usize) -> Res<()> {
        if rows.len() == 0 || self.over {
            return Ok(());
        }
        let (key, accs) = (self.key, self.accs);
        work::spend(rows.len() / 32 * (1 + accs.len()))?;
        let bare = bare(key);
        let grew = &mut self.grew;
        self.kinds.each(rows, &mut self.gs, |k, row| {
            let id = match k.parts.first().filter(|_| bare).map(|p| p.field.value(row)) {
                Some(v) => g.place(Some(if v.t == MISSING { V::null() } else { v }), accs),
                None => key.of(&Ctx::new(&k.doc(row))).map(|v| g.place(Some(v), accs))?,
            };
            *grew += id.1;
            Ok(id.0 as u32)
        })?;
        *seen += rows.len();
        if self.grew > 1 << 20 {
            mem.grow(std::mem::take(&mut self.grew))?;
            self.over |= g.full(mem);
        }
        self.over |= self.kinds.over || self.kinds.hopeless(*seen);
        if self.over {
            return Ok(());
        }
        self.tally(rows, g.list.len());
        for i in 0..self.columns.len() {
            self.column(i, rows, g, *seen)?;
            if self.over {
                return Ok(());
            }
            if matches!(self.columns[i].beside, Beside::No) {
                // what collects so much under one lock gains nothing here
                mem.grow(std::mem::take(&mut self.grew))?;
                self.over |= g.full(mem) || mem.held() > most;
                if self.over {
                    return Ok(());
                }
            }
        }
        let tables = self.columns.iter().map(|c| if let From::Table(k) = &c.from { k.size() } else { 0 });
        self.held = self.kinds.size() + tables.sum::<usize>();
        self.over |= self.held > ROOM;
        Ok(())
    }
    /// Counts the rows of each group, if some accumulator needs that. All others count for themselves.
    fn tally(&mut self, rows: Rows, groups: usize) {
        self.count.resize(groups, Count::default());
        let to = &mut self.count[..];
        if !self.ends && !self.columns.iter().any(|c| matches!(c.beside, Beside::Times)) {
            return;
        }
        if self.kinds.parts.is_empty() {
            to[0] = Count { n: to[0].n + rows.len() as u64, last: rows.at(rows.len() - 1) as u32 };
        } else if !self.ends {
            self.gs.iter().for_each(|g| to[*g as usize].n += 1);
        } else {
            self.gs.iter().enumerate().for_each(|(i, g)| {
                let c = &mut to[*g as usize];
                *c = Count { n: c.n + 1, last: rows.at(i) as u32 };
            });
        }
    }
    /// Has one accumulator take in the rows.
    fn column(&mut self, k: usize, rows: Rows, g: &mut Groups, seen: usize) -> Res<()> {
        let Column { acc: a, from: f, beside, table } = &mut self.columns[k];
        let (n, gs) = (g.list.len(), &self.gs[..]);
        match beside {
            Beside::Times | Beside::Last => {}
            Beside::Small(x, t) => {
                t.resize(n, [0; 2]);
                x.add(rows, gs, t);
            }
            Beside::Exact(x, t) => {
                t.resize(n, Exact::ZERO);
                x.add(rows, gs, t);
            }
            Beside::Sums(t) => {
                let state = |i: usize| if let St::Sum(s) = &g.list[i].st[k] { s.clone() } else { Sum::ZERO };
                (t.len()..n).for_each(|i| t.push(state(i)));
                add(f, table.as_deref(), rows, gs, &mut self.reals, t);
            }
            Beside::First(t) => {
                t.resize(n, NEW);
                gs.iter().enumerate().for_each(|(i, g)| {
                    let t = &mut t[*g as usize];
                    if *t == NEW {
                        *t = rows.at(i) as u32;
                    }
                });
            }
            Beside::Reals(v, t) => {
                t.resize(n, (0.0, NEW));
                let (up, slots) = (a.op == Op::Max, a.slots);
                // NaN is the least of all
                let less = |x: f64, y: f64| x < y || x.is_nan() && !y.is_nan();
                // of equal ones that look different it takes the last
                let other = |x: f64, y: f64| slots && x.to_bits() != y.to_bits() && (x == y || x.is_nan() && y.is_nan());
                if up { best(rows, v, gs, t, f64::from_bits, |x, y| less(y, x) || other(x, y)) } else { best(rows, v, gs, t, f64::from_bits, |x, y| less(x, y) || other(x, y)) }
            }
            Beside::Wholes(v, t) => {
                t.resize(n, (i64::MIN, NEW));
                if a.op == Op::Max { best_whole(rows, v, gs, t, |x| x as i64) } else { best_whole(rows, v, gs, t, |x| !(x as i64)) }
            }
            Beside::Ranks(c, of, t) => {
                t.resize(n, (i64::MIN, NEW));
                // what is null does not count
                let (up, of) = (a.op == Op::Max, &of.of[..]);
                best_whole(rows, c, gs, t, |c| match of[c as usize] as i64 {
                    0 => i64::MIN,
                    x if up => x,
                    x => -x,
                });
            }
            Beside::No => {
                let grew = &mut self.grew;
                let mut take = |g: u32, st: &mut Vec<groups::Group>, v: V| -> Res<()> {
                    *grew += a.take(&mut st[g as usize].st[k], || Ok(v), EMPTY)?;
                    Ok(())
                };
                let l = &mut g.list;
                match f {
                    From::Fixed(v) => gs.iter().try_for_each(|g| take(*g, l, V::of(v.el())))?,
                    From::Field(f) if matches!(a.op, Op::Median | Op::Percentile) && let Some(v) = f.reals() => {
                        let mut add = 0;
                        rows.with(v, gs, |g, x| {
                            if let St::Digest(d, held) = &mut l[g as usize].st[k] {
                                let more = d.add(f64::from_bits(x));
                                *held = held.saturating_add_signed(more);
                                add += more;
                            }
                        });
                        *grew += add;
                    }
                    From::Field(f) => gs.iter().enumerate().try_for_each(|(i, g)| take(*g, l, f.value(rows.at(i))))?,
                    From::Table(kinds) => {
                        let held = &mut self.held;
                        kinds.each(rows, &mut self.nums, |k, row| {
                            let v = a.arg.eval(&Ctx::new(&k.doc(row)))?.owned();
                            k.bytes += v.b.len();
                            *held += v.b.len();
                            k.over |= *held > ROOM;
                            k.vals.push(v);
                            Ok(k.vals.len() as u32 - 1)
                        })?;
                        self.over |= kinds.over || kinds.hopeless(seen);
                        if self.over {
                            return Ok(());
                        }
                        gs.iter().zip(&self.nums).try_for_each(|(g, n)| take(*g, l, V::of(kinds.vals[*n as usize].el())))?;
                    }
                    From::Calc(_) | From::Lapse(_) | From::Either(_) => {}
                }
            }
        }
        Ok(())
    }
    /// Puts what was kept beside the groups into them. False: they are of no use.
    fn end(self, g: &mut Groups, way: &mut Way, mem: &mut Mem) -> Res<bool> {
        let Taker { kinds, columns, ends, count, mut grew, held, .. } = self;
        let mut kept = held;
        let l = &mut g.list;
        for (k, (Column { acc, from, beside, .. }, memo)) in columns.into_iter().zip(&mut way.args).enumerate() {
            let mut feed = |i: usize, row: u32| -> Res<()> {
                if row != NEW {
                    grew += acc.take(&mut l[i].st[k], || Ok(from.value(row)), EMPTY)?;
                }
                Ok(())
            };
            match beside {
                Beside::No => {}
                Beside::Times if ends => times(l, k, acc, &count),
                Beside::Times => {}
                Beside::Small(_, t) => {
                    for (i, [x, n]) in t.into_iter().enumerate().filter(|t| t.1[1] > 0) {
                        let St::Sum(s) = &mut l[i].st[k] else { continue };
                        if !s.exact() {
                            return Ok(false);
                        }
                        s.join(&Few::of(x, n as u64 & ((1 << LONGS) - 1), n >> LONGS > 0));
                    }
                }
                Beside::Exact(x, t) => {
                    for (i, t) in t.into_iter().enumerate().filter(|t| t.1.n > 0) {
                        let St::Sum(s) = &mut l[i].st[k] else { continue };
                        let had = s.held();
                        // (all have zeros below the least exponent of theirs)
                        if !s.join_decs(t.sum / 10i64.checked_pow((t.exp - x.of.least) as u32).unwrap_or(i64::MAX), t.exp, t.n as u64) {
                            return Ok(false);
                        }
                        grew += s.held() as isize - had as isize;
                    }
                }
                Beside::Sums(t) => {
                    kept += t.capacity() * std::mem::size_of::<Sum>();
                    way.sums[k] = Some(t);
                }
                Beside::Last => count.iter().enumerate().filter(|c| c.1.n > 0).try_for_each(|(i, c)| feed(i, c.last))?,
                Beside::First(t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r))?,
                Beside::Reals(_, t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r.1))?,
                Beside::Wholes(_, t) | Beside::Ranks(_, _, t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r.1))?,
            }
            if let From::Table(k) = from {
                *memo = k.memo();
            }
        }
        if !ends {
            kept += count.capacity() * std::mem::size_of::<Count>();
            way.count = count;
        }
        grew += kept as isize - std::mem::replace(&mut way.held, kept) as isize;
        way.key = kinds.memo();
        work::check()?;
        mem.grow(grew)?;
        Ok(!g.full(mem))
    }
}
/// Adds what each row has to the sum of its group.
#[inline(never)]
fn add(f: &From, table: Option<&[(u8, f64, i64)]>, rows: Rows, gs: &[u32], reals: &mut Vec<f64>, t: &mut [Sum]) {
    match f {
        From::Calc(c) => {
            c.run(rows, reals);
            gs.iter().zip(reals).for_each(|(g, x)| t[*g as usize].add_f64(*x));
        }
        From::Lapse(l) => gs.iter().enumerate().for_each(|(i, g)| {
            if let Some(x) = l.of(rows.at(i)) {
                t[*g as usize].add_whole(x, true);
            }
        }),
        From::Field(f) => {
            if let Some(v) = f.reals() {
                rows.with(v, gs, |g, x| t[g as usize].add_f64(f64::from_bits(x)));
            } else if let Some((v, long)) = f.wholes() {
                rows.with(v, gs, |g, x| t[g as usize].add_whole(x as i64, long));
            } else if let (Some(c), Some(of)) = (f.codes(), table) {
                rows.with(c, gs, |g, c| {
                    let (kind, real, whole) = of[c as usize];
                    let s = &mut t[g as usize];
                    match kind {
                        DOUBLE => s.add_f64(real),
                        I32 | I64 => s.add_whole(whole, kind == I64),
                        DEC => _ = s.add(&f.of_code(c as usize).el()),
                        _ => {}
                    }
                });
            } else {
                gs.iter().enumerate().for_each(|(i, g)| _ = t[*g as usize].add(&f.value(rows.at(i)).el()));
            }
        }
        _ => {}
    }
}
/// Gives rows, some at a time, to the function it gets.
pub type Feed<'f> = dyn FnMut(&mut dyn FnMut(Rows) -> Res<()>) -> Res<()> + 'f;
/// Takes rows into the groups, which are complete only after `Way::end`. `feed` gives them, some at a time. False: it can't be done, at least not in this way, and what has
/// happened so far is of no use, nor is it after an error. `mem` counts the groups and what is in `way`.
pub fn group(s: Table, key: &Key, accs: &[AccDef], g: &mut Groups, way: &mut Way, mem: &mut Mem, feed: &mut Feed) -> Res<bool> {
    let Some(mut taker) = Taker::new(s, key, accs, g, way)? else { return Ok(false) };
    let most = mem.held() + ROOM;
    feed(&mut |rows| taker.take(rows, g, &mut way.rows, mem, most))?;
    if taker.over { Ok(false) } else { taker.end(g, way, mem) }
}
