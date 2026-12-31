//! What a `$vectorSearch` asks before it looks at documents: a few bits for each vector of a collection (`code`), kept in memory by
//! record id. They tell about how near each vector is, and only those that may be among the nearest are read from the documents and
//! compared number by number. So what comes out are the nearest ones but for about one in a thousand, in a hundredth of the time.
//!
//! As with columns (cols.rs), a write only marks its record, and the next search looks at the marked documents again, all under the
//! collection's lock. The bits hold nothing that the documents don't, and can be made anew at any time.
//!
//! A thread of its own (`Builder`) makes them for what the definitions in `config.searchIndexes` name, on each member of a replica set
//! for itself. Until they are there a search compares all documents, so an index can be used as soon as it is made.
mod builder;
mod code;
mod kept;

pub use builder::Builder;
pub use code::cost;
pub(super) use kept::{Waiting, leave, waiting};

use crate::base::work::{self, Share};
use crate::search::def::Similarity;
use crate::search::{text, vector};
use crate::storage::log::{Log, Want};
use crate::storage::store::Data;
use code::{Probe, Row, Turn};
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

const TINY: bool = cfg!(feature = "tiny-segments");
/// In smaller collections all documents are compared as fast.
pub const LEAST: usize = if TINY { 8 } else { 2048 };
/// How many vectors tell where the middle of all is.
const LOOKS: usize = if TINY { 8 } else { 256 };
/// Documents to look at under one lock.
pub const STEP: usize = if TINY { 16 } else { 256 };
/// Changed documents that a search looks at again, or a 32nd of all. With more it compares all documents, and leaves these to the thread.
const BEHIND: usize = if TINY { 48 } else { 4096 };
/// Rows that a search goes through under one lock: about a millisecond.
pub const REGION: usize = if TINY { 16 } else { 1 << 15 };
/// Rows whose costs are worked out together.
const TOGETHER: usize = 64;

/// How often a search was spared to compare all documents.
pub static READS: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU64 = AtomicU64::new(0);
/// Bytes that all of them take.
pub fn used() -> u64 {
    HELD.load(Relaxed)
}
/// Is a search through so many rows too long for a network thread?
pub fn long(rows: usize) -> bool {
    rows > if TINY { 32 } else { 1 << 14 }
}

