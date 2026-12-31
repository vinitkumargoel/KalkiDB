//! What the columns can tell of a filter, for 64 rows at a time.
use crate::types::bson::*;
use crate::base::err::*;
use crate::base::work;
use crate::language::query::{Cmp, M, P};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use super::{BLOCK, BRIEF, WORD, ZONE, simd};
use super::column::{ASK, Body, Column, H_NIL, H_NONE, hash32};
use super::dict::{Dict, FIRST, ODD};
use super::num::{EMPTY_F, EMPTY_I, NIL, NONE, Num, OTHER};
use super::prepare::plain;
use super::table::Store;

/// What the columns can tell of a filter.
pub(super) enum Test<'a> {
    /// Nothing: any row may match.
    Any,
    All,
    And(Vec<Test<'a>>),
    Or(Vec<Test<'a>>),
    Not(Box<Test<'a>>),
    /// Which numbers of values match, and the only ones that do when these are few.
    Codes(&'a [u16], Arc<Known>),
    /// The same, one bit for each number, when there are at most 256.
    Bits(&'a [u16], [u8; 32]),
    /// From the first to the second, both included; and which rows without a number match, by their tag.
    Whole(&'a Num, i64, i64, [bool; 5]),
    Real(&'a Num, f64, f64, [bool; 5]),
    Each(&'a Num, &'a P),
    /// All numbers match, and of the others those with these tags.
    There(&'a Num, [bool; 5]),
    Hashes(&'a [u32], Vec<u32>),
}
/// What a condition says of each of the values in a column, by their numbers.
#[derive(Default, Clone)]
pub(super) struct Known {
    dict: u64,
    ok: Vec<u8>,
    /// The first four that match.
    few: Vec<u16>,
    /// It can't be told for all of them.
    unsure: bool,
}
/// The same for all conditions of one filter, by where these are in memory: for whoever looks at the columns part after part, with
/// the filter staying where it is. There may be thousands of values, so not to ask again for each part matters.
#[derive(Default)]
pub struct Told {
    known: HashMap<usize, Arc<Known>>,
    /// Not all values were asked: that is to go on after others had the collection.
    pub more: bool,
    took: Duration,
}
impl Told {
    /// To ask a column's values takes a few ms, but a costly pattern could take minutes, and the documents may only need it for a few.
    const LONG: Duration = Duration::from_millis(30);
}
/// Rows that match for certain, and rows that may match.
pub(super) type Two = (u64, u64);
pub(super) fn compile<'a>(s: &'a Store, m: &'a M, told: &mut Told) -> Res<Test<'a>> {
    let mut all = |v: &'a [M]| v.iter().map(|m| compile(s, m, told)).collect::<Res<Vec<_>>>();
    Ok(match m {
        M::True => Test::All,
        M::Part(p) if p.all() => Test::All,
        M::False => Test::Not(Box::new(Test::All)),
        // Those with an expression come last, and may fail: a row must not be passed over for what comes after them.
        M::And(v) if m.has_expr() => {
            let mut t = v.iter().filter(|m| !m.has_expr()).map(|m| compile(s, m, told)).collect::<Res<Vec<_>>>()?;
            t.push(Test::Any);
            Test::And(t)
        }
        _ if m.has_expr() => Test::Any,
        M::And(v) => Test::And(all(v)?),
        M::Or(v) => Test::Or(all(v)?),
        M::Not(m) => Test::Not(Box::new(compile(s, m, told)?)),
        M::Path(p, x) => match s.ready(&p.s) {
            Some(i) if plain(&p.s) => leaf(&s.cols[i], x, told)?,
            _ => Test::Any,
        },
        _ => Test::Any,
    })
}
fn leaf<'a>(c: &'a Column, p: &'a P, told: &mut Told) -> Res<Test<'a>> {
    match &c.body {
        Body::Dict(d) => among_values(d, p, told),
        Body::Num(n) => Ok(among_numbers(n, p)),
        Body::Hash(h) => Ok(among_hashes(h, p)),
    }
}
/// Asks the condition for each of the different values, once.
fn among_values<'a>(d: &'a Dict, p: &P, told: &mut Told) -> Res<Test<'a>> {
    let known = told.known.entry(p as *const P as usize).or_default();
    if known.dict != d.id {
        *known = Arc::new(Known { dict: d.id, ok: vec![0; FIRST], ..Known::default() });
    }
    if !known.unsure && known.ok.len() < d.vals.len() {
        let (k, began) = (Arc::make_mut(known), Instant::now());
        for i in k.ok.len()..d.vals.len() {
            if i % 4 == 0 && began.elapsed() > BRIEF {
                told.more = true;
                break;
            }
            work::spend(4)?;
            let is = p.test(&d.el(i as u16));
            // no document that it is asked for need have this value
            if work::forgive_regex() {
                k.unsure = true;
                break;
            }
            k.ok.push(is as u8);
            if is && k.few.len() < 4 {
                k.few.push(i as u16);
            }
        }
        told.took += began.elapsed();
        if told.took > Told::LONG && k.ok.len() < d.vals.len() {
            (k.unsure, told.more) = (true, false);
        }
    }
    if known.unsure || told.more {
        return Ok(Test::Any);
    }
    let Known { ok, few, .. } = &**known;
    work::check()?;
    if few.len() == 4 && ok.len() <= 256 {
        let mut bits = [0; 32];
        ok.iter().enumerate().for_each(|(i, x)| bits[i / 8] |= x << (i % 8));
        return Ok(Test::Bits(&d.codes, bits));
    }
    Ok(Test::Codes(&d.codes, known.clone()))
}
/// A comparison with a number is a range of numbers. Other conditions are asked for each row's.
fn among_numbers<'a>(n: &'a Num, p: &'a P) -> Test<'a> {
    let tags = [false, p.test(&El::MISSING), p.test(&V::null().el()), false, false];
    let whole = |lo, hi| Test::Whole(n, lo, hi, tags);
    let real = |lo, hi| Test::Real(n, lo, hi, tags);
    const SAFE: f64 = (1u64 << 53) as f64;
    match p {
        P::Cmp(c, v) if n.t == DATE && v.t == DATE => {
            let x = v.el().millis();
            match c {
                Cmp::Eq => whole(x, x),
                Cmp::Gte => whole(x, i64::MAX),
                Cmp::Lte => whole(i64::MIN, x),
                Cmp::Gt if x < i64::MAX => whole(x + 1, i64::MAX),
                Cmp::Lt if x > i64::MIN => whole(i64::MIN, x - 1),
                _ => Test::Each(n, p),
            }
        }
        P::Cmp(c, v) if n.t != DATE && matches!(v.t, I32 | I64 | DOUBLE) && v.el().as_f64().abs() < SAFE => {
            let x = v.el().as_f64();
            if n.is_double() {
                match c {
                    Cmp::Eq => real(x, x),
                    Cmp::Gte => real(x, f64::INFINITY),
                    Cmp::Lte => real(f64::NEG_INFINITY, x),
                    Cmp::Gt => real(x.next_up(), f64::INFINITY),
                    Cmp::Lt => real(f64::NEG_INFINITY, x.next_down()),
                }
            } else {
                let (lo, hi) = (x.floor() as i64, x.ceil() as i64);
                match c {
                    Cmp::Eq if lo == hi => whole(lo, hi),
                    Cmp::Eq => whole(1, 0),
                    Cmp::Gte => whole(hi, i64::MAX),
                    Cmp::Lte => whole(i64::MIN, lo),
                    Cmp::Gt => whole(lo + 1, i64::MAX),
                    Cmp::Lt => whole(i64::MIN, hi - 1),
                }
            }
        }
        P::Exists => Test::There(n, tags),
        _ => Test::Each(n, p),
    }
}
/// Equal values have equal hashes, and nothing else can be told of them.
fn among_hashes<'a>(h: &'a [u32], p: &P) -> Test<'a> {
    let one = |v: &V, to: &mut Vec<u32>| match hash32(&v.el()) {
        ASK => false,
        H_NIL => {
            to.extend([H_NIL, H_NONE]);
            true
        }
        x => {
            to.push(x);
            true
        }
    };
    let mut set = vec![ASK];
    let known = match p {
        P::Cmp(Cmp::Eq, v) => one(v, &mut set),
        P::In(v, r) => r.is_empty() && v.len() <= 16 && v.iter().all(|v| one(v, &mut set)),
        _ => false,
    };
    if known { Test::Hashes(h, set) } else { Test::Any }
}
impl Test<'_> {
    /// Does it know nothing of any row?
    pub(super) fn blind(&self) -> bool {
        match self {
            Test::Any => true,
            Test::And(v) => v.iter().all(Test::blind),
            Test::Or(v) => v.iter().any(Test::blind),
            Test::Not(t) => t.blind(),
            _ => false,
        }
    }
    /// Does it know of every row whether it matches?
    pub(super) fn certain(&self, s: &Store) -> bool {
        match self {
            Test::Any | Test::Hashes(..) => false,
            Test::All => true,
            Test::And(v) | Test::Or(v) => v.iter().all(|t| t.certain(s)),
            Test::Not(t) => t.certain(s),
            Test::Codes(..) | Test::Bits(..) | Test::Whole(..) | Test::Real(..) | Test::Each(..) | Test::There(..) => s.cols.iter().all(|c| c.odd == 0),
        }
    }
    /// Is it sure without a look at the rows of a zone that none of them matches?
    pub(super) fn misses(&self, zone: usize) -> bool {
        match self {
            Test::Whole(n, lo, hi, _) => n.tags.is_none() && n.zones.get(zone).is_none_or(|z| z.0 as i64 > *hi || (z.1 as i64) < *lo),
            // (NaN is in no range)
            Test::Real(n, lo, hi, _) => n.tags.is_none() && n.zones.get(zone).is_none_or(|z| f64::from_bits(z.0) > *hi || f64::from_bits(z.1) < *lo),
            Test::And(v) => v.iter().any(|t| t.misses(zone)),
            Test::Or(v) => v.iter().all(|t| t.misses(zone)),
            _ => false,
        }
    }
    /// What it says of each of so many words from `w` on, all in one zone. A range of numbers and a hash are looked for in all of
    /// them at once.
    pub(super) fn words(&self, w: usize, out: &mut [Two]) {
        let mut found = [0; BLOCK];
        let (n, tags) = match self {
            Test::Whole(n, lo, hi, tags) => {
                whole(n, w, *lo, *hi, &mut found[..out.len()]);
                (n, tags)
            }
            Test::Real(n, lo, hi, tags) => {
                real(n, w, *lo, *hi, &mut found[..out.len()]);
                (n, tags)
            }
            Test::Hashes(h, set) => {
                let (h, found) = (&h[w * WORD..(w + out.len()) * WORD], &mut found[..out.len()]);
                set.iter().for_each(|x| simd::eq32(h, *x, found));
                return out.iter_mut().zip(found).for_each(|(o, may)| *o = (0, *may));
            }
            _ => return out.iter_mut().enumerate().for_each(|(i, o)| *o = self.word(w + i)),
        };
        out.iter_mut().zip(found).enumerate().for_each(|(i, (o, x))| *o = tagged(n, (w + i) * WORD, x, tags));
    }
    /// What it says of the 64 rows of a word.
    pub(super) fn word(&self, w: usize) -> Two {
        let at = w * WORD;
        match self {
            Test::Any => (0, !0),
            Test::All => (!0, !0),
            Test::And(v) => {
                let mut r = (!0, !0);
                for t in v {
                    let x = t.word(w);
                    r = (r.0 & x.0, r.1 & x.1);
                    if r.1 == 0 {
                        break;
                    }
                }
                r
            }
            Test::Or(v) => {
                let mut r = (0, 0);
                for t in v {
                    let x = t.word(w);
                    r = (r.0 | x.0, r.1 | x.1);
                    if r.0 == !0 {
                        break;
                    }
                }
                r
            }
            Test::Not(t) => {
                let x = t.word(w);
                (!x.1, !x.0)
            }
            Test::Codes(codes, known) => {
                let Known { ok, few, .. } = &**known;
                let c: &[u16; WORD] = codes[at..at + WORD].try_into().unwrap();
                let mut sure = 0;
                if few.len() < 4 {
                    few.iter().for_each(|x| sure |= simd::eq16(c, *x));
                } else {
                    // eight at a time, as this is most of what a filter on many values takes: that is twice as fast as one by one
                    let ok = |c: u16| ok[c as usize] as u64;
                    for (i, c) in c.as_chunks::<8>().0.iter().enumerate() {
                        sure |= (ok(c[0]) | ok(c[1]) << 1 | ok(c[2]) << 2 | ok(c[3]) << 3 | ok(c[4]) << 4 | ok(c[5]) << 5 | ok(c[6]) << 6 | ok(c[7]) << 7) << (8 * i);
                    }
                }
                (sure, sure | simd::eq16(c, ODD))
            }
            Test::Bits(codes, bits) => {
                let c: &[u16; WORD] = codes[at..at + WORD].try_into().unwrap();
                let sure = simd::among(c, bits);
                (sure, sure | simd::eq16(c, ODD))
            }
            Test::Whole(n, lo, hi, tags) => {
                let mut one = [0];
                whole(n, w, *lo, *hi, &mut one);
                tagged(n, at, one[0], tags)
            }
            Test::Real(n, lo, hi, tags) => {
                let mut one = [0];
                real(n, w, *lo, *hi, &mut one);
                tagged(n, at, one[0], tags)
            }
            Test::Each(n, p) => {
                let (mut sure, mut odd) = (0, 0);
                for i in 0..WORD {
                    if n.tag(at + i) == OTHER {
                        odd |= 1 << i;
                    } else {
                        sure |= (p.test(&n.value(at + i).el()) as u64) << i;
                    }
                }
                (sure, sure | odd)
            }
            Test::There(n, tags) => tagged(n, at, !0, tags),
            Test::Hashes(h, set) => {
                let mut may = [0];
                set.iter().for_each(|x| simd::eq32(&h[at..at + WORD], *x, &mut may));
                (0, may[0])
            }
        }
    }
}
/// Which numbers lie from `lo` to `hi`, for so many words from `w` on, all in one zone.
#[inline]
pub(super) fn whole(n: &Num, w: usize, lo: i64, hi: i64, out: &mut [u64]) {
    let at = w * WORD;
    let (a, b) = n.zones.get(at / ZONE).copied().unwrap_or(EMPTY_I);
    if (a as i64) > hi || (b as i64) < lo {
        out.fill(0);
    } else if a as i64 >= lo && b as i64 <= hi {
        out.fill(!0);
    } else {
        simd::whole(&n.vals[at..at + out.len() * WORD], lo, hi, out);
    }
}
#[inline]
pub(super) fn real(n: &Num, w: usize, lo: f64, hi: f64, out: &mut [u64]) {
    let at = w * WORD;
    let (a, b) = n.zones.get(at / ZONE).copied().unwrap_or(EMPTY_F);
    // (a zone does not know of NaN, so that it can only say no)
    if f64::from_bits(a) > hi || f64::from_bits(b) < lo { out.fill(0) } else { simd::real(&n.vals[at..at + out.len() * WORD], lo, hi, out) }
}
/// Corrects what was found for the numbers of 64 rows where these have no plain number.
#[inline]
fn tagged(n: &Num, at: usize, x: u64, ok: &[bool; 5]) -> Two {
    let Some(t) = &n.tags else { return (x, x) };
    let t: &[u8; WORD] = t[at..at + WORD].try_into().unwrap();
    let [none, nil, other] = simd::eq8(t, [NONE, NIL, OTHER]);
    let put = |on: bool, m: u64| if on { m } else { 0 };
    let sure = x & !(none | nil | other) | put(ok[NONE as usize], none) | put(ok[NIL as usize], nil);
    (sure, sure | other)
}
