//! $group over columns (see `cols`): which group each record belongs to and what its accumulators take in, without a look at the
//! documents. What an expression makes of numbered values is worked out once for each combination of them. Everything is taken in
//! in the order of the documents, so the result is, to the last digit and in the same order, what these give one by one.
use crate::base::hash::Hash64;
use crate::language::acc::{AccDef, Op, St};
use crate::pipeline::agg::{Key, set_path};
use crate::types::bson::*;
use crate::storage::cols::{Field, Moments, Order, Table};
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex};
use crate::pipeline::groups::Groups;
use crate::types::sum::{Few, Sum};
use crate::base::work;
use crate::base::work::Mem;
use std::collections::HashMap;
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

/// Does it give the same each time, and need no more than the document?
pub fn steady(e: &Ex) -> bool {
    !matches!(e, Ex::Js(_) | Ex::Meta(_)) && !matches!(e, Ex::Call(c) if !c.op.pure) && e.parts().into_iter().all(steady)
}
/// The fields that a $group reads, if it can be done here.
pub fn fields(key: &Key, accs: &[AccDef]) -> Option<Vec<String>> {
    let ex = match key {
        Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
    };
    let mut o = vec![];
    let ok = steady(ex) && key.deps(&mut o) && accs.iter().all(|a| a.op != Op::Js && a.sort.is_empty() && steady(&a.arg) && a.deps(&mut o));
    o.sort();
    o.dedup();
    (ok && !o.is_empty()).then_some(o)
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
    fn at(&self, i: usize) -> usize {
        match self {
            Rows::Span(from, _) => from + i,
            Rows::List(l) => l[i] as usize,
        }
    }
    /// Gives what a column has in these rows, next to what a list has for them.
    #[inline(always)]
    fn with<T: Copy, G: Copy>(&self, v: &[T], g: &[G], mut f: impl FnMut(G, T)) {
        match self {
            Rows::Span(from, n) => g.iter().zip(&v[*from..from + n]).for_each(|(g, x)| f(*g, *x)),
            Rows::List(l) => g.iter().zip(*l).for_each(|(g, r)| f(*g, v[*r as usize])),
        }
    }
    /// What a column has in these rows, changed by `f`.
    #[inline(always)]
    fn copy<T: Copy, U>(&self, v: &[T], out: &mut Vec<U>, mut f: impl FnMut(T) -> U) {
        out.clear();
        match self {
            Rows::Span(from, n) => out.extend(v[*from..from + n].iter().map(|x| f(*x))),
            Rows::List(l) => out.extend(l.iter().map(|r| f(v[*r as usize]))),
        }
    }
    fn each(&self, f: impl FnMut(usize)) {
        match self {
            Rows::Span(from, n) => (*from..from + n).for_each(f),
            Rows::List(l) => l.iter().map(|r| *r as usize).for_each(f),
        }
    }
}

type Fast<K> = HashMap<K, u32, std::hash::BuildHasherDefault<Hash64>>;
fn mixed(a: u64, b: u64) -> u64 {
    let x = (a ^ b.rotate_left(32) ^ 0x9E37_79B9_7F4A_7C15).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^ x >> 29
}
/// Two numbers that hash as one.
#[derive(PartialEq, Eq, Clone, Copy)]
struct Two(u64, u64);
impl std::hash::Hash for Two {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u64(mixed(self.0, self.1));
    }
}
/// Numbers for values that have none, or for pairs of such numbers.
#[derive(Default)]
struct Numbers(Fast<Two>);
impl Numbers {
    #[inline]
    fn of(&mut self, a: u64, b: u64) -> u32 {
        let n = self.0.len() as u32;
        *self.0.entry(Two(a, b)).or_insert(n)
    }
}