/// Which vectors, and how they are compared.
#[derive(Clone, PartialEq, Debug)]
pub struct Spec {
    pub path: String,
    pub dims: usize,
    pub similarity: Similarity,
}
/// The bits of all vectors at one path.
struct Codes {
    /// No other one has it, so that a search notices when these were made anew.
    id: u64,
    spec: Spec,
    turn: Arc<Turn>,
    /// The mean of some vectors, turned.
    middle: Arc<Vec<f32>>,
    /// How many documents there were when that was found.
    then: usize,
    /// Words for each vector.
    words: usize,
    bits: Vec<u64>,
    rows: Vec<Row>,
    /// Rows that say nothing, as with several vectors in one document.
    odd: usize,
    /// Do searches use them? Those that are to take the place of others are not ready before they have looked at everything.
    made: bool,
    share: Share,
    held: usize,
}
impl Drop for Codes {
    fn drop(&mut self) {
        HELD.fetch_sub(self.held as u64, Relaxed);
    }
}
/// What a document has at a path: nothing to be compared, one vector, or more than one.
enum Has {
    Nothing,
    One,
    More,
}
/// The one vector of a document, turned.
fn turned(spec: &Spec, turn: &Turn, doc: &[u8], v: &mut Vec<f64>, out: &mut Vec<f32>) -> Has {
    let mut has = Has::Nothing;
    for x in text::values_of(doc, &spec.path) {
        if !vector::read(&x, spec.dims, v) {
            continue;
        }
        let by = if spec.similarity == Similarity::Cosine {
            let square = vector::dot(v, v);
            if square == 0.0 {
                continue; // it has no direction
            }
            1.0 / square.sqrt()
        } else {
            1.0
        };
        if matches!(has, Has::One) {
            return Has::More;
        }
        has = Has::One;
        turn.turn(v, by, out);
    }
    has
}
impl Codes {
    /// Begins with a look at some documents, spread over the collection. None: they have no vectors.
    fn begin(spec: &Spec, d: &Data, log: &Log) -> Option<Codes> {
        let (n, turn) = (d.ids.len(), Turn::new(spec.dims));
        let (mut v, mut x, mut found) = (vec![], vec![], 0);
        let mut sum = vec![0.0f64; code::bits(spec.dims)];
        for rid in Codes::looks(d) {
            // the next one that has a vector, if that is not far
            let near = (rid..n as u32).take(n / LOOKS + 1).filter_map(|r| d.doc(log, r)).take(8);
            if near.into_iter().any(|doc| matches!(turned(spec, &turn, doc, &mut v, &mut x), Has::One) && x.iter().all(|x| x.is_finite())) {
                found += 1;
                sum.iter_mut().zip(&x).for_each(|(s, x)| *s += *x as f64);
            }
        }
        let middle: Vec<f32> = sum.iter().map(|s| (s / found as f64) as f32).collect();
        if found == 0 || !middle.iter().all(|x| x.is_finite()) {
            return None;
        }
        Some(Codes::of(spec.clone(), turn, middle, n))
    }
    /// Where it looks first. Many places may have no document, once most of them have been deleted.
    fn looks(d: &Data) -> impl Iterator<Item = u32> {
        let (n, step) = (d.ids.len(), (d.ids.len() / LOOKS).max(1));
        (0..n).step_by(step).filter_map(move |i| (i..n.min(i + step)).map(|r| r as u32).find(|r| d.ids.off(*r).is_some()))
    }
    fn of(spec: Spec, turn: Turn, middle: Vec<f32>, then: usize) -> Codes {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Codes { id: NEXT.fetch_add(1, Relaxed), words: middle.len() / 64, spec, turn: turn.into(), middle: middle.into(), then, bits: vec![], rows: vec![], odd: 0, made: false, share: Share::default(), held: 0 }
    }
    /// Bytes for so many rows.
    fn wants(dims: usize, rows: usize) -> usize {
        rows * (code::bits(dims) / 8 + size_of::<Row>())
    }
    /// Takes what a document has now, in the row after the last or in one that is there.
    fn put(&mut self, i: usize, doc: Option<&[u8]>, v: &mut Vec<f64>, x: &mut Vec<f32>) {
        if i == self.rows.len() {
            self.rows.push(Row::NONE);
            self.bits.resize(self.bits.len() + self.words, 0);
        }
        let new = match doc.map_or(Has::Nothing, |d| turned(&self.spec, &self.turn, d, v, x)) {
            Has::Nothing => Row::NONE,
            Has::One => code::encode(x, &self.middle, self.spec.similarity, &mut self.bits[i * self.words..][..self.words]),
            Has::More => Row::ODD,
        };
        let old = std::mem::replace(&mut self.rows[i], new);
        self.odd = self.odd + (new == Row::ODD) as usize - (old == Row::ODD) as usize;
    }
    fn tally(&mut self) {
        let n = self.bits.capacity() * 8 + self.rows.capacity() * size_of::<Row>() + self.middle.len() * 4 * (1 + 4);
        HELD.fetch_add(n as u64, Relaxed);
        HELD.fetch_sub(std::mem::replace(&mut self.held, n) as u64, Relaxed);
        self.share.now(n);
    }
    /// Do so many documents have to be looked at in any case that the rest is not worth it?
    fn vain(&self) -> bool {
        self.odd > 1024 && self.odd > self.rows.len() / 16
    }
}

