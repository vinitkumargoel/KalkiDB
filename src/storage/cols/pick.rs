//! What queries find with a filter over columns.
use crate::types::bson::*;
use crate::base::err::*;
use crate::base::work;
use crate::language::query::M;
use crate::storage::log::Log;
use crate::storage::store::Data;
use super::{BLOCK, UNSURE, WORD, ZONE, simd};
use super::column::Body;
use super::filter::{Test, Told, Two, compile};
use super::num::{NIL, NONE, Num, PLAIN, SHORT};
use super::table::Store;

/// The part of a word's rows that lies from `from` up to `to`.
fn within(w: usize, from: usize, to: usize) -> u64 {
    let at = w * WORD;
    let low = if from > at { !0 << (from - at) } else { !0 };
    let high = if to < at + WORD { !(!0 << (to - at)) } else { !0 };
    low & high
}
/// A filter over the columns of a collection that is locked.
pub struct Pick<'a> {
    pub s: &'a Store,
    test: Test<'a>,
    m: &'a M,
    exact: bool,
    d: &'a Data,
    log: &'a Log,
}
impl<'a> Pick<'a> {
    /// None: the columns say nothing about the filter, or not yet if there is `more` to ask.
    pub fn new(s: &'a Store, d: &'a Data, log: &'a Log, m: &'a M, told: &mut Told) -> Res<Option<Pick<'a>>> {
        told.more = false;
        let test = compile(s, m, told)?;
        Ok((!told.more && !test.blind()).then(|| Pick { s, test, m, exact: m.has_expr(), d, log }))
    }
    pub fn rows(&self) -> usize {
        self.s.rows
    }
    pub fn doc(&self, rid: u32) -> Option<&'a [u8]> {
        self.d.doc(self.log, rid)
    }
    /// Where a record is.
    pub fn off(&self, rid: u32) -> Option<u64> {
        self.d.version(rid)
    }
    /// The records in this part of the rows of which the columns can't tell whether they match. None: they are too many.
    pub fn unsure(&self, from: usize, to: usize) -> Option<Vec<u32>> {
        let mut l = vec![];
        if self.test.certain(self.s) {
            return Some(l);
        }
        for w in from / WORD..to.div_ceil(WORD) {
            let (sure, may) = self.test.word(w);
            push(w, self.s.live[w] & within(w, from, to) & may & !sure, &mut l);
            if l.len() > UNSURE {
                return None;
            }
        }
        Some(l)
    }
    /// Gives the words of the rows from `from` up to `to` that may hold a match: the word, the number of documents before it, the rows
    /// with a document, and what the filter says of them. Gives the number of documents there.
    #[inline]
    fn words(&self, from: usize, to: usize, mut f: impl FnMut(usize, u64, u64, Two) -> Res<()>) -> Res<u64> {
        let live = |w: usize| self.s.live[w] & within(w, from, to);
        let (mut said, mut at, end, mut docs) = ([(0, 0); BLOCK], from / WORD, to.div_ceil(WORD), 0);
        while at < end {
            // a zone without a match needs no look at its rows
            if self.test.misses(at * WORD / ZONE) {
                let next = ((at * WORD / ZONE + 1) * (ZONE / WORD)).min(end);
                docs += (at..next).map(|w| live(w).count_ones() as u64).sum::<u64>();
                work::spend(4 * (next - at))?;
                at = next;
                continue;
            }
            let said = &mut said[..(BLOCK - at % BLOCK).min(end - at)];
            self.test.words(at, said);
            for (w, two) in (at..).zip(&*said) {
                let live = live(w);
                if live & two.1 != 0 {
                    f(w, docs, live, *two)?;
                }
                docs += live.count_ones() as u64;
            }
            work::spend(4 * said.len())?;
            at += said.len();
        }
        Ok(docs)
    }
    /// Gives the words of the rows from `from` up to `to`, with a bit for each match. The document decides where the columns can't.
    /// Gives the number of documents there.
    fn matches(&self, from: usize, to: usize, f: &mut dyn FnMut(usize, u64) -> Res<()>) -> Res<u64> {
        let docs = self.words(from, to, |w, _, live, (sure, may)| {
            let (mut hits, mut ask) = (live & sure, live & may & !sure);
            while ask != 0 {
                let i = ask.trailing_zeros() as usize;
                ask &= ask - 1;
                let Some(doc) = self.d.doc(self.log, (w * WORD + i) as u32) else { continue };
                work::spend(2)?;
                hits |= ((if self.exact { self.m.check(doc)? } else { self.m.matches(doc) }) as u64) << i;
            }
            if hits != 0 { f(w, hits) } else { Ok(()) }
        })?;
        work::check()?;
        Ok(docs)
    }
    /// How many match, and how many documents there are.
    pub fn count(&self, from: usize, to: usize) -> Res<(u64, u64)> {
        let mut n = 0;
        let docs = self.matches(from, to, &mut |_, bits| {
            n += bits.count_ones() as u64;
            Ok(())
        })?;
        Ok((n, docs))
    }
    /// A bit for each record from `from` up to `to` that matches, in `out`, where the bit of record 0 is the first of all.
    pub fn bits(&self, from: usize, to: usize, out: &mut Vec<u64>) -> Res<u64> {
        out.resize(out.len().max(to.div_ceil(WORD)), 0);
        self.matches(from, to, &mut |w, bits| {
            out[w] |= bits;
            Ok(())
        })
    }
    /// The records that match.
    pub fn list(&self, from: usize, to: usize, out: &mut Vec<u32>) -> Res<u64> {
        self.matches(from, to, &mut |w, bits| {
            push(w, bits, out);
            Ok(())
        })
    }
    /// Is there a document in each of these rows, and does each match for certain?
    pub fn all(&self, from: usize, to: usize) -> bool {
        matches!(self.test, Test::All) && (from / WORD..to.div_ceil(WORD)).all(|w| self.s.live[w] & within(w, from, to) == within(w, from, to))
    }
    /// The records that may match, for whoever reads their documents, each with the number of documents up to it. Gives that of all.
    pub fn maybe(&self, from: usize, to: usize, out: &mut Vec<(u32, u32)>) -> Res<u32> {
        let docs = self.words(from, to, |w, docs, live, (_, may)| {
            let mut bits = live & may;
            while bits != 0 {
                let i = bits.trailing_zeros();
                out.push(((w * WORD) as u32 + i, docs as u32 + (live << (63 - i)).count_ones()));
                bits &= bits - 1;
            }
            Ok(())
        })?;
        Ok(docs as u32)
    }
}
#[inline]
fn push(w: usize, mut bits: u64, out: &mut Vec<u32>) {
    out.reserve(WORD);
    while bits != 0 {
        out.push((w * WORD) as u32 + bits.trailing_zeros());
        bits &= bits - 1;
    }
}

