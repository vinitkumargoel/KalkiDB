//! The tree of an index from keys that come in any order, made by several threads at once.
//!
//! A look at some documents all over the collection tells about where the keys will lie, and so where to cut their whole range into
//! parts of about the same size, see Plan. Each thread gathers keys in a Run, which has a bin for each part. When all are there, the
//! bins of each part are sorted together and packed into leaves, and in the end the leaves of all parts are put side by side. Parts
//! that came out too large, or the only one when there was no plan, are cut once more. Runs that take more memory than they may
//! become leaves before that, which are far smaller, and are merged at the end.
use crate::storage::btree::{self, Leaves, Packed, Tree};
use crate::base::crew::{Pace, together};
use crate::base::err::*;
use crate::storage::index::{MAX_KEY, cut_key, too_large};
use crate::base::work::{self, Share};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

/// Keys in a part, about: so many that sorting them stays within the processor's own memory.
const PART: usize = if cfg!(any(test, feature = "tiny-segments")) { 1 << 10 } else { 16 << 10 };
/// Parts at most. Each has its place in memory for each thread.
const PARTS: usize = 1024;
/// A part with more keys than this is cut once more.
const LARGE: usize = 8 * PART;
/// Keys that are handed out to parts in one go.
const PIECE: usize = 32 << 10;
/// Keys looked at for each part, to find where it begins.
pub const SAMPLE: usize = 24;

fn common(a: &[u8], b: &[u8]) -> usize {
    btree::common(a, b)
}
/// The eight bytes of a key from `at` on, with zeros behind its end, so that comparing them comes before comparing the keys.
#[inline]
fn head(k: &[u8], at: usize) -> u64 {
    match k.get(at..at + 8) {
        Some(b) => u64::from_be_bytes(b.try_into().unwrap()),
        None => k.get(at..).unwrap_or(&[]).iter().enumerate().fold(0, |h, (i, b)| h | (*b as u64) << (56 - 8 * i)),
    }
}
/// Where parts begin: the first key of each but the first one.
#[derive(Default)]
struct Cuts<K> {
    /// The first bytes of the keys, behind what all have in common.
    heads: Vec<u64>,
    keys: Vec<K>,
}
impl<K: AsRef<[u8]> + PartialEq> Cuts<K> {
    fn new(mut keys: Vec<K>, same: usize) -> Cuts<K> {
        keys.dedup();
        Cuts { heads: keys.iter().map(|k| head(k.as_ref(), same)).collect(), keys }
    }
    fn len(&self) -> usize {
        self.keys.len()
    }
    /// The number of the part that a key belongs to.
    #[inline]
    fn part(&self, head: u64, k: &[u8]) -> usize {
        // (without a jump that depends on the key, which would be guessed wrong half of the time)
        let (mut at, mut n) = (0, self.heads.len());
        while n > 1 {
            let half = n / 2;
            at += (self.heads[at + half - 1] < head) as usize * half;
            n -= half;
        }
        at += self.heads.get(at).is_some_and(|h| *h < head) as usize;
        while self.heads.get(at) == Some(&head) && self.keys[at].as_ref() <= k {
            at += 1;
        }
        at
    }
}

/// How much memory the runs of one build may take, all together. What the finished tree takes comes on top.
pub fn room() -> usize {
    if cfg!(any(test, feature = "tiny-segments")) { 64 << 10 } else { (work::spare() / 16).clamp(4 << 20, 192 << 20) }
}