/// Bits that would be of no use, as the documents are, or that there was no memory for.
struct Dull {
    spec: Spec,
    /// How many documents there were when that showed, and when it did.
    n: usize,
    at: Instant,
}
/// The bits for a collection's vectors.
#[derive(Default)]
pub struct Vectors {
    all: RwLock<Vec<Codes>>,
    /// Those that there will be none of for now.
    dull: Mutex<Vec<Dull>>,
    /// The last server has left them in a file.
    pub(super) waiting: Mutex<Option<Waiting>>,
}
/// A query, for codes with one id.
pub struct Search {
    id: u64,
    probe: Probe,
    /// How many rows there are.
    pub rows: usize,
}
/// What became of a wish to search.
pub enum Ready {
    Yes(Search),
    /// There are documents to look at first, with follow().
    Soon,
    /// There are no bits for this path, or they have yet to be made.
    No,
}
/// Were marks lost, or the collection emptied?
fn lost(all: &[Codes], d: &Data) -> bool {
    all.iter().any(|c| c.rows.len() > d.ids.len() || c.rows.len() > d.ids.vectors.upto() as usize)
}
/// How many documents these have yet to look at.
fn behind(all: &[Codes], d: &Data) -> usize {
    if all.is_empty() { 0 } else { d.ids.vectors.len() + all.iter().map(|c| d.ids.len().saturating_sub(c.rows.len())).sum::<usize>() }
}
/// The documents that follow() looks at next.
fn next(all: &[Codes], d: &Data, most: usize) -> Vec<u32> {
    let mut list = d.ids.vectors.next(most);
    if let Some(c) = all.iter().find(|c| c.rows.len() < d.ids.len()) {
        list.extend((c.rows.len()..d.ids.len()).take(most - list.len()).map(|r| r as u32));
    }
    list
}
/// Has all of them look at up to `most` documents that have changed or are new.
fn follow(all: &mut Vec<Codes>, d: &Data, log: &Log, mut most: usize) {
    if lost(all, d) {
        all.clear();
    }
    let (mut v, mut x) = (vec![], vec![]);
    while most > 0 && let Some(rid) = d.ids.vectors.take() {
        let doc = d.doc(log, rid);
        all.iter_mut().filter(|c| (rid as usize) < c.rows.len()).for_each(|c| c.put(rid as usize, doc, &mut v, &mut x));
        most -= 1;
    }
    let n = d.ids.len();
    for c in all.iter_mut() {
        let from = c.rows.len();
        let to = n.min(from + most);
        // room for a little more than there is, as a collection grows a little at a time
        if to > c.rows.capacity() {
            let more = n + n / 16 - from;
            c.rows.reserve_exact(more);
            c.bits.reserve_exact(more * c.words);
        }
        for i in from..to {
            if let Some(o) = d.ids.off((i + 4).min(n - 1) as u32) {
                log.soon(o);
            }
            c.put(i, d.doc(log, i as u32), &mut v, &mut x);
        }
        most -= to - from;
        c.tally();
    }
    d.ids.vectors.reach(all.iter().map(|c| c.rows.len()).max().unwrap_or(0) as u32);
}
impl Vectors {
    /// Are there bits for this path that searches may use?
    pub fn has(&self, spec: &Spec) -> bool {
        self.all.read().is_ok_and(|all| all.iter().any(|c| c.made && c.spec == *spec))
    }
    /// Makes a query ready.
    pub fn search(&self, d: &Data, spec: &Spec, q: &[f64]) -> Ready {
        let Ok(all) = self.all.read() else { return Ready::No };
        let Some(c) = all.iter().find(|c| c.made && c.spec == *spec) else { return Ready::No };
        // (some that are in the making have yet to look at most of the documents)
        let behind = d.ids.vectors.len() + d.ids.len().saturating_sub(c.rows.len());
        if lost(&all, d) || behind > BEHIND.max(c.rows.len() / 32) {
            return Ready::No;
        }
        if behind > 0 {
            return Ready::Soon;
        }
        let (mut x, by) = (vec![], if spec.similarity == Similarity::Cosine { 1.0 / vector::dot(q, q).sqrt() } else { 1.0 });
        c.turn.turn(q, by, &mut x);
        let Some(probe) = Probe::new(x, &c.middle, spec.similarity) else { return Ready::No };
        Ready::Yes(Search { id: c.id, probe, rows: c.rows.len() })
    }
    /// Looks at some documents that have changed, for a search. False: they are not in memory, and `want` tells what to wait
    /// for. `waited`: that has been tried, and they are read all the same.
    pub fn follow(&self, d: &Data, log: &Log, want: &mut Want, waited: bool) -> bool {
        let Ok(mut all) = self.all.write() else { return true };
        // others may have been faster
        let list = next(&all, d, STEP);
        if !waited && d.lacks(log, list.into_iter(), want) {
            return false;
        }
        follow(&mut all, d, log, STEP);
        true
    }
    /// Goes through some rows. False: these bits are not there any more.
    pub fn look(&self, s: &Search, rows: std::ops::Range<usize>, near: &mut Near, shared: &AtomicU32) -> bool {
        let Ok(all) = self.all.read() else { return false };
        let Some(c) = all.iter().find(|c| c.id == s.id && c.rows.len() >= rows.end) else { return false };
        let mut ends = [(0.0, 0.0); TOGETHER];
        for from in rows.clone().step_by(TOGETHER) {
            let n = (rows.end - from).min(TOGETHER);
            code::ends(&s.probe, &c.bits[from * c.words..(from + n) * c.words], &c.rows[from..from + n], &mut ends[..n]);
            for (i, (least, most)) in ends[..n].iter().enumerate() {
                // (that is false for a row with nothing in it)
                if *least <= near.limit {
                    near.add((from + i) as u32, *least, *most);
                }
            }
            near.limit = near.limit.min(f32::from_bits(shared.load(Relaxed)));
        }
        shared.fetch_min(near.limit.max(0.0).to_bits(), Relaxed);
        true
    }
}