/// Milliseconds that a date operator makes no difference between, given that it only gets this field and what is always the same:
/// a day of UTC lies in one week, month and year, and time zones change at full minutes. None: it can't be told.
fn grain(c: &crate::language::ops::Call) -> Option<(i64, &Ex)> {
    const DAY: i64 = 24 * HOUR;
    const HOUR: i64 = 3_600_000;
    const MINUTE: i64 = 60_000;
    let text = |i: usize| c.args.get(i).and_then(|a| a.constant()).filter(|v| v.t == STR).map(|v| v.as_str().unwrap_or("").to_string());
    let (step, zone) = match c.name() {
        "$year" | "$month" | "$dayOfMonth" | "$dayOfWeek" | "$dayOfYear" | "$week" | "$isoWeek" | "$isoDayOfWeek" | "$isoWeekYear" => (DAY, 1),
        "$hour" => (HOUR, 1),
        "$minute" => (MINUTE, 1),
        "$dateToString" => {
            let f = text(1)?;
            let letters: Vec<u8> = f.split('%').skip(1).filter_map(|p| p.bytes().next()).collect();
            (
                if letters.iter().any(|c| b"SL".contains(c)) || f.contains("%%") {
                    return None;
                } else if letters.contains(&b'M') {
                    MINUTE
                } else if letters.contains(&b'H') {
                    HOUR
                } else {
                    DAY
                },
                2,
            )
        }
        "$dateTrunc" => match &text(1)?[..] {
            "year" | "quarter" | "month" | "week" | "day" => (DAY, 2),
            "hour" => (HOUR, 2),
            "minute" => (MINUTE, 2),
            _ => return None,
        },
        _ => return None,
    };
    let date = c.args.first().filter(|a| matches!(a, Ex::Path(None, _)))?;
    let same = c.args[1..].iter().all(|a| a.constant().is_some());
    same.then_some((if c.has(zone) { MINUTE } else { step }, date))
}
/// The grains of fields that an expression only uses in such operators. 0 for the other fields.
fn grains(e: &Ex, out: &mut HashMap<String, i64>) {
    let (step, of) = match e {
        Ex::Call(c) => grain(c).unwrap_or((0, e)),
        _ => (0, e),
    };
    if let Ex::Path(..) = of {
        named(of).into_iter().for_each(|n| _ = out.entry(n).and_modify(|x| *x = step.min(*x)).or_insert(step));
    } else {
        e.parts().into_iter().for_each(|e| grains(e, out));
    }
}
/// Dates, the start of the first part of time, and what to multiply by in place of a division by a part's length.
#[derive(Clone, Copy)]
struct Steps<'a>(&'a [u64], u64, u64);
impl Steps<'_> {
    #[inline]
    fn of(&self, date: u64) -> u64 {
        ((date.wrapping_sub(self.1) as u128 * self.2 as u128) >> 64) as u64
    }
}
/// Numbers or dates by how many of the bounds, which are in order, are not above them.
struct Bands<'a> {
    vals: &'a [u64],
    real: bool,
    bounds: Vec<f64>,
}
impl<'a> Bands<'a> {
    /// None: doubles can't tell them all apart, or they are of other types than the bounds.
    fn new(f: &Field<'a>, bounds: &[V<'static>]) -> Option<Bands<'a>> {
        const TWO53: i64 = 1 << 53;
        let exact = |x: i64| (-TWO53..=TWO53).contains(&x).then_some(x as f64);
        let (vals, real, date) = if let Some(v) = f.reals() {
            (v, true, false)
        } else if let Some((v, _)) = f.wholes() {
            let (lo, hi) = f.range()?;
            exact(lo).and(exact(hi))?;
            (v, false, false)
        } else {
            let (v, lo, hi) = f.dates()?;
            exact(lo).and(exact(hi))?;
            (v, false, true)
        };
        let of = |b: &V| match b.t {
            DATE if date => exact(rd64(&b.b) as i64),
            I32 | I64 if !date => exact(b.el().as_i64()?),
            DOUBLE if !date => Some(b.el().as_f64()).filter(|x| !x.is_nan()),
            _ => None,
        };
        Some(Bands { vals, real, bounds: bounds.iter().map(of).collect::<Option<_>>()? })
    }
    #[inline]
    fn of(&self, x: u64) -> u32 {
        let x = if self.real { f64::from_bits(x) } else { x as i64 as f64 };
        // (NaN is below all others)
        if self.bounds.len() <= 16 { self.bounds.iter().map(|b| (*b <= x) as u32).sum() } else { self.bounds.partition_point(|b| *b <= x) as u32 }
    }
}
/// How the values of a field get numbers.
enum By<'a> {
    Code(&'a [u16]),
    Band(Bands<'a>),
    /// Whole numbers that lie close together, by how far they are from the least.
    Near(&'a [u64], u64),
    /// Dates by the part of time they fall into.
    Time(Steps<'a>),
    /// The same when there are too many parts between the first and the last date for a table.
    Far(Steps<'a>, Numbers),
    Own(Numbers),
}
struct Part<'a> {
    name: String,
    field: Field<'a>,
    by: By<'a>,
    /// How many numbers there are, if that is known.
    most: Option<usize>,
    /// Numbers for this one together with those before it, if a table has no room for all.
    pairs: Option<Numbers>,
}
/// Numbers the combinations of the values of some fields.
struct Kinds<'a> {
    parts: Vec<Part<'a>>,
    like: Vec<Like>,
    /// Where what was worked out for each combination is.
    at: Vec<u32>,
    nums: Vec<u32>,
    /// What an expression gave for each of them.
    vals: Vec<V<'static>>,
    bytes: usize,
    /// There are more of them than there is room for, or than it pays to work something out for.
    over: bool,
    /// How many were met so far, and how many that may be.
    met: usize,
    few: usize,
    /// A missing field is given as null.
    nulls: bool,
}
/// What decides which number a field's value gets.
#[derive(PartialEq, Clone, Copy)]
struct Like {
    column: u64,
    /// Where the first part of time begins, and what gives its number.
    time: Option<(u64, u64)>,
    /// The numbers were handed out as the values came.
    own: bool,
    /// How many there are, where other fields come before it.
    most: Option<usize>,
    pairs: bool,
}
/// What is known of combinations and does not refer to the columns: so that it need not be found out again for each part of the rows.
#[derive(Default)]
struct Memo {
    /// How the fields' values were numbered. As long as they still are, this holds, whatever was written meanwhile.
    like: Vec<Like>,
    at: Vec<u32>,
    own: Vec<(Option<Numbers>, Option<Numbers>)>,
    vals: Vec<V<'static>>,
    bytes: usize,
    met: usize,
    nulls: bool,
}
impl<'a> Kinds<'a> {
    fn new(e: &Ex, s: Table<'a>, old: Memo, bounds: Option<&[V<'static>]>) -> Option<Kinds<'a>> {
        Kinds::but(e, s, old, bounds, None)
    }
    /// The same without one of the fields.
    fn but(e: &Ex, s: Table<'a>, mut old: Memo, bounds: Option<&[V<'static>]>, but: Option<&str>) -> Option<Kinds<'a>> {
        let mut steps = HashMap::new();
        grains(e, &mut steps);
        let (mut parts, mut space) = (vec![], Some(1));
        for name in named(e).into_iter().filter(|n| Some(&n[..]) != but) {
            let field = s.field(&name)?;
            let time = steps.get(&name).filter(|g| **g > 0).and_then(|g| {
                let (v, lo, hi) = field.dates()?;
                let first = lo.div_euclid(*g) * g;
                let (span, times) = (hi.checked_sub(first)? as u64, u64::MAX / *g as u64 + 1);
                // zones were kept to the second long ago
                (*g < 1 << 27 && span < u64::MAX / *g as u64 && lo > 100_000_000_000).then_some((Steps(v, first as u64, times), span / *g as u64 + 1))
            });
            let bands = bounds.and_then(|b| Bands::new(&field, b));
            let near = field.wholes().zip(field.range()).filter(|(_, (lo, hi))| hi.checked_sub(*lo).is_some_and(|n| n < (SPACE.min(4 * s.rows())) as i64));
            let (by, most) = match (field.codes(), time) {
                _ if bands.is_some() => {
                    let b = bands?;
                    let n = b.bounds.len() + 1;
                    (By::Band(b), Some(n))
                }
                _ if near.is_some() => {
                    let ((v, _), (lo, hi)) = near?;
                    (By::Near(v, lo as u64), Some((hi - lo) as usize + 1))
                }
                (Some(c), _) => (By::Code(c), field.numbered()),
                (_, Some((t, n))) if n <= SPACE as u64 => (By::Time(t), Some(n as usize)),
                (_, Some((t, _))) => (By::Far(t, Numbers::default()), None),
                _ => (By::Own(Numbers::default()), None),
            };
            space = space.zip(most).map(|(a, b)| a * b).filter(|n| *n <= SPACE);
            parts.push(Part { pairs: (!parts.is_empty() && space.is_none()).then(Numbers::default), name, field, by, most });
        }
        let few = (s.rows() / 16 + BATCH).min(MANY);
        let like = |(i, p): (usize, &Part)| Like {
            column: p.field.id(),
            time: match &p.by {
                By::Time(t) | By::Far(t, _) => Some((t.1, t.2)),
                // (no step is so long)
                By::Band(_) => Some((0, 0)),
                By::Near(_, lo) => Some((*lo, 1)),
                _ => None,
            },
            own: matches!(p.by, By::Own(_) | By::Far(..)),
            most: p.most.filter(|_| i > 0),
            pairs: p.pairs.is_some(),
        };
        let like: Vec<Like> = parts.iter().enumerate().map(like).collect();
        let at = space.unwrap_or(0);
        if old.like != like {
            return Some(Kinds { like, at: vec![NEW; at], parts, nums: vec![], vals: vec![], bytes: 0, over: false, met: 0, few, nulls: old.nulls });
        }
        for (p, (own, pairs)) in parts.iter_mut().zip(old.own) {
            match &mut p.by {
                By::Own(n) | By::Far(_, n) => *n = own.unwrap_or_default(),
                _ => {}
            }
            p.pairs = pairs;
        }
        // there may be new values
        old.at.resize(old.at.len().max(at), NEW);
        Some(Kinds { like, at: old.at, parts, nums: vec![], vals: old.vals, bytes: old.bytes, over: false, met: old.met, few, nulls: old.nulls })
    }
    /// Were so many met among these rows that there must be more than `few` in all?
    fn hopeless(&self, rows: usize) -> bool {
        let few = self.few as f64;
        self.space() > self.few && self.met as f64 > few * (1.0 - (-(rows as f64) / few).exp())
    }
    /// About the bytes it holds.
    fn size(&self) -> usize {
        let own = |n: &Numbers| n.0.capacity() * 32;
        let parts = self.parts.iter().map(|p| p.pairs.as_ref().map_or(0, own) + if let By::Own(n) | By::Far(_, n) = &p.by { own(n) } else { 0 });
        self.at.capacity() * 4 + self.vals.capacity() * std::mem::size_of::<V>() + self.bytes + parts.sum::<usize>()
    }
    fn memo(self) -> Memo {
        let own = |by| if let By::Own(n) | By::Far(_, n) = by { Some(n) } else { None };
        Memo { like: self.like, at: self.at, own: self.parts.into_iter().map(|p| (own(p.by), p.pairs)).collect(), vals: self.vals, bytes: self.bytes, met: self.met, nulls: self.nulls }
    }
    /// Is it known from the start that there are too many for an expression?
    fn many(&self) -> bool {
        matches!(&self.parts[..], [p] if !matches!(p.by, By::Near(..)) && p.most.is_some_and(|n| n > self.few))
    }
    /// How many combinations there can be.
    fn space(&self) -> usize {
        self.parts.iter().fold(1, |n: usize, p| n.saturating_mul(p.most.unwrap_or(usize::MAX)))
    }
    /// Gives the number of each row's combination.
    fn number(&mut self, rows: Rows) {
        let nums = &mut self.nums;
        for (i, p) in self.parts.iter_mut().enumerate() {
            let first = i == 0;
            if first {
                nums.clear();
            }
            match (&mut p.by, &mut p.pairs) {
                (By::Code(c), _) if first => rows.copy(c, nums, |c| c as u32),
                (By::Band(b), _) if first => rows.copy(b.vals, nums, |x| b.of(x)),
                (By::Near(v, lo), _) if first => rows.copy(v, nums, |x| x.wrapping_sub(*lo) as u32),
                (By::Time(t), _) if first => rows.copy(t.0, nums, |x| t.of(x) as u32),
                (By::Far(t, own), _) if first => rows.copy(t.0, nums, |x| own.of(t.of(x), 0)),
                (By::Own(own), _) if first => rows.each(|r| {
                    let (x, tag) = p.field.bits(r);
                    nums.push(own.of(x, tag as u64));
                }),
                (by, pairs) => {
                    let n = p.most.unwrap_or(0) as u32;
                    for (i, o) in nums.iter_mut().enumerate() {
                        let r = rows.at(i);
                        let c = match by {
                            By::Code(c) => c[r] as u32,
                            By::Band(b) => b.of(b.vals[r]),
                            By::Near(v, lo) => v[r].wrapping_sub(*lo) as u32,
                            By::Time(t) => t.of(t.0[r]) as u32,
                            By::Far(t, own) => own.of(t.of(t.0[r]), 0),
                            By::Own(own) => {
                                let (x, tag) = p.field.bits(r);
                                own.of(x, tag as u64)
                            }
                        };
                        *o = match pairs {
                            Some(p) => p.of(*o as u64, c as u64),
                            None => *o * n + c,
                        };
                    }
                }
            }
            let many = |n: &Numbers| n.0.len() > SPACE;
            self.over |= p.pairs.as_ref().is_some_and(many) || matches!(&p.by, By::Own(n) | By::Far(_, n) if many(n));
        }
    }
    /// Gives what `make` has for each row's combination, asked once. Nothing if there are too many.
    fn each(&mut self, rows: Rows, out: &mut Vec<u32>, mut make: impl FnMut(&mut Kinds, usize) -> Res<u32>) -> Res<()> {
        out.clear();
        if self.parts.is_empty() {
            if rows.len() > 0 {
                if self.at[0] == NEW {
                    self.at[0] = make(self, 0)?;
                }
                out.resize(rows.len(), self.at[0]);
            }
            return Ok(());
        }
        self.number(rows);
        if self.over {
            return Ok(());
        }
        // (a part that is not known to have few numbers makes that of all grow)
        if self.parts.iter().any(|p| p.pairs.is_some() || p.most.is_none()) {
            let most = self.nums.iter().max().map_or(0, |n| *n as usize + 1);
            if most > self.at.len() {
                self.at.resize(most.next_power_of_two(), NEW);
            }
        }
        let mut some = false;
        out.extend(self.nums.iter().map(|n| {
            let x = self.at[*n as usize];
            some |= x == NEW;
            x
        }));
        if some {
            for i in 0..out.len() {
                if out[i] == NEW {
                    let n = self.nums[i] as usize;
                    if self.at[n] == NEW {
                        work::spend(8)?;
                        self.met += 1;
                        self.over |= self.met > self.few;
                        self.at[n] = make(self, rows.at(i))?;
                    }
                    out[i] = self.at[n];
                }
            }
        }
        Ok(())
    }
    /// A document with just these fields, as this row has them.
    fn doc(&self, row: usize) -> Vec<u8> {
        let mut d = EMPTY.to_vec();
        for p in &self.parts {
            let v = match p.field.value(row) {
                v if v.t == MISSING && self.nulls => V::null(),
                v => v,
            };
            if v.t != MISSING {
                let segs: Vec<Box<[u8]>> = p.name.split('.').map(|s| s.as_bytes().into()).collect();
                let mut o = Vec::with_capacity(d.len() + v.b.len() + p.name.len() + 8);
                set_path(&d, &segs, Some(&v.el()), &mut o);
                d = o;
            }
        }
        d
    }
}

