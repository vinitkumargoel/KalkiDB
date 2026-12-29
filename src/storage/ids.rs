//! Where each document of a collection is: record id to place in the log, and _id to record id.
//!
//! Every document has an entry in both, so their size decides what a collection costs in memory: about 9 bytes a document
//! while its data lies together, 10 when it is spread out.
use crate::base::work::Share;
use crate::types::bson::*;
use crate::types::collation;
use crate::storage::cols::Marks;
use crate::storage::lazy::{self, Item, Out, Pages, Table};
use crate::storage::tight::Kind;
use crate::storage::log::{Log, prefetch};
use std::collections::VecDeque;

/// Record ids are below this.
const LIMIT: u32 = crate::storage::mvcc::FIRST_NEW;

/// The low bytes of a word: numbers of 3 to 8 bytes lie side by side, with enough behind the last to load 8 at once.
const PAD: usize = 8;
#[inline(always)]
fn load(v: &[u8], at: usize, width: usize) -> u64 {
    u64::from_le_bytes(v[at..at + 8].try_into().unwrap()) & (u64::MAX >> (64 - 8 * width))
}
#[inline(always)]
fn store(v: &mut [u8], at: usize, width: usize, x: u64) {
    v[at..at + width].copy_from_slice(&x.to_le_bytes()[..width]);
}

