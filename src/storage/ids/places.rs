//! The offsets of the documents: numbers that go up and lie near each other, in as few bytes as they need.
use crate::storage::lazy::{self, Item, Table};
use crate::storage::log::prefetch;
use crate::storage::tight::Kind;

/// The low bytes of a word: numbers of 3 to 8 bytes lie side by side, with enough behind the last to load 8 at once.
pub(super) const PAD: usize = 8;
#[inline(always)]
pub(super) fn load(v: &[u8], at: usize, width: usize) -> u64 {
    u64::from_le_bytes(v[at..at + 8].try_into().unwrap()) & (u64::MAX >> (64 - 8 * width))
}
#[inline(always)]
pub(super) fn store(v: &mut [u8], at: usize, width: usize, x: u64) {
    v[at..at + width].copy_from_slice(&x.to_le_bytes()[..width]);
}

/// Places in one Chunk.
pub(super) const CHUNK: usize = 256;
/// What the numbers of a chunk count from is a multiple of this.
pub(super) const ROUND: u64 = 1 << 20;
/// The offsets of records with neighbouring ids. These were often written together, so the distance from the first is kept,
/// in as few bytes as the farthest one needs.
#[derive(Default)]
pub(super) struct Chunk {
    base: u64,
    /// Offset - base + 1 for each place, 0 for an unused one; `width` bytes each. Places past the end are unused too.
    at: Box<[u8]>,
    width: u8,
    /// How many places are in use.
    used: u16,
}
impl Chunk {
    #[inline(always)]
    pub(super) fn get(&self, i: usize) -> Option<u64> {
        let (w, at) = (self.width as usize, i * self.width as usize);
        if at + PAD > self.at.len() {
            return None;
        }
        load(&self.at, at, w).checked_sub(1).map(|x| x + self.base)
    }
    pub(super) fn room(&self) -> usize {
        self.at.len().saturating_sub(PAD) / (self.width as usize).max(1)
    }
    pub(super) fn set(&mut self, i: usize, to: Option<u64>) {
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
    pub(super) fn widen(&mut self, i: usize, x: u64) {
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
pub(super) struct Places {
    pub(super) chunks: Table<Chunk>,
    /// Places of the first chunk that are no longer part of the list.
    pub(super) skip: usize,
    pub(super) len: usize,
}
impl Places {
    #[inline]
    pub(super) fn get(&self, i: usize) -> Option<u64> {
        if i >= self.len {
            return None;
        }
        let i = i + self.skip;
        self.chunks.at(i / CHUNK).get(i % CHUNK)
    }
    /// Reads the places from i on into `to`, or those from i backwards: 0 for unused ones.
    pub(super) fn read(&self, mut i: usize, back: bool, to: &mut [u64]) {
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
    pub(super) fn set(&mut self, i: usize, to: Option<u64>) {
        assert!(i < self.len);
        let i = i + self.skip;
        self.chunks.at_mut(i / CHUNK).set(i % CHUNK, to);
    }
    /// Makes the list longer or shorter; new places are unused.
    pub(super) fn resize(&mut self, len: usize) {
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
    pub(super) fn cut(&mut self, n: usize) {
        let at = self.skip + n;
        (self.skip, self.len) = (at % CHUNK, self.len - n);
        let chunks = self.chunks.all();
        chunks.drain(..(at / CHUNK).min(chunks.len()));
        chunks.truncate((self.skip + self.len).div_ceil(CHUNK));
    }
    /// Puts n unused places in front.
    pub(super) fn shift(&mut self, n: usize) {
        for i in self.skip - n.min(self.skip)..self.skip {
            self.chunks.at_mut(0).set(i, None);
        }
        let more = n.saturating_sub(self.skip).div_ceil(CHUNK);
        self.chunks.all().splice(..0, std::iter::repeat_with(Chunk::default).take(more));
        self.skip = self.skip + more * CHUNK - n;
        self.len += n;
    }
    /// Calls f with the unused places from i on, and then with those before it, until there were `most`. Returns where to go on.
    pub(super) fn unused(&self, mut i: usize, mut most: usize, mut f: impl FnMut(usize)) -> usize {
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
    pub(super) fn soon(&self, i: usize) {
        let i = i + self.skip;
        if let Some(c) = self.chunks.peek(i / CHUNK) {
            prefetch(c.at.as_ptr().wrapping_add(i % CHUNK * c.width as usize));
        }
    }
    pub(super) fn mem(&self) -> usize {
        self.chunks.mem() + self.chunks.there().map(|c| c.at.len()).sum::<usize>()
    }
}