/// Arithmetic that gives a double for every row.
enum Calc<'a> {
    Fixed(f64),
    Real(&'a [u64]),
    Whole(&'a [u64]),
    Table(&'a [u16], Vec<f64>),
    Mul(Box<[Calc<'a>; 2]>),
    Add(Box<[Calc<'a>; 2]>),
    Sub(Box<[Calc<'a>; 2]>),
}
impl<'a> Calc<'a> {
    fn field(f: Field<'a>) -> Option<(Calc<'a>, bool)> {
        if let Some(v) = f.reals() {
            return Some((Calc::Real(v), true));
        }
        if let Some((v, _)) = f.wholes() {
            return Some((Calc::Whole(v), false));
        }
        let all: Vec<V> = (2..f.numbered()?).map(|c| f.of_code(c)).collect();
        if all.is_empty() || !all.iter().all(|v| matches!(v.t, I32 | I64 | DOUBLE)) {
            return None;
        }
        let of = [0.0; 2].into_iter().chain(all.iter().map(|v| v.el().as_f64())).collect();
        let real = all.iter().all(|v| v.t == DOUBLE);
        // what is a sum of both kinds has its own rules
        (real || all.iter().all(|v| v.t != DOUBLE)).then_some((Calc::Table(f.codes()?, of), real))
    }
    /// With whether it is a double by itself; whole numbers become one only next to a double.
    fn new(e: &Ex, s: Table<'a>) -> Option<(Calc<'a>, bool)> {
        match e {
            Ex::Const(v) if matches!(v.t, DOUBLE | I32) => Some((Calc::Fixed(v.el().as_f64()), v.t == DOUBLE)),
            Ex::Path(None, _) => Calc::field(s.field(&named(e).pop()?)?),
            Ex::Call(c) => {
                let kind = c.name();
                if !(matches!(kind, "$multiply" | "$add") && c.args.len() >= 2 || kind == "$subtract") {
                    return None;
                }
                let mut args = c.args.iter();
                let (mut all, mut real) = Calc::new(args.next()?, s)?;
                if kind == "$add" && real {
                    // it begins with a zero, which matters to a negative one
                    all = Calc::Add(Box::new([Calc::Fixed(0.0), all]));
                }
                for e in args {
                    let (x, r) = Calc::new(e, s)?;
                    if !real && !r {
                        return None;
                    }
                    real = true;
                    let two = Box::new([all, x]);
                    all = match kind {
                        "$multiply" => Calc::Mul(two),
                        "$add" => Calc::Add(two),
                        _ => Calc::Sub(two),
                    };
                }
                Some((all, real))
            }
            _ => None,
        }
    }
    /// The bytes it takes, with those for the rows it works on.
    fn held(&self) -> usize {
        match self {
            Calc::Mul(x) | Calc::Add(x) | Calc::Sub(x) => x[0].held() + x[1].held() + BATCH * 8,
            Calc::Table(_, v) => v.len() * 8,
            _ => 0,
        }
    }
    fn run(&self, rows: Rows, out: &mut Vec<f64>) {
        let mut two = |x: &[Calc; 2], f: fn(f64, f64) -> f64| {
            // one of them is often the same for all
            if let Calc::Fixed(b) = x[1] {
                x[0].run(rows, out);
                return out.iter_mut().for_each(|a| *a = f(*a, b));
            }
            if let Calc::Fixed(a) = x[0] {
                x[1].run(rows, out);
                return out.iter_mut().for_each(|b| *b = f(a, *b));
            }
            x[0].run(rows, out);
            let mut b = Vec::with_capacity(rows.len());
            x[1].run(rows, &mut b);
            out.iter_mut().zip(b).for_each(|(a, b)| *a = f(*a, b));
        };
        match self {
            Calc::Mul(x) => two(x, |a, b| a * b),
            Calc::Add(x) => two(x, |a, b| a + b),
            Calc::Sub(x) => two(x, |a, b| a - b),
            Calc::Fixed(x) => {
                out.clear();
                out.resize(rows.len(), *x);
            }
            Calc::Real(v) => rows.copy(v, out, f64::from_bits),
            Calc::Whole(v) => rows.copy(v, out, |x| x as i64 as f64),
            Calc::Table(c, v) => rows.copy(c, out, |c| v[c as usize]),
        }
    }
}

/// How many times a unit of time begins between two dates of each row, as $dateDiff counts. None where one of them is missing or null.
struct Lapse<'a> {
    from: Moments<'a>,
    to: Moments<'a>,
    unit: i64,
}
impl<'a> Lapse<'a> {
    fn new(e: &Ex, s: Table<'a>) -> Option<Lapse<'a>> {
        let Ex::Call(c) = e else { return None };
        let unit = crate::language::date_ops::span(c)?;
        let date = |i: usize| match &c.args[i] {
            e @ Ex::Path(None, _) => s.field(&named(e).pop()?)?.moments(),
            _ => None,
        };
        Some(Lapse { from: date(0)?, to: date(1)?, unit })
    }
    #[inline(always)]
    fn of(&self, row: usize) -> Option<i64> {
        let (a, b) = (self.from.of(row)?, self.to.of(row)?);
        Some(b.div_euclid(self.unit) - a.div_euclid(self.unit))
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
}
/// What the groups have of an accumulator, while it is kept beside them.
enum Beside<'a> {
    No,
    Sums(Vec<Sum>),
    /// How often a fixed whole number was added.
    Times,
    Small(Small<'a>, Vec<[i64; 2]>),
    Last,
    First(Vec<u32>),
    /// The row with the least or greatest value, in numbers that have the same order.
    Reals(&'a [u64], Vec<(f64, u32)>),
    Wholes(&'a [u64], Vec<(i64, u32)>),
    Ranks(&'a [u16], Arc<Order>, Vec<(i64, u32)>),
}
/// Brings the least or greatest up to date.
#[inline(always)]
fn best<T: Copy>(rows: Rows, v: &[T], gs: &[u32], top: &mut Vec<(f64, u32)>, of: impl Fn(T) -> f64, better: impl Fn(f64, f64) -> bool) {
    let mut i = 0;
    rows.with(v, gs, |g, x| {
        let (x, t) = (of(x), &mut top[g as usize]);
        if t.1 == NEW || better(x, t.0) {
            *t = (x, rows.at(i) as u32);
        }
        i += 1;
    });
}
#[inline(always)]
fn best_whole<T: Copy>(rows: Rows, v: &[T], gs: &[u32], top: &mut Vec<(i64, u32)>, of: impl Fn(T) -> i64) {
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
    count: Vec<Count>,
}
impl Way {
    /// `nulls`: a missing field is to count as null.
    pub fn new(nulls: bool) -> Way {
        Way { key: Memo { nulls, ..Memo::default() }, ..Way::default() }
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
fn put(l: &mut [crate::pipeline::groups::Group], k: usize, sums: Vec<Sum>) -> isize {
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
fn times(l: &mut [crate::pipeline::groups::Group], k: usize, a: &AccDef, count: &[Count]) {
    let Ex::Const(v) = &a.arg else { return };
    let x = v.el().as_i64().unwrap_or(0);
    for (g, c) in l.iter_mut().zip(count).filter(|x| x.1.n > 0) {
        if let St::Sum(s) = &mut g.st[k] {
            s.add_times(x, v.t == I64, c.n);
        }
    }
}
/// Takes rows into the groups, which are complete only after `Way::end`. `feed` gives them, some at a time. False: it can't be done, at least not in this way, and what has
/// happened so far is of no use, nor is it after an error. `mem` counts the groups and what is in `way`.
pub fn group(s: Table, key: &Key, accs: &[AccDef], g: &mut Groups, way: &mut Way, mem: &mut Mem, feed: &mut dyn FnMut(&mut dyn FnMut(Rows) -> Res<()>) -> Res<()>) -> Res<bool> {
    let ex = match key {
        Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
    };
    let bare = matches!(key, Key::Ex(Ex::Path(None, _)));
    let bounds = if let Key::Bucket(Ex::Path(None, _), b, _) = key { Some(&b[..]) } else { None };
    let Some(mut kinds) = Kinds::new(ex, s, std::mem::take(&mut way.key), bounds) else { return Ok(false) };
    // Such a key is a place in a table, and what is summed up needs one more for each group: then threads gain nothing.
    let sums = accs.iter().all(|a| matches!(a.op, Op::Sum | Op::Avg) && matches!(a.arg, Ex::Path(None, _) | Ex::Const(_)));
    if bare && sums && matches!(&kinds.parts[..], [Part { by: By::Near(..), .. }]) {
        kinds.few = (s.rows() / 2 + BATCH).min(2 * MANY);
    }
    // (a column may have come to number its values in another way meanwhile)
    kinds.met = kinds.met.max(g.list.len());
    if kinds.many() {
        return Ok(false);
    }
    let one = kinds.parts.is_empty();
    work::check()?;
    let nulls = kinds.nulls;
    way.args.resize_with(accs.len(), || Memo { nulls, ..Memo::default() });
    let (mut from, mut held) = (vec![], kinds.size());
    for (a, m) in accs.iter().zip(&mut way.args) {
        let Some(f) = From::new(a, s, m) else { return Ok(false) };
        // the numbers that a column's values stand for take up to this much
        held += match &f {
            From::Table(k) => k.size(),
            From::Field(f) => f.numbered().unwrap_or(0) * 24,
            From::Calc(c) => c.held(),
            From::Lapse(l) => l.from.held() + l.to.held(),
            From::Fixed(_) => 0,
        };
        if held > ROOM {
            return Ok(false);
        }
        from.push(f);
    }
    let (mut beside, mut grew): (Vec<Beside>, isize) = (vec![], 0);
    let crowd = kinds.few > MANY.min(s.rows() / 16 + BATCH);
    way.sums.resize_with(accs.len(), || None);
    for ((k, a), f) in accs.iter().enumerate().zip(&from) {
        let sum = matches!(a.op, Op::Sum | Op::Avg);
        let mut so_far = way.sums[k].take();
        beside.push(match (a.op, f) {
            (_, From::Fixed(v)) if sum && matches!(v.t, I32 | I64) => Beside::Times,
            // (small sums are put to those of the groups after each part, which takes long for many)
            (_, From::Field(f)) if sum && !crowd && so_far.is_none() && let Some(x) = Small::new(*f, s.rows()) => Beside::Small(x, vec![]),
            (_, From::Field(_) | From::Calc(_) | From::Lapse(_)) if sum => Beside::Sums(so_far.take().unwrap_or_default()),
            (Op::First, From::Field(_)) => Beside::First(vec![]),
            (Op::Last, From::Field(_)) => Beside::Last,
            (Op::Min | Op::Max, From::Field(f)) => match (f.wholes(), f.reals(), f.codes()) {
                (Some((v, _)), ..) => Beside::Wholes(v, vec![]),
                (_, Some(v), _) => Beside::Reals(v, vec![]),
                (.., Some(c)) => f.ranks(a.slots).map_or(Beside::No, |r| Beside::Ranks(c, r, vec![])),
                _ => Beside::No,
            },
            _ => Beside::No,
        });
        // (a column may have come to hold other values, which are summed up in another way now)
        grew += so_far.map_or(0, |t| put(&mut g.list, k, t));
    }
    // the numbers behind the values of a column that numbers them
    let tables: Vec<Option<Vec<(u8, f64, i64)>>> = (from.iter().zip(&beside))
        .map(|(f, b)| {
            let (From::Field(f), Beside::Sums(_)) = (f, b) else { return None };
            let n = f.numbered()?;
            Some((0..n).map(|c| f.of_code(c)).map(|v| (v.t, if v.t == DOUBLE { v.el().as_f64() } else { 0.0 }, if matches!(v.t, I32 | I64) { v.el().as_i64().unwrap_or(0) } else { 0 })).collect())
        })
        .collect();
    let (mut gs, mut nums, mut reals) = (vec![], vec![], vec![]);
    let ends = beside.iter().any(|b| matches!(b, Beside::Last));
    // all others count for themselves
    let counts = ends || beside.iter().any(|b| matches!(b, Beside::Times));
    let mut count: Vec<Count> = if ends { vec![] } else { std::mem::take(&mut way.count) };
    // the group of a row, with the bytes it took if it is new
    let make = |g: &mut Groups, k: &Kinds, row: usize| match k.parts.first().filter(|_| bare).map(|p| p.field.value(row)) {
        Some(v) => Ok(g.place(Some(if v.t == MISSING { V::null() } else { v }), accs)),
        None => key.of(&Ctx::new(&k.doc(row))).map(|v| g.place(Some(v), accs)),
    };
    let (mut over, before) = (false, mem.held());
    feed(&mut |rows| {
        if rows.len() == 0 || over {
            return Ok(());
        }
        work::spend(rows.len() / 32 * (1 + accs.len()))?;
        kinds.each(rows, &mut gs, |k, row| {
            let (i, n) = make(g, k, row)?;
            grew += n;
            Ok(i as u32)
        })?;
        way.rows += rows.len();
        if grew > 1 << 20 {
            mem.grow(std::mem::take(&mut grew))?;
            over |= g.full(mem);
        }
        over |= kinds.over || kinds.hopeless(way.rows);
        if over {
            return Ok(());
        }
        let n = g.list.len();
        count.resize(n, Count::default());
        let to = &mut count[..];
        if counts && one {
            to[0] = Count { n: to[0].n + rows.len() as u64, last: rows.at(rows.len() - 1) as u32 };
        } else if counts && !ends {
            gs.iter().for_each(|g| to[*g as usize].n += 1);
        } else if counts {
            gs.iter().enumerate().for_each(|(i, g)| {
                let c = &mut to[*g as usize];
                *c = Count { n: c.n + 1, last: rows.at(i) as u32 };
            });
        }
        for (k, ((a, f), b)) in accs.iter().zip(&mut from).zip(&mut beside).enumerate() {
            match b {
                Beside::Times | Beside::Last => {}
                Beside::Small(x, t) => {
                    t.resize(n, [0; 2]);
                    let t = &mut t[..];
                    match &*x {
                        Small::Codes(c, of) => rows.with(c, &gs, |g, c| {
                            let (t, x) = (&mut t[g as usize], of[c as usize]);
                            *t = [t[0] + x[0], t[1] + x[1]];
                        }),
                        Small::Whole(v, n) => rows.with(v, &gs, |g, x| {
                            let t = &mut t[g as usize];
                            *t = [t[0] + x as i64, t[1] + *n];
                        }),
                    }
                }
                Beside::Sums(t) => {
                    let state = |i: usize| if let St::Sum(s) = &g.list[i].st[k] { s.clone() } else { Sum::ZERO };
                    (t.len()..n).for_each(|i| t.push(state(i)));
                    match f {
                        From::Calc(c) => {
                            c.run(rows, &mut reals);
                            gs.iter().zip(&reals).for_each(|(g, x)| t[*g as usize].add_f64(*x));
                        }
                        From::Lapse(l) => gs.iter().enumerate().for_each(|(i, g)| {
                            if let Some(x) = l.of(rows.at(i)) {
                                t[*g as usize].add_whole(x, true);
                            }
                        }),
                        From::Field(f) => {
                            if let Some(v) = f.reals() {
                                rows.with(v, &gs, |g, x| t[g as usize].add_f64(f64::from_bits(x)));
                            } else if let Some((v, long)) = f.wholes() {
                                rows.with(v, &gs, |g, x| t[g as usize].add_whole(x as i64, long));
                            } else if let (Some(c), Some(of)) = (f.codes(), &tables[k]) {
                                rows.with(c, &gs, |g, c| {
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
                    if up { best(rows, v, &gs, t, f64::from_bits, |x, y| less(y, x) || other(x, y)) } else { best(rows, v, &gs, t, f64::from_bits, |x, y| less(x, y) || other(x, y)) }
                }
                Beside::Wholes(v, t) => {
                    t.resize(n, (i64::MIN, NEW));
                    if a.op == Op::Max { best_whole(rows, v, &gs, t, |x| x as i64) } else { best_whole(rows, v, &gs, t, |x| !(x as i64)) }
                }
                Beside::Ranks(c, of, t) => {
                    t.resize(n, (i64::MIN, NEW));
                    // what is null does not count
                    let up = a.op == Op::Max;
                    best_whole(rows, c, &gs, t, |c| match of.of[c as usize] as i64 {
                        0 => i64::MIN,
                        x if up => x,
                        x => -x,
                    });
                }
                Beside::No => {
                    let mut take = |g: u32, st: &mut Vec<crate::pipeline::groups::Group>, v: V| -> Res<()> {
                        grew += a.take(&mut st[g as usize].st[k], || Ok(v), EMPTY)?;
                        Ok(())
                    };
                    let l = &mut g.list;
                    match f {
                        From::Fixed(v) => gs.iter().try_for_each(|g| take(*g, l, V::of(v.el())))?,
                        From::Field(f) => gs.iter().enumerate().try_for_each(|(i, g)| take(*g, l, f.value(rows.at(i))))?,
                        From::Table(kinds) => {
                            kinds.each(rows, &mut nums, |k, row| {
                                let v = a.arg.eval(&Ctx::new(&k.doc(row)))?.owned();
                                k.bytes += v.b.len();
                                held += v.b.len();
                                k.over |= held > ROOM;
                                k.vals.push(v);
                                Ok(k.vals.len() as u32 - 1)
                            })?;
                            over |= kinds.over || kinds.hopeless(way.rows);
                            if over {
                                return Ok(());
                            }
                            gs.iter().zip(&nums).try_for_each(|(g, n)| take(*g, l, V::of(kinds.vals[*n as usize].el())))?;
                        }
                        From::Calc(_) | From::Lapse(_) => {}
                    }
                    // what collects so much under one lock gains nothing here
                    mem.grow(std::mem::take(&mut grew))?;
                    over |= g.full(mem) || mem.held() > before + ROOM;
                    if over {
                        return Ok(());
                    }
                }
            }
        }
        held = kinds.size() + from.iter().map(|f| if let From::Table(k) = f { k.size() } else { 0 }).sum::<usize>();
        over |= held > ROOM;
        Ok(())
    })?;
    if over {
        return Ok(false);
    }
    let mut kept = held;
    for (k, ((a, f), b)) in accs.iter().zip(&from).zip(beside).enumerate() {
        let l = &mut g.list;
        let mut feed = |i: usize, row: u32| -> Res<()> {
            if row != NEW {
                grew += a.take(&mut l[i].st[k], || Ok(f.value(row)), EMPTY)?;
            }
            Ok(())
        };
        match b {
            Beside::No => {}
            Beside::Times if ends => times(l, k, a, &count),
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
            Beside::Sums(t) => {
                kept += t.capacity() * std::mem::size_of::<Sum>();
                way.sums[k] = Some(t);
            }
            Beside::Last => count.iter().enumerate().filter(|c| c.1.n > 0).try_for_each(|(i, c)| feed(i, c.last))?,
            Beside::First(t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r))?,
            Beside::Reals(_, t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r.1))?,
            Beside::Wholes(_, t) | Beside::Ranks(_, _, t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r.1))?,
        }
    }
    if !ends {
        kept += count.capacity() * std::mem::size_of::<Count>();
        way.count = count;
    }
    grew += kept as isize - std::mem::replace(&mut way.held, kept) as isize;
    way.key = kinds.memo();
    for (m, f) in way.args.iter_mut().zip(from) {
        if let From::Table(k) = f {
            *m = k.memo();
        }
    }
    work::check()?;
    mem.grow(grew)?;
    Ok(!g.full(mem))
}

/// For a $group that only makes pairs, such as of a month and a customer, and one after it that counts them by a part of them: how many
/// different ones there are is told from one bit for each pair, without making the groups of the first.
#[derive(Default)]
pub struct Pairs {
    key: Memo,
    /// What the keys of the first are without the field of whole numbers, and for each its group in the second.
    parts: Option<Groups>,
    of: Vec<usize>,
    /// For each of these which numbers were met, from `least` on, and how many.
    met: Vec<(Vec<u64>, u64)>,
    least: i64,
    /// Words for the numbers of one part.
    words: usize,
    /// The bytes of these bits.
    held: usize,
    pub rows: usize,
}
/// Bytes for the bits of all pairs.
const BITS: usize = 32 << 20;
/// The fields of a first key that are taken as they are and for nothing else, so that they might hold whole numbers.
fn alone(key: &Key) -> Vec<(&[u8], String)> {
    let Key::Ex(Ex::Obj(v)) = key else { return vec![] };
    let names: Vec<Vec<String>> = v.iter().map(|x| named(&x.1)).collect();
    let once = |i: usize| matches!(v[i].1, Ex::Path(None, _)) && names.iter().enumerate().all(|(j, n)| i == j || !n.contains(&names[i][0]));
    (0..v.len()).filter(|i| once(*i)).map(|i| (&v[i].0[..], names[i][0].clone())).collect()
}
/// Does it give equal values for equal ones? 1 and 1.0 are the same part of a key, and which of them stands for both can differ between
/// pairs, but $type for one tells them apart.
fn alike(e: &Ex) -> bool {
    match e {
        Ex::Const(_) | Ex::Path(None, _) => true,
        Ex::Obj(v) => v.iter().all(|x| alike(&x.1)),
        _ => false,
    }
}
/// Which field that could be: one that the second $group does not look at.
fn wide<'a>(key: &'a Key, accs: &[AccDef], then: (&Key, &[AccDef])) -> Vec<(&'a [u8], String)> {
    let mut o = vec![];
    let ints = |a: &AccDef| a.op == Op::Sum && matches!(&a.arg, Ex::Const(v) if matches!(v.t, I32 | I64));
    if !accs.is_empty() || matches!(then.0, Key::Bucket(..)) || !alike(then.0.ex()) || !then.0.deps(&mut o) || !then.1.iter().all(ints) {
        return vec![];
    }
    // it looks at parts of the first key and nothing else
    let Some(o) = o.iter().map(|p| p.strip_prefix("_id.").map(|p| p.split('.').next().unwrap().as_bytes().to_vec())).collect::<Option<Vec<_>>>() else { return vec![] };
    alone(key).into_iter().filter(|x| !o.iter().any(|p| p == x.0)).collect()
}
impl Pairs {
    pub fn fits(key: &Key, accs: &[AccDef], then: (&Key, &[AccDef])) -> bool {
        !wide(key, accs, then).is_empty()
    }
    /// Takes rows in, as `group` does. The groups of the second are complete only after `end`.
    pub fn take(&mut self, s: Table, key: &Key, accs: &[AccDef], then: (&Key, &[AccDef]), g: &mut Groups, mem: &mut Mem, feed: &mut dyn FnMut(&mut dyn FnMut(Rows) -> Res<()>) -> Res<()>) -> Res<bool> {
        work::check()?;
        // of several fields the one with the most different numbers
        let span = |n: &str| s.field(n).and_then(|f| f.wholes().zip(f.range())).map(|((v, _), (lo, hi))| (hi as i128 - lo as i128, lo, hi, v));
        let best = wide(key, accs, then).into_iter().filter_map(|(_, n)| span(&n).map(|x| (x.0, x, n))).max_by_key(|x| x.0);
        let Some((_, (n, lo, hi, vals), name)) = best else { return Ok(false) };
        if self.words == 0 {
            if n > SPACE.min(16 * s.rows()) as i128 {
                return Ok(false);
            }
            // new ones are mostly greater
            (self.least, self.words) = (lo, (n as usize + n as usize / 8) / 64 + 16);
        }
        if lo < self.least || hi as i128 - self.least as i128 >= self.words as i128 * 64 {
            return Ok(false);
        }
        let Some(mut kinds) = Kinds::but(key.ex(), s, std::mem::take(&mut self.key), None, Some(&name)) else { return Ok(false) };
        if kinds.many() {
            return Ok(false);
        }
        let (mut gs, mut over, mut grew, mut bits) = (vec![], false, 0, 0);
        feed(&mut |rows| {
            if over || rows.len() == 0 {
                return Ok(());
            }
            work::spend(rows.len() / 32)?;
            let (parts, of, met, words) = (self.parts.get_or_insert_with(Groups::new), &mut self.of, &mut self.met, self.words);
            kinds.each(rows, &mut gs, |k, row| {
                let v = key.of(&Ctx::new(&k.doc(row)))?.owned();
                let (at, n) = parts.place(Some(V::of(v.el())), &[]);
                if at < of.len() {
                    return Ok(at as u32);
                }
                grew += n;
                if parts.list.len() * words * 8 > BITS {
                    k.over = true;
                    return Ok(0);
                }
                let mut d = vec![];
                let o = d.begin();
                d.raw(v.t, b"_id", &v.b);
                d.end(o);
                let (i, n) = g.place(Some(then.0.of(&Ctx::new(&d))?), then.1);
                grew += n;
                bits += words * 8;
                of.push(i);
                met.push((vec![0; words], 0));
                Ok(at as u32)
            })?;
            self.rows += rows.len();
            over |= kinds.over;
            if over {
                return Ok(());
            }
            self.held += bits;
            mem.grow(std::mem::take(&mut grew) + std::mem::take(&mut bits) as isize)?;
            over |= g.full(mem);
            let least = self.least;
            rows.with(vals, &gs, |p, x| {
                let n = (x as i64).wrapping_sub(least) as usize;
                let (has, count) = &mut met[p as usize];
                let (w, bit) = (&mut has[n / 64], 1 << (n % 64));
                *count += (*w & bit == 0) as u64;
                *w |= bit;
            });
            Ok(())
        })?;
        self.key = kinds.memo();
        work::check()?;
        Ok(!over)
    }
    /// Gives the second its counts. The bits are of no more use, which `mem` has to be told.
    pub fn end(self, accs: &[AccDef], g: &mut Groups) -> isize {
        for (k, a) in accs.iter().enumerate() {
            let mut count = vec![Count::default(); g.list.len()];
            self.of.iter().zip(&self.met).for_each(|(i, m)| count[*i].n += m.1);
            times(&mut g.list, k, a, &count);
        }
        -(self.held as isize)
    }
}
