//! Large collections are searched only in part. Vectors that are near each other form a group, and a search goes through the groups
//! whose centers are nearest to what is asked for, until it has seen enough. How many that are goes with the root of how many vectors
//! there are, so a collection of ten times the size takes about three times as long.
//!
//! The rows of a group lie in blocks of their own. So rows have places here, which tell their record ids, and the other way round.
//! What a search finds changed is only put aside, where each search looks (`FRESH`), and the builder finds the group for it later.
use super::code::{self, Heads, Probe, Row, SIDE, apart};
use crate::search::def::Similarity;

const TINY: bool = cfg!(feature = "tiny-segments");
/// From so many documents on, going through all takes longer than the rest of a search.
pub const LARGE: usize = if TINY { 600 } else { 1 << 17 };
/// How many vectors a group should have.
const SHARE: usize = if TINY { 16 } else { 256 };
const MOST_GROUPS: usize = 1 << 14;
/// How many vectors for each group tell where its center is, and how many bytes they may take.
const SAMPLE: usize = 24;
const MOST_SAMPLE: usize = 320 << 20;
/// How often the centers are moved to the middle of what is nearest to them.
const ROUNDS: usize = 6;
const NONE: u32 = u32::MAX;

/// The rows of a group, in order but for the last block full.
#[derive(Default, Clone)]
pub struct List {
    pub blocks: Vec<u32>,
    pub rows: usize,
}
/// Where the centers are, seen from the middle of all vectors.
pub struct Centers {
    bits: usize,
    all: Vec<f32>,
    /// Their own bits, so that the nearest one is found fast.
    code: Vec<u8>,
    heads: Vec<Heads>,
}
impl Centers {
    pub fn new(bits: usize, all: Vec<f32>) -> Centers {
        let (n, size) = (all.len() / bits, bits / 8 * SIDE);
        let (mut code, mut heads) = (vec![0; n.div_ceil(SIDE) * size], vec![Heads::NONE; n.div_ceil(SIDE)]);
        let (none, mut one) = (vec![0.0; bits], vec![0; bits / 64]);
        for (i, c) in all.chunks_exact(bits).enumerate() {
            let row = code::encode(&mut c.to_vec(), &none, Similarity::Euclidean, &mut one);
            heads[i / SIDE].set(i % SIDE, row);
            code::lay(&one, i % SIDE, &mut code[i / SIDE * size..][..size]);
        }
        Centers { bits, all, code, heads }
    }
    pub fn len(&self) -> usize {
        self.all.len() / self.bits
    }
    pub fn all(&self) -> &[f32] {
        &self.all
    }
    fn one(&self, i: usize) -> &[f32] {
        &self.all[i * self.bits..][..self.bits]
    }
    fn size(&self) -> usize {
        self.all.len() * 4 + self.code.len() + self.heads.len() * size_of::<Heads>()
    }
    /// About how far each of them is from a vector: the least and the most that it may be.
    fn about(&self, v: &[f32], f: &mut dyn FnMut(usize, f32, f32)) {
        let Some(probe) = Probe::new(v.to_vec(), &vec![0.0; self.bits], Similarity::Euclidean) else { return };
        let (mut least, mut most) = ([0.0; SIDE], [0.0; SIDE]);
        for (b, (code, heads)) in self.code.chunks_exact(self.bits / 8 * SIDE).zip(&self.heads).enumerate() {
            code::ends(&probe, code, heads, None, &mut least, &mut most);
            (b * SIDE..self.len().min((b + 1) * SIDE)).for_each(|i| f(i, least[i % SIDE], most[i % SIDE]));
        }
    }
    /// The one that is nearest to a vector.
    pub fn nearest(&self, v: &[f32], some: &mut Vec<(f32, usize)>) -> usize {
        let mut limit = f32::INFINITY;
        some.clear();
        self.about(v, &mut |i, least, most| {
            if least <= limit {
                limit = limit.min(most);
                some.push((least, i));
            }
        });
        let mut best = (f32::INFINITY, 0);
        for (_, i) in some.iter().filter(|x| x.0 <= limit) {
            best = [best, (apart(v, self.one(*i)), *i)].into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or(best);
        }
        best.1
    }
    /// All of them, the nearest to a query first. `v`: seen from the middle. `middle`: for the product, which is not about how far they are
    /// from each other.
    fn order(&self, v: &[f32], middle: &[f32], similarity: Similarity) -> Vec<u32> {
        // the first ones are put in order by all their numbers
        let sure = (8.0 * (self.len() as f32).sqrt()) as usize;
        let mut all: Vec<(f32, u32)> = vec![];
        if similarity == Similarity::Dot {
            let q: Vec<f32> = v.iter().zip(middle).map(|(v, m)| v + m).collect();
            all.extend(self.all.chunks_exact(self.bits).enumerate().map(|(i, c)| (-code::product(&q, c), i as u32)));
        } else {
            self.about(v, &mut |i, least, most| all.push(((least + most) / 2.0, i as u32)));
            if sure < all.len() {
                all.select_nth_unstable_by(sure, |a, b| a.0.total_cmp(&b.0));
            }
            all.iter_mut().take(sure).for_each(|x| x.0 = apart(v, self.one(x.1 as usize)));
        }
        let sure = sure.min(all.len());
        let (near, far) = all.split_at_mut(sure);
        if similarity == Similarity::Dot {
            all.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        } else {
            near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            far.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        }
        all.iter().map(|x| x.1).collect()
    }
}
/// How many groups so many vectors make, and how many vectors are needed to find their centers.
pub fn plan(rows: usize, bits: usize) -> (usize, usize) {
    let groups = (rows / SHARE).clamp(2, MOST_GROUPS);
    let sample = (SAMPLE * groups).min(MOST_SAMPLE / 4 / bits).min(rows);
    (groups.min(sample), sample)
}
/// Finds the centers of some vectors: begins with some of these, and moves each to the middle of those it is nearest to. None: `go` said
/// that it is to end.
pub fn centers(bits: usize, groups: usize, sample: &[f32], go: &mut dyn FnMut() -> bool) -> Option<Centers> {
    let n = sample.len() / bits;
    let one = |i: usize| &sample[i * bits..][..bits];
    let mut c = Centers::new(bits, (0..groups).flat_map(|i| one(i * n / groups)).copied().collect());
    let mut some = vec![];
    for round in 0..ROUNDS {
        let (mut sum, mut many) = (vec![0.0f32; groups * bits], vec![0usize; groups]);
        for i in 0..n {
            if i % 64 == 0 && !go() {
                return None;
            }
            let g = c.nearest(one(i), &mut some);
            many[g] += 1;
            sum[g * bits..][..bits].iter_mut().zip(one(i)).for_each(|(s, x)| *s += x);
        }
        for (g, (sum, many)) in sum.chunks_exact_mut(bits).zip(many).enumerate() {
            match many {
                // one that is nearest to nothing begins again somewhere else
                0 => sum.copy_from_slice(one((g * 7919 + round * 104_729) % n)),
                many => sum.iter_mut().for_each(|x| *x /= many as f32),
            }
        }
        c = Centers::new(bits, sum);
    }
    Some(c)
}
/// Which rows are in which group.
pub struct Groups {
    pub centers: Centers,
    /// One for each center, then ODD and FRESH.
    pub lists: Vec<List>,
    /// The record of each place.
    pub rids: Vec<u32>,
    /// The place of each record, as far as it has one.
    at: Vec<u32>,
    /// The list of each block.
    of: Vec<u32>,
    /// Blocks that no group has.
    free: Vec<u32>,
    some: Vec<(f32, usize)>,
}
impl Groups {
    pub fn new(centers: Centers) -> Groups {
        let lists = vec![List::default(); centers.len() + 2];
        Groups { centers, lists, rids: vec![], at: vec![], of: vec![], free: vec![], some: vec![] }
    }
    /// What a file has: the rows that each list has, whose blocks follow each other, and the record of each place.
    pub fn from(centers: Centers, rows: &[usize], rids: Vec<u32>, all: usize) -> Option<Groups> {
        let mut g = Groups::new(centers);
        g.at = vec![NONE; all];
        for (n, (l, rows)) in g.lists.iter_mut().zip(rows).enumerate() {
            let block = g.of.len();
            g.of.resize(block + rows.div_ceil(SIDE), n as u32);
            *l = List { blocks: (block as u32..g.of.len() as u32).collect(), rows: *rows };
            for place in block * SIDE..block * SIDE + rows {
                *g.at.get_mut(*rids.get(place)? as usize)? = place as u32;
            }
        }
        g.rids = rids;
        Some(g)
    }
    /// The list of what the bits don't do for.
    pub fn odd(&self) -> usize {
        self.centers.len()
    }
    /// The list of what has yet to get a group.
    pub fn fresh(&self) -> usize {
        self.centers.len() + 1
    }
    pub fn blocks(&self) -> usize {
        self.rids.len() / SIDE
    }
    pub fn size(&self) -> usize {
        self.centers.size() + (self.rids.capacity() + self.at.capacity() + 2 * self.blocks()) * 4 + self.lists.capacity() * size_of::<List>()
    }
    /// Takes note of one more record.
    pub fn grow(&mut self) {
        self.at.push(NONE);
    }
    pub fn place(&self, rid: usize) -> Option<usize> {
        self.at.get(rid).filter(|p| **p != NONE).map(|p| *p as usize)
    }
    pub fn nearest(&mut self, v: &[f32]) -> usize {
        self.centers.nearest(v, &mut self.some)
    }
    /// The groups in the order in which to go through them.
    pub fn order(&self, v: &[f32], middle: &[f32], similarity: Similarity) -> Vec<u32> {
        self.centers.order(v, middle, similarity)
    }
    /// The same for all blocks at once, which is faster where few records are wanted.
    pub fn masks(&self, only: &[u64]) -> Vec<u32> {
        let mut all = vec![0; self.blocks()];
        for (i, w) in only.iter().enumerate() {
            let mut w = *w;
            while w != 0 {
                if let Some(p) = self.place(i * 64 + w.trailing_zeros() as usize) {
                    all[p / SIDE] |= 1 << (p % SIDE);
                }
                w &= w - 1;
            }
        }
        all
    }
    /// A bit for each place of a block whose record is wanted.
    pub fn wanted(&self, block: usize, only: &[u64]) -> u32 {
        let mut bits = 0;
        for (i, rid) in self.rids[block * SIDE..][..SIDE].iter().enumerate() {
            bits |= ((only.get(*rid as usize / 64).copied().unwrap_or(0) >> (rid % 64)) as u32 & 1) << i;
        }
        bits
    }
}
/// The bits and the rest of each block, with the groups they belong to.
pub struct Rows<'a> {
    pub g: &'a mut Groups,
    pub bits: &'a mut Vec<u8>,
    pub heads: &'a mut Vec<Heads>,
    /// Bytes of a block.
    pub size: usize,
}
impl Rows<'_> {
    /// Puts a record at the end of a list.
    pub fn add(&mut self, list: usize, rid: usize, bits: &[u64], row: Row) {
        let lane = self.g.lists[list].rows % SIDE;
        if lane == 0 {
            let block = self.g.free.pop().unwrap_or_else(|| {
                if self.heads.len() == self.heads.capacity() {
                    let more = self.heads.len() / 16 + 64;
                    self.heads.reserve_exact(more);
                    self.bits.reserve_exact(more * self.size);
                    self.g.rids.reserve_exact(more * SIDE);
                }
                self.heads.push(Heads::NONE);
                self.bits.resize(self.bits.len() + self.size, 0);
                self.g.rids.resize(self.g.rids.len() + SIDE, NONE);
                self.g.of.push(0);
                self.heads.len() as u32 - 1
            });
            self.g.of[block as usize] = list as u32;
            self.g.lists[list].blocks.push(block);
        }
        let l = &mut self.g.lists[list];
        l.rows += 1;
        let block = l.blocks[l.blocks.len() - 1] as usize;
        self.heads[block].set(lane, row);
        code::lay(bits, lane, &mut self.bits[block * self.size..][..self.size]);
        let place = block * SIDE + lane;
        (self.g.rids[place], self.g.at[rid]) = (rid as u32, place as u32);
    }
    /// The bits of a place.
    pub fn bits_at(&self, place: usize, out: &mut [u64]) {
        code::pick(&self.bits[place / SIDE * self.size..][..self.size], place % SIDE, out);
    }
    /// Takes a record out of its list. The last one there takes its place.
    pub fn remove(&mut self, rid: usize) {
        let Some(place) = self.g.place(rid) else { return };
        let l = &mut self.g.lists[self.g.of[place / SIDE] as usize];
        let (block, lane) = (l.blocks[l.blocks.len() - 1] as usize, (l.rows - 1) % SIDE);
        l.rows -= 1;
        if lane == 0 {
            l.blocks.pop();
            self.g.free.push(block as u32);
        }
        let last = block * SIDE + lane;
        if last != place {
            let mut bits = vec![0; self.size / SIDE / 8];
            self.bits_at(last, &mut bits);
            let row = self.heads[block].at(lane);
            self.heads[place / SIDE].set(place % SIDE, row);
            code::lay(&bits, place % SIDE, &mut self.bits[place / SIDE * self.size..][..self.size]);
            let moved = self.g.rids[last];
            (self.g.rids[place], self.g.at[moved as usize]) = (moved, place as u32);
        }
        self.heads[block].set(lane, Row::NONE);
        (self.g.rids[last], self.g.at[rid]) = (NONE, NONE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BITS: usize = 512;
    fn some(n: usize) -> Vec<f32> {
        let mut seed = 11u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / (1u64 << 31) as f32 - 0.5
        };
        let centers: Vec<f32> = (0..20 * BITS).map(|_| next()).collect();
        (0..n).flat_map(|i| centers[i % 20 * BITS..][..BITS].iter().map(|c| c + 0.3 * next()).collect::<Vec<_>>()).collect()
    }
    #[test]
    fn the_nearest_center() {
        let all = some(400);
        let c = centers(BITS, 20, &all, &mut || true).unwrap();
        let mut wrong = 0;
        for v in all.chunks_exact(BITS) {
            let best = (0..c.len()).min_by(|a, b| apart(v, c.one(*a)).total_cmp(&apart(v, c.one(*b)))).unwrap();
            wrong += (c.nearest(v, &mut vec![]) != best) as usize;
            assert_eq!(c.order(v, &[0.0; BITS], Similarity::Euclidean)[0] as usize, best);
        }
        assert!(wrong < 8, "{wrong}");
        assert!(centers(BITS, 20, &all, &mut || false).is_none());
    }
    /// Rows come, move and go: each record is in one place, with its own bits, and no block is lost.
    #[test]
    fn rows_keep_their_places() {
        let all = some(20);
        let (mut g, mut bits, mut heads) = (Groups::new(Centers::new(BITS, all)), vec![], vec![]);
        let size = BITS / 8 * SIDE;
        let mut r = Rows { g: &mut g, bits: &mut bits, heads: &mut heads, size };
        let code = |rid: usize, n: usize| vec![(rid * 1000 + n) as u64; BITS / 64];
        let row = |rid: usize| Row { base: rid as f32, slope: 1.0, doubt: 0.0 };
        let (mut lists, mut seed) = (vec![None; 500], 3usize);
        (0..500).for_each(|_| r.g.grow());
        for n in 0..20_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let (rid, list) = ((seed >> 40) % 500, (seed >> 20) % 30);
            r.remove(rid);
            lists[rid] = (list < 22).then_some((list, n));
            if list < 22 {
                r.add(list, rid, &code(rid, n), row(rid));
            }
        }
        for (rid, l) in lists.iter().enumerate() {
            let place = r.g.place(rid);
            assert_eq!(place.is_some(), l.is_some());
            if let (Some(p), Some((list, n))) = (place, l) {
                let mut got = vec![0; BITS / 64];
                r.bits_at(p, &mut got);
                assert_eq!((got, r.heads[p / SIDE].at(p % SIDE), r.g.rids[p]), (code(rid, *n), row(rid), rid as u32));
                assert!(r.g.lists[*list].blocks.contains(&(p as u32 / SIDE as u32)));
            }
        }
        assert_eq!(r.g.lists.iter().map(|l| l.rows).sum::<usize>(), lists.iter().flatten().count());
        assert_eq!(r.g.lists.iter().map(|l| l.blocks.len()).sum::<usize>() + r.g.free.len(), r.g.blocks());
        let only: Vec<u64> = (0..8).map(|i| 0x9249_2492_4924_9249 << i).collect();
        assert!(r.g.masks(&only).iter().enumerate().all(|(b, m)| *m == r.g.wanted(b, &only)));
    }
}