/// Places in one Chunk.
const CHUNK: usize = 256;
/// What the numbers of a chunk count from is a multiple of this.
const ROUND: u64 = 1 << 20;
/// The offsets of records with neighbouring ids. These were often written together, so the distance from the first is kept,
/// in as few bytes as the farthest one needs.
#[derive(Default)]
struct Chunk {
    base: u64,
    /// Offset - base + 1 for each place, 0 for an unused one; `width` bytes each. Places past the end are unused too.
    at: Box<[u8]>,
    width: u8,
    /// How many places are in use.
    used: u16,
}
impl Chunk {
    #[inline(always)]
    fn get(&self, i: usize) -> Option<u64> {
        let (w, at) = (self.width as usize, i * self.width as usize);
        if at + PAD > self.at.len() {
            return None;
        }
        load(&self.at, at, w).checked_sub(1).map(|x| x + self.base)
    }
    fn room(&self) -> usize {
        self.at.len().saturating_sub(PAD) / (self.width as usize).max(1)
    }
    fn set(&mut self, i: usize, to: Option<u64>) {
        let had = self.get(i).is_some();
        let Some(x) = to else {
            if had {
                store(&mut self.at, i * self.width as usize, self.width as usize, 0);
                self.used -= 1;
                if self.used == 0 {
                    *self = Chunk::default();
                }
            }
            return;
        };
        if i >= self.room() || x < self.base || x - self.base + 1 >= 1 << (8 * self.width) {
            self.widen(i, x);
        }
        store(&mut self.at, i * self.width as usize, self.width as usize, x - self.base + 1);
        self.used += !had as u16;
    }
    /// Lays the chunk out anew, so that it can hold x at place i.
    #[cold]
    fn widen(&mut self, i: usize, x: u64) {
        let all: Vec<Option<u64>> = (0..self.room()).map(|j| self.get(j).filter(|_| j != i)).collect();
        let (lo, hi) = all.iter().flatten().fold((x, x), |(a, b), &y| (a.min(y), b.max(y)));
        let base = lo / ROUND * ROUND;
        let mut width = 3;
        while hi - base + 1 >= 1 << (8 * width) {
            width += 1;
        }
        // small collections are many: they start with little
        let room = all.len().max([8, 32, 96, CHUNK].into_iter().find(|&n| i < n).unwrap());
        let mut at = vec![0; room * width + PAD].into_boxed_slice();
        for (j, y) in all.into_iter().enumerate().filter_map(|(j, y)| Some((j, y?))) {
            store(&mut at, j * width, width, y - base + 1);
        }
        *self = Chunk { base, at, width: width as u8, used: self.used };
    }
}
impl Item for Chunk {
    const KIND: Kind = Kind::Places;
    fn write(&self, o: &mut Vec<u8>) {
        o.extend_from_slice(&self.base.to_le_bytes());
        o.extend_from_slice(&(self.at.len() as u32).to_le_bytes());
        o.extend_from_slice(&[self.width, self.used as u8, (self.used >> 8) as u8]);
        o.extend_from_slice(&self.at);
    }
    fn read(b: &mut &[u8]) -> Option<Chunk> {
        let (base, n) = (lazy::long(b)?, lazy::num(b)? as usize);
        let h = b.split_off(..3)?;
        let c = Chunk { base, at: b.split_off(..n)?.into(), width: h[0], used: h[1] as u16 | (h[2] as u16) << 8 };
        (c.width <= 8 && (n == 0 || c.width > 0)).then_some(c)
    }
}
/// A list of offsets / 8, where some may be missing.
#[derive(Default)]
struct Places {
    chunks: Table<Chunk>,
    /// Places of the first chunk that are no longer part of the list.
    skip: usize,
    len: usize,
}
impl Places {
    #[inline]
    fn get(&self, i: usize) -> Option<u64> {
        if i >= self.len {
            return None;
        }
        let i = i + self.skip;
        self.chunks.at(i / CHUNK).get(i % CHUNK)
    }
    /// Reads the places from i on into `to`, or those from i backwards: 0 for unused ones.
    fn read(&self, mut i: usize, back: bool, to: &mut [u64]) {
        assert!(if back { to.len() <= i + 1 && i < self.len } else { i + to.len() <= self.len });
        i += self.skip;
        let mut to = to.iter_mut();
        while to.len() > 0 {
            let (c, at) = (self.chunks.at(i / CHUNK), i % CHUNK);
            let n = to.len().min(if back { at + 1 } else { CHUNK - at });
            for (k, t) in to.by_ref().take(n).enumerate() {
                *t = c.get(if back { at - k } else { at + k }).unwrap_or(0) << 3;
            }
            i = if back { i.wrapping_sub(n) } else { i + n };
        }
    }
    fn set(&mut self, i: usize, to: Option<u64>) {
        assert!(i < self.len);
        let i = i + self.skip;
        self.chunks.at_mut(i / CHUNK).set(i % CHUNK, to);
    }
    /// Makes the list longer or shorter; new places are unused.
    fn resize(&mut self, len: usize) {
        for i in len..self.len.min((len + self.skip).next_multiple_of(CHUNK) - self.skip) {
            self.set(i, None);
        }
        self.len = len;
        let n = (self.skip + len).div_ceil(CHUNK);
        if n < self.chunks.len() {
            self.chunks.all().truncate(n);
        }
        (self.chunks.len()..n).for_each(|_| self.chunks.push(Chunk::default()));
    }
    /// Takes the first n places away.
    fn cut(&mut self, n: usize) {
        let at = self.skip + n;
        (self.skip, self.len) = (at % CHUNK, self.len - n);
        let chunks = self.chunks.all();
        chunks.drain(..(at / CHUNK).min(chunks.len()));
        chunks.truncate((self.skip + self.len).div_ceil(CHUNK));
    }
    /// Puts n unused places in front.
    fn shift(&mut self, n: usize) {
        for i in self.skip - n.min(self.skip)..self.skip {
            self.chunks.at_mut(0).set(i, None);
        }
        let more = n.saturating_sub(self.skip).div_ceil(CHUNK);
        self.chunks.all().splice(..0, std::iter::repeat_with(Chunk::default).take(more));
        self.skip = self.skip + more * CHUNK - n;
        self.len += n;
    }
    /// Calls f with the unused places from i on, and then with those before it, until there were `most`. Returns where to go on.
    fn unused(&self, mut i: usize, mut most: usize, mut f: impl FnMut(usize)) -> usize {
        let mut left = self.len;
        while left > 0 && most > 0 {
            i = if i < self.len { i } else { 0 };
            let (c, at) = (self.chunks.at((i + self.skip) / CHUNK), (i + self.skip) % CHUNK);
            let mut n = (CHUNK - at).min(self.len - i).min(left);
            if (c.used as usize) < CHUNK {
                for k in 0..n {
                    if c.get(at + k).is_none() {
                        f(i + k);
                        most -= 1;
                        if most == 0 {
                            n = k + 1;
                            break;
                        }
                    }
                }
            }
            (i, left) = (i + n, left - n);
        }
        i
    }
    fn soon(&self, i: usize) {
        let i = i + self.skip;
        if let Some(c) = self.chunks.peek(i / CHUNK) {
            prefetch(c.at.as_ptr().wrapping_add(i % CHUNK * c.width as usize));
        }
    }
    fn mem(&self) -> usize {
        self.chunks.mem() + self.chunks.there().map(|c| c.at.len()).sum::<usize>()
    }
}

/// How many bits of an _id's hash are kept.
const BITS: u32 = 30;
/// Most entries of a page that can be split.
const FULL: usize = 384;
/// How far from its place an entry is looked for one by one.
const NEAR: usize = 80;
/// Most bits that the list of pages goes by.
const DEEPEST: u32 = 23;

