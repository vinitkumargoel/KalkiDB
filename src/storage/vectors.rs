//! What a `$vectorSearch` asks before it looks at documents: a few bits for each vector of a collection (`code`), kept in memory by
//! record id. They tell about how near each vector is, and only those that may be among the nearest are read from the documents and
//! compared number by number. So what comes out are the nearest ones but for a few in a thousand, in a hundredth of the time. In large
//! collections a search goes only through a part of the bits (`groups`), and then it is about one in a hundred.
//!
//! As with columns (cols.rs), a write only marks its record, and the next search looks at the marked documents again, all under the
//! collection's lock. The bits hold nothing that the documents don't, and can be made anew at any time.
//!
//! A thread of its own (`Builder`) makes them for what the definitions in `config.searchIndexes` name, on each member of a replica set
//! for itself. Until they are there a search compares all documents, so an index can be used as soon as it is made.
mod builder;
mod code;
mod groups;
mod kept;

pub use builder::Builder;
pub use code::cost;
pub(super) use kept::{Waiting, leave, waiting};

use crate::base::err::Res;
use crate::base::work::{self, Share};
use crate::search::def::{MOST_DIMENSIONS, Similarity};
use crate::search::{text, vector};
use crate::storage::log::{Log, Want};
use crate::storage::store::{Coll, Data};
use code::{Heads, Probe, Row, SIDE, Turn};
use groups::{Groups, Rows};
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const TINY: bool = cfg!(feature = "tiny-segments");
/// In smaller collections all documents are compared as fast.
pub const LEAST: usize = if TINY { 8 } else { 2048 };
/// How many vectors tell where the middle of all is.
const LOOKS: usize = if TINY { 8 } else { 256 };
/// Documents to look at under one lock.
pub const STEP: usize = if TINY { 16 } else { 256 };
/// So long it goes on under one lock, as writes wait for it: documents can be large, and looked at for many fields.
const SHORT: Duration = Duration::from_millis(if TINY { 1 } else { 8 });
/// A document that has taken so long is none that the bits are for: a search looks at it itself, and keeps its time limit there.
const TIRES: Duration = Duration::from_millis(200);
/// Changed documents that a search looks at again, or a 32nd of all. With more it compares all documents, and leaves these to the thread.
const BEHIND: usize = if TINY { 48 } else { 4096 };
/// Rows that a search goes through under one lock: about a millisecond.
pub const REGION: usize = if TINY { SIDE } else { 1 << 15 };