/// Where the keys of a build will lie, about.
#[derive(Default)]
pub struct Plan {
    /// What nearly all keys begin with.
    pre: Vec<u8>,
    /// Its first eight bytes, and which bits of them there are.
    begin: (u64, u64),
    /// The parts of those.
    cuts: Cuts<Vec<u8>>,
    /// Keys to expect in the bin of a thread.
    each: usize,
}
impl Plan {
    /// Does a key begin with `pre`?
    #[inline]
    fn fits(&self, k: &[u8]) -> bool {
        k.len() >= self.pre.len() && head(k, 0) & self.begin.1 == self.begin.0 && (self.pre.len() <= 8 || k.starts_with(&self.pre))
    }
    /// How many bins a run has: one for each part, and two for keys that begin with something else, below and above.
    fn bins(&self) -> usize {
        self.cuts.len() + 3
    }
    /// Makes a plan from some of the keys. `n`: how many there will be, for this many threads.
    pub fn new(some: &Run, n: usize, threads: usize) -> Plan {
        let mut v: Vec<&[u8]> = some.bins.iter().flat_map(|b| b.ents.iter().map(|e| b.key(e))).collect();
        v.sort_unstable();
        let parts = (n / PART).min(v.len() / 4).clamp(1, PARTS);
        if parts == 1 {
            return Plan::default();
        }
        // the record id at the end is no part of what they have in common
        let (first, last) = (v[0], v[v.len() - 1]);
        let same = common(&first[..first.len() - 4], &last[..last.len() - 4]);
        let cuts = Cuts::new((1..parts).map(|i| v[i * v.len() / parts].to_vec()).collect(), same);
        let mask = u64::MAX.checked_shl(64 - 8 * same.min(8) as u32).unwrap_or(0);
        Plan { pre: first[..same].to_vec(), begin: (head(first, 0) & mask, mask), each: n / threads / parts, cuts }
    }
}

/// A key in a bin: its first bytes behind what is the same in all of them, and where it is.
#[derive(Clone, Copy, Default)]
struct Ent {
    head: u64,
    at: u32,
    len: u16,
    /// The number of its bin among those of a part, and one bit that says that the key before may be the same.
    bin: u16,
}
const TIED: u16 = 1 << 15;
/// Keys of one part, back to back, in the order they came.
#[derive(Default)]
struct Bin {
    buf: Vec<u8>,
    ents: Vec<Ent>,
}
impl Bin {
    #[inline]
    fn key(&self, e: &Ent) -> &[u8] {
        &self.buf[e.at as usize..e.at as usize + e.len as usize]
    }
}
/// Copies a few bytes. Most keys are short, and a call for each would take longer than the copying.
#[inline]
pub fn put(o: &mut Vec<u8>, from: &[u8], at: usize, len: usize) {
    const FEW: usize = 32;
    if len <= FEW
        && let Some(b) = from.get(at..at + FEW)
    {
        let n = o.len();
        o.extend_from_slice(b.first_chunk::<FEW>().unwrap());
        o.truncate(n + len);
        return;
    }
    o.extend_from_slice(&from[at..at + len]);
}

