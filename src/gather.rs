//! $group over columns (see `cols`): which group each record belongs to and what its accumulators take in, without a look at the
//! documents. What an expression makes of numbered values is worked out once for each combination of them. The result is, to
//! the last digit and in the same order, what taking the documents in one by one gives.
use crate::acc::{AccDef, Op, St};
use crate::agg::{Hash64, Key, set_path};
use crate::bson::*;
use crate::cols::{Field, Store};
use crate::err::*;
use crate::expr::{Ctx, Ex, Held};
use crate::groups::Groups;
use crate::sum::{Few, Sum};
use crate::work;
use std::collections::HashMap;

/// Records that are taken through at a time.
pub const BATCH: usize = 4096;
/// Combinations of numbered values up to which each has a place in a table.
const SPACE: usize = 1 << 20;
/// Stands for a combination that was not met yet.
const NEW: u32 = u32::MAX;

/// Does it give the same each time, and need no more than the document?
fn steady(e: &Ex) -> bool {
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
    fn copy<T: Copy, U>(&self, v: &[T], out: &mut Vec<U>, f: impl Fn(T) -> U) {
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
fn grain(c: &crate::ops::Call) -> Option<(i64, &Ex)> {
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
/// How the values of a field get numbers.
enum By<'a> {
    Code(&'a [u16]),
    /// Dates by the part of time they fall into: the first date, and what to multiply by in place of a division.
    Time(&'a [u64], u64, u64),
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
    /// Where what was worked out for each combination is.
    at: Vec<u32>,
    nums: Vec<u32>,
}
impl<'a> Kinds<'a> {
    fn new(e: &Ex, s: &'a Store) -> Option<Kinds<'a>> {
        let mut steps = HashMap::new();
        grains(e, &mut steps);
        let (mut parts, mut space) = (vec![], Some(1));
        for name in named(e) {
            let field = s.field(&name)?;
            let time = steps.get(&name).filter(|g| **g > 0).and_then(|g| {
                let (v, lo, hi) = field.dates()?;
                let first = lo.div_euclid(*g) * g;
                let (span, times) = (hi.checked_sub(first)? as u64, u64::MAX / *g as u64 + 1);
                // zones were kept to the second long ago
                (*g < 1 << 27 && span < u64::MAX / *g as u64 && lo > 100_000_000_000).then_some((By::Time(v, first as u64, times), span as usize / *g as usize + 1))
            });
            let (by, most) = match (field.codes(), time) {
                (Some(c), _) => (By::Code(c), field.numbered()),
                (_, Some((by, n))) => (by, Some(n)),
                _ => (By::Own(Numbers::default()), None),
            };
            space = space.zip(most).map(|(a, b)| a * b).filter(|n| *n <= SPACE);
            parts.push(Part { pairs: (!parts.is_empty() && space.is_none()).then(Numbers::default), name, field, by, most });
        }
        Some(Kinds { at: vec![NEW; space.unwrap_or(0)], parts, nums: vec![] })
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
                (By::Time(v, from, times), _) if first => {
                    let (from, times) = (*from, *times as u128);
                    rows.copy(v, nums, |x| ((x.wrapping_sub(from) as u128 * times) >> 64) as u32);
                }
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
                            By::Time(v, from, times) => ((v[r].wrapping_sub(*from) as u128 * *times as u128) >> 64) as u32,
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
        }
    }
    /// Gives what `make` has for each row's combination, asked once.
    fn each(&mut self, rows: Rows, out: &mut Vec<u32>, mut make: impl FnMut(&Kinds, usize) -> Res<u32>) -> Res<()> {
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
        if self.parts.iter().any(|p| p.pairs.is_some() || p.most.is_none()) {
            let most = self.nums.iter().max().map_or(0, |n| *n as usize + 1);
            if most > self.at.len() {
                self.at.resize(most.next_power_of_two(), NEW);
            }
        }
        let (at, mut some) = (&self.at[..], false);
        out.extend(self.nums.iter().map(|n| {
            let x = at[*n as usize];
            some |= x == NEW;
            x
        }));
        if some {
            for i in 0..out.len() {
                if out[i] == NEW {
                    let n = self.nums[i] as usize;
                    if self.at[n] == NEW {
                        work::spend(8)?;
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
            let v = p.field.value(row);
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
    Real(&'a [u64], f64),
    Whole(&'a [u64], f64),
    Table(&'a [u16], Vec<f64>),
    Mul(Box<[Calc<'a>; 2]>),
    Add(Box<[Calc<'a>; 2]>),
    Sub(Box<[Calc<'a>; 2]>),
}
impl<'a> Calc<'a> {
    fn field(f: Field<'a>) -> Option<(Calc<'a>, bool)> {
        if let Some(v) = f.reals() {
            return Some((Calc::Real(v, f.size()), true));
        }
        if let Some((v, _)) = f.wholes() {
            return Some((Calc::Whole(v, f.size()), false));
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
    fn new(e: &Ex, s: &'a Store) -> Option<(Calc<'a>, bool)> {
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
    /// No value is farther from zero, except NaN.
    fn size(&self) -> f64 {
        let up = |x: f64| x * (1.0 + 1e-12);
        match self {
            Calc::Fixed(x) => x.abs(),
            Calc::Real(_, n) | Calc::Whole(_, n) => *n,
            Calc::Table(_, v) => v.iter().fold(0.0, |a, b| a.max(b.abs())),
            Calc::Mul(x) => up(x[0].size() * x[1].size()),
            Calc::Add(x) | Calc::Sub(x) => up(x[0].size() + x[1].size()),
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
            Calc::Real(v, _) => rows.copy(v, out, f64::from_bits),
            Calc::Whole(v, _) => rows.copy(v, out, |x| x as i64 as f64),
            Calc::Table(c, v) => rows.copy(c, out, |c| v[c as usize]),
        }
    }
}

/// Sums of doubles, added up in an order of their own, and what is needed to tell in the end which double the sum in the order of
/// the documents gives (see `Sum`).
///
/// Every number is cut in two at the same place, so that no digit of the upper parts is lost however they are added up; the lower
/// ones are so small that what they lose hardly matters. This gives the true sum but for a tiny error, whose limit is kept.
/// `Sum` comes as close to it, and gives the double next to the true sum less what was rounded off when the last number was
/// added to the small part it keeps aside. Where that leaves more than one possible double, the last step is done again with
/// each state that it can have begun with. If there is still more than one, `Sum` has to do the work.
pub struct Quick {
    /// Every number is less than 2 to this power.
    size: i32,
    /// Added to a number and taken away again, it cuts off the lower part.
    cut: f64,
    /// The lower parts are at most half of this.
    unit: f64,
    /// No more than that can be added up.
    rows: usize,
    /// Is any lower part not 0?
    fine: bool,
    all: Vec<Close>,
}
#[derive(Clone, Copy)]
struct Close {
    high: f64,
    low: f64,
    off: f64,
    last: f64,
    n: u64,
}
fn two(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let c = s - a;
    (s, (a - (s - c)) + (b - c))
}
fn power(n: i32) -> f64 {
    f64::from_bits(((n + 1023) as u64) << 52)
}
impl Quick {
    /// For up to so many numbers that are not farther from zero than `most`. None: these can't be added up like this.
    pub fn new(most: f64, rows: usize) -> Option<Quick> {
        let many = (rows.max(256) * 2).next_power_of_two().trailing_zeros() as i32;
        if !(1e-200..1e200).contains(&most) && most != 0.0 || many > 28 {
            return None;
        }
        let size = if most == 0.0 { 1 } else { ((most.to_bits() >> 52) as i32 & 0x7FF) - 1022 };
        let unit = power(size + many - 53);
        Some(Quick { size, unit, rows: 1 << many, cut: unit * power(52) * 1.5, fine: false, all: vec![] })
    }
    /// Takes in what was added up for each slot, `to` telling its group, of which there are so many.
    fn take(&mut self, part: &mut [Added], groups: usize, to: impl Fn(usize) -> usize) {
        const NONE: Close = Close { high: 0.0, low: 0.0, off: 0.0, last: 0.0, n: 0 };
        self.all.resize(groups, NONE);
        let (tiny, small, size) = (self.unit * power(-54), power(-101), power(self.size));
        for (i, p) in part.iter_mut().enumerate().filter(|x| x.1[2] > 0.0) {
            let (a, n) = (&mut self.all[to(i)], p[2]);
            a.off += n * n * tiny + n * small * (a.high.abs() + n * size);
            let (s, x) = two(a.high, p[0]);
            let (s, y) = two(s, p[1]);
            (a.high, a.low) = two(s, a.low + (x + y));
            a.last = p[3];
            a.n += n as u64;
            *p = [0.0; 4];
        }
    }
    /// The sum in the order of the documents, if there is no doubt about it.
    fn sum(&self, a: &Close) -> Option<f64> {
        if !a.high.is_finite() {
            return None;
        }
        if a.n == 1 || !self.fine && a.low == 0.0 {
            return Some(a.high); // no step lost anything
        }
        let near = |high: f64, low: f64, by: f64| [high + (low - by), high + (low + by)];
        let last = power(self.size - 52) + a.off * 2.0;
        let [x, y] = near(a.high, a.low, last);
        if x == y {
            return Some(x);
        }
        let (s, e) = two(a.high, -a.last);
        let (high, low) = two(s, a.low + e);
        let [x, y] = near(high, low, last);
        if x != y && x.next_up() != y {
            return None;
        }
        let mut found = None;
        for sum in near(high, low, last) {
            let rest = (high - sum) + low;
            for rest in [rest - a.off * 2.0, rest + a.off * 2.0] {
                let s = sum + (a.last + rest);
                if found.is_some_and(|f| f != s) {
                    return None;
                }
                found = Some(s);
            }
        }
        found
    }
}
/// The sums of the upper and lower parts of some numbers, how many there are, and the last one.
type Added = [f64; 4];
/// Adds up both parts of each number for its slot. `of` reads the numbers. True: some lower part is not 0.
fn cut_up<T: Copy>(xs: &[T], of: impl Fn(T) -> f64 + Copy, gs: &[u32], one: bool, cut: f64, part: &mut [Added]) -> bool {
    if one {
        return cut_all(xs, of, cut, &mut part[gs[0] as usize]);
    }
    const RUN: usize = 64;
    let (mut fine, mut some) = (0, false);
    for (xs, gs) in xs.chunks(RUN).zip(gs.chunks(RUN)) {
        // documents that came at the same time often belong together
        if gs[0] == gs[gs.len() - 1] && gs.iter().fold(0, |d, g| d | (g ^ gs[0])) == 0 {
            some |= cut_all(xs, of, cut, &mut part[gs[0] as usize]);
            continue;
        }
        for (x, g) in xs.iter().zip(gs) {
            let x = of(*x);
            let h = (x + cut) - cut;
            let l = x - h;
            fine |= l.to_bits() << 1;
            let p = &mut part[*g as usize];
            *p = [p[0] + h, p[1] + l, p[2] + 1.0, x];
        }
    }
    some || fine != 0
}
/// The same when all are for one slot.
fn cut_all<T: Copy>(xs: &[T], of: impl Fn(T) -> f64 + Copy, cut: f64, p: &mut Added) -> bool {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        #[target_feature(enable = "avx2")]
        fn fast<T: Copy>(xs: &[T], of: impl Fn(T) -> f64 + Copy, cut: f64, p: &mut Added) -> bool {
            cut_one(xs, of, cut, p)
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(xs, of, cut, p) };
    }
    cut_one(xs, of, cut, p)
}
#[inline(always)]
fn cut_one<T: Copy>(xs: &[T], of: impl Fn(T) -> f64, cut: f64, p: &mut Added) -> bool {
    const LANES: usize = 16;
    let (mut high, mut low, mut fine) = ([0.0; LANES], [0.0; LANES], [0; LANES]);
    let (many, rest) = xs.as_chunks::<LANES>();
    for x in many {
        for i in 0..LANES {
            let x = of(x[i]);
            let h = (x + cut) - cut;
            let l = x - h;
            high[i] += h;
            low[i] += l;
            fine[i] |= l.to_bits() << 1;
        }
    }
    for x in rest {
        let h = (of(*x) + cut) - cut;
        high[0] += h;
        low[0] += of(*x) - h;
        fine[0] |= (of(*x) - h).to_bits() << 1;
    }
    *p = [p[0] + high.iter().sum::<f64>(), p[1] + low.iter().sum::<f64>(), p[2] + xs.len() as f64, of(xs[xs.len() - 1])];
    fine.iter().any(|x| *x != 0)
}

/// Where an accumulator gets its values from.
enum From<'a> {
    Fixed(&'a V<'static>),
    Field(Field<'a>),
    /// Worked out once for each combination.
    Table(Kinds<'a>, Vec<V<'static>>),
    /// Worked out for each row.
    Each(Ex, Vec<Field<'a>>),
    Calc(Calc<'a>),
    /// Somewhere else.
    Gone,
}
impl<'a> From<'a> {
    fn new(a: &'a AccDef, s: &'a Store) -> Option<From<'a>> {
        if let Ex::Const(v) = &a.arg {
            return Some(From::Fixed(v));
        }
        if let Ex::Path(None, _) = &a.arg {
            return s.field(&named(&a.arg)[0]).map(From::Field);
        }
        let k = Kinds::new(&a.arg, s)?;
        if k.space() <= SPACE / 8 {
            return Some(From::Table(k, vec![]));
        }
        if matches!(a.op, Op::Sum | Op::Avg)
            && let Some((c, true)) = Calc::new(&a.arg, s)
        {
            return Some(From::Calc(c));
        }
        let mut e = a.arg.clone();
        // what lies deeper has no place among the held ones
        let held = !k.parts.iter().any(|p| p.name.contains('.')) && e.hold(&mut |n| k.parts.iter().position(|p| p.name.as_bytes() == n).map(|i| (0, i))).is_some();
        Some(if held { From::Each(e, k.parts.into_iter().map(|p| p.field).collect()) } else { From::Table(k, vec![]) })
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
    /// The same in one number, with the count from 40 bits on, when all are ints, or longs.
    Tight(&'a [u16], Vec<i64>, bool),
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
        let long = t.iter().any(|x| x[1] >> LONGS > 0);
        let same = t.iter().all(|x| x[1] == 0 || (x[1] >> LONGS > 0) == long);
        if same && rows as f64 * f.size() < (1u64 << 38) as f64 {
            return Some(Small::Tight(f.codes()?, t.iter().map(|x| x[0] + ((x[1] & 1) << LONGS)).collect(), long));
        }
        Some(Small::Codes(f.codes()?, t))
    }
}
/// What the groups have of an accumulator, while it is kept beside them.
enum Beside<'a> {
    No,
    Sums(Vec<Sum>),
    /// How often a fixed whole number was added.
    Times,
    Quick(Calc<'a>, Vec<Added>),
    Small(Small<'a>, Vec<[i64; 2]>),
    Last,
    First(Vec<u32>),
    /// The row with the least or greatest value, in numbers that have the same order.
    Reals(&'a [u64], Vec<(f64, u32)>),
    Wholes(&'a [u64], Vec<(i64, u32)>),
    Ranks(&'a [u16], Vec<i64>, Vec<(i64, u32)>),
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
/// Could a number of these rows take the place of the best so far?
fn any_better(rows: Rows, v: &[u64], best: f64, up: bool) -> bool {
    #[inline(always)]
    fn any(v: &[u64], best: f64, up: bool) -> bool {
        // so it is if either is NaN
        let test = |f: fn(f64, f64) -> bool| v.iter().fold(0, |any, x| any | f(f64::from_bits(*x), best) as u64) != 0;
        if up { test(|x, b| !(x <= b)) } else { test(|x, b| !(x >= b)) }
    }
    let Rows::Span(from, n) = rows else { return true };
    let v = &v[from..from + n];
    if best == 0.0 {
        return true; // an equal zero may have another sign
    }
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        #[target_feature(enable = "avx2")]
        fn fast(v: &[u64], best: f64, up: bool) -> bool {
            any(v, best, up)
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, best, up) };
    }
    any(v, best, up)
}

/// How a $group goes about it, from one call of `group` to the next.
pub struct Way {
    /// Documents of the collection, and of these about so many that will be taken.
    pub rows: usize,
    pub likely: usize,
    /// How the sums of doubles are added up fast, for each accumulator that has any.
    quick: Option<Vec<Option<Quick>>>,
    /// They are to be added up one after the other.
    slow: bool,
    /// There are combinations of values that belong to one group.
    mapped: bool,
    /// It has to begin again, in another way.
    again: bool,
    /// The groups of all combinations met so far, as long as the columns stay as they were.
    known: (u64, Vec<u32>),
}
impl Way {
    pub fn new(rows: usize) -> Way {
        Way { rows, likely: rows, quick: None, slow: false, mapped: false, again: false, known: (0, vec![]) }
    }
    /// Puts the sums into the groups. False: for some the last digit is not certain.
    pub fn settle(&mut self, g: &mut Groups) -> bool {
        for (k, q) in self.quick.iter().flatten().enumerate().filter_map(|(k, q)| Some((k, q.as_ref()?))) {
            for (g, a) in g.list.iter_mut().zip(&q.all).filter(|x| x.1.n > 0) {
                let (Some(x), St::Sum(s)) = (q.sum(a), &mut g.st[k]) else {
                    (self.slow, self.again) = (true, true);
                    return false;
                };
                *s = Sum::of(x, a.n);
            }
        }
        true
    }
    /// Is it worth another try, with groups that are empty again?
    pub fn again(&mut self) -> bool {
        (self.quick, self.known) = (None, (0, vec![]));
        std::mem::take(&mut self.again)
    }
}
/// How many rows a slot got, and the last of them.
#[derive(Clone, Copy, Default)]
struct Count {
    n: u64,
    last: u32,
}
/// Takes rows into the groups. `feed` gives them, some at a time. None: it can't be done, at least not in this way, and what has
/// happened so far is of no use, nor is it after an error. Gives the bytes the groups grew by.
///
/// What is kept beside the groups has a slot for each of them. If there are few combinations of the key's values, each of these
/// has one instead: then nobody needs to know which group a row belongs to until the end.
pub fn group(s: &Store, key: &Key, accs: &[AccDef], g: &mut Groups, way: &mut Way, feed: &mut dyn FnMut(&mut dyn FnMut(Rows) -> Res<()>) -> Res<()>) -> Res<Option<isize>> {
    const DIRECT: usize = 1024;
    let ex = match key {
        Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
    };
    let bare = matches!(key, Key::Ex(Ex::Path(None, _)));
    let Some(mut kinds) = Kinds::new(ex, s) else { return Ok(None) };
    let one = kinds.parts.is_empty();
    let lasting = !kinds.at.is_empty() && !kinds.parts.iter().any(|p| matches!(p.by, By::Own(_)));
    if lasting && way.known.0 == s.turn() && way.known.1.len() == kinds.at.len() {
        kinds.at = std::mem::take(&mut way.known.1);
    }
    work::check()?;
    let Some(mut from) = accs.iter().map(|a| From::new(a, s)).collect::<Option<Vec<_>>>() else { return Ok(None) };
    let plan = way.quick.get_or_insert_with(|| {
        // with few numbers in a group too many of the sums would remain in doubt, and there is little to win
        let some = kinds.parts.iter().filter(|p| !matches!(p.by, By::Time(..))).fold(1, |n: usize, p| n.saturating_mul(p.most.unwrap_or(usize::MAX)));
        let slow = way.slow || some > way.likely / 256;
        let quick = |(a, f): (&AccDef, &From)| {
            let real = matches!(a.op, Op::Sum | Op::Avg) && !slow;
            match f {
                From::Field(f) if real => Calc::field(*f).filter(|c| c.1).and_then(|c| Quick::new(c.0.size(), way.rows)),
                From::Calc(c) if real => Quick::new(c.size(), way.rows),
                _ => None,
            }
        };
        accs.iter().zip(&from).map(quick).collect()
    });
    let mut beside: Vec<Beside> = vec![];
    for ((a, f), q) in accs.iter().zip(&mut from).zip(&*plan) {
        let sum = matches!(a.op, Op::Sum | Op::Avg);
        if let Some(q) = q {
            let c = match std::mem::replace(f, From::Gone) {
                From::Field(f) => Calc::field(f).filter(|c| c.1).map(|c| c.0),
                From::Calc(c) => Some(c),
                _ => None,
            };
            let Some(c) = c.filter(|c| c.size() < power(q.size) && s.rows() <= q.rows) else { return Ok(None) };
            beside.push(Beside::Quick(c, vec![]));
            continue;
        }
        beside.push(match (a.op, &*f) {
            (_, From::Fixed(v)) if sum && matches!(v.t, I32 | I64) => Beside::Times,
            (_, From::Field(f)) if sum => Small::new(*f, s.rows()).map_or(Beside::Sums(vec![]), |x| Beside::Small(x, vec![])),
            (_, From::Calc(_)) => Beside::Sums(vec![]),
            (Op::First, From::Field(_)) => Beside::First(vec![]),
            (Op::Last, From::Field(_)) => Beside::Last,
            (Op::Min | Op::Max, From::Field(f)) => match (f.wholes(), f.reals(), f.codes()) {
                (Some((v, _)), ..) => Beside::Wholes(v, vec![]),
                (_, Some(v), _) => Beside::Reals(v, vec![]),
                (.., Some(c)) => f.ranks(a.op == Op::Max, a.slots).map_or(Beside::No, |r| Beside::Ranks(c, r, vec![])),
                _ => Beside::No,
            },
            _ => Beside::No,
        });
    }
    let direct = !way.mapped && !one && kinds.space() <= DIRECT && kinds.space() <= way.likely && !beside.iter().any(|b| matches!(b, Beside::No | Beside::Sums(_)));
    // the numbers behind the values of a column that numbers them
    let tables: Vec<Option<Vec<(u8, f64, i64)>>> = (from.iter().zip(&beside))
        .map(|(f, b)| {
            let (From::Field(f), Beside::Sums(_)) = (f, b) else { return None };
            let n = f.numbered()?;
            Some((0..n).map(|c| f.of_code(c)).map(|v| (v.t, if v.t == DOUBLE { v.el().as_f64() } else { 0.0 }, if matches!(v.t, I32 | I64) { v.el().as_i64().unwrap_or(0) } else { 0 })).collect())
        })
        .collect();
    let (mut gs, mut nums, mut reals, mut grew) = (vec![], vec![], vec![], 0);
    let hurry = beside.iter().any(|b| matches!(b, Beside::Quick(..)));
    let ends = beside.iter().any(|b| matches!(b, Beside::Last));
    // `Quick` counts for itself, and that will do for the others
    let counts = ends || !hurry;
    let mut count: Vec<Count> = vec![];
    fn hand_in(beside: &mut [Beside], plan: &mut [Option<Quick>], count: Option<&mut Vec<Count>>, groups: usize, to: impl Fn(usize) -> usize) {
        let mut parts = beside.iter_mut().zip(plan).filter_map(|(b, q)| if let (Beside::Quick(_, part), Some(q)) = (b, q) { Some((part, q)) } else { None }).peekable();
        if let (Some(count), Some((part, _))) = (count, parts.peek()) {
            count.iter_mut().zip(part.iter()).for_each(|(c, p)| c.n += p[2] as u64);
        }
        parts.for_each(|(part, q)| q.take(part, groups, &to));
    }
    // the group of a row, with the bytes it took if it is new
    let make = |g: &mut Groups, k: &Kinds, row: usize| match k.parts.first().filter(|_| bare).map(|p| p.field.value(row)) {
        Some(v) => Ok(g.place(Some(if v.t == MISSING { V::null() } else { v }), accs)),
        None => key.of(&Ctx::new(&k.doc(row))).map(|v| g.place(Some(v), accs)),
    };
    let mut twice = false;
    feed(&mut |rows| {
        if rows.len() == 0 || twice {
            return Ok(());
        }
        work::spend(rows.len() / 32 * (1 + accs.len()))?;
        if direct {
            kinds.number(rows);
            std::mem::swap(&mut gs, &mut kinds.nums);
        } else {
            kinds.each(rows, &mut gs, |k, row| {
                let (i, n) = make(g, k, row)?;
                grew += n;
                Ok(i as u32)
            })?;
        }
        let n = if direct { kinds.at.len() } else { g.list.len() };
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
                Beside::Quick(c, part) => {
                    part.resize(n, [0.0; 4]);
                    let Some(q) = &mut plan[k] else { continue };
                    q.fine |= match (&*c, rows) {
                        (Calc::Real(v, _), Rows::Span(from, n)) => cut_up(&v[from..from + n], f64::from_bits, &gs, one, q.cut, part),
                        _ => {
                            c.run(rows, &mut reals);
                            cut_up(&reals, |x| x, &gs, one, q.cut, part)
                        }
                    };
                }
                Beside::Small(x, t) => {
                    t.resize(n, [0; 2]);
                    let t = &mut t[..];
                    match &*x {
                        Small::Codes(c, of) => rows.with(c, &gs, |g, c| {
                            let (t, x) = (&mut t[g as usize], of[c as usize]);
                            *t = [t[0] + x[0], t[1] + x[1]];
                        }),
                        Small::Tight(c, of, _) => rows.with(c, &gs, |g, c| t[g as usize][0] += of[c as usize]),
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
                    let (first, up, slots) = (&t[gs[0] as usize], a.op == Op::Max, a.slots);
                    if one && first.1 != NEW && !any_better(rows, v, first.0, up) {
                        continue;
                    }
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
                    best_whole(rows, c, &gs, t, |c| of[c as usize]);
                }
                Beside::No => {
                    let mut take = |g: u32, st: &mut Vec<crate::groups::Group>, v: V| -> Res<()> {
                        grew += a.take(&mut st[g as usize].st[k], || Ok(v), EMPTY)?;
                        Ok(())
                    };
                    let l = &mut g.list;
                    match f {
                        From::Fixed(v) => gs.iter().try_for_each(|g| take(*g, l, V::of(v.el())))?,
                        From::Field(f) => gs.iter().enumerate().try_for_each(|(i, g)| take(*g, l, f.value(rows.at(i))))?,
                        From::Table(kinds, vals) => {
                            kinds.each(rows, &mut nums, |k, row| {
                                vals.push(a.arg.eval(&Ctx::new(&k.doc(row)))?.owned());
                                Ok(vals.len() as u32 - 1)
                            })?;
                            gs.iter().zip(&nums).try_for_each(|(g, n)| take(*g, l, V::of(vals[*n as usize].el())))?;
                        }
                        From::Each(e, fields) => {
                            let mut v: Vec<V> = Vec::with_capacity(fields.len());
                            for (i, g) in gs.iter().enumerate() {
                                v.clear();
                                v.extend(fields.iter().map(|f| f.value(rows.at(i))));
                                let held = Held { v: &v, up: None };
                                take(*g, l, e.eval(&Ctx::holding(&held))?.owned())?;
                            }
                        }
                        From::Calc(_) | From::Gone => {}
                    }
                }
            }
        }
        if direct {
            // new ones among the slots get their groups, in the order in which they came
            let came = |i: usize| count[i].n > 0 || beside.iter().any(|b| matches!(b, Beside::Quick(_, p) if p[i][2] > 0.0));
            if (0..n).any(|i| kinds.at[i] == NEW && came(i)) {
                for (i, slot) in gs.iter().enumerate() {
                    if kinds.at[*slot as usize] == NEW {
                        work::spend(8)?;
                        let (to, more) = make(g, &kinds, rows.at(i))?;
                        grew += more;
                        let to = to as u32;
                        // of two slots nobody could tell which got the last row
                        twice |= kinds.at.contains(&to);
                        kinds.at[*slot as usize] = to;
                    }
                }
            }
        }
        // the fewer numbers are added up at a time, the less their lower parts lose
        if hurry && n <= 64 {
            hand_in(&mut beside, plan, (!counts).then_some(&mut count), g.list.len(), |i| if direct { kinds.at[i] as usize } else { i });
        }
        Ok(())
    })?;
    if twice || hurry && g.list.len() > way.likely / 64 {
        (way.mapped, way.again) = (way.mapped || twice, true);
        way.slow |= !twice;
        return Ok(None);
    }
    let to = |i: usize| if direct { kinds.at[i] as usize } else { i };
    hand_in(&mut beside, plan, (!counts).then_some(&mut count), g.list.len(), to);
    for (k, ((a, f), b)) in accs.iter().zip(&from).zip(beside).enumerate() {
        let l = &mut g.list;
        let mut feed = |i: usize, row: u32| -> Res<()> {
            if row != NEW {
                grew += a.take(&mut l[to(i)].st[k], || Ok(f.value(row)), EMPTY)?;
            }
            Ok(())
        };
        match b {
            Beside::No | Beside::Quick(..) => {}
            Beside::Times => {
                let From::Fixed(v) = f else { continue };
                let x = v.el().as_i64().unwrap_or(0);
                for (i, c) in count.iter().enumerate().filter(|c| c.1.n > 0) {
                    if let St::Sum(s) = &mut l[to(i)].st[k] {
                        s.add_times(x, v.t == I64, c.n);
                    }
                }
            }
            Beside::Small(x, mut t) => {
                if let Small::Tight(_, _, long) = x {
                    for t in &mut t {
                        let n = (t[0] + (1 << (LONGS - 1))) >> LONGS;
                        *t = [t[0] - (n << LONGS), n + (((long && n > 0) as i64) << LONGS)];
                    }
                }
                for (i, [x, n]) in t.into_iter().enumerate().filter(|t| t.1[1] > 0) {
                    let St::Sum(s) = &mut l[to(i)].st[k] else { continue };
                    if !s.exact() {
                        return Ok(None);
                    }
                    s.join(&Few::of(x, n as u64 & ((1 << LONGS) - 1), n >> LONGS > 0));
                }
            }
            Beside::Sums(t) => {
                for (g, n) in l.iter_mut().zip(t) {
                    if let St::Sum(s) = &mut g.st[k] {
                        grew += n.held() as isize - s.held() as isize;
                        *s = n;
                    }
                }
            }
            Beside::Last => count.iter().enumerate().filter(|c| c.1.n > 0).try_for_each(|(i, c)| feed(i, c.last))?,
            Beside::First(t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r))?,
            Beside::Reals(_, t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r.1))?,
            Beside::Wholes(_, t) | Beside::Ranks(_, _, t) => t.into_iter().enumerate().try_for_each(|(i, r)| feed(i, r.1))?,
        }
    }
    if lasting {
        way.known = (s.turn(), std::mem::take(&mut kinds.at));
    }
    work::check()?;
    Ok(Some(grew))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::random;

    /// Sums that were found fast must be those that adding one after the other gives, to the last bit. Those that have many
    /// numbers must nearly always be found.
    #[test]
    fn fast_sums_are_those_of_the_usual_order() {
        let kinds: [fn(f64) -> f64; 9] = [
            |r| r * 1000.0,
            |r| (r * 1e7).floor() / 100.0,
            |r| r - 0.5,
            |r| (r * 100.0).floor(),
            |r| if r < 0.001 { r * 1e15 } else { r },
            // halves of the last digits of sums
            |r| if r < 0.5 { 1.0 } else { f64::EPSILON * (r * 8.0).floor() / 2.0 },
            |r| if r < 0.1 { 1e6 } else { (r * 4.0).floor() * 2f64.powi(-34) },
            |r| ((r * 64.0).floor() - 32.0) * 0.1,
            |r| f64::from_bits(((1000.0 + r * 40.0) as u64) << 52 | (r * 1e16) as u64 & 0xF_FFFF_FFFF_FFFF),
        ];
        let (mut all, mut sure) = (0, 0);
        for round in 0..6000 {
            let kind = kinds[round % kinds.len()];
            let n = [1, 2, 3, 10, 100, 1000, 5000][(random() * 7.0) as usize];
            let xs: Vec<f64> = (0..n).map(|_| kind(random())).collect();
            let (groups, batch) = ([1, 2, 5][round / 9 % 3], [n, 1 + n / 3, 64][round / 27 % 3]);
            let gs: Vec<u32> = (0..n).map(|_| if groups == 1 { 0 } else { (random() * groups as f64) as u32 }).collect();
            let mut q = Quick::new(xs.iter().fold(0.0, |m, x| m.max(x.abs())), n).unwrap();
            let (mut part, mut usual) = (vec![[0.0; 4]; groups], vec![Sum::ZERO; groups]);
            for (xs, gs) in xs.chunks(batch).zip(gs.chunks(batch)) {
                q.fine |= cut_up(xs, |x| x, gs, groups == 1, q.cut, &mut part);
                if random() < 0.7 {
                    q.take(&mut part, groups, |i| i);
                }
            }
            q.take(&mut part, groups, |i| i);
            xs.iter().zip(&gs).for_each(|(x, g)| usual[*g as usize].add_f64(*x));
            for (a, s) in q.all.iter().zip(&usual).filter(|x| x.0.n > 0) {
                assert_eq!(a.n, s.n);
                let many = a.n > 400 && matches!(round % kinds.len(), 0 | 1 | 3);
                all += many as u32;
                if let Some(x) = q.sum(a) {
                    sure += many as u32;
                    assert_eq!((x + 0.0).to_bits(), s.f64().to_bits(), "round {round}: {n} numbers in {groups} groups, {x:e}");
                }
            }
        }
        assert!(sure * 100 >= all * 99, "{sure} of {all}");
    }
    #[test]
    fn a_number_that_is_not_finite_leaves_the_sum_to_others() {
        let mut q = Quick::new(5.0, 300).unwrap();
        let mut part = [[0.0; 4]];
        q.fine |= cut_up(&[1.0, f64::NAN, 5.0], |x| x, &[0; 3], true, q.cut, &mut part);
        q.take(&mut part, 1, |i| i);
        assert!(q.sum(&q.all[0]).is_none());
        assert!(Quick::new(f64::INFINITY, 300).is_none());
    }
}