/// How often a search was spared to compare all documents.
pub static READS: AtomicU64 = AtomicU64::new(0);
/// And how often it had seen enough before it had gone through all bits.
pub static PARTS: AtomicU64 = AtomicU64::new(0);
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
    /// How many documents have been looked at. The rows go by their record ids, unless there are groups.
    rows: usize,
    /// In a large collection.
    groups: Option<Groups>,
    /// The bits of each block of rows, and what else is kept of them.
    bits: Vec<u8>,
    heads: Vec<Heads>,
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
/// So many items are looked at for the vector of a document, and for each 16 bytes of one that is none as many as for an item. What has more of them
/// counts as having several: a search looks at it itself, with its time limit, while here others wait for the lock.
const ITEMS: usize = 1 << 14;
/// The one vector of a document, turned.
fn turned(spec: &Spec, turn: &Turn, doc: &[u8], v: &mut Vec<f64>, out: &mut Vec<f32>) -> Has {
    let (mut has, mut seen) = (Has::Nothing, 0);
    let ended = text::values_of(doc, &spec.path, &mut |x| {
        seen += 1;
        let Some(_) = x.filter(|x| vector::read(x, spec.dims, v)) else {
            seen += x.map_or(0, |x| x.v.len() / 16);
            return seen < ITEMS;
        };
        let (one, by) = match spec.similarity {
            Similarity::Cosine => match vector::direction(v) {
                Some(d) => d,
                None => return seen < ITEMS,
            },
            _ => (v[..].into(), 1.0),
        };
        if matches!(has, Has::One) {
            has = Has::More;
            return false;
        }
        has = Has::One;
        turn.turn(&one, by, out);
        seen < ITEMS
    });
    if ended { has } else { Has::More }
}
impl Codes {
    /// Begins with a look at some documents, spread over the collection. None: they have no vectors.
    fn begin(spec: &Spec, c: &Coll, log: &Log) -> Res<Option<Codes>> {
        let (mut d, mut since) = (c.look()?, Instant::now());
        let (n, turn) = (d.ids.len(), Turn::new(spec.dims));
        let (mut v, mut x, mut found) = (vec![], vec![], 0);
        let mut sum = vec![0.0f64; code::bits(spec.dims)];
        for rid in Codes::looks(&d).collect::<Vec<_>>() {
            if since.elapsed() > SHORT {
                drop(d);
                (d, since) = (c.look()?, Instant::now());
            }
            // the next one that has a vector, if that is not far
            let near = (rid..n as u32).take(n / LOOKS + 1).filter_map(|r| d.doc(log, r)).take(8);
            if near.into_iter().any(|doc| matches!(turned(spec, &turn, doc, &mut v, &mut x), Has::One) && x.iter().all(|x| x.is_finite())) {
                found += 1;
                sum.iter_mut().zip(&x).for_each(|(s, x)| *s += *x as f64);
            }
        }
        let middle: Vec<f32> = sum.iter().map(|s| (s / found as f64) as f32).collect();
        let of_use = found > 0 && middle.iter().all(|x| x.is_finite());
        Ok(of_use.then(|| Codes::of(spec.clone(), turn, middle, n)))
    }
    /// Where it looks first. Many places may have no document, once most of them have been deleted.
    fn looks(d: &Data) -> impl Iterator<Item = u32> {
        let (n, step) = (d.ids.len(), (d.ids.len() / LOOKS).max(1));
        (0..n).step_by(step).filter_map(move |i| (i..n.min(i + step)).map(|r| r as u32).find(|r| d.ids.off(*r).is_some()))
    }
    fn of(spec: Spec, turn: Turn, middle: Vec<f32>, then: usize) -> Codes {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Codes { id: NEXT.fetch_add(1, Relaxed), rows: 0, groups: None, spec, turn: turn.into(), middle: middle.into(), then, bits: vec![], heads: vec![], odd: 0, made: false, share: Share::default(), held: 0 }
    }
    /// Bytes for so many rows.
    fn wants(dims: usize, rows: usize) -> usize {
        rows * (code::bits(dims) / 8 + size_of::<Row>())
    }
    /// Takes what a document has now, in the row after the last or in one that is there. `sorts`: finds its group at once, which takes
    /// several times as long. `tires`: to look at this document takes too long.
    fn put(&mut self, i: usize, (sorts, tires): (bool, bool), doc: Option<&[u8]>, v: &mut Vec<f64>, x: &mut Vec<f32>) {
        let (block, lane, size) = (i / SIDE, i % SIDE, self.size());
        if i == self.rows {
            self.rows += 1;
            if let Some(g) = &mut self.groups {
                g.grow();
            } else if lane == 0 {
                self.heads.push(Heads::NONE);
                self.bits.resize(self.bits.len() + size, 0);
            }
        }
        let mut bits = [0; MOST_DIMENSIONS as usize / 64];
        let bits = &mut bits[..self.middle.len() / 64];
        let new = match doc.map_or(Has::Nothing, |d| if tires { Has::More } else { turned(&self.spec, &self.turn, d, v, x) }) {
            Has::Nothing => Row::NONE,
            Has::One => code::encode(x, &self.middle, self.spec.similarity, bits),
            Has::More => Row::ODD,
        };
        if self.groups.is_some() {
            return self.put_in_group(i, sorts, bits, new, x);
        }
        code::lay(bits, lane, &mut self.bits[block * size..][..size]);
        let head = &mut self.heads[block];
        self.odd -= head.is_odd(lane) as usize;
        head.set(lane, new);
        self.odd += head.is_odd(lane) as usize;
    }
    /// `x`: the vector, seen from the middle, if the bits do for it.
    fn put_in_group(&mut self, i: usize, sorts: bool, bits: &[u64], row: Row, x: &[f32]) {
        let size = self.size();
        let Some(g) = &mut self.groups else { return };
        let mut rows = Rows { g, bits: &mut self.bits, heads: &mut self.heads, size };
        // most changes are to other fields
        if let Some(place) = rows.g.place(i) {
            let mut old = [0; MOST_DIMENSIONS as usize / 64];
            rows.bits_at(place, &mut old[..bits.len()]);
            if rows.heads[place / SIDE].at(place % SIDE) == row && old[..bits.len()] == *bits {
                return;
            }
        }
        rows.remove(i);
        if row == Row::ODD {
            rows.add(rows.g.odd(), i, bits, row);
        } else if !row.base.is_nan() {
            let list = if sorts { rows.g.nearest(x) } else { rows.g.fresh() };
            rows.add(list, i, bits, row);
        }
        self.odd = rows.g.lists[rows.g.odd()].rows;
    }
    /// Finds the groups of some that were put aside. Gives how many are left.
    fn sort(&mut self, d: &Data, log: &Log, most: usize) -> usize {
        let (size, mut v, mut x) = (self.size(), vec![], vec![]);
        let Some(g) = &mut self.groups else { return 0 };
        let mut rows = Rows { g, bits: &mut self.bits, heads: &mut self.heads, size };
        let fresh = rows.g.fresh();
        let begun = Instant::now();
        for _ in 0..most.min(rows.g.lists[fresh].rows) {
            if begun.elapsed() > SHORT {
                break;
            }
            let l = &rows.g.lists[fresh];
            let rid = rows.g.rids[l.blocks[l.blocks.len() - 1] as usize * SIDE + (l.rows - 1) % SIDE] as usize;
            rows.remove(rid);
            // (one that has changed again meanwhile is marked, and will be looked at)
            let mut bits = vec![0; self.middle.len() / 64];
            if let Some(doc) = d.doc(log, rid as u32)
                && matches!(turned(&self.spec, &self.turn, doc, &mut v, &mut x), Has::One)
            {
                let row = code::encode(&mut x, &self.middle, self.spec.similarity, &mut bits);
                let list = if row == Row::ODD { rows.g.odd() } else { rows.g.nearest(&x) };
                rows.add(list, rid, &bits, row);
            }
        }
        self.odd = rows.g.lists[rows.g.odd()].rows;
        rows.g.lists[fresh].rows
    }
    /// Bytes for the bits of a block.
    fn size(&self) -> usize {
        self.middle.len() / 8 * SIDE
    }
    fn tally(&mut self) {
        let n = self.bits.capacity() + self.heads.capacity() * size_of::<Heads>() + self.groups.as_ref().map_or(0, Groups::size) + self.middle.len() * 4 * (1 + 4);
        HELD.fetch_add(n as u64, Relaxed);
        HELD.fetch_sub(std::mem::replace(&mut self.held, n) as u64, Relaxed);
        self.share.now(n);
    }
    /// Do so many documents have to be looked at in any case that the rest is not worth it?
    fn vain(&self) -> bool {
        self.odd > 1024 && self.odd > self.rows / 16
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
    /// The groups, the nearest first, if there are any.
    order: Vec<u32>,
    /// A bit for each place in a block that is wanted, if these are few.
    masks: Vec<u32>,
    /// After so many rows that are wanted it has seen enough.
    pub enough: usize,
}
/// Groups that a search goes through under one lock.
const TOGETHER: usize = 8;
/// How many rows a search has to see in groups: so many times the root of all that are wanted. Measured, so that 99 of 100 are found.
const ROOT: f64 = if TINY { 25.0 } else { 150.0 };
impl Search {
    /// It takes so many calls of look() to go through everything.
    pub fn pieces(&self) -> usize {
        if self.order.is_empty() { self.rows.div_ceil(REGION) } else { 1 + self.order.len().div_ceil(TOGETHER) }
    }
    /// Only so many rows are wanted, and the search is to take `care` times as long as it otherwise would.
    pub fn of(&mut self, wanted: usize, care: f64) {
        if !self.order.is_empty() {
            self.enough = (ROOT * care * (wanted as f64).sqrt()) as usize;
        }
    }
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
    all.iter().any(|c| c.rows > d.ids.len() || c.rows > d.ids.vectors.upto() as usize)
}
/// How many documents these have yet to look at.
fn behind(all: &[Codes], d: &Data) -> usize {
    if all.is_empty() { 0 } else { d.ids.vectors.len() + all.iter().map(|c| d.ids.len().saturating_sub(c.rows)).sum::<usize>() }
}
/// The documents that follow() looks at next.
fn next(all: &[Codes], d: &Data, most: usize) -> Vec<u32> {
    let mut list = d.ids.vectors.next(most);
    if let Some(c) = all.iter().find(|c| c.rows < d.ids.len()) {
        list.extend((c.rows..d.ids.len()).take(most - list.len()).map(|r| r as u32));
    }
    list
}
/// Has all of them look at up to `most` documents that have changed or are new, for a short while unless nobody waits (`whole`). `sorts`: for those in
/// the making it finds the groups at once.
fn follow(all: &mut Vec<Codes>, d: &Data, log: &Log, mut most: usize, (sorts, whole): (bool, bool)) {
    if lost(all, d) {
        all.clear();
    }
    let begun = Instant::now();
    let over = || !whole && begun.elapsed() > SHORT;
    let (mut v, mut x) = (vec![], vec![]);
    while most > 0
        && !over()
        && let Some(rid) = d.ids.vectors.take()
    {
        let (doc, since) = (d.doc(log, rid), Instant::now());
        for c in all.iter_mut().filter(|c| (rid as usize) < c.rows) {
            c.put(rid as usize, (false, since.elapsed() > TIRES), doc, &mut v, &mut x);
        }
        most -= 1;
    }
    let n = d.ids.len();
    for c in all.iter_mut() {
        let from = c.rows;
        let to = n.min(from + most);
        // room for a little more than there is, as a collection grows a little at a time
        if let Some(g) = &c.groups {
            if c.heads.capacity() == 0 {
                let more = (n + n / 16).div_ceil(SIDE) + g.lists.len();
                c.heads.reserve_exact(more);
                c.bits.reserve_exact(more * c.size());
            }
        } else if to.div_ceil(SIDE) > c.heads.capacity() {
            let more = (n + n / 16).div_ceil(SIDE) - c.heads.len();
            c.heads.reserve_exact(more);
            c.bits.reserve_exact(more * c.size());
        }
        for i in from..to {
            if let Some(o) = d.ids.off((i + 4).min(n - 1) as u32) {
                log.soon(o);
            }
            if over() {
                break;
            }
            c.put(i, (sorts && !c.made, false), d.doc(log, i as u32), &mut v, &mut x);
        }
        most -= c.rows - from;
        c.tally();
    }
    d.ids.vectors.reach(all.iter().map(|c| c.rows).max().unwrap_or(0) as u32);
}
impl Vectors {
    /// Only these records are wanted, so many of them, and the search is to take `care` times as long as it otherwise would.
    pub fn only(&self, s: &mut Search, only: &[u64], many: usize, care: f64) {
        s.of(many, care);
        // (a place may have another record a moment later, but the filter is asked again)
        if many < s.rows / 8
            && let Ok(all) = self.all.read()
            && let Some(g) = all.iter().find(|c| c.id == s.id).and_then(|c| c.groups.as_ref())
        {
            s.masks = g.masks(only);
        }
    }
    /// Are there bits for this path that searches may use?
    pub fn has(&self, spec: &Spec) -> bool {
        self.all.read().is_ok_and(|all| all.iter().any(|c| c.made && c.spec == *spec))
    }
    /// Makes a query ready.
    pub fn search(&self, d: &Data, spec: &Spec, q: &[f64]) -> Ready {
        let Ok(all) = self.all.read() else { return Ready::No };
        let Some(c) = all.iter().find(|c| c.made && c.spec == *spec) else { return Ready::No };
        // (some that are in the making have yet to look at most of the documents)
        let behind = d.ids.vectors.len() + d.ids.len().saturating_sub(c.rows);
        if lost(&all, d) || behind > BEHIND.max(c.rows / 32) {
            return Ready::No;
        }
        if behind > 0 {
            return Ready::Soon;
        }
        let mut x = vec![];
        let (q, by) = match spec.similarity {
            Similarity::Cosine => match vector::direction(q) {
                Some(d) => d,
                None => return Ready::No,
            },
            _ => (q.into(), 1.0),
        };
        c.turn.turn(&q, by, &mut x);
        let order = c.groups.as_ref().map_or(vec![], |g| {
            let v: Vec<f32> = x.iter().zip(&*c.middle).map(|(x, m)| x - m).collect();
            g.order(&v, &c.middle, spec.similarity)
        });
        let Some(probe) = Probe::new(x, &c.middle, spec.similarity) else { return Ready::No };
        let mut s = Search { id: c.id, probe, rows: c.rows, order, masks: vec![], enough: usize::MAX };
        s.of(c.rows, 1.0);
        Ready::Yes(s)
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
        follow(&mut all, d, log, STEP, (false, false));
        true
    }
    /// Goes through a part of the rows. `only`: a bit for each record that is wanted. `seen` counts the wanted ones, in groups. False: these
    /// bits are not there any more.
    pub fn look(&self, s: &Search, piece: usize, only: Option<&[u64]>, near: &mut Near, shared: &AtomicU32, seen: &AtomicUsize) -> bool {
        let Ok(all) = self.all.read() else { return false };
        let Some(c) = all.iter().find(|c| c.id == s.id) else { return false };
        match &c.groups {
            Some(g) => {
                // what has no group is looked at by all
                let rest = [g.fresh() as u32, g.odd() as u32];
                let lists = if piece == 0 { &rest[..] } else { &s.order[(piece - 1) * TOGETHER..s.order.len().min(piece * TOGETHER)] };
                let mut some = 0;
                for l in lists.iter().map(|l| &g.lists[*l as usize]) {
                    if only.is_none() {
                        some += l.rows;
                    }
                    let mut blocks = l.blocks.iter().map(|b| *b as usize).map(|b| (b, only.map_or(!0, |o| s.masks.get(b).copied().unwrap_or_else(|| g.wanted(b, o))))).filter(|b| b.1 != 0).peekable();
                    while let Some((block, wanted)) = blocks.next() {
                        if only.is_some() {
                            some += wanted.count_ones() as usize;
                        }
                        c.block(s, block, wanted, blocks.peek().map(|b| b.0), near, shared, |i| g.rids[i]);
                    }
                }
                seen.fetch_add(some, Relaxed);
            }
            None => {
                let (from, to) = (piece * REGION, s.rows.min((piece + 1) * REGION));
                if c.rows < to {
                    return false;
                }
                for block in from / SIDE..to.div_ceil(SIDE) {
                    let wanted = only.map_or(!0, |o| o.get(block / 2).map_or(0, |w| (w >> (block % 2 * SIDE)) as u32));
                    c.block(s, block, wanted, None, near, shared, |i| i as u32);
                }
            }
        }
        shared.fetch_min(near.limit.max(0.0).to_bits(), Relaxed);
        true
    }
}
impl Codes {
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn block(&self, s: &Search, block: usize, wanted: u32, next: Option<usize>, near: &mut Near, shared: &AtomicU32, rid: impl Fn(usize) -> u32) {
        if wanted == 0 {
            return;
        }
        let (mut least, mut most, size) = ([0.0; SIDE], [0.0; SIDE], self.size());
        let next = next.map(|n| (&self.bits[n * size..][..size], &self.heads[n]));
        code::ends(&s.probe, &self.bits[block * size..][..size], &self.heads[block], next, &mut least, &mut most);
        // (not one with nothing in it, whose costs are no numbers)
        let mut some = code::upto(&least, near.limit) & wanted;
        while some != 0 {
            let i = some.trailing_zeros() as usize;
            some &= some - 1;
            near.add(rid(block * SIDE + i), least[i], most[i]);
        }
        near.limit = near.limit.min(f32::from_bits(shared.load(Relaxed)));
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
    /// What several have found, the most promising first, each record once: it may have moved from one group to another meanwhile.
    pub fn merge(all: Vec<Near>) -> Vec<(f32, u32)> {
        let limit = all.iter().map(|n| n.limit).fold(f32::INFINITY, f32::min);
        let mut list: Vec<(f32, u32)> = all.into_iter().flat_map(|n| n.list).filter(|x| x.0 <= limit).collect();
        list.sort_unstable_by(|a, b| a.1.cmp(&b.1).then(a.0.total_cmp(&b.0)));
        list.dedup_by_key(|x| x.1);
        list.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        list
    }
}
/// May there be more of them? Like other indexes, they need not take the last memory.
fn affords(bytes: usize) -> bool {
    !work::crowded() && work::spare() > 2 * bytes + (32 << 20)
}
