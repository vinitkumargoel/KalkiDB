//! A column: the values of one field in all documents, and how they come there.
use crate::types::bson::*;
use crate::language::query::Path;
use std::sync::atomic::AtomicU64;
use super::{FEW, MOST, ROOM, WORD};
use super::dict::{ABSENT, Dict, FIRST, ODD};
use super::num::{Num, OTHER, PLAIN};

/// What a document has at a path.
pub(super) enum Got<'a> {
    Here(El<'a>),
    /// There is an array on the way.
    Odd,
}
pub(super) fn fetch<'a>(doc: &'a [u8], segs: &[Box<[u8]>]) -> Got<'a> {
    let (last, first) = segs.split_last().unwrap();
    let mut d = doc;
    for s in first {
        match get(d, s) {
            Some(e) if e.t == DOC => d = e.v,
            Some(e) if e.t == ARRAY => return Got::Odd,
            _ => return Got::Here(El::MISSING),
        }
    }
    Got::Here(get(d, last).unwrap_or(El::MISSING))
}
/// Hashes begin with those for rows without a document, for those only the document can tell of, and for no value and null.
pub(super) const NO_ROW: u32 = 0;
pub(super) const ASK: u32 = 1;
pub(super) const H_NONE: u32 = 2;
pub(super) const H_NIL: u32 = 3;
pub fn hash32(e: &El) -> u32 {
    match e.t {
        MISSING => H_NONE,
        NULL => H_NIL,
        ARRAY | DOC | UNDEF | REGEX | CODEWS | DEC => ASK,
        _ => (e.hash() >> 32) as u32 | 4,
    }
}
pub(super) enum Body {
    Dict(Dict),
    Num(Num),
    /// For fields with many different values: enough to pass over those that are not equal to one.
    Hash(Vec<u32>),
}
pub(super) struct Column {
    pub(super) path: Path,
    pub(super) rows: usize,
    /// Has it ever had all rows? Then queries use it, and it is not one in the making.
    pub(super) made: bool,
    /// The thread that makes columns is at it, or will be. Queries do without meanwhile.
    pub(super) wished: bool,
    pub(super) body: Body,
    /// Rows of which only the document can tell.
    pub(super) odd: usize,
    /// While it is made: which rows it has already from the files with fields of whole segments.
    pub(super) got: Option<Vec<u64>>,
    /// When it was last asked for, in seconds().
    pub(super) used: AtomicU64,
}
impl Column {
    /// Has places for `n` rows. When it has to grow, then for all `all` at once: for a moment both the old and the new list are there.
    pub(super) fn room(&mut self, n: usize, all: usize) {
        fn grow<T: Clone>(v: &mut Vec<T>, n: usize, all: usize, none: T) {
            if v.capacity() < n {
                let more = if v.is_empty() { all } else { all.max(n + n / 8) };
                v.reserve_exact(more.next_multiple_of(WORD) - v.len());
            }
            v.resize(n, none);
        }
        let n = n.next_multiple_of(WORD);
        match &mut self.body {
            Body::Dict(d) if d.codes.len() < n => grow(&mut d.codes, n, all, ABSENT),
            Body::Num(x) if x.vals.len() < n => {
                grow(&mut x.vals, n, all, 0);
                if let Some(t) = &mut x.tags {
                    grow(t, n, all, PLAIN);
                }
            }
            Body::Hash(h) if h.len() < n => grow(h, n, all, NO_ROW),
            _ => {}
        }
    }
    /// The most bytes that it may have to ask for at once to have `all` rows, also if its values turn out to be numbers.
    pub(super) fn wants(&self, all: usize) -> usize {
        let more = |have: usize, each: usize| if have < all { (all + all / 8 + WORD) * each } else { 0 };
        match &self.body {
            Body::Dict(d) => more(d.codes.capacity(), 2) + (all + WORD) * 9,
            Body::Num(x) => more(x.vals.capacity(), 9),
            Body::Hash(h) => more(h.capacity(), 4),
        }
    }
    pub(super) fn is_odd(&self, i: usize) -> bool {
        match &self.body {
            Body::Dict(d) => d.codes[i] == ODD,
            Body::Num(n) => n.tag(i) == OTHER,
            Body::Hash(h) => h[i] == ASK,
        }
    }
    pub(super) fn had(&self, i: usize) -> bool {
        self.got.as_ref().is_some_and(|g| g.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 != 0))
    }
    /// Has it looked at this row?
    fn knows(&self, i: usize) -> bool {
        i < self.rows || self.had(i)
    }
    /// The document of a row that it had early is another one now.
    pub(super) fn forget(&mut self, i: usize) {
        if i >= self.rows && self.had(i) {
            self.odd -= self.is_odd(i) as usize;
            self.got.as_mut().unwrap()[i / 64] &= !(1 << (i % 64));
        }
    }
    /// Notes a row ahead of its turn. The column has room for it.
    pub(super) fn early(&mut self, i: usize, e: &El) {
        if !self.knows(i) {
            self.take(i, Some(Got::Here(*e)));
            self.got.as_mut().unwrap()[i / 64] |= 1 << (i % 64);
        }
    }
    /// The same with a hash: so many different values that no column could number them. False: it holds numbers.
    pub(super) fn hashed(&mut self) -> bool {
        if let Body::Dict(d) = &self.body {
            self.body = Body::Hash(d.hashes());
            self.odd = (0..self.span()).filter(|i| self.knows(*i) && self.is_odd(*i)).count();
        }
        matches!(self.body, Body::Hash(_))
    }
    pub(super) fn early_hash(&mut self, i: usize, x: u32) {
        if self.knows(i) {
            return;
        }
        if let Body::Hash(h) = &mut self.body {
            h[i] = x;
            self.odd += (x == ASK) as usize;
            self.got.as_mut().unwrap()[i / 64] |= 1 << (i % 64);
        }
    }
    /// Rows that it has room for, or only those that it has looked at when it does so in order.
    fn span(&self) -> usize {
        match &self.body {
            _ if self.got.is_none() => self.rows,
            Body::Dict(d) => d.codes.len(),
            Body::Num(n) => n.vals.len(),
            Body::Hash(h) => h.len(),
        }
    }
    /// Notes what a row has; None: there is no document. True: the numbers of values have changed.
    pub(super) fn put(&mut self, i: usize, doc: Option<&[u8]>) -> bool {
        let got = doc.map(|d| fetch(d, &self.path.segs));
        self.take(i, got)
    }
    /// The same with what the document has at the path.
    pub(super) fn take(&mut self, i: usize, got: Option<Got>) -> bool {
        self.odd -= (self.knows(i) && self.is_odd(i)) as usize;
        let span = self.span();
        let mut anew = false;
        loop {
            match (&mut self.body, &got) {
                (Body::Dict(d), None) => d.codes[i] = ABSENT,
                (Body::Dict(d), Some(Got::Odd)) => d.codes[i] = ODD,
                (Body::Dict(d), Some(Got::Here(e))) => {
                    let c = d.code(e);
                    if let Some((c, _)) = c {
                        d.codes[i] = c;
                    }
                    // a look at all values now and then, as more of them come
                    let many = c.is_some_and(|c| c.1 && d.vals.len() % FEW == 0) && self.numbers();
                    if c.is_none() || many {
                        self.convert(i);
                        anew = true;
                        if c.is_none() {
                            continue;
                        }
                    }
                }
                (Body::Num(n), None) => {
                    n.vals[i] = 0;
                    n.set_tag(i, PLAIN);
                }
                (Body::Num(n), Some(Got::Odd)) => {
                    n.vals[i] = 0;
                    n.set_tag(i, OTHER);
                }
                (Body::Num(n), Some(Got::Here(e))) => n.put(i, e, span),
                (Body::Hash(h), None) => h[i] = NO_ROW,
                (Body::Hash(h), Some(Got::Odd)) => h[i] = ASK,
                (Body::Hash(h), Some(Got::Here(e))) => h[i] = hash32(e),
            }
            break;
        }
        self.odd += self.is_odd(i) as usize;
        anew
    }
    /// Are nearly all of the different values numbers, or nearly all dates?
    fn numbers(&self) -> bool {
        let Body::Dict(d) = &self.body else { return false };
        let of = |ts: &[u8]| d.vals.iter().filter(|v| ts.contains(&v.0)).count() * 10 >= d.vals.len() * 9;
        of(&[DOUBLE, I32, I64]) || of(&[DATE])
    }
    /// There are too many different values to number them. The row `at` is just being put in.
    #[cold]
    fn convert(&mut self, at: usize) {
        let (numbers, n) = (self.numbers(), self.span().max(at + 1));
        let Body::Dict(d) = &mut self.body else { return };
        if !numbers {
            d.compact();
            if d.vals.len() < MOST / 4 * 3 && d.bytes < ROOM / 4 * 3 {
                return;
            }
        }
        self.body = if numbers {
            // the type of most of them, though ints fit among longs and doubles: the few others are for the documents
            let many = |t: u8| d.vals.iter().skip(FIRST).filter(|v| v.0 == t).count();
            let most = |ts: [u8; 3]| ts.into_iter().max_by_key(|t| many(*t)).unwrap_or(DOUBLE);
            let t = match most([I32, DATE, if many(DOUBLE) > many(I64) { DOUBLE } else { I64 }]) {
                I32 if many(DOUBLE) + many(I64) > 0 => most([I64, DOUBLE, DOUBLE]),
                t => t,
            };
            let mut x = Num::new(t);
            x.vals = Vec::with_capacity(d.codes.capacity());
            x.vals.resize(d.codes.len(), 0);
            for i in 0..n {
                match d.codes[i] {
                    ABSENT => {}
                    ODD => x.set_tag(i, OTHER),
                    c => x.put(i, &d.el(c), n),
                }
            }
            Body::Num(x)
        } else {
            Body::Hash(d.hashes())
        };
        self.odd = (0..self.span()).filter(|i| *i != at && self.knows(*i) && self.is_odd(*i)).count();
    }
    pub(super) fn size(&self) -> usize {
        match &self.body {
            Body::Dict(d) => d.lately.capacity() * 32 + d.codes.capacity() * 2 + d.bytes + d.find.capacity() * 16 + d.vals.len() * 6,
            Body::Num(n) => n.vals.capacity() * 8 + n.tags.as_ref().map_or(0, |t| t.capacity()) + n.zones.capacity() * 16,
            Body::Hash(h) => h.capacity() * 4,
        }
    }
    /// The value of a row that is neither absent nor odd. A hash has none.
    pub(super) fn value(&self, i: usize) -> V<'_> {
        match &self.body {
            Body::Dict(d) => V::of(d.el(d.codes[i])),
            Body::Num(n) => n.value(i),
            Body::Hash(_) => V::missing(),
        }
    }
    /// Can it give the value of every row?
    pub(super) fn tells(&self) -> bool {
        self.odd == 0 && !matches!(self.body, Body::Hash(_))
    }
}