#[derive(PartialEq, Clone, Copy)]
struct Cost(f32);
impl Eq for Cost {}
impl PartialOrd for Cost {
    fn partial_cmp(&self, o: &Cost) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Cost {
    fn cmp(&self, o: &Cost) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}
/// The least of many costs.
pub struct Lowest {
    heap: BinaryHeap<Cost>,
    most: usize,
}
impl Lowest {
    pub fn new(most: usize) -> Lowest {
        Lowest { heap: BinaryHeap::new(), most }
    }
    /// Takes one more. What costs more than what this gives is not among them.
    pub fn add(&mut self, cost: f32) -> f32 {
        if self.heap.len() < self.most {
            self.heap.push(Cost(cost));
        } else if let Some(mut top) = self.heap.peek_mut()
            && cost < top.0
        {
            top.0 = cost;
        }
        self.limit()
    }
    pub fn limit(&self) -> f32 {
        if self.heap.len() < self.most { f32::INFINITY } else { self.heap.peek().map_or(f32::INFINITY, |c| c.0) }
    }
}
/// The records that may be among the nearest.
pub struct Near {
    /// The most that the nearest so far can cost: so many are surely nearer than what costs more at least.
    sure: Lowest,
    limit: f32,
    /// With the least that each can cost.
    list: Vec<(f32, u32)>,
    full: usize,
}
impl Near {
    pub fn new(most: usize) -> Near {
        Near { sure: Lowest::new(most), limit: f32::INFINITY, list: vec![], full: (4 * most).max(1024) }
    }
    fn add(&mut self, rid: u32, least: f32, most: f32) {
        self.list.push((least, rid));
        if least > f32::NEG_INFINITY {
            self.limit = self.limit.min(self.sure.add(most));
        }
        if self.list.len() >= self.full {
            self.list.retain(|x| x.0 <= self.limit);
            self.full = (2 * self.list.len()).max(self.full);
        }
    }
    /// What several have found, the most promising first.
    pub fn merge(all: Vec<Near>) -> Vec<(f32, u32)> {
        let limit = all.iter().map(|n| n.limit).fold(f32::INFINITY, f32::min);
        let mut list: Vec<(f32, u32)> = all.into_iter().flat_map(|n| n.list).filter(|x| x.0 <= limit).collect();
        list.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        list
    }
}
/// May there be more of them? Like other indexes, they need not take the last memory.
fn affords(bytes: usize) -> bool {
    !work::crowded() && work::spare() > 2 * bytes + (32 << 20)
}
