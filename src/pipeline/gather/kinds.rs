//! Numbers for the combinations of values that some fields have. What an expression makes of them is then worked out once for each.
use crate::base::{err::*, hash::Hash64, work};
use crate::language::expr::Ex;
use crate::pipeline::gather::{BATCH, MANY, NEW, Rows, SPACE, named};
use crate::storage::cols::{Field, Table};
use crate::types::{bson::*, zone::{LATE, Zone, gcd}};
use std::collections::HashMap;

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
/// a day of UTC lies in one week, month and year, and a time zone has a grain of its own. None: it can't be told.
pub(super) fn grain(c: &crate::language::ops::Call) -> Option<(i64, &Ex)> {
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
    if !same || !c.has(zone) {
        return same.then_some((step, date));
    }
    // (without a zone of that name there is nothing to tell apart)
    let zone = text(zone).and_then(|z| Zone::get(&z).ok()).map_or(MINUTE, |z| z.grain() * 1000);
    Some((gcd(step, zone), date))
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
pub(super) struct Part<'a> {
    name: String,
    pub(super) field: Field<'a>,
    by: By<'a>,
    /// How many numbers there are, if that is known.
    most: Option<usize>,
    /// Numbers for this one together with those before it, if a table has no room for all.
    pairs: Option<Numbers>,
}
/// Numbers the combinations of the values of some fields.
pub(super) struct Kinds<'a> {
    pub(super) parts: Vec<Part<'a>>,
    like: Vec<Like>,
    /// Where what was worked out for each combination is.
    at: Vec<u32>,
    nums: Vec<u32>,
    /// What an expression gave for each of them.
    pub(super) vals: Vec<V<'static>>,
    pub(super) bytes: usize,
    /// There are more of them than there is room for, or than it pays to work something out for.
    pub(super) over: bool,
    /// How many were met so far, and how many that may be.
    pub(super) met: usize,
    pub(super) few: usize,
    /// A missing field is given as null.
    pub(super) nulls: bool,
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
pub(super) struct Memo {
    /// How the fields' values were numbered. As long as they still are, this holds, whatever was written meanwhile.
    like: Vec<Like>,
    at: Vec<u32>,
    own: Vec<(Option<Numbers>, Option<Numbers>)>,
    vals: Vec<V<'static>>,
    bytes: usize,
    met: usize,
    pub(super) nulls: bool,
}
impl Memo {
    pub(super) fn new(nulls: bool) -> Memo {
        Memo { nulls, ..Memo::default() }
    }
}
impl<'a> Kinds<'a> {
    pub(super) fn new(e: &Ex, s: Table<'a>, old: Memo, bounds: Option<&[V<'static>]>) -> Option<Kinds<'a>> {
        Kinds::but(e, s, old, bounds, None)
    }
    /// The same without one of the fields.
    pub(super) fn but(e: &Ex, s: Table<'a>, mut old: Memo, bounds: Option<&[V<'static>]>, but: Option<&str>) -> Option<Kinds<'a>> {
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
                (*g < 1 << 27 && span < u64::MAX / *g as u64 && lo > LATE * 1000).then_some((Steps(v, first as u64, times), span / *g as u64 + 1))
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
    pub(super) fn hopeless(&self, rows: usize) -> bool {
        let few = self.few as f64;
        self.space() > self.few && self.met as f64 > few * (1.0 - (-(rows as f64) / few).exp())
    }
    /// About the bytes it holds.
    pub(super) fn size(&self) -> usize {
        let own = |n: &Numbers| n.0.capacity() * 32;
        let parts = self.parts.iter().map(|p| p.pairs.as_ref().map_or(0, own) + if let By::Own(n) | By::Far(_, n) = &p.by { own(n) } else { 0 });
        self.at.capacity() * 4 + self.vals.capacity() * std::mem::size_of::<V>() + self.bytes + parts.sum::<usize>()
    }
    pub(super) fn memo(self) -> Memo {
        let own = |by| if let By::Own(n) | By::Far(_, n) = by { Some(n) } else { None };
        Memo { like: self.like, at: self.at, own: self.parts.into_iter().map(|p| (own(p.by), p.pairs)).collect(), vals: self.vals, bytes: self.bytes, met: self.met, nulls: self.nulls }
    }
    /// Is it known from the start that there are too many for an expression?
    pub(super) fn many(&self) -> bool {
        matches!(&self.parts[..], [p] if !matches!(p.by, By::Near(..)) && p.most.is_some_and(|n| n > self.few))
    }
    /// Is each value of the one field, as it is, a place in a table?
    pub(super) fn tabled(&self) -> bool {
        matches!(&self.parts[..], [Part { by: By::Near(..), .. }])
    }
    /// How many combinations there can be.
    pub(super) fn space(&self) -> usize {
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
    pub(super) fn each(&mut self, rows: Rows, out: &mut Vec<u32>, mut make: impl FnMut(&mut Kinds, usize) -> Res<u32>) -> Res<()> {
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
    pub(super) fn doc(&self, row: usize) -> Vec<u8> {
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