/// Bytes in one block, and blocks in one slab.
const BLOCK: usize = 256;
const SLAB: usize = 256;
#[derive(Default)]
struct Slab(Vec<u8>);
impl Item for Slab {
    const KIND: Kind = Kind::Sorted { skip: 4, block: BLOCK, width: 0 };
    fn write(&self, o: &mut Vec<u8>) {
        o.extend_from_slice(&(self.0.len() as u32).to_le_bytes());
        o.extend_from_slice(&self.0);
    }
    fn read(b: &mut &[u8]) -> Option<Slab> {
        let n = lazy::num(b)? as usize;
        // as Pool::take() has them, so that they don't move when the last one fills up
        let mut v = Vec::with_capacity(n.max(if n > SLAB * BLOCK / 2 { SLAB * BLOCK + PAD } else { 0 }));
        v.extend_from_slice(b.split_off(..n)?);
        Some(Slab(v))
    }
}
/// The memory of all pages. Pages grow all the time, and at about the same pace. If each had its own allocation, what they
/// grow out of would lie idle between them, so they take small blocks of one size instead.
#[derive(Default)]
struct Pool {
    slabs: Table<Slab>,
    free: Vec<u32>,
    made: u32,
    /// While pages move out of the last slabs, so that those can go: the first block of these slabs, and which blocks from there
    /// on are free. 0 at other times.
    upto: u32,
    high: Vec<u32>,
}
impl Pool {
    fn take(&mut self) -> u32 {
        if let Some(b) = self.free.pop().or_else(|| self.high.pop()) {
            return b;
        }
        let (slab, n) = (self.made as usize / SLAB, self.made as usize % SLAB);
        if n == 0 {
            self.slabs.push(Slab::default());
        }
        // the first one starts small: many collections are
        let v = &mut self.slabs.at_mut(slab).0;
        if v.capacity() < (n + 1) * BLOCK + PAD {
            v.reserve_exact(if slab == 0 { (2 * n).max(1) } else { SLAB } * BLOCK + PAD - v.len());
        }
        v.resize((n + 1) * BLOCK + PAD, 0);
        self.made += 1;
        self.made - 1
    }
    fn give(&mut self, b: u32) {
        if self.upto != 0 && b >= self.upto { &mut self.high } else { &mut self.free }.push(b);
    }
    /// Are so many blocks free that it is worth moving the others together?
    #[inline]
    fn loose(&self) -> bool {
        self.upto == 0 && self.free.len() > self.made as usize / 4 + 2 * SLAB
    }
    /// Begins to empty the last slabs. The others have room for all that is in use, and a little more.
    #[cold]
    fn begin(&mut self) {
        let used = self.made as usize - self.free.len();
        self.upto = (used + used / 16 + 1).next_multiple_of(SLAB) as u32;
        let all = std::mem::take(&mut self.free);
        (self.high, self.free) = all.into_iter().partition(|b| *b >= self.upto);
    }
    /// Every page has been through Page::settle(): lets the last slabs go, unless new entries had to go there.
    #[cold]
    fn end(&mut self) {
        let mut high = std::mem::take(&mut self.high);
        if high.len() == (self.made - self.upto) as usize {
            let slabs = self.slabs.all();
            slabs.truncate(self.upto as usize / SLAB);
            slabs.shrink_to_fit();
            self.made = self.upto;
        } else {
            self.free.append(&mut high);
        }
        self.free.shrink_to_fit();
        self.upto = 0;
    }
    /// A block, and what may be read behind it.
    #[inline(always)]
    fn block(&self, b: u32) -> &[u8] {
        let at = b as usize % SLAB * BLOCK;
        &self.slabs.at(b as usize / SLAB).0[at..at + BLOCK + PAD]
    }
    #[inline(always)]
    fn block_mut(&mut self, b: u32) -> &mut [u8] {
        let at = b as usize % SLAB * BLOCK;
        &mut self.slabs.at_mut(b as usize / SLAB).0[at..at + BLOCK]
    }
    fn mem(&self) -> usize {
        self.slabs.mem() + self.slabs.there().map(|s| s.0.capacity()).sum::<usize>() + (self.free.capacity() + self.high.capacity()) * 4
    }
}
/// The entries of all _ids whose hash begins with the same `depth` bits. An entry is the rest of those BITS, followed by the
/// record id: together one number of `width` bytes. They are sorted, so an entry lies about where its hash says, and none of
/// the space has to stay empty.
#[derive(Default)]
struct Page {
    /// The first blocks, here to be found without another look into memory, and the rest. All are full but the last.
    first: [u32; 8],
    rest: Option<Box<Vec<u32>>>,
    n: u32,
    depth: u8,
    width: u8,
}
impl Item for Page {
    const KIND: Kind = Kind::Other;
    fn write(&self, o: &mut Vec<u8>) {
        let n = (self.n as usize).div_ceil(self.per());
        o.extend_from_slice(&self.n.to_le_bytes());
        o.extend_from_slice(&[self.depth, self.width]);
        (0..n).for_each(|b| o.extend_from_slice(&self.block(b).to_le_bytes()));
    }
    fn read(b: &mut &[u8]) -> Option<Page> {
        let n = lazy::num(b)?;
        let h = b.split_off(..2)?;
        if !(5..=8).contains(&h[1]) || h[0] as u32 > BITS {
            return None;
        }
        let mut p = Page { n, ..Page::new(h[0], h[1]) };
        for i in 0..(n as usize).div_ceil(p.per()) {
            let x = lazy::num(b)?;
            match p.first.get_mut(i) {
                Some(f) => *f = x,
                None => p.rest.get_or_insert_default().push(x),
            }
        }
        Some(p)
    }
}
impl Page {
    fn new(depth: u8, width: u8) -> Page {
        Page { depth, width, ..Page::default() }
    }
    /// Bits of the hash in an entry, and of the record id.
    #[inline(always)]
    fn bits(&self) -> (u32, u32) {
        let t = BITS - self.depth as u32;
        (t, 8 * self.width as u32 - t)
    }
    /// Entries in a block.
    #[inline(always)]
    fn per(&self) -> usize {
        BLOCK / self.width as usize
    }
    #[inline(always)]
    fn block(&self, b: usize) -> u32 {
        match self.first.get(b) {
            Some(&x) => x,
            None => self.rest.as_ref().unwrap()[b - self.first.len()],
        }
    }
    /// Moves what is in the blocks that Pool::begin() wants empty to others.
    fn settle(&mut self, pool: &mut Pool) {
        for k in 0..(self.n as usize).div_ceil(self.per()) {
            let b = self.block(k);
            if b >= pool.upto {
                let Some(to) = pool.free.pop() else { return };
                let mut buf = [0; BLOCK];
                buf.copy_from_slice(&pool.block(b)[..BLOCK]);
                pool.block_mut(to).copy_from_slice(&buf);
                pool.high.push(b);
                match self.first.get_mut(k) {
                    Some(x) => *x = to,
                    None => self.rest.as_mut().unwrap()[k - self.first.len()] = to,
                }
            }
        }
    }
    /// Gets another block for entry n, if that begins one.
    #[inline]
    fn grow(&mut self, pool: &mut Pool) {
        let (n, per) = (self.n as usize, self.per());
        if n % per == 0 {
            match self.first.get_mut(n / per) {
                Some(b) => *b = pool.take(),
                None => self.rest.get_or_insert_default().push(pool.take()),
            }
        }
    }
    #[inline(always)]
    fn entry(&self, pool: &Pool, i: usize) -> u64 {
        let w = self.width as usize;
        load(pool.block(self.block(i / self.per())), i % self.per() * w, w)
    }
    /// About where x would be.
    #[inline(always)]
    fn guess(&self, x: u64) -> usize {
        (((x as u128 * self.n as u128) >> (8 * self.width)) as usize).min(self.n as usize - 1)
    }
    /// The first entry that is not below x.
    #[inline]
    fn seek(&self, pool: &Pool, x: u64) -> usize {
        let (n, w, per) = (self.n as usize, self.width as usize, self.per());
        if n == 0 {
            return 0;
        }
        // It is close to where the hash says, so walking there from this place touches little memory.
        let mut i = self.guess(x);
        let mut left = NEAR;
        let (mut b, mut at) = (i / per, i % per);
        let mut v = pool.block(self.block(b));
        if load(v, at * w, w) < x {
            while left > 0 {
                (i, at, left) = (i + 1, at + 1, left - 1);
                if i == n {
                    return n;
                }
                if at == per {
                    (b, at) = (b + 1, 0);
                    v = pool.block(self.block(b));
                }
                if load(v, at * w, w) >= x {
                    return i;
                }
            }
        } else {
            while left > 0 {
                if i == 0 {
                    return 0;
                }
                if at == 0 {
                    (b, at) = (b - 1, per);
                    v = pool.block(self.block(b));
                }
                if load(v, (at - 1) * w, w) < x {
                    return i;
                }
                (i, at, left) = (i - 1, at - 1, left - 1);
            }
        }
        self.search(pool, x)
    }
    /// seek() where the hash says too little: there are many equal ones.
    #[cold]
    fn search(&self, pool: &Pool, x: u64) -> usize {
        let (mut lo, mut hi) = (0, self.n as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.entry(pool, mid) < x { lo = mid + 1 } else { hi = mid }
        }
        lo
    }
    fn push(&mut self, pool: &mut Pool, x: u64) {
        let (n, w) = (self.n as usize, self.width as usize);
        self.grow(pool);
        store(pool.block_mut(self.block(n / self.per())), n % self.per() * w, w, x);
        self.n += 1;
    }
    /// Moves the entries to new pages: each goes to the one that `to` names, as what it says.
    fn deal<const N: usize>(&mut self, pool: &mut Pool, mut pages: [Page; N], to: impl Fn(u64) -> (usize, u64)) -> [Page; N] {
        let (n, w, per) = (self.n as usize, self.width as usize, self.per());
        let mut buf = [0; BLOCK + PAD];
        for k in 0..n.div_ceil(per) {
            let b = self.block(k);
            buf.copy_from_slice(pool.block(b));
            pool.give(b);
            for i in 0..per.min(n - k * per) {
                let (page, x) = to(load(&buf, i * w, w));
                pages[page].push(pool, x);
            }
        }
        pages
    }
    /// Gives record ids 8 bits more.
    #[cold]
    fn widen(&mut self, pool: &mut Pool) {
        let r = self.bits().1;
        let p = Page::new(self.depth, self.width + 1);
        [*self] = self.deal(pool, [p], |x| (0, (x >> r) << (r + 8) | x & ((1 << r) - 1)));
    }
    /// Moves the entries whose next bit is set to a page of their own.
    fn split(&mut self, pool: &mut Pool) -> Page {
        let (t, r) = self.bits();
        let two = [0, 1].map(|_| Page::new(self.depth + 1, self.width));
        // that bit is known from now on by where the page is: the record id gets its place
        let to = |x: u64| ((x >> (t + r - 1)) as usize, (x >> r & ((1 << (t - 1)) - 1)) << (r + 1) | x & ((1 << r) - 1));
        let [low, high] = self.deal(pool, two, to);
        *self = low;
        high
    }
    fn add(&mut self, pool: &mut Pool, tag: u64, rid: u32) {
        while (rid as u64) >> self.bits().1 != 0 {
            self.widen(pool);
        }
        let (w, per, n, x) = (self.width as usize, self.per(), self.n as usize, tag << self.bits().1 | rid as u64);
        let i = self.seek(pool, x);
        self.grow(pool);
        // each block after that one takes over the last entry of the one before
        for b in (i / per + 1..=n / per).rev() {
            let last = load(pool.block(self.block(b - 1)), (per - 1) * w, w);
            let v = pool.block_mut(self.block(b));
            v.copy_within(0..(per - 1).min(n - b * per) * w, w);
            store(v, 0, w, last);
        }
        let v = pool.block_mut(self.block(i / per));
        v.copy_within(i % per * w..(per - 1).min(n - i / per * per) * w, (i % per + 1) * w);
        store(v, i % per * w, w, x);
        self.n += 1;
    }
    fn remove(&mut self, pool: &mut Pool, tag: u64, rid: u32) {
        let (w, per, n, x) = (self.width as usize, self.per(), self.n as usize, tag << self.bits().1 | rid as u64);
        let i = self.seek(pool, x);
        assert!(i < n && self.entry(pool, i) == x, "a document is missing from the index of _ids");
        let mut from = i % per + 1;
        for b in i / per..=(n - 1) / per {
            let next = if (b + 1) * per < n { load(pool.block(self.block(b + 1)), 0, w) } else { 0 };
            let v = pool.block_mut(self.block(b));
            v.copy_within(from * w..per * w, (from - 1) * w);
            store(v, (per - 1) * w, w, next);
            from = 1;
        }
        self.n -= 1;
        if (n - 1) % per == 0 {
            pool.give(self.rest.as_mut().and_then(|r| r.pop()).unwrap_or(self.first[((n - 1) / per).min(7)]));
        }
    }
}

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
            if self.off(rid).is_some_and(|off| get(log.rec(off).data, b"_id").is_some_and(|e| e.same(id))) {
                return Some(rid);
            }
        }
        None
    }
    /// Where the documents are that find() will look at.
    pub fn among(&self, id: &El, hash: u64, mut f: impl FnMut(u64)) {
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
            self.off(rid).filter(|_| self.spans.may(rid, about)).into_iter().for_each(&mut f);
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
                Some(&(r, gone)) if gone < second => return Some(r),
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
        self.marks.touch(rid);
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
        self.marks.touch(rid);
    }
    /// `ts`: when that happened, 0 if there are no such times here.
    pub fn remove(&mut self, rid: u32, hash: u64, ts: u64) {
        self.last = self.last.max((ts >> 32) as u32);
        let h = kept(hash);
        let at = self.page(h);
        let p = self.pages.at_mut(at);
        p.remove(&mut self.pool, h & ((1 << p.bits().0) - 1), rid);
        if self.pool.loose() {
            self.pool.begin();
        }
        if self.pool.upto != 0 {
            self.pack();
        }
        self.loc.set(self.place(rid), None);
        self.marks.touch(rid);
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
            self.marks.touch(rid);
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
        let mut d = Ids {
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

#[cfg(test)]
mod tests {
    use super::*;
    fn mix(n: u64) -> u64 {
        let x = (n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (x ^ x >> 31).wrapping_mul(0xBF58_476D_1CE4_E5B9)
    }
    /// The record ids listed under a hash.
    fn listed(d: &Ids, hash: u64) -> Vec<u32> {
        let h = kept(hash);
        let p = d.pages.at(d.page(h));
        let (t, r) = p.bits();
        assert_eq!(h >> t, d.dir.iter().position(|&x| x as usize == d.page(h)).unwrap() as u64 >> (d.depth - p.depth as u32));
        (0..p.n as usize).map(|i| p.entry(&d.pool, i)).filter(|x| x >> r == h & ((1 << t) - 1)).map(|x| (x & ((1 << r) - 1)) as u32).collect()
    }
    /// What comes back from a file is what was saved, and goes on like it, also in the same file.
    #[test]
    fn saved_as_it_is() {
        for up in [false, true] {
            let mut d = Ids { up, ..Ids::default() };
            let mut there = std::collections::BTreeMap::new();
            let mut last = None;
            for (round, n) in [0u64, 1, 9000, 40, 30_000].into_iter().enumerate() {
                for i in 0..n {
                    let rid = d.next_rid(None).unwrap();
                    let hash = mix(i + ((round as u64) << 32));
                    d.add(rid, hash, 64 + i * 8);
                    there.insert(rid, (hash, 64 + i * 8));
                    if i % 3 == 2 {
                        let (rid, (hash, _)) = if up || i % 2 == 0 { there.pop_first().unwrap() } else { there.pop_last().unwrap() };
                        d.remove(rid, hash, 0);
                    }
                }
                let mut b = vec![];
                let f = lazy::try_out(last.as_ref(), |o| d.save(o, &mut b).unwrap());
                let e = Ids::open(&f, &mut &b[..]).unwrap();
                assert!(there.iter().step_by(7).all(|(rid, (hash, off))| e.off(*rid) == Some(*off) && listed(&e, *hash).contains(rid)));
                assert_eq!(e.count, there.len());
                let of = |d: &Ids| {
                    let (mut o, mut from) = (vec![], Some(0));
                    while let Some(at) = from {
                        from = d.listing(at, 1 << 20, &mut o);
                    }
                    (o, d.all().map(|r| d.off(r)).collect::<Vec<_>>())
                };
                assert!(of(&e) == of(&d));
                assert!(Ids::open(&f, &mut &b[..b.len() - 1]).is_none());
                d = Ids::open(&f, &mut &b[..]).unwrap();
                last = Some(f);
            }
        }
    }
    /// Equal _ids have the same rough(), whatever kind of number they are, and a document is never outside of its span.
    #[test]
    fn spans_hold_their_ids() {
        let of = |v: &V| rough(&v.el());
        let mut all: Vec<V> = vec![V::null(), V::f64(0.5), V::f64(1e300), V::str(""), V::str("a"), V::str("abcdefghi"), V::str("abcdefghij")];
        for i in [0, 1, -1, 7, 1 << 20, -(1 << 40), i64::MAX, i64::MIN] {
            all.extend([V::i64(i), V::f64(i as f64)]);
            all.extend(i32::try_from(i).ok().map(V::i32));
        }
        for a in &all {
            for b in &all {
                assert!(!a.el().same(&b.el()) || of(a) == of(b), "{:?} {:?}", a.el().t, b.el().t);
            }
        }
        assert!(of(&V::i64(-9)) < of(&V::i64(0)) && of(&V::i64(0)) < of(&V::i64(900)) && of(&V::str("a")) < of(&V::str("b")));
        let mut s = Spans::default();
        for (i, v) in all.iter().enumerate() {
            s.note(i as u32 * 400, &v.el());
        }
        assert!(all.iter().enumerate().all(|(i, v)| s.may(i as u32 * 400, of(v))));
        // old ones are ruled out for new ones that grow
        let mut s = Spans::default();
        (0..100_000).for_each(|i| s.note(i, &V::i64(i as i64 * 10).el()));
        let new = of(&V::i64(1_000_000));
        assert_eq!((0..100_000).filter(|&i| s.may(i, new)).count(), 0);
        s.note(u32::MAX, &V::null().el());
        assert!(s.may(5, new));
    }
    /// A capped collection's ids stay in order while its oldest go, also when they begin again at 0.
    #[test]
    fn in_order_for_ever() {
        for start in [0, LIMIT - 3000] {
            let mut d = Ids { base: start, up: true, ..Ids::default() };
            let mut want = std::collections::VecDeque::new();
            for n in 0..20_000u64 {
                let rid = d.next_rid(None).unwrap();
                assert_eq!(rid, ((start as u64 + n) % LIMIT as u64) as u32);
                d.add(rid, mix(n), (n + 1) * 8);
                want.push_back((rid, n));
                if want.len() > 700 {
                    let (rid, n) = want.pop_front().unwrap();
                    assert_eq!(d.oldest(), Some(rid));
                    d.remove(rid, mix(n), 0);
                    assert_eq!(d.off(rid), None);
                    assert!(d.from_start(rid) <= 1024);
                }
            }
            let have: Vec<(u32, u64)> = d.all().filter_map(|r| Some((r, d.off(r)? / 8 - 1))).collect();
            assert_eq!(have, want.iter().copied().collect::<Vec<_>>());
            assert!(want.iter().all(|(r, n)| listed(&d, mix(*n)).contains(r)));
            assert!(d.len() < 3000);
            // read back in any order, with ids long gone in between
            let mut e = Ids::default();
            e.recover(5, Some(8));
            e.recover(5, None);
            for (rid, n) in want.iter().rev().chain(want.iter()) {
                e.recover(*rid, Some((n + 1) * 8));
            }
            assert!(e.len() < 1 << 21 && want.iter().all(|(rid, n)| e.off(*rid) == Some((n + 1) * 8)));
        }
    }
    /// A transaction that commits at an earlier time than a removal must not get the place that was given up.
    #[test]
    fn no_place_twice_at_one_time() {
        let sec = |s: u64| s << 32 | 1;
        let mut d = Ids::default();
        for n in 0..6000 {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, mix(n), (n + 1) * 8);
        }
        for n in 0..4000 {
            d.remove(n as u32, mix(n), sec(if n < 2000 { 10 } else { 20 }));
        }
        assert_eq!(d.next_rid(None), Some(0));
        assert_eq!(d.next_rid(Some(sec(11))), Some(0));
        assert_eq!(d.next_rid(Some(sec(10))), Some(6000));
        for n in 0..2000 {
            d.add(d.len() as u32, mix(9000 + n), 8);
            assert!(d.free.pop_front().is_some_and(|f| f.1 == 10));
        }
        assert_eq!(d.next_rid(Some(sec(15))), Some(8000));
        // nor when the collection was empty in between, or another member had chosen the ids
        d.free.clear();
        assert_eq!(d.next_rid(Some(sec(20))), Some(8000));
        let all: Vec<(u32, u64)> = (4000..6000).map(|n| (n as u32, mix(n))).chain((0..2000).map(|n| (6000 + n as u32, mix(9000 + n)))).collect();
        all.into_iter().for_each(|(rid, hash)| d.remove(rid, hash, sec(30)));
        assert_eq!((d.count, d.next_rid(None), d.next_rid(Some(sec(31)))), (0, Some(0), Some(0)));
        assert_eq!(d.next_rid(Some(sec(29))), Some(8000));
        d.add(0, mix(1), 8);
        d.add(8000, mix(2), 16);
        assert_eq!((d.off(0), d.off(8000), d.count), (Some(8), Some(16), 2));
        assert_eq!(d.next_rid(None), Some(1));
    }
    /// The list that is saved, copied in pieces while others write, holds every document that stays, once and in order.
    #[test]
    fn listed_while_it_changes() {
        for (n, up) in [(1, false), (300, false), (100_000, false), (100_000, true)] {
            let mut d = Ids { up, base: if up { LIMIT - 5000 } else { 0 }, ..Ids::default() };
            let mut hashes = std::collections::HashMap::new();
            for i in 0..n {
                let rid = d.next_rid(None).unwrap();
                d.add(rid, mix(i), i * 8);
                hashes.insert(rid, mix(i));
            }
            let stay: std::collections::HashMap<u32, u64> = hashes.iter().filter(|(r, _)| *r % 3 != 0).map(|(r, h)| (*r, *h)).collect();
            let (mut out, mut from, mut more) = (vec![], Some(0), n);
            while let Some(at) = from {
                from = d.listing(at, out.len() + 500, &mut out);
                // many new ones split pages that were listed, and some go
                for _ in 0..(n / 100).min(400) {
                    let rid = d.next_rid(None).unwrap();
                    d.add(rid, mix(more), more * 8);
                    hashes.insert(rid, mix(more));
                    more += 1;
                    let old = more as u32 * 3 % n as u32 / 3 * 3;
                    if let Some(h) = hashes.get(&old).filter(|_| !up && !stay.contains_key(&old) && d.off(old).is_some()) {
                        d.remove(old, *h, 0);
                    }
                }
            }
            let list: Vec<(u32, u32)> = out.chunks_exact(8).map(|e| (rd32(e), rd32(&e[4..]))).collect();
            assert!(list.is_sorted_by_key(|e| e.0));
            let mut e = Ids { loc: std::mem::take(&mut d.loc), base: d.base, skip: d.skip, up, ..Ids::default() };
            e.begin(stay.len());
            list.iter().filter(|x| stay.contains_key(&x.1)).for_each(|x| e.entry(x.0, x.1));
            assert_eq!(e.count, stay.len());
            for (rid, h) in &stay {
                assert!(listed(&e, *h).contains(rid));
                e.link(rid.wrapping_add(1 << 30) % LIMIT, h.rotate_left(20)); // it goes on growing
            }
            assert!(stay.iter().all(|(rid, h)| listed(&e, *h).contains(rid)));
        }
    }
    /// Inserts, moves and removals in random order, against a plain map.
    #[test]
    fn like_a_map() {
        let (mut d, mut m, mut r) = (Ids::default(), std::collections::HashMap::new(), 7);
        for step in 0..400_000u64 {
            r = mix(r);
            let off = (r >> 20) % if step % 1000 < 990 { 1 << 24 } else { 1 << 36 };
            let grow = if step < 250_000 { 7 } else { 2 };
            if r % 10 < grow || m.is_empty() {
                let rid = d.next_rid(None).unwrap();
                d.add(rid, mix(step), off * 8);
                assert!(m.insert(rid, (mix(step), off * 8)).is_none());
            } else {
                let Some((&rid, &(hash, _))) = (0..).map(|i| ((r >> 8) as u32).wrapping_add(i) % d.len() as u32).find_map(|x| m.get_key_value(&x)) else { unreachable!() };
                if r % 3 == 0 {
                    d.moved(rid, off * 8);
                    m.get_mut(&rid).unwrap().1 = off * 8;
                } else {
                    d.remove(rid, hash, 0);
                    m.remove(&rid);
                }
            }
            if step % 1000 == 0 {
                let mut some = [0; 700];
                let at = (r >> 9) as usize % d.len();
                for (back, most) in [(false, d.len() - at), (true, at + 1)] {
                    let some = &mut some[..most.min(700)];
                    d.offs(at, back, some);
                    let rid = |i: usize| if back { at - i } else { at + i } as u32;
                    assert!(some.iter().enumerate().all(|(i, o)| d.off(rid(i)).unwrap_or(0) == *o));
                }
            }
            if step % 50_000 == 0 || step == 399_999 {
                assert_eq!(d.count, m.len());
                assert!(m.iter().all(|(&rid, &(hash, off))| d.off(rid) == Some(off) && listed(&d, hash).contains(&rid)));
                assert_eq!(d.all().filter(|&x| d.off(x).is_some()).count(), m.len());
                assert_eq!(d.pages.there().map(|p| p.n as usize).sum::<usize>(), m.len());
                let sorted = |p: &Page| (0..p.n as usize).map(|i| p.entry(&d.pool, i)).is_sorted();
                assert!(d.pages.there().all(sorted));
                assert_eq!(d.pages.there().map(|p| (p.n as usize).div_ceil(p.per())).sum::<usize>() + d.pool.free.len() + d.pool.high.len(), d.pool.made as usize);
            }
        }
    }
    /// Many documents with the same _id, and record ids that need all their bits.
    #[test]
    fn hard_cases() {
        let mut d = Ids::default();
        for n in 0..50_000 {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, if n % 10 == 0 { mix(n) } else { 5 }, n * 8 + 8);
        }
        assert_eq!(listed(&d, 5).len(), 45_000);
        assert!(d.dir.len() <= 4096);
        (0..50_000).for_each(|n| d.remove(n as u32, if n % 10 == 0 { mix(n) } else { 5 }, 0));
        assert_eq!(d.count, 0);
        let mut d = Ids { base: LIMIT - 5000, up: true, ..Ids::default() };
        for n in 0..4000 {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, mix(n), n * 8 + 8);
            assert_eq!(listed(&d, mix(n)), [rid]);
        }
    }
    /// After a mass delete the table is a good deal smaller, and all the places given up are used again before new ones.
    #[test]
    fn small_again() {
        for left in [5, 50] {
            let (mut d, n) = (Ids::default(), 600_000);
            for i in 0..n {
                let rid = d.next_rid(None).unwrap();
                d.add(rid, mix(i), i * 320);
            }
            let full = d.mem();
            // in no order, and with some new ones in between
            let mut gone: Vec<u64> = (0..n).filter(|i| i % left != 0).collect();
            gone.sort_unstable_by_key(|i| mix(*i));
            let mut new = vec![];
            for (k, &i) in gone.iter().enumerate() {
                d.remove(i as u32, mix(i), 0);
                if k % 100 == 0 {
                    let rid = d.next_rid(None).unwrap();
                    d.add(rid, mix(n + i), i * 320);
                    new.push((rid, mix(n + i)));
                }
            }
            assert!(d.mem() < full * 4 / 5, "{} of {full}", d.mem());
            assert!((0..n).step_by(left as usize).all(|i| d.off(i as u32) == Some(i * 320) && listed(&d, mix(i)).contains(&(i as u32))));
            assert!(new.iter().all(|(rid, h)| listed(&d, *h).contains(rid)));
            let places = d.len();
            while d.len() - d.count > 1024 + d.count / 4 {
                let rid = d.next_rid(None).unwrap();
                assert!(d.off(rid).is_none());
                d.add(rid, mix(2 * n + rid as u64), 8);
            }
            assert_eq!(d.len(), places);
            assert_eq!(d.count, d.there());
        }
    }
    /// What this file is for.
    #[test]
    fn small() {
        let mut d = Ids::default();
        for n in 0..1_000_000 {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, mix(n), n * 320);
        }
        assert!(d.mem() < 9_000_000, "{}", d.mem());
        (0..1_000_000).for_each(|n| d.moved((mix(n) % 1_000_000) as u32, (n + 1_000_000) * 320));
        assert!(d.mem() < 10_000_000, "{}", d.mem());
        assert!(Ids::default().mem() == 0);
    }
}