/// Keys with their record ids that one thread has gathered.
pub struct Run {
    plan: Arc<Plan>,
    /// Keys below what most begin with, then a bin for each part, then keys above.
    bins: Vec<Bin>,
    /// The keys of the document that is being read, and where they end.
    now: Vec<u8>,
    ends: Vec<u32>,
    /// The record that keys are added for, and what they take.
    rid: [u8; 4],
    size: usize,
    /// Bytes in all bins, and how many keys there are.
    held: usize,
    pub n: usize,
    share: Share,
}
impl Default for Run {
    fn default() -> Run {
        Run::new(Arc::default())
    }
}
impl Run {
    pub fn new(plan: Arc<Plan>) -> Run {
        let bins = (0..plan.bins()).map(|_| Bin::default()).collect();
        Run { plan, bins, now: vec![], ends: vec![], rid: [0; 4], size: 0, held: 0, n: 0, share: Share::default() }
    }
    /// The keys added from now on are of this record.
    pub fn of(&mut self, rid: u32) {
        (self.rid, self.size) = (rid.to_be_bytes(), 0);
    }
    /// How many keys the document has so far.
    pub fn some(&self) -> usize {
        self.ends.len()
    }
    /// Forgets the keys of the document.
    pub fn back(&mut self) {
        self.ends.clear();
        self.now.clear();
        self.size = 0;
    }
    /// Adds the key that `f` writes. True: it had to be cut short. A document may bring the same key twice.
    #[inline]
    pub fn add(&mut self, name: &str, f: impl FnOnce(&mut Vec<u8>)) -> Res<bool> {
        let from = self.now.len();
        f(&mut self.now);
        let len = self.now.len() - from;
        let long = len > MAX_KEY;
        if long {
            let mut k = self.now.split_off(from);
            cut_key(&mut k);
            self.now.extend_from_slice(&k);
        }
        self.size += len + 24;
        too_large(self.size, name)?;
        self.now.extend_from_slice(&self.rid);
        self.ends.push(self.now.len() as u32);
        Ok(long)
    }
    /// The document is done: puts its keys where they belong.
    #[inline]
    pub fn keep(&mut self) {
        let same = self.plan.pre.len();
        // (there to be copied, see put())
        self.now.extend_from_slice(&[0; 32]);
        let mut at = 0;
        for end in self.ends.drain(..) {
            let k = &self.now[at..end as usize];
            let (part, head) = if self.plan.fits(k) {
                let h = head(k, same);
                (1 + self.plan.cuts.part(h, k), h)
            } else {
                (if *k < self.plan.pre[..] { 0 } else { self.plan.bins() - 1 }, head(k, 0))
            };
            let bin = &mut self.bins[part];
            if bin.ents.is_empty() && self.plan.each > 0 {
                bin.ents.reserve_exact(self.plan.each + self.plan.each / 4);
                bin.buf.reserve_exact(self.plan.each * (k.len() + k.len() / 4) + 64);
            }
            bin.ents.push(Ent { head, at: bin.buf.len() as u32, len: k.len() as u16, bin: 0 });
            put(&mut bin.buf, &self.now, at, end as usize - at);
            self.held += k.len() + size_of::<Ent>();
            self.n += 1;
            at = end as usize;
        }
        self.now.clear();
    }
}