/// A number whose order is that of the values in a sort, except that some different values may have the same.
pub(super) fn order(n: &Num, i: usize) -> u64 {
    if matches!(n.tag(i), NONE | NIL) {
        return 0;
    }
    if !n.is_double() {
        return n.vals[i] ^ 1 << 63;
    }
    let x = f64::from_bits(n.vals[i]);
    let b = (if x == 0.0 { 0.0 } else { x }).to_bits();
    match b >> 63 {
        _ if x.is_nan() => 1,
        1 => !b,
        _ => b | 1 << 63,
    }
}
/// Could a value be taken for null in that order?
fn low(n: &Num) -> bool {
    !n.is_double() && n.tags.is_some() && n.zones.iter().any(|z| z.0 as i64 == i64::MIN)
}
/// Of these rows the first `top` records in the order of a field, and all others that may be among these, in the order of the collection.
/// `more`: other fields decide between equal ones, so all of them are wanted. None: the columns can't tell.
pub fn first(p: &Pick, part: std::ops::Range<usize>, path: &str, down: bool, top: usize, more: bool) -> Res<Option<(Vec<u32>, u64)>> {
    let Some(c) = p.s.ready(path).map(|i| &p.s.cols[i]).filter(|c| c.tells()) else { return Ok(None) };
    let of: Box<dyn Fn(usize) -> u64> = match &c.body {
        Body::Num(n) if low(n) => return Ok(None),
        Body::Num(n) => Box::new(move |i| order(n, i)),
        Body::Dict(d) => {
            let o = d.order();
            if o.odd {
                return Ok(None);
            }
            Box::new(move |i| o.of[d.codes[i] as usize] as u64)
        }
        Body::Hash(_) => return Ok(None),
    };
    // the least first
    let of = |i: usize| if down { !of(i) } else { of(i) };
    // how equal ones are told apart: not at all, or by their place
    let place = |rid: u32| if more { 0 } else { rid };
    let (mut best, mut worst): (Vec<(u64, u32, u32)>, _) = (vec![], (u64::MAX, u32::MAX));
    // the value of the worst of the best so far: most rows are passed over because theirs is worse
    let mut edge = None::<u64>;
    let (mut full, mut many) = (top * 2 + 64, false);
    let docs = p.matches(part.start, part.end, &mut |w, mut bits| {
        if many {
            return Ok(());
        }
        if let (Some(x), Body::Num(n)) = (edge, &c.body) {
            let v = &n.vals[w * WORD..(w + 1) * WORD];
            let one = |find: &dyn Fn(&mut [u64])| {
                let mut found = [0];
                find(&mut found);
                found[0]
            };
            let real = |lo, hi| one(&|o| simd::real(v, lo, hi, o));
            let whole = |lo, hi| one(&|o| simd::whole(v, lo, hi, o));
            let (edge, all) = (f64::from_bits(x), f64::INFINITY);
            // others than plain numbers come first in one direction, and last in the other
            bits &= match (n.is_double(), down) {
                (true, true) => real(edge, all),
                (true, false) => real(-all, edge) | !real(-all, all),
                (false, true) => whole(x as i64, i64::MAX),
                (false, false) => whole(i64::MIN, x as i64),
            };
        }
        while bits != 0 {
            let rid = (w * WORD) as u32 + bits.trailing_zeros();
            bits &= bits - 1;
            let k = (of(rid as usize), place(rid));
            if k <= worst {
                best.push((k.0, k.1, rid));
            }
        }
        if best.len() >= full {
            let (_, at, _) = best.select_nth_unstable(top - 1);
            worst = (at.0, at.1);
            let row = at.2 as usize;
            best.retain(|b| (b.0, b.1) <= worst);
            work::spend(best.len())?;
            // when many are equal to the last one, to read them all is no better than the usual way
            many = best.len() > top + (part.len() / 8).max(1024);
            full = best.len() * 2 + 64;
            if let Body::Num(n) = &c.body
                && (down || n.tags.is_none())
                && matches!(n.tag(row), PLAIN | SHORT)
                && !(n.is_double() && f64::from_bits(n.vals[row]).is_nan())
            {
                edge = Some(n.vals[row]);
            }
        }
        Ok(())
    })?;
    if many {
        return Ok(None);
    }
    if best.len() > top {
        let (_, at, _) = best.select_nth_unstable(top - 1);
        worst = (at.0, at.1);
        best.retain(|b| (b.0, b.1) <= worst);
    }
    let mut l: Vec<u32> = best.into_iter().map(|b| b.2).collect();
    l.sort_unstable();
    Ok(Some((l, docs)))
}
/// Gives each value of a field in the documents of these rows that match, those of equal ones that came first. None: the columns can't tell.
pub fn values(p: &Pick, part: std::ops::Range<usize>, path: &str, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<Option<u64>> {
    let Some(c) = p.s.ready(path).map(|i| &p.s.cols[i]).filter(|c| c.tells()) else { return Ok(None) };
    let mut met = std::collections::HashSet::new();
    let mut seen = if let Body::Dict(d) = &c.body { vec![false; d.vals.len()] } else { vec![] };
    // most fields that this is asked of have few values, which are all met long before the last row
    let mut unmet = if seen.is_empty() { usize::MAX } else { seen.len() };
    let mut go = true;
    let docs = p.matches(part.start, part.end, &mut |w, mut bits| {
        while bits != 0 && go {
            let i = w * WORD + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let new = match &c.body {
                Body::Dict(d) => !std::mem::replace(&mut seen[d.codes[i] as usize], true),
                Body::Num(n) => met.insert((n.vals[i], n.tag(i))),
                Body::Hash(_) => false,
            };
            if new {
                unmet -= 1;
                go = f(&c.value(i).el())? && unmet > 0;
            }
        }
        Ok(())
    })?;
    Ok(Some(docs))
}
