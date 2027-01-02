//! The _ids of the documents: pages of hashes, and the blocks of memory they are made of.
use crate::storage::lazy::{self, Item, Table};
use crate::storage::tight::Kind;
use super::places::{PAD, load, store};

/// How many bits of an _id's hash are kept.
pub(super) const BITS: u32 = 30;
/// Most entries of a page that can be split.
pub(super) const FULL: usize = 384;
/// How far from its place an entry is looked for one by one.
pub(super) const NEAR: usize = 80;
/// Most bits that the list of pages goes by.
pub(super) const DEEPEST: u32 = 23;
/// Bytes in one block, and blocks in one slab.
pub(super) const BLOCK: usize = 256;
pub(super) const SLAB: usize = 256;
#[derive(Default)]
pub(super) struct Slab(Vec<u8>);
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
pub(super) struct Pool {
    pub(super) slabs: Table<Slab>,
    pub(super) free: Vec<u32>,
    pub(super) made: u32,
    /// While pages move out of the last slabs, so that those can go: the first block of these slabs, and which blocks from there
    /// on are free. 0 at other times.
    pub(super) upto: u32,
    pub(super) high: Vec<u32>,
}
impl Pool {
    pub(super) fn take(&mut self) -> u32 {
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
    pub(super) fn give(&mut self, b: u32) {
        if self.upto != 0 && b >= self.upto { &mut self.high } else { &mut self.free }.push(b);
    }
    /// Are so many blocks free that it is worth moving the others together?
    #[inline]
    pub(super) fn loose(&self) -> bool {
        self.upto == 0 && self.free.len() > self.made as usize / 4 + 2 * SLAB
    }
    /// Begins to empty the last slabs. The others have room for all that is in use, and a little more.
    #[cold]
    pub(super) fn begin(&mut self) {
        let used = self.made as usize - self.free.len();
        self.upto = (used + used / 16 + 1).next_multiple_of(SLAB) as u32;
        let all = std::mem::take(&mut self.free);
        (self.high, self.free) = all.into_iter().partition(|b| *b >= self.upto);
    }
    /// Every page has been through Page::settle(): lets the last slabs go, unless new entries had to go there.
    #[cold]
    pub(super) fn end(&mut self) {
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
    pub(super) fn block(&self, b: u32) -> &[u8] {
        let at = b as usize % SLAB * BLOCK;
        &self.slabs.at(b as usize / SLAB).0[at..at + BLOCK + PAD]
    }
    #[inline(always)]
    pub(super) fn block_mut(&mut self, b: u32) -> &mut [u8] {
        let at = b as usize % SLAB * BLOCK;
        &mut self.slabs.at_mut(b as usize / SLAB).0[at..at + BLOCK]
    }
    pub(super) fn mem(&self) -> usize {
        self.slabs.mem() + self.slabs.there().map(|s| s.0.capacity()).sum::<usize>() + (self.free.capacity() + self.high.capacity()) * 4
    }
}
/// The entries of all _ids whose hash begins with the same `depth` bits. An entry is the rest of those BITS, followed by the
/// record id: together one number of `width` bytes. They are sorted, so an entry lies about where its hash says, and none of
/// the space has to stay empty.
#[derive(Default)]
pub(super) struct Page {
    /// The first blocks, here to be found without another look into memory, and the rest. All are full but the last.
    first: [u32; 8],
    pub(super) rest: Option<Box<Vec<u32>>>,
    pub(super) n: u32,
    pub(super) depth: u8,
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
    pub(super) fn new(depth: u8, width: u8) -> Page {
        Page { depth, width, ..Page::default() }
    }
    /// Bits of the hash in an entry, and of the record id.
    #[inline(always)]
    pub(super) fn bits(&self) -> (u32, u32) {
        let t = BITS - self.depth as u32;
        (t, 8 * self.width as u32 - t)
    }
    /// Entries in a block.
    #[inline(always)]
    pub(super) fn per(&self) -> usize {
        BLOCK / self.width as usize
    }
    #[inline(always)]
    pub(super) fn block(&self, b: usize) -> u32 {
        match self.first.get(b) {
            Some(&x) => x,
            None => self.rest.as_ref().unwrap()[b - self.first.len()],
        }
    }
    /// Moves what is in the blocks that Pool::begin() wants empty to others.
    pub(super) fn settle(&mut self, pool: &mut Pool) {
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
    pub(super) fn grow(&mut self, pool: &mut Pool) {
        let (n, per) = (self.n as usize, self.per());
        if n % per == 0 {
            match self.first.get_mut(n / per) {
                Some(b) => *b = pool.take(),
                None => self.rest.get_or_insert_default().push(pool.take()),
            }
        }
    }
    #[inline(always)]
    pub(super) fn entry(&self, pool: &Pool, i: usize) -> u64 {
        let w = self.width as usize;
        load(pool.block(self.block(i / self.per())), i % self.per() * w, w)
    }
    /// About where x would be.
    #[inline(always)]
    pub(super) fn guess(&self, x: u64) -> usize {
        (((x as u128 * self.n as u128) >> (8 * self.width)) as usize).min(self.n as usize - 1)
    }
    /// The first entry that is not below x.
    #[inline]
    pub(super) fn seek(&self, pool: &Pool, x: u64) -> usize {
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
    pub(super) fn search(&self, pool: &Pool, x: u64) -> usize {
        let (mut lo, mut hi) = (0, self.n as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.entry(pool, mid) < x { lo = mid + 1 } else { hi = mid }
        }
        lo
    }
    pub(super) fn push(&mut self, pool: &mut Pool, x: u64) {
        let (n, w) = (self.n as usize, self.width as usize);
        self.grow(pool);
        store(pool.block_mut(self.block(n / self.per())), n % self.per() * w, w, x);
        self.n += 1;
    }
    /// Moves the entries to new pages: each goes to the one that `to` names, as what it says.
    pub(super) fn deal<const N: usize>(&mut self, pool: &mut Pool, mut pages: [Page; N], to: impl Fn(u64) -> (usize, u64)) -> [Page; N] {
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
    pub(super) fn widen(&mut self, pool: &mut Pool) {
        let r = self.bits().1;
        let p = Page::new(self.depth, self.width + 1);
        [*self] = self.deal(pool, [p], |x| (0, (x >> r) << (r + 8) | x & ((1 << r) - 1)));
    }
    /// Moves the entries whose next bit is set to a page of their own.
    pub(super) fn split(&mut self, pool: &mut Pool) -> Page {
        let (t, r) = self.bits();
        let two = [0, 1].map(|_| Page::new(self.depth + 1, self.width));
        // that bit is known from now on by where the page is: the record id gets its place
        let to = |x: u64| ((x >> (t + r - 1)) as usize, (x >> r & ((1 << (t - 1)) - 1)) << (r + 1) | x & ((1 << r) - 1));
        let [low, high] = self.deal(pool, two, to);
        *self = low;
        high
    }
    pub(super) fn add(&mut self, pool: &mut Pool, tag: u64, rid: u32) {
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
    /// False: it is not here.
    pub(super) fn remove(&mut self, pool: &mut Pool, tag: u64, rid: u32) -> bool {
        let x = tag << self.bits().1 | rid as u64;
        let i = self.seek(pool, x);
        let there = i < self.n as usize && self.entry(pool, i) == x;
        if there {
            self.take_out(pool, i);
        }
        there
    }
    /// The same for a record of whose _id nobody knows the hash.
    pub(super) fn remove_any(&mut self, pool: &mut Pool, rid: u32) -> bool {
        let r = self.bits().1;
        let i = if rid as u64 >> r == 0 { (0..self.n as usize).find(|i| self.entry(pool, *i) & ((1 << r) - 1) == rid as u64) } else { None };
        i.inspect(|i| self.take_out(pool, *i)).is_some()
    }
    fn take_out(&mut self, pool: &mut Pool, i: usize) {
        let (w, per, n) = (self.width as usize, self.per(), self.n as usize);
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