/// The bins of one part.
struct Bins<'a> {
    bins: Vec<&'a Bin>,
    /// The heads of their keys were taken behind so many bytes, which are the same in all of them.
    same: usize,
}
/// Some keys of one bin, ordered by the parts they belong to, and where each part begins.
struct Piece {
    ents: Vec<Ent>,
    from: Vec<u32>,
}
impl<'a> Bins<'a> {
    fn n(&self) -> usize {
        self.bins.iter().map(|b| b.ents.len()).sum()
    }
    #[inline]
    fn key(&self, e: &Ent) -> &'a [u8] {
        self.bins[(e.bin & !TIED) as usize].key(e)
    }
    /// Hands some keys of a bin out to parts that begin at the cuts.
    fn piece(&self, bin: usize, from: usize, cuts: &Cuts<&[u8]>) -> Piece {
        let b = self.bins[bin];
        let some = &b.ents[from..(from + PIECE).min(b.ents.len())];
        let mut n = vec![0u32; cuts.len() + 2];
        let parts: Vec<u32> = some
            .iter()
            .map(|e| {
                let p = cuts.part(e.head, b.key(e));
                n[p + 1] += 1;
                p as u32
            })
            .collect();
        for i in 1..n.len() {
            n[i] += n[i - 1];
        }
        let mut next = n.clone();
        let mut ents = vec![Ent::default(); some.len()];
        for (e, p) in some.iter().zip(parts) {
            ents[next[p as usize] as usize] = Ent { bin: bin as u16, ..*e };
            next[p as usize] += 1;
        }
        Piece { ents, from: n }
    }
    /// Cuts a part that is too large into several, with this many threads to help.
    fn cut(&self, helpers: usize, twins: bool) -> Vec<Part> {
        let parts = self.n().div_ceil(PART).max(1);
        let step = (self.n() / (parts * SAMPLE)).max(1);
        // not at even distances: a pattern in the documents could fit them
        let mut some: Vec<&[u8]> = self.bins.iter().flat_map(|b| (0..b.ents.len() / step).map(move |i| b.key(&b.ents[i * step + i.wrapping_mul(0x9E37_79B9) % step]))).collect();
        some.sort_unstable();
        let cuts = Cuts::new((1..parts).map(|i| some[i * some.len() / parts]).collect(), self.same);
        let from: Vec<(usize, usize)> = self.bins.iter().enumerate().flat_map(|(b, x)| (0..x.ents.len()).step_by(PIECE).map(move |i| (b, i))).collect();
        let pieces = each(from.len(), helpers, &|i| self.piece(from[i].0, from[i].1, &cuts));
        each(cuts.len() + 1, helpers, &|i| {
            let mut v = Vec::with_capacity(pieces.iter().map(|p| (p.from[i + 1] - p.from[i]) as usize).sum());
            pieces.iter().for_each(|p| v.extend_from_slice(&p.ents[p.from[i] as usize..p.from[i + 1] as usize]));
            self.pack(v, twins)
        })
    }
    /// All keys of a part as leaves.
    fn whole(&self, twins: bool) -> Part {
        let mut v = Vec::with_capacity(self.n());
        self.bins.iter().enumerate().for_each(|(i, b)| v.extend(b.ents.iter().map(|e| Ent { bin: i as u16, ..*e })));
        self.pack(v, twins)
    }
    /// Puts keys in order whose heads were taken at `at`.
    fn sort(&self, v: &mut [Ent], at: usize) {
        v.sort_unstable_by_key(|e| e.head);
        for g in v.chunk_by_mut(|a, b| a.head == b.head).filter(|g| g.len() > 1) {
            let first = self.key(&g[0]);
            // behind all that they have in common; what differs in the end is the record id, at the latest
            let same = if g.len() < 8 { 0 } else { g[1..].iter().fold(first.len(), |n, e| if n > at + 8 { at + 8 + common(&first[at + 8..n], self.key(e).get(at + 8..).unwrap_or(&[])) } else { n }) };
            if same < at + 8 || g.iter().any(|e| (e.len as usize) <= same) {
                g.sort_unstable_by(|a, b| self.key(a).cmp(self.key(b)));
            } else {
                g.iter_mut().for_each(|e| e.head = head(self.key(e), same));
                self.sort(g, same);
            }
            g[1..].iter_mut().for_each(|e| e.bin |= TIED);
        }
    }
    fn pack(&self, mut v: Vec<Ent>, twins: bool) -> Part {
        self.sort(&mut v, self.same);
        let mut found = Twins::default();
        let mut last: &[u8] = &[];
        let mut keys = v.iter().filter_map(|e| {
            let k = self.key(e);
            // a document that has a value twice has one key for it
            if e.bin & TIED != 0 && last == k {
                return None;
            }
            // (the head of a short key has a part of the record id, so that of its twin is another one)
            if twins && !last.is_empty() && (e.bin & TIED != 0 || k.len() < self.same + 8 + 4) {
                found.see(Some(last), k);
            }
            last = k;
            Some(k)
        });
        let leaves = btree::leaves(&mut keys);
        Part { leaves, twins: found.0 }
    }
}
/// The bins of part `i` in runs that have the same plan.
fn bins<'a>(plan: &Plan, runs: &[&'a Run], i: usize) -> Bins<'a> {
    let same = if i == 0 || i == plan.bins() - 1 { 0 } else { plan.pre.len() };
    Bins { bins: runs.iter().map(|r| &r.bins[i]).filter(|b| !b.ents.is_empty()).collect(), same }
}
/// Puts each part of some runs in order, with this many threads to help. `packs`: more keys for each part.
fn in_order(plan: &Plan, runs: &[&Run], packs: Vec<Packs>, helpers: usize, twins: bool) -> Vec<Vec<Part>> {
    let packs: Vec<Mutex<Packs>> = packs.into_iter().map(Mutex::new).collect();
    let small = each(plan.bins(), helpers, &|i| {
        let mut b = bins(plan, runs, i);
        let mut more = packs.get(i).map(|p| p.lock().unwrap());
        let n = more.iter().flat_map(|p| p.iter().flatten()).map(|l| l.keys().1.len()).sum::<usize>();
        if n == 0 {
            return (b.n() <= LARGE).then(|| b.whole(twins));
        }
        if n + b.n() > 8 * LARGE {
            return None;
        }
        // to sort them again is faster than to merge them, as all of it is in the processor's own memory
        let mut own = Bin { buf: vec![], ents: Vec::with_capacity(n) };
        for l in std::mem::take(&mut **more.as_mut().unwrap()).into_iter().flatten() {
            let (pre, tails) = l.keys();
            for t in tails {
                let at = own.buf.len();
                own.buf.extend_from_slice(pre);
                own.buf.extend_from_slice(t);
                own.ents.push(Ent { head: head(&own.buf[at..], b.same), at: at as u32, len: (own.buf.len() - at) as u16, bin: 0 });
            }
        }
        drop(more);
        b.bins.push(&own);
        Some(b.whole(twins))
    });
    let mut packs = packs.into_iter().map(|p| p.into_inner().unwrap());
    let large = |(i, p): (usize, Option<Part>)| {
        let mut more = packs.next().unwrap_or_default();
        p.map(|p| vec![p]).unwrap_or_else(|| {
            let own = bins(plan, runs, i).cut(helpers, twins && more.is_empty());
            if more.is_empty() {
                return own;
            }
            more.push(own.into_iter().flat_map(|p| p.leaves.packed()).collect());
            merged(more, helpers, twins)
        })
    };
    small.into_iter().enumerate().map(large).collect()
}
/// Packed keys of one part, a list for each time that some were packed.
type Packs = Vec<Vec<Packed>>;

