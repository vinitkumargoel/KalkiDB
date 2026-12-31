//! Vectors as one bit for each of their numbers, from which can be told about how near another one is, and by how much that may be
//! wrong. The method is RaBitQ (Gao and Long, 2024, https://arxiv.org/abs/2405.12497).
//!
//! What is kept of a vector is on which side of each of many planes it lies, seen from the middle of all vectors. The planes are turned
//! at random, so that no direction is worse off than others. How well the bits stand for the vector is known when they are made, and the
//! error of what they tell is spread like that of any sum of many chances: it goes down with the root of the number of bits.
use crate::search::def::Similarity;
use crate::search::vector::wide;

/// Short vectors get more bits than they have numbers: with fewer than this the bits tell too little.
const LEAST: usize = 512;
/// How often signs are changed and numbers mixed. After three times the result can't be told from a random turn.
const ROUNDS: usize = 4;
/// How far off a distance may be that the bits tell, in the measure of its spread. The authors' choice, with which about one in a thousand
/// of the nearest is passed over.
const SURE: f32 = 1.9;

/// How many bits a vector of so many numbers gets: whole words.
pub fn bits(dims: usize) -> usize {
    dims.max(LEAST).next_multiple_of(64)
}
/// Turns vectors in space, always the same way for the same length: what was saved stays right.
pub struct Turn {
    bits: usize,
    /// The largest power of two that is no more than `bits`.
    block: usize,
    /// Factors of 1 and -1 for each round.
    signs: Vec<f32>,
}
wide! {
    /// Mixes numbers, a power of two of them (Hadamard's matrix), and keeps the length of the vector.
    mix(v: &mut [f32]) {
        let mut half = 1;
        while half < v.len() {
            for pair in v.chunks_exact_mut(2 * half) {
                let (a, b) = pair.split_at_mut(half);
                for (a, b) in a.iter_mut().zip(b) {
                    (*a, *b) = (*a + *b, *a - *b);
                }
            }
            half *= 2;
        }
        let by = 1.0 / (v.len() as f32).sqrt();
        v.iter_mut().for_each(|x| *x *= by);
    }
}
impl Turn {
    pub fn new(dims: usize) -> Turn {
        let bits = bits(dims);
        let mut seed = 0x6b61_6c6b_6964_6221u64;
        let mut next = || {
            // splitmix64
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let x = (seed ^ seed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
            x ^ x >> 31
        };
        let signs = (0..ROUNDS * bits / 64)
            .flat_map(|_| {
                let x = next();
                (0..64).map(move |i| if x >> i & 1 != 0 { -1.0 } else { 1.0 })
            })
            .collect();
        Turn { bits, block: 1 << bits.ilog2(), signs }
    }
    /// The vector in its new place, in `out`.
    pub fn turn(&self, v: &[f64], by: f64, out: &mut Vec<f32>) {
        out.clear();
        out.extend(v.iter().map(|x| (x * by) as f32));
        out.resize(self.bits, 0.0);
        for (n, signs) in self.signs.chunks_exact(self.bits).enumerate() {
            out.iter_mut().zip(signs).for_each(|(x, s)| *x *= s);
            if self.block == self.bits {
                mix(out);
                continue;
            }
            // the block lies at the front and at the end by turns, and then both halves are mixed
            let at = if n % 2 == 0 { 0 } else { self.bits - self.block };
            mix(&mut out[at..at + self.block]);
            let (a, b) = out.split_at_mut(self.bits / 2);
            for (a, b) in a.iter_mut().zip(b) {
                (*a, *b) = ((*a + *b) * std::f32::consts::FRAC_1_SQRT_2, (*a - *b) * std::f32::consts::FRAC_1_SQRT_2);
            }
        }
    }
}
/// What is kept of a vector beside its bits. A cost, which is lower for what is nearer, is `base - slope * (what the bits tell)`, give or
/// take `doubt` times the length of the query.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(C)]
pub struct Row {
    pub base: f32,
    pub slope: f32,
    pub doubt: f32,
}
impl Row {
    /// There is no vector to be compared.
    pub const NONE: Row = Row { base: f32::NAN, slope: 0.0, doubt: 0.0 };
    /// The bits don't do for this document, so it always has to be looked at.
    pub const ODD: Row = Row { base: f32::NEG_INFINITY, slope: 0.0, doubt: 0.0 };
}
/// Makes the bits of a vector that has been turned, as has the middle. It is changed on the way.
pub fn encode(v: &mut [f32], middle: &[f32], similarity: Similarity, bits: &mut [u64]) -> Row {
    let (mut sum, mut square, mut along) = (0.0f32, 0.0f32, 0.0f32);
    for ((v, m), word) in v.as_chunks_mut::<64>().0.iter_mut().zip(middle.as_chunks::<64>().0).zip(bits) {
        *word = 0;
        for i in 0..64 {
            v[i] -= m[i];
            *word |= ((v[i] > 0.0) as u64) << i;
        }
        sum += v.iter().map(|x| x.abs()).sum::<f32>();
        square += v.iter().map(|x| x * x).sum::<f32>();
        along += v.iter().zip(m).map(|(x, m)| x * m).sum::<f32>();
    }
    if !(square + along).is_finite() {
        return Row::ODD;
    }
    let (base, twice) = match similarity {
        Similarity::Dot => (-along, 1.0),
        _ => (square, 2.0),
    };
    if square == 0.0 {
        return Row { base, slope: 0.0, doubt: 0.0 };
    }
    // how well the bits stand for the direction: the cosine of the angle between both
    let n = v.len() as f32;
    let fits = sum / (square * n).sqrt();
    let slope = twice * square.sqrt() / fits;
    let row = Row { base, slope, doubt: SURE * slope * ((1.0 - fits * fits).max(0.0) / (n - 1.0)).sqrt() };
    if row.slope.is_finite() && row.doubt.is_finite() { row } else { Row::ODD }
}
/// A query, made ready to be compared with bits.
pub struct Probe {
    /// The numbers of the query in four bits, the lowest bits of all of them first.
    planes: Vec<[u64; 4]>,
    /// What the bits tell is `step * (sum of the numbers where a bit is set) + ones * (bits that are set) + rest`.
    step: f32,
    ones: f32,
    rest: f32,
    /// How long the query is, seen from the middle.
    size: f32,
    /// What all costs have in common.
    common: f32,
}
impl Probe {
    /// `v`: turned, as is the middle. None: its numbers are too large.
    pub fn new(mut v: Vec<f32>, middle: &[f32], similarity: Similarity) -> Option<Probe> {
        let along: f32 = v.iter().zip(middle).map(|(x, m)| x * m).sum();
        v.iter_mut().zip(middle).for_each(|(x, m)| *x -= m);
        let square: f32 = v.iter().map(|x| x * x).sum();
        let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
        let step = ((hi - lo) / 15.0).max(f32::MIN_POSITIVE);
        let mut sum = 0;
        let planes = v
            .chunks_exact(64)
            .map(|v| {
                let mut p = [0; 4];
                for (i, x) in v.iter().enumerate() {
                    let q = (((x - lo) / step + 0.5) as u64).min(15);
                    sum += q;
                    (0..4).for_each(|b| p[b] |= (q >> b & 1) << i);
                }
                p
            })
            .collect();
        let root = (v.len() as f32).sqrt();
        let common = if similarity == Similarity::Dot { -along } else { square };
        (square + common).is_finite().then(|| Probe { planes, step: 2.0 * step / root, ones: 2.0 * lo / root, rest: -(step * sum as f32 + lo * v.len() as f32) / root, size: square.sqrt(), common })
    }
    /// The least and the most that the cost of a row can be, as far as its bits tell.
    #[inline(always)]
    fn ends(&self, bits: &[u64], r: &Row) -> (f32, f32) {
        let (mut sums, mut ones) = ([0u32; 4], 0);
        for (b, p) in bits.iter().zip(&self.planes) {
            ones += b.count_ones();
            for i in 0..4 {
                sums[i] += (b & p[i]).count_ones();
            }
        }
        let sum = sums[0] + 2 * sums[1] + 4 * sums[2] + 8 * sums[3];
        let told = self.step * sum as f32 + self.ones * ones as f32 + self.rest;
        let (cost, off) = (self.common + r.base - r.slope * told, r.doubt * self.size);
        (cost - off, cost + off)
    }
}
wide! {
    /// Works out both ends for a few rows.
    ends(q: &Probe, bits: &[u64], rows: &[Row], out: &mut [(f32, f32)]) {
        let n = q.planes.len();
        for ((b, r), o) in bits.chunks_exact(n).zip(rows).zip(out) {
            *o = q.ends(b, r);
        }
    }
}
/// The cost that belongs to a score, without what rounding may do to it: so much lower may the cost be that the bits tell.
pub fn cost(score: f64, similarity: Similarity) -> f32 {
    let exact = match similarity {
        Similarity::Cosine => 4.0 - 4.0 * score,
        Similarity::Dot => 1.0 - 2.0 * score,
        Similarity::Euclidean => {
            let d = 1.0 / score - 1.0;
            d * d
        }
    };
    (exact + 1e-5 * exact.abs() + 1e-6) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::vector;

    fn some(seed: &mut u64, dims: usize) -> Vec<f64> {
        (0..dims)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 7;
                *seed ^= *seed << 17;
                (*seed >> 12) as f64 / (1u64 << 52) as f64 - 0.3
            })
            .collect()
    }
    #[test]
    fn turns() {
        let mut seed = 7;
        for dims in [1, 3, 512, 768, 1000, 1536, 3072] {
            let (a, b, t) = (some(&mut seed, dims), some(&mut seed, dims), Turn::new(dims));
            let (mut x, mut y) = (vec![], vec![]);
            t.turn(&a, 1.0, &mut x);
            t.turn(&b, 1.0, &mut y);
            let (want, got) = (vector::apart(&a, &b), x.iter().zip(&y).map(|(x, y)| ((x - y) * (x - y)) as f64).sum::<f64>());
            assert!((want - got).abs() < 1e-3 * want.max(1.0), "{dims}: {want} {got}");
        }
    }
    /// Nearly all costs lie between the ends that the bits tell, whatever is compared.
    #[test]
    fn costs() {
        for similarity in [Similarity::Cosine, Similarity::Euclidean, Similarity::Dot] {
            for dims in [2, 100, 768] {
                let (mut seed, turn, n) = (99, Turn::new(dims), 400);
                let by = |v: &[f64]| if similarity == Similarity::Cosine { 1.0 / vector::dot(v, v).sqrt() } else { 1.0 };
                let all: Vec<Vec<f64>> = (0..n).map(|_| some(&mut seed, dims)).collect();
                let mut middle = vec![0.0; bits(dims)];
                let mut x = vec![];
                for v in &all {
                    turn.turn(v, by(v), &mut x);
                    middle.iter_mut().zip(&x).for_each(|(m, x)| *m += x / n as f32);
                }
                let words = bits(dims) / 64;
                let (mut code, mut rows) = (vec![0; n * words], vec![]);
                for (v, c) in all.iter().zip(code.chunks_exact_mut(words)) {
                    turn.turn(v, by(v), &mut x);
                    rows.push(encode(&mut x, &middle, similarity, c));
                }
                let mut wrong = 0;
                for _ in 0..20 {
                    let q = some(&mut seed, dims);
                    turn.turn(&q, by(&q), &mut x);
                    let p = Probe::new(x.clone(), &middle, similarity).unwrap();
                    let mut out = vec![(0.0, 0.0); n];
                    ends(&p, &code, &rows, &mut out);
                    for (v, (least, most)) in all.iter().zip(&out) {
                        let c = cost(vector::score(&q, v, similarity).unwrap(), similarity);
                        wrong += (*least > c + 1e-3 || *most < c - 1e-3) as usize;
                    }
                }
                assert!(wrong < 20 * n / 10, "{similarity:?} {dims}: {wrong}");
            }
        }
    }
}
