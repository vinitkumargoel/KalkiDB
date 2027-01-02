//! Where each document of a collection is: record id to place in the log, and _id to record id.
//!
//! Every document has an entry in both, so their size decides what a collection costs in memory: about 9 bytes a document
//! while its data lies together, 10 when it is spread out.
use crate::base::work::Share;
use crate::types::bson::*;
use crate::types::collation;
use crate::storage::cols::{Marks, Touched};
use crate::storage::lazy::{self, Out, Pages, Table};
use crate::storage::log::Log;
use std::collections::VecDeque;
mod pages;
mod places;
#[cfg(test)]
mod tests;
use pages::{BITS, DEEPEST, FULL, Page, Pool, SLAB};
use places::{CHUNK, Places};

/// Record ids are below this.
const LIMIT: u32 = crate::storage::mvcc::FIRST_NEW;

/// Between which _ids those of neighbouring record ids lie. A hash is short, so new _ids meet others by chance, whose documents
/// would have to be read to tell. But most _ids grow with time, and are out of reach of all the older ones.
#[derive(Default)]
struct Spans {
    /// Lowest and highest rough() of all documents that ever had one of these record ids.
    of: Vec<(u64, u64)>,
    /// There are record ids that this knows nothing of.
    blind: bool,
}
/// Record ids that share a span, and the most spans.
const SPAN: usize = 1024;
const SPANS: usize = 1 << 18;
impl Spans {
    fn note(&mut self, rid: u32, id: &El) {
        let i = rid as usize / SPAN;
        if self.blind || i >= SPANS {
            (self.of, self.blind) = (vec![], true);
            return;
        }
        if i >= self.of.len() {
            self.of.resize(i + 1, (u64::MAX, 0));
        }
        let (lo, hi) = rough(id).map_or((0, u64::MAX), |x| (x, x));
        let s = &mut self.of[i];
        *s = (s.0.min(lo), s.1.max(hi));
    }
    /// Can this record have an _id with that rough()?
    #[inline]
    fn may(&self, rid: u32, id: Option<u64>) -> bool {
        id.is_none_or(|x| self.blind || self.of.get(rid as usize / SPAN).is_none_or(|s| s.0 <= x && x <= s.1))
    }
}
/// A number for an _id that is the same for equal ones, and grows with those that are made one after the other. None: there is
/// no telling.
fn rough(id: &El) -> Option<u64> {
    let first = |v: &[u8]| {
        let mut b = [0; 8];
        let n = v.len().min(8);
        b[..n].copy_from_slice(&v[..n]);
        u64::from_be_bytes(b)
    };
    let (kind, x) = match id.t {
        OID => (1, first(id.v)),
        STR if collation::current().is_none() => (2, first(&id.v[4..id.v.len() - 1])),
        BIN if id.v.len() == 21 => (3, first(&id.v[5..])),
        DATE => (4, rd64(id.v) ^ 1 << 63),
        _ => (5, id.as_i64()? as u64 ^ 1 << 63),
    };
    Some(kind << 61 | x >> 3)
}