/// Finds keys that several records have, for an index that allows none of those.
#[derive(Default)]
struct Twins(Vec<Vec<u8>>);
impl Twins {
    fn see(&mut self, last: Option<&[u8]>, k: &[u8]) {
        let own = |k: &[u8]| k.len() - 4;
        if let Some(l) = last
            && l.len() == k.len()
            && l[..own(l)] == k[..own(k)]
            && self.0.last().is_none_or(|f| f[..] != k[..own(k)])
        {
            self.0.push(k[..own(k)].to_vec());
        }
    }
}
/// A finished part, and the keys in it that several records have.
struct Part {
    leaves: Leaves,
    twins: Vec<Vec<u8>>,
}

/// What the threads of a build have gathered.
pub struct Sorted {
    pub tree: Tree,
    /// Keys, without record ids, that more than one record has, in order. Only if asked for.
    pub twins: Vec<Vec<u8>>,
}
/// The keys of one thread.
#[derive(Default)]
pub struct Gathered {
    pub run: Run,
    /// What came before that, packed: its parts, each time.
    done: Vec<Vec<Vec<Packed>>>,
    held: Share,
}
impl Gathered {
    #[cfg(test)]
    pub fn new(plan: Arc<Plan>) -> Gathered {
        Gathered { run: Run::new(plan), ..Default::default() }
    }
    /// Packs the keys so far once they take more than `room`.
    pub fn fold(&mut self, room: usize) {
        self.run.share.now(self.run.held);
        if self.run.held <= room {
            return;
        }
        let next = Run::new(self.run.plan.clone());
        let run = std::mem::replace(&mut self.run, next);
        let parts = in_order(&run.plan, &[&run], vec![], 0, false);
        self.done.push(parts.into_iter().map(|p| p.into_iter().flat_map(|p| p.leaves.packed()).collect()).collect());
        self.held.now(self.done.iter().flatten().flatten().map(|p| p.mem()).sum());
    }
}
/// Makes one tree of all keys, with this many threads to help. `twins`: finds keys that several records have.
pub fn tree(all: Vec<Gathered>, helpers: usize, twins: bool) -> Sorted {
    let Some(plan) = all.first().map(|g| g.run.plan.clone()) else { return Sorted { tree: Tree::default(), twins: vec![] } };
    let (mut runs, mut packs, mut held) = (vec![], vec![], vec![]);
    for g in all {
        runs.push(g.run);
        held.push(g.held);
        for one in g.done {
            packs.resize_with(plan.bins(), Packs::default);
            packs.iter_mut().zip(one).filter(|(_, o)| !o.is_empty()).for_each(|(p, o)| p.push(o));
        }
    }
    let parts: Vec<Part> = in_order(&plan, &runs.iter().collect::<Vec<_>>(), packs, helpers, twins).into_iter().flatten().collect();
    drop(runs);
    let (mut found, mut before) = (Twins::default(), None::<Vec<u8>>);
    let mut leaves = Vec::with_capacity(parts.len());
    for p in parts {
        if twins && let Some((first, last)) = p.leaves.ends() {
            // the first of a part may be a twin of the last one before it
            found.see(before.as_deref(), &first);
            before = Some(last);
            for t in p.twins {
                if found.0.last() != Some(&t) {
                    found.0.push(t);
                }
            }
        }
        leaves.push(p.leaves);
    }
    Sorted { tree: Tree::of(leaves), twins: found.0 }
}
/// Does jobs 0..n on several threads and gives the results in order.
fn each<T: Send>(n: usize, helpers: usize, f: &(dyn Fn(usize) -> T + Sync)) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done = together(helpers.min(n.saturating_sub(1)), &|pace: &mut Pace| {
        let mut v = vec![];
        loop {
            pace.keep();
            let i = next.fetch_add(1, SeqCst);
            if i >= n {
                return v;
            }
            v.push((i, f(i)));
        }
    });
    let mut all: Vec<(usize, T)> = done.into_iter().flatten().collect();
    all.sort_unstable_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}