#[derive(Default)]
pub struct Ids {
    /// Offsets by place: the record ids from `base` on. Ids go up; in a capped collection they are never used twice, and go on
    /// at 0 when they reach LIMIT, so that their order from `base` on is always the order of insertion.
    loc: Places,
    /// The id at place 0. It is 0 unless the collection is capped.
    base: u32,
    /// Places at the front that are known to be unused (capped collections only).
    skip: usize,
    /// The collection is capped.
    pub up: bool,
    /// Places given up and the second that happened, the oldest first. No more than KNOWN: there may be others, which look() finds
    /// when these have been used. None of a capped collection.
    free: VecDeque<(u32, u32)>,
    /// Where look() goes on.
    next: usize,
    /// The second of the newest removal.
    last: u32,
    /// A new document got the place of an old one since the start.
    pub reused: bool,
    /// How many places there were when the collection was last empty.
    low: usize,
    /// Every record id that the log may tell of is below this.
    most: usize,
    /// The page for each beginning of a hash, `depth` bits long. Pages that go by fewer bits are listed several times.
    dir: Vec<u32>,
    depth: u32,
    pages: Table<Page>,
    pool: Pool,
    /// The next page to go through Page::settle().
    at: usize,
    pub count: usize,
    /// Documents added and removed since `share` was brought up to date.
    steps: usize,
    share: Share,
    spans: Spans,
    /// Tells the columns made of these documents what has changed.
    pub marks: Marks,
    /// The same for the bits made of their vectors.
    pub vectors: Touched,
}
/// Chunks in a piece of the file, 8192 documents, and pages.
const CHUNKS: usize = 32;
const PAGES: usize = 64;
/// Most places to remember that were given up. After a mass delete a list of all would be larger than what is left.
const KNOWN: usize = 1 << 16;
/// The part of a hash that is kept.
#[inline(always)]
fn kept(hash: u64) -> u64 {
    hash >> (64 - BITS)
}
impl Ids {
    /// How many places there are; some may be unused.
    #[inline]
    pub fn len(&self) -> usize {
        self.loc.len
    }
    /// At most so many record ids have been used and are not now.
    pub fn spare(&self) -> usize {
        (self.base as usize + self.len()).max(self.most) - self.count
    }
    /// A record's place. Beyond len() when it has none.
    #[inline]
    pub fn place(&self, rid: u32) -> usize {
        if rid >= LIMIT {
            usize::MAX
        } else if rid >= self.base {
            (rid - self.base) as usize
        } else {
            rid as usize + (LIMIT - self.base) as usize
        }
    }
    /// The record id at a place, which may lie before the first one or after the last.
    #[inline]
    pub fn at(&self, place: i64) -> u32 {
        (self.base as i64 + place).rem_euclid(LIMIT as i64) as u32
    }
    /// Is the place of each record its id?
    pub fn plain(&self) -> bool {
        self.base == 0
    }
    /// place(), but negative for what went out of a capped collection.
    pub fn from_start(&self, rid: u32) -> i64 {
        let p = self.place(rid);
        if self.up && p < usize::MAX && p > self.len() && LIMIT as usize - p < p - self.len() { p as i64 - LIMIT as i64 } else { p.min(i64::MAX as usize) as i64 }
    }
    /// All record ids in order, those of unused places too.
    pub fn all(&self) -> impl DoubleEndedIterator<Item = u32> + use<> {
        let (base, n) = (self.base as u64, self.len() as u64);
        (base..base + n).map(|r| if r >= LIMIT as u64 { (r - LIMIT as u64) as u32 } else { r as u32 })
    }
    /// Has the processor fetch the entry of a record that is needed soon.
    #[inline]
    pub fn soon(&self, rid: u32) {
        let p = self.place(rid);
        if p < self.loc.len {
            self.loc.soon(p);
        }
    }
    #[inline]
    pub fn off(&self, rid: u32) -> Option<u64> {
        self.loc.get(self.place(rid)).map(|x| x << 3)
    }
    /// The offsets of the records at a place and those after it, or before it: 0 where there is none.
    #[inline]
    pub fn offs(&self, place: usize, back: bool, to: &mut [u64]) {
        self.loc.read(place, back, to);
    }
    #[inline]
    fn page(&self, h: u64) -> usize {
        self.dir[(h >> (BITS - self.depth)) as usize] as usize
    }
    pub fn find(&self, log: &Log, id: &El, hash: u64) -> Option<u32> {
        if self.dir.is_empty() {
            return None;
        }
        let h = kept(hash);
        let p = self.pages.at(self.page(h));
        let (t, r) = p.bits();
        let (tag, about) = (h & ((1 << t) - 1), rough(id));
        for i in p.seek(&self.pool, tag << r)..p.n as usize {
            let x = p.entry(&self.pool, i);
            if x >> r != tag {
                break;
            }
            let rid = (x & ((1 << r) - 1)) as u32;
            if !self.spans.may(rid, about) {
                // (the tests look all the same)
                assert!(!cfg!(feature = "tiny-segments") || !self.off(rid).is_some_and(|off| get(log.rec(off).data, b"_id").is_some_and(|e| e.same(id))), "an _id outside of its span");
                continue;
            }
            if let Some(off) = self.off(rid) {
                if get(log.rec(off).data, b"_id").is_some_and(|e| e.same(id)) {
                    return Some(rid);
                }
                // (it may be the one, and nobody can tell)
                if log.is_hurt(off) {
                    crate::base::work::met_hurt(off);
                }
            }
        }
        None
    }
    /// Where the documents are that find() will look at.
    pub fn among(&self, id: &El, hash: u64, mut f: impl FnMut(u32, u64)) {
        if self.dir.is_empty() {
            return;
        }
        let h = kept(hash);
        let p = self.pages.at(self.page(h));
        let (t, r) = p.bits();
        let (tag, about) = (h & ((1 << t) - 1), rough(id));
        for i in p.seek(&self.pool, tag << r)..p.n as usize {
            let x = p.entry(&self.pool, i);
            if x >> r != tag {
                break;
            }
            let rid = (x & ((1 << r) - 1)) as u32;
            self.off(rid).filter(|_| self.spans.may(rid, about)).into_iter().for_each(|off| f(rid, off));
        }
    }
    /// The record id the next new document will get. Freed ids are reused only once they are plentiful, so that small
    /// collections list in insertion order. None: there are none left.
    /// `at`: a transaction over several shards commits at this time, which may be before the newest changes here. An id given up
    /// since then would stand for two documents at the times between, so it doesn't get one of those.
    pub fn next_rid(&mut self, at: Option<u64>) -> Option<u32> {
        let second = at.map_or(u32::MAX, |t| (t >> 32) as u32);
        if !self.up && self.len().saturating_sub(self.count) > 1024 + self.count / 4 {
            if self.free.is_empty() {
                self.look();
            }
            match self.free.front() {
                Some(&(r, gone)) if gone < second => {
                    self.reused = true;
                    return Some(r);
                }
                _ => {}
            }
        }
        let next = if self.last < second { self.len() } else { self.len().max(self.low) };
        (next < LIMIT as usize - 1).then(|| self.at(next as i64))
    }
    /// next_rid() for this document and those that come after it, as long as nothing else happens. None: not one after the other.
    pub fn next_rids(&mut self) -> Option<impl Fn(usize) -> u32 + use<>> {
        let (base, len) = (self.base as i64, self.len() as i64);
        (self.next_rid(None)? == self.at(len)).then_some(move |n| (base + len + n as i64).rem_euclid(LIMIT as i64) as u32)
    }
    /// Finds places that are unused though `free` doesn't have them. They may have been given up as late as the newest.
    #[cold]
    fn look(&mut self) {
        let (free, last) = (&mut self.free, self.last);
        self.next = self.loc.unused(self.next, KNOWN, |p| free.push_back((p as u32, last)));
    }
    /// How many more documents there is certainly room for.
    pub fn room(&self) -> usize {
        LIMIT as usize - 1 - self.len()
    }
    /// The oldest document of a capped collection.
    pub fn oldest(&mut self) -> Option<u32> {
        while self.loc.get(self.skip).is_none() {
            if self.skip >= self.len() {
                return None;
            }
            self.skip += 1;
        }
        Some(self.at(self.skip as i64))
    }
    /// Forgets the unused places at the front of a capped collection, once they are many.
    fn trim(&mut self, least: usize) {
        if self.oldest().is_none() || self.skip > least.max(self.len() / 2) {
            self.base = self.at(self.skip as i64);
            self.loc.cut(std::mem::take(&mut self.skip));
        }
    }
    /// Makes room for a record id chosen elsewhere, and returns its place.
    fn widen(&mut self, rid: u32) -> usize {
        let p = self.place(rid);
        if p < self.len() {
            self.skip = self.skip.min(p);
            return p;
        }
        let (on, back) = (p - self.len(), LIMIT as usize - p);
        if back < on {
            // before the first one
            self.loc.shift(back);
            (self.base, self.skip) = (rid, 0);
            return 0;
        }
        if on > 1 << 20 {
            // the log still has some of the first ones of a capped collection, long gone, beside the newest
            self.trim(0);
            if self.len() == 0 {
                self.base = rid;
            }
        }
        let p = self.place(rid);
        self.loc.resize(p + 1);
        p
    }
    /// What is made of the documents has to look at this one again.
    #[inline(always)]
    fn touch(&mut self, rid: u32) {
        self.marks.touch(rid);
        self.vectors.touch(rid);
    }
    /// Adds a document stored at off, under next_rid() or an id chosen elsewhere.
    pub fn add(&mut self, rid: u32, hash: u64, off: u64) {
        let p = self.place(rid);
        let p = if p == self.len() {
            self.loc.resize(p + 1);
            p
        } else if self.free.front().is_some_and(|f| f.0 == rid) {
            self.free.pop_front();
            p
        } else {
            // another member chose it: it may be one of these
            self.free.clear();
            self.widen(rid)
        };
        self.loc.set(p, Some(off >> 3));
        self.touch(rid);
        self.link(rid, hash);
    }
    fn link(&mut self, rid: u32, hash: u64) {
        if self.dir.is_empty() {
            (self.dir, self.depth) = (vec![0], 0);
            self.pages = vec![Page::new(0, 5)].into();
        }
        self.count += 1;
        let h = kept(hash);
        let mut at = self.page(h);
        while self.pages.at(at).n as usize >= FULL && self.split(at, h) {
            at = self.page(h);
        }
        let p = self.pages.at_mut(at);
        p.add(&mut self.pool, h & ((1 << p.bits().0) - 1), rid);
        if self.pool.upto != 0 {
            self.pack();
        }
        self.tally();
    }
    /// Moves one page out of the slabs that are to go. A step at a time, because nobody can read meanwhile.
    fn pack(&mut self) {
        if self.at < self.pages.len() {
            self.pages.at_mut(self.at).settle(&mut self.pool);
            self.at += 1;
        } else {
            self.pool.end();
            self.at = 0;
            self.share.now(self.mem());
        }
    }
    /// Adding up what the table holds takes a while, so that is done once it can have changed by a few percent.
    #[inline]
    fn tally(&mut self) {
        self.steps += 1;
        if self.steps > 1024.max(self.count / 64) {
            self.steps = 0;
            self.share.now(self.mem());
        }
    }
    /// Splits the page for h. False: it has to grow instead.
    fn split(&mut self, at: usize, h: u64) -> bool {
        let d = self.pages.at(at).depth as u32;
        if d == self.depth {
            // Many equal _ids, as in a time series, can't be split up. They must not make the list of pages grow for ever.
            if d == DEEPEST || FULL << d > 8 * self.count {
                return false;
            }
            self.dir = self.dir.iter().flat_map(|&p| [p, p]).collect();
            self.depth += 1;
        }
        let new = self.pages.at_mut(at).split(&mut self.pool);
        self.pages.push(new);
        // the second half of the places that listed the page
        let span = 1usize << (self.depth - d);
        let first = (h >> (BITS - self.depth)) as usize / span * span;
        self.dir[first + span / 2..first + span].fill(self.pages.len() as u32 - 1);
        true
    }
    /// The document moved to a new place in the log, as it was.
    pub fn moved(&mut self, rid: u32, off: u64) {
        self.loc.set(self.place(rid), Some(off >> 3));
    }
    /// A new version of the document is at this place in the log.
    pub fn changed(&mut self, rid: u32, off: u64) {
        self.moved(rid, off);
        self.touch(rid);
    }
    /// `ts`: when that happened, 0 if there are no such times here.
    pub fn remove(&mut self, rid: u32, hash: u64, ts: u64) {
        self.last = self.last.max((ts >> 32) as u32);
        let h = kept(hash);
        let at = self.page(h);
        let p = self.pages.at_mut(at);
        if !p.remove(&mut self.pool, h & ((1 << p.bits().0) - 1), rid) {
            // the _id in the document is damaged, so it is under another hash. (should it not be damaged, whoever looks into it has to know)
            crate::base::report::say('W', "STORAGE", "a document that was deleted could not be found by its _id: it was damaged, or its _id had been changed");
            let there = (0..self.pages.len()).any(|at| self.pages.at_mut(at).remove_any(&mut self.pool, rid));
            assert!(there || !cfg!(feature = "tiny-segments"), "a document is missing from the index of _ids");
        }
        if self.pool.loose() {
            self.pool.begin();
        }
        if self.pool.upto != 0 {
            self.pack();
        }
        self.loc.set(self.place(rid), None);
        self.touch(rid);
        self.count -= 1;
        self.tally();
        if self.count == 0 {
            // the deletions stay in the log for as long as the documents do
            let most = self.spare();
            *self = if self.up { Ids { base: self.at(self.len() as i64), up: true, most, ..Ids::default() } } else { Ids { last: self.last, low: self.low.max(self.len()), most, ..Ids::default() } };
        } else if self.up {
            self.trim(1024);
        } else if self.free.len() < KNOWN {
            self.free.push_back((rid, self.last));
        }
    }
    /// A document with this _id is about to come, by add(), or by recover() with any of its versions.
    pub fn note(&mut self, rid: u32, id: &El) {
        self.spans.note(rid, id);
    }
    /// Recovery: remembers where rid's newest version is, before any lookup table exists.
    pub fn recover(&mut self, rid: u32, at: Option<u64>) -> Option<u64> {
        let old = self.off(rid);
        self.most = self.most.max(rid as usize + 1);
        if at.is_some() || old.is_some() {
            self.touch(rid);
            let p = self.widen(rid);
            self.loc.set(p, at.map(|off| off >> 3));
        }
        old
    }
    /// Recovery: every record has been read. Cuts off the places that nothing is at.
    pub fn settle(&mut self, capped: bool) {
        self.up = capped;
        let mut n = self.len();
        while n > 0 && self.loc.get(n - 1).is_none() {
            n -= 1;
        }
        self.loc.resize(n);
        if capped {
            self.trim(0);
        } else {
            self.loc.shift(std::mem::take(&mut self.base) as usize);
        }
        self.count = self.there();
    }
    fn there(&self) -> usize {
        (0..self.len()).filter(|&p| self.loc.get(p).is_some()).count()
    }
    /// All record ids, in the order to read their documents in, those without one first. Updates scatter documents over the log,
    /// and a file cache that can't hold them all would read most pages again and again.
    pub fn order(&self, log: &Log) -> Vec<u32> {
        let mut v: Vec<u32> = self.all().collect();
        if log.is_wide() {
            v.sort_unstable_by_key(|&r| (self.off(r), r));
        }
        v
    }
    /// Recovery: the lookup table of _ids, for join().
    pub fn table(&self, log: &Log) -> Ids {
        let mut t = Ids::default();
        let mut asked = crate::storage::log::Asked::default();
        let order = self.order(log);
        for (i, &rid) in order.iter().enumerate() {
            if let Some(o) = order.get(i + 8).and_then(|&r| self.off(r)) {
                log.soon(o);
            }
            if let Some(off) = self.off(rid) {
                asked.ask(log, off);
                t.relink(log, rid, off)
            }
        }
        t
    }
    /// Recovery: takes over what table() made.
    pub fn join(&mut self, t: Ids) {
        debug_assert_eq!(self.count, t.count);
        (self.dir, self.depth, self.pages, self.pool, self.at, self.count) = (t.dir, t.depth, t.pages, t.pool, t.at, t.count);
        self.steps = 0;
        self.share.now(self.mem());
    }
    fn relink(&mut self, log: &Log, rid: u32, off: u64) {
        self.link(rid, get(log.rec(off).data, b"_id").map_or(0, |e| e.hash()));
    }
    /// Recovery, after settle(): begins with empty tables of the right size for `n` documents. Then come entry() for those whose
    /// hashes were saved, in the order of listing(), and end().
    pub fn begin(&mut self, n: usize) {
        let mut depth = 0;
        // (nearly as full as they get by themselves: the last block of a page is half empty)
        while n >> depth > FULL * 5 / 6 && depth < DEEPEST {
            depth += 1;
        }
        let most = if self.base as usize + self.len() > LIMIT as usize { LIMIT } else { self.base + self.len() as u32 };
        let mut width = 5;
        while (most as u64) >> Page::new(depth as u8, width).bits().1 != 0 {
            width += 1;
        }
        (self.depth, self.count) = (depth, 0);
        self.dir = (0..1 << depth).collect();
        self.pages = self.dir.iter().map(|_| Page::new(depth as u8, width)).collect::<Vec<_>>().into();
    }
    #[inline]
    pub fn entry(&mut self, h: u32, rid: u32) {
        let p = self.pages.at_mut((h >> (BITS - self.depth)) as usize);
        let (t, r) = p.bits();
        p.push(&mut self.pool, (h as u64 & ((1 << t) - 1)) << r | rid as u64);
        self.count += 1;
    }
    /// `missing`: the documents that entry() was not called for.
    pub fn end(&mut self, log: &Log, missing: &[u32]) {
        let mut asked = crate::storage::log::Asked::default();
        for &rid in missing {
            if let Some(off) = self.off(rid) {
                asked.ask(log, off);
                self.relink(log, rid, off);
            }
        }
        self.steps = 0;
        self.share.now(self.mem());
    }
    /// Writes everything as it is, and into `o` what open() needs to find it again.
    pub fn save(&self, to: &mut Out, o: &mut Vec<u8>) -> std::io::Result<()> {
        let lists = [self.loc.chunks.save(CHUNKS, to)?, self.pages.save(PAGES, to)?, self.pool.slabs.save(1, to)?];
        for x in [self.loc.skip, self.loc.len, self.loc.chunks.len(), self.base as usize, self.skip, self.next, self.last as usize, self.low, self.most, self.at, self.count, self.pages.len(), self.pool.slabs.len(), self.mem()] {
            o.extend_from_slice(&(x as u64).to_le_bytes());
        }
        for x in [self.up as u32, self.depth, self.pool.made, self.pool.upto, self.spans.blind as u32] {
            o.extend_from_slice(&x.to_le_bytes());
        }
        let mut list = |n: usize, all: &mut dyn Iterator<Item = u32>| {
            o.extend_from_slice(&(n as u32).to_le_bytes());
            all.for_each(|x| o.extend_from_slice(&x.to_le_bytes()));
        };
        list(self.free.len(), &mut self.free.iter().flat_map(|f| [f.0, f.1]));
        list(self.pool.free.len(), &mut self.pool.free.iter().copied());
        list(self.pool.high.len(), &mut self.pool.high.iter().copied());
        list(self.dir.len(), &mut self.dir.iter().copied());
        list(self.spans.of.len(), &mut self.spans.of.iter().flat_map(|s| [s.0 as u32, (s.0 >> 32) as u32, s.1 as u32, (s.1 >> 32) as u32]));
        lists.iter().for_each(|l| lazy::put_list(l, o));
        Ok(())
    }
    /// What save() wrote. The large parts stay in the file until somebody needs them.
    pub fn open(from: &std::sync::Arc<Pages>, b: &mut &[u8]) -> Option<Ids> {
        let mut n = || lazy::long(b).map(|x| x as usize);
        let [skip, len, chunks, base, front, next, last, low, most, at, count, pages, slabs, mem] = [n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?, n()?];
        let mut n = || lazy::num(b);
        let [up, depth, made, upto, blind] = [n()?, n()?, n()?, n()?, n()?];
        let mut list = |each: usize| {
            let n = lazy::num(b)? as usize;
            Some(b.split_off(..n.checked_mul(4 * each)?)?.chunks_exact(4).map(rd32).collect::<Vec<u32>>())
        };
        let free = list(2)?.chunks_exact(2).map(|f| (f[0], f[1])).collect();
        let (idle, high, dir) = (list(1)?, list(1)?, list(1)?);
        let two = |x: &[u32]| x[0] as u64 | (x[1] as u64) << 32;
        let of = list(4)?.chunks_exact(4).map(|s| (two(s), two(&s[2..]))).collect();
        let loc = Places { chunks: Table::open(from, lazy::get_list(b)?, CHUNKS, chunks)?, skip, len };
        let pages = Table::open(from, lazy::get_list(b)?, PAGES, pages)?;
        let pool = Pool { slabs: Table::open(from, lazy::get_list(b)?, 1, slabs)?, free: idle, made, upto, high };
        let sound = (skip + len).div_ceil(CHUNK) == chunks && made as usize <= slabs * SLAB && depth <= DEEPEST && (dir.is_empty() || dir.len() == 1 << depth) && dir.iter().all(|p| (*p as usize) < pages.len());
        let mut d = Ids { reused: false,
            loc,
            base: base as u32,
            skip: front,
            up: up == 1,
            free,
            next,
            last: last as u32,
            low,
            most,
            dir,
            depth,
            pages,
            pool,
            at,
            count,
            steps: 0,
            share: Share::default(),
            spans: Spans { of, blind: blind == 1 },
            marks: Marks::default(),
            vectors: Touched::default(),
        };
        d.share.now(mem);
        sound.then_some(d)
    }
    /// Reads all that is still in the file, if that has it.
    pub fn fill(&self) -> std::io::Result<()> {
        self.loc.chunks.fill().and_then(|_| self.pages.fill()).and_then(|_| self.pool.slabs.fill())
    }
    /// What may still be in the file.
    pub fn tables(&self) -> [&dyn lazy::Fetch; 3] {
        [&self.pages, &self.pool.slabs, &self.loc.chunks]
    }
    /// See Table::same().
    pub fn same(&self, from: &std::sync::Arc<Pages>) -> [u64; 2] {
        let all = [self.loc.chunks.same(from), self.pages.same(from), self.pool.slabs.same(from)];
        std::array::from_fn(|i| all.iter().map(|x| x[i]).sum())
    }
    /// Forgets the lookup tables again.
    pub fn unlink(&mut self) {
        self.count = self.there();
        self.join(Ids { count: self.count, ..Ids::default() });
    }
    /// Lists documents in the order of their hashes, from this one on: the hash as far as it is kept, and the record id. Whole
    /// pages until `most` bytes are there. Returns the hash to go on from, or None at the end.
    pub fn listing(&self, mut from: u32, most: usize, out: &mut Vec<u8>) -> Option<u32> {
        while !self.dir.is_empty() {
            let p = self.pages.at(self.page(from as u64));
            let (t, r) = p.bits();
            let first = from >> t << t;
            // (the page may have been part of a larger one when that was listed up to here)
            for i in p.seek(&self.pool, ((from - first) as u64) << r)..p.n as usize {
                let x = p.entry(&self.pool, i);
                out.extend_from_slice(&(first | (x >> r) as u32).to_le_bytes());
                out.extend_from_slice(&((x & ((1 << r) - 1)) as u32).to_le_bytes());
            }
            from = first + (1 << t);
            if from == 1 << BITS {
                break;
            }
            if out.len() >= most {
                return Some(from);
            }
        }
        None
    }
    pub fn mem(&self) -> usize {
        let pages = self.pages.mem() + self.pages.there().map(|p| p.rest.as_ref().map_or(0, |r| size_of::<Vec<u32>>() + r.capacity() * 4)).sum::<usize>() + self.pool.mem();
        self.loc.mem() + self.free.capacity() * 8 + self.dir.capacity() * 4 + self.spans.of.capacity() * 16 + pages
    }
}