/// Merges runs that are packed.
fn merged(runs: Packs, helpers: usize, twins: bool) -> Vec<Part> {
    let n: usize = runs.iter().map(Vec::len).sum();
    let parts = (n / 64).clamp(1, 4 * PARTS);
    let mut some: Vec<Vec<u8>> = runs.iter().flatten().step_by((n / (parts * SAMPLE)).max(1)).map(Packed::first).collect();
    some.sort_unstable();
    let cuts: Vec<Vec<u8>> = (1..parts).map(|i| some[i * some.len() / parts].clone()).collect();
    // The leaves that each part reads, by run. One that lies in several parts goes to each of them, and is gone after the last.
    let mut jobs: Vec<Mutex<Vec<Vec<Packed>>>> = (0..parts).map(|_| Mutex::default()).collect();
    for r in runs {
        let mut own: Vec<Vec<Packed>> = (0..parts).map(|_| vec![]).collect();
        for l in r {
            let (a, b) = (cuts.partition_point(|c| *c <= l.first()), cuts.partition_point(|c| *c <= l.last()));
            (a..=b).for_each(|p| own[p].push(l.clone()));
        }
        jobs.iter_mut().zip(own).filter(|(_, o)| !o.is_empty()).for_each(|(j, o)| j.get_mut().unwrap().push(o));
    }
    each(parts, helpers, &|i| {
        let runs = std::mem::take(&mut *jobs[i].lock().unwrap());
        let (lo, hi) = (i.checked_sub(1).map(|i| &cuts[i][..]), cuts.get(i).map(|c| &c[..]));
        let mut at: Vec<btree::Walk> = runs.into_iter().map(|r| btree::Walk::new(r, lo)).collect();
        let mut heap = BinaryHeap::with_capacity(at.len());
        for (n, w) in at.iter_mut().enumerate() {
            let mut k = vec![];
            if w.next(&mut k) {
                heap.push(Reverse((k, n)));
            }
        }
        let mut found = Twins::default();
        let mut pack = btree::Pack::default();
        let mut last: Vec<u8> = vec![];
        while let Some(mut top) = heap.peek_mut() {
            let Reverse((k, n)) = &mut *top;
            if hi.is_some_and(|h| &k[..] >= h) {
                break;
            }
            // (no key is empty)
            if *k != last {
                if twins {
                    found.see(Some(&last[..]).filter(|l| !l.is_empty()), k);
                }
                pack.add(k);
                std::mem::swap(k, &mut last);
            }
            let n = *n;
            if !at[n].next(k) {
                std::collections::binary_heap::PeekMut::pop(top);
            }
        }
        Part { leaves: pack.done(), twins: found.0 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Numbers that look random, the same each time.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
    }
    fn key(d: &mut Dice, kind: u64, few: bool) -> Vec<u8> {
        let n = if few { 50 } else { 1 << 30 };
        match kind {
            0 => format!("\x0fuser{:010}\0\0", d.roll(n)).into_bytes(),
            1 => [&[10][..], &d.roll(n).to_be_bytes(), &[0]].concat(),
            // of all lengths, with zeros at the end, and one the beginning of the other
            2 => vec![0; d.roll(40) as usize],
            3 => (0..d.roll(12)).map(|_| d.roll(3) as u8).collect(),
            4 => [vec![7; 900], d.roll(n).to_be_bytes().to_vec()].concat(),
            _ => vec![3; d.roll(1500) as usize],
        }
    }
    #[test]
    fn trees_are_those_of_a_sorted_list() {
        for kind in 0..6 {
            for (docs, threads, room, plan) in [(0, 1, 1 << 30, false), (1, 2, 1 << 30, true), (3000, 1, 1 << 30, false), (200_000, 3, 1 << 30, true), (100_000, 3, 1 << 30, false), (60_000, 3, 400_000, true), (9000, 4, 60_000, false)] {
                let docs = if kind > 3 { docs / 10 } else { docs };
                let mut d = Dice(kind + docs);
                // (what is planned need not fit: the keys come from other dice)
                let mut some = Run::default();
                for rid in 0..if plan { 2000 } else { 0 } {
                    some.of(rid);
                    let k = key(&mut d, kind, rid % 3 == 0);
                    some.add("x", |o| o.extend_from_slice(&k)).unwrap();
                    some.keep();
                }
                let plan = Arc::new(Plan::new(&some, docs as usize * 2, threads as usize));
                let mut all: Vec<Gathered> = (0..threads).map(|_| Gathered::new(plan.clone())).collect();
                let mut want = std::collections::BTreeMap::<Vec<u8>, std::collections::BTreeSet<u32>>::new();
                for rid in 0..docs as u32 {
                    let g = &mut all[d.roll(threads) as usize];
                    g.run.of(rid);
                    for _ in 0..d.roll(4) {
                        let mut k = key(&mut d, kind, rid % 2 == 0);
                        g.run.add("x", |o| o.extend_from_slice(&k)).unwrap();
                        if k.len() > MAX_KEY {
                            cut_key(&mut k);
                        }
                        want.entry(k).or_default().insert(rid);
                    }
                    g.run.keep();
                    g.run.add("x", |o| o.push(1)).unwrap();
                    g.run.back();
                    g.fold(room);
                }
                let got = tree(all, threads as usize - 1, true);
                let mut keys: Vec<Vec<u8>> = want.iter().flat_map(|(k, r)| r.iter().map(move |r| [&k[..], &r.to_be_bytes()].concat())).collect();
                keys.sort();
                let (mut p, mut b, mut n) = (got.tree.seek(&[]), vec![], 0);
                while got.tree.read(p, &mut b) {
                    assert_eq!(b, keys[n], "kind {kind}, {docs} documents, key {n}");
                    n += 1;
                    p = got.tree.next(p);
                }
                assert_eq!((n, got.tree.len, got.tree.bytes), (keys.len(), keys.len(), keys.iter().map(Vec::len).sum()));
                // twins are told of when they are neighbours, which keys that begin with each other may prevent
                if kind < 2 {
                    let twins: Vec<&Vec<u8>> = want.iter().filter(|(_, r)| r.len() > 1).map(|(k, _)| k).collect();
                    assert_eq!(got.twins.iter().collect::<Vec<_>>(), twins);
                }
                let mut t = got.tree;
                for k in keys.iter().step_by(3) {
                    assert!(t.remove(k));
                }
                assert_eq!(t.len, keys.len() - keys.len().div_ceil(3));
            }
        }
    }
}
