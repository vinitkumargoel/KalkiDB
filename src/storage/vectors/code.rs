//! Vectors as one bit for each of their numbers, from which can be told about how near another one is, and by how much that may be
//! wrong. The method is RaBitQ (Gao and Long, 2024, https://arxiv.org/abs/2405.12497).
//!
//! What is kept of a vector is on which side of each of many planes it lies, seen from the middle of all vectors. The planes are turned
//! at random, so that no direction is worse off than others. How well the bits stand for the vector is known when they are made, and the
//! error of what they tell is spread like that of any sum of many chances: it goes down with the root of the number of bits.
use crate::base::cache::prefetch;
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
/// Rows that are looked at together. What is kept of them lies in turns: the first byte of each, then the second of each, and so on.
pub const SIDE: usize = 32;
/// The rows beside the bits, for as many.
#[derive(Clone)]
pub struct Heads {
    base: [f32; SIDE],
    slope: [f32; SIDE],
    doubt: [f32; SIDE],
}
impl Heads {
    /// Bytes on disk.
    pub const SIZE: usize = 3 * 4 * SIDE;
    pub const NONE: Heads = Heads { base: [f32::NAN; SIDE], slope: [0.0; SIDE], doubt: [0.0; SIDE] };
    pub fn is_odd(&self, lane: usize) -> bool {
        self.base[lane] == f32::NEG_INFINITY
    }
    pub fn set(&mut self, lane: usize, r: Row) {
        (self.base[lane], self.slope[lane], self.doubt[lane]) = (r.base, r.slope, r.doubt);
    }
    pub fn at(&self, lane: usize) -> Row {
        Row { base: self.base[lane], slope: self.slope[lane], doubt: self.doubt[lane] }
    }
    pub fn put(&self, o: &mut Vec<u8>) {
        [&self.base, &self.slope, &self.doubt].into_iter().flatten().for_each(|x| o.extend_from_slice(&x.to_le_bytes()));
    }
    pub fn get(b: &[u8]) -> Heads {
        let part = |n: usize| std::array::from_fn(|i| f32::from_le_bytes(b.as_chunks().0[n * SIDE + i]));
        Heads { base: part(0), slope: part(1), doubt: part(2) }
    }
}
/// Puts the bits of one row where they belong among those of the others.
pub fn lay(bits: &[u64], lane: usize, block: &mut [u8]) {
    let bytes = bits.iter().flat_map(|w| w.to_le_bytes());
    block.as_chunks_mut::<SIDE>().0.iter_mut().zip(bytes).for_each(|(all, b)| all[lane] = b);
}
/// Takes them out of there again.
pub fn pick(block: &[u8], lane: usize, bits: &mut [u64]) {
    for (w, some) in bits.iter_mut().zip(block.as_chunks::<{ 8 * SIDE }>().0) {
        *w = u64::from_le_bytes(std::array::from_fn(|i| some[i * SIDE + lane]));
    }
}
/// Sums that a loop has side by side.
const LANES: usize = 32;
#[inline(always)]
fn sum(a: &[f32], b: &[f32], f: impl Fn(f32, f32) -> f32) -> f32 {
    let mut s = [0.0; LANES];
    for (a, b) in a.as_chunks::<LANES>().0.iter().zip(b.as_chunks::<LANES>().0) {
        for i in 0..LANES {
            s[i] += f(a[i], b[i]);
        }
    }
    s.iter().sum()
}
wide! {
    /// The square of how far two turned vectors are apart.
    apart(a: &[f32], b: &[f32]) -> f32 {
        sum(a, b, |a, b| (a - b) * (a - b))
    }
    product(a: &[f32], b: &[f32]) -> f32 {
        sum(a, b, |a, b| a * b)
    }
}
/// What is this much shorter than the numbers that it is the difference of is not known well: 64 times what rounding may change.
const BLUR: f32 = 64.0 * f32::EPSILON;
/// Makes the bits of a vector that has been turned, as has the middle. It is changed on the way.
pub fn encode(v: &mut [f32], middle: &[f32], similarity: Similarity, bits: &mut [u64]) -> Row {
    let (mut sum, mut square, mut along, mut far) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for ((v, m), word) in v.as_chunks_mut::<64>().0.iter_mut().zip(middle.as_chunks::<64>().0).zip(bits) {
        *word = 0;
        for i in 0..64 {
            v[i] -= m[i];
            *word |= ((v[i] > 0.0) as u64) << i;
        }
        sum += v.iter().map(|x| x.abs()).sum::<f32>();
        square += v.iter().map(|x| x * x).sum::<f32>();
        along += v.iter().zip(m).map(|(x, m)| x * m).sum::<f32>();
        far += m.iter().map(|m| m * m).sum::<f32>();
    }
    // so close to a middle that is far from zero, what is left is mostly what rounding made of it
    // (and squares of very small numbers are not known well, or nothing at all)
    if !(square + along).is_finite() || square < far * BLUR * BLUR || square < f32::MIN_POSITIVE / f32::EPSILON && sum > 0.0 {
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
    /// What each value of four bits in a row adds to what the bits tell: whole numbers from 0 to 127.
    adds: Vec<[u8; 16]>,
    /// What the bits tell is `step * (sum of these) + rest`.
    step: f32,
    rest: f32,
    /// How long the query is, seen from the middle.
    size: f32,
    /// What all costs have in common.
    common: f32,
    /// How far rounding may have moved a cost.
    loose: f32,
    /// It is not seen from the middle, and what rows have as their base is left out.
    plain: bool,
}
impl Probe {
    /// `v`: turned, as is the middle. None: its numbers are too large.
    pub fn new(mut v: Vec<f32>, middle: &[f32], similarity: Similarity) -> Option<Probe> {
        let along: f32 = v.iter().zip(middle).map(|(x, m)| x * m).sum();
        // A product with a document is that with the middle and that with the rest. So the query need not be seen from the middle, which may be much
        // longer than the query is: what the bits tell would be wrong by as much.
        let plain = similarity == Similarity::Dot;
        if !plain {
            v.iter_mut().zip(middle).for_each(|(x, m)| *x -= m);
        }
        let square: f32 = v.iter().map(|x| x * x).sum();
        let common = if plain { -along } else { square };
        let far: f32 = middle.iter().map(|m| m * m).sum();
        let loose = 8.0 * f32::EPSILON * if plain { square.sqrt() * far.sqrt() } else { common.abs() + far };
        if !(square + loose).is_finite() {
            return None;
        }
        // a bit that is set counts as 1, and one that is not as -1
        let by = 1.0 / (v.len() as f32).sqrt();
        let fours = v.as_chunks::<4>().0;
        let size = |x: &[f32; 4]| x.iter().map(|x| x.abs()).sum::<f32>() * by;
        let step = (fours.iter().map(size).fold(0.0, f32::max) * 2.0 / 126.0).max(f32::MIN_POSITIVE);
        let adds = fours
            .iter()
            .map(|x| {
                let least = -size(x);
                std::array::from_fn(|n| {
                    let sum: f32 = (0..4).map(|i| if n >> i & 1 != 0 { x[i] } else { -x[i] }).sum();
                    ((sum * by - least) / step + 0.5).clamp(0.0, 127.0) as u8
                })
            })
            .collect();
        Some(Probe { adds, step, rest: -fours.iter().map(size).sum::<f32>(), size: square.sqrt(), common, loose, plain })
    }
}
wide! {
    /// Works out the least and the most that the costs of these rows can be, as far as their bits tell.
    both(q: &Probe, sums: &[u32; SIDE], h: &Heads, least: &mut [f32; SIDE], most: &mut [f32; SIDE]) {
        for i in 0..SIDE {
            let told = q.step * sums[i] as f32 + q.rest;
            // (a row that is to be looked at in any case, or never, says so by a base that is no number)
            let base = if q.plain && h.base[i].is_finite() { 0.0 } else { h.base[i] };
            let (cost, off) = (q.common + base - h.slope[i] * told, h.doubt[i] * q.size + q.loose);
            (least[i], most[i]) = (cost - off, cost + off);
        }
    }
    /// A bit for each that is no more than this.
    upto(all: &[f32; SIDE], most: f32) -> u32 {
        let mut bits = 0;
        for (i, x) in all.iter().enumerate() {
            bits |= ((*x <= most) as u32) << i;
        }
        bits
    }
}
/// The ends of the costs of a block of rows. `next`: the block that is asked for next, which the processor fetches meanwhile.
#[inline]
pub fn ends(q: &Probe, block: &[u8], h: &Heads, next: Option<(&[u8], &Heads)>, least: &mut [f32; SIDE], most: &mut [f32; SIDE]) {
    let mut all = [0; SIDE];
    if let Some((_, h)) = next {
        (0..Heads::SIZE).step_by(64).for_each(|i| prefetch((h as *const Heads).cast::<u8>().wrapping_add(i)));
    }
    sums(&q.adds, block.as_chunks().0, next.map_or(block, |n| n.0), &mut all);
    both(q, &all, h, least, most);
}
/// So many bytes of a row can be added up in 16 bits.
const SAFE: usize = 256;
/// Adds up for each row what its bits look up. Each byte of a row looks up two numbers.
#[inline]
fn sums(adds: &[[u8; 16]], block: &[[u8; SIDE]], next: &[u8], out: &mut [u32; SIDE]) {
    debug_assert!(adds.len() == 2 * block.len());
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has these instructions.
        return unsafe { sums_avx2(adds, block, next, out) };
    }
    #[cfg(target_arch = "aarch64")]
    return sums_neon(adds, block, out);
    #[allow(unreachable_code)]
    let _ = next;
    #[allow(unreachable_code)]
    sums_plain(adds, block, out)
}
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn sums_plain(adds: &[[u8; 16]], block: &[[u8; SIDE]], out: &mut [u32; SIDE]) {
    for (two, bytes) in adds.as_chunks::<2>().0.iter().zip(block) {
        for (o, b) in out.iter_mut().zip(bytes) {
            *o += two[0][(b & 15) as usize] as u32 + two[1][(b >> 4) as usize] as u32;
        }
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn sums_avx2(adds: &[[u8; 16]], block: &[[u8; SIDE]], next: &[u8], out: &mut [u32; SIDE]) {
    use std::arch::x86_64::*;
    let low = _mm256_set1_epi8(15);
    // SAFETY: both arrays have 16 bytes, and none of these asks for a place that is a multiple of something.
    let table = |t: &[u8; 16]| _mm256_broadcastsi128_si256(unsafe { _mm_loadu_si128(t.as_ptr().cast()) });
    for (n, (adds, block)) in adds.chunks(2 * SAFE).zip(block.chunks(SAFE)).enumerate() {
        let next = next.as_ptr().wrapping_add(n * SAFE * SIDE);
        // all of the 16 bits, where those of odd rows are in the way, and the odd rows alone
        let (mut all, mut odd) = (_mm256_setzero_si256(), _mm256_setzero_si256());
        for (i, (two, bytes)) in adds.as_chunks::<2>().0.iter().zip(block).enumerate() {
            if i % 2 == 0 {
                prefetch(next.wrapping_add(i * SIDE));
            }
            // SAFETY: there are 32 bytes.
            let b = unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) };
            let x = _mm256_shuffle_epi8(table(&two[0]), _mm256_and_si256(b, low));
            let y = _mm256_shuffle_epi8(table(&two[1]), _mm256_and_si256(_mm256_srli_epi16::<4>(b), low));
            let sum = _mm256_add_epi8(x, y);
            all = _mm256_add_epi16(all, sum);
            odd = _mm256_add_epi16(odd, _mm256_srli_epi16::<8>(sum));
        }
        let even = _mm256_sub_epi16(all, _mm256_slli_epi16::<8>(odd));
        let (mut e, mut o) = ([0u16; 16], [0u16; 16]);
        // SAFETY: there are 32 bytes.
        unsafe {
            _mm256_storeu_si256(e.as_mut_ptr().cast(), even);
            _mm256_storeu_si256(o.as_mut_ptr().cast(), odd);
        }
        for (i, two) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            two[0] += e[i] as u32;
            two[1] += o[i] as u32;
        }
    }
}
#[cfg(target_arch = "aarch64")]
fn sums_neon(adds: &[[u8; 16]], block: &[[u8; SIDE]], out: &mut [u32; SIDE]) {
    use std::arch::aarch64::*;
    for half in 0..2 {
        for (adds, block) in adds.chunks(2 * SAFE).zip(block.chunks(SAFE)) {
            let (mut e, mut o) = ([0u16; 8], [0u16; 8]);
            // SAFETY: each of these processors has the instructions, and all arrays have 16 bytes from where they are read.
            unsafe {
                let (mut even, mut odd, low) = (vdupq_n_u16(0), vdupq_n_u16(0), vdupq_n_u8(15));
                for (two, bytes) in adds.as_chunks::<2>().0.iter().zip(block) {
                    let b = vld1q_u8(bytes[16 * half..].as_ptr());
                    let x = vqtbl1q_u8(vld1q_u8(two[0].as_ptr()), vandq_u8(b, low));
                    let y = vqtbl1q_u8(vld1q_u8(two[1].as_ptr()), vshrq_n_u8::<4>(b));
                    let sum = vreinterpretq_u16_u8(vaddq_u8(x, y));
                    even = vaddq_u16(even, vandq_u16(sum, vdupq_n_u16(255)));
                    odd = vsraq_n_u16::<8>(odd, sum);
                }
                vst1q_u16(e.as_mut_ptr(), even);
                vst1q_u16(o.as_mut_ptr(), odd);
            }
            for i in 0..8 {
                out[16 * half + 2 * i] += e[i] as u32;
                out[16 * half + 2 * i + 1] += o[i] as u32;
            }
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
    /// Wide registers add up the same as a plain loop, also where the sums get large.
    #[test]
    fn sums_are_the_same() {
        let mut seed = 5u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 40) as u8
        };
        for bytes in [8, 64, 96, 256, 264, 1024] {
            let adds: Vec<[u8; 16]> = (0..2 * bytes).map(|i| std::array::from_fn(|_| if i % 3 == 0 { 127 } else { next() % 128 })).collect();
            let block: Vec<[u8; SIDE]> = (0..bytes).map(|_| std::array::from_fn(|_| next())).collect();
            let (mut a, mut b) = ([0; SIDE], [0; SIDE]);
            sums(&adds, &block, &[], &mut a);
            sums_plain(&adds, &block, &mut b);
            assert_eq!(a, b, "{bytes}");
        }
    }
    /// Nearly all costs lie between the ends that the bits tell, whatever is compared.
    #[test]
    fn costs() {
        for similarity in [Similarity::Cosine, Similarity::Euclidean, Similarity::Dot] {
            for dims in [2, 100, 768] {
                let (mut seed, turn, n) = (99, Turn::new(dims), 400usize);
                let by = |v: &[f64]| if similarity == Similarity::Cosine { 1.0 / vector::dot(v, v).sqrt() } else { 1.0 };
                let all: Vec<Vec<f64>> = (0..n).map(|_| some(&mut seed, dims)).collect();
                let mut middle = vec![0.0; bits(dims)];
                let mut x = vec![];
                for v in &all {
                    turn.turn(v, by(v), &mut x);
                    middle.iter_mut().zip(&x).for_each(|(m, x)| *m += x / n as f32);
                }
                let size = bits(dims) / 8 * SIDE;
                let (mut code, mut heads, mut one) = (vec![0; n.div_ceil(SIDE) * size], vec![Heads::NONE; n.div_ceil(SIDE)], vec![0; bits(dims) / 64]);
                for (i, v) in all.iter().enumerate() {
                    turn.turn(v, by(v), &mut x);
                    heads[i / SIDE].set(i % SIDE, encode(&mut x, &middle, similarity, &mut one));
                    lay(&one, i % SIDE, &mut code[i / SIDE * size..][..size]);
                }
                let mut wrong = 0;
                for _ in 0..20 {
                    let q = some(&mut seed, dims);
                    turn.turn(&q, by(&q), &mut x);
                    let p = Probe::new(x.clone(), &middle, similarity).unwrap();
                    let mut out = vec![];
                    for (block, h) in code.chunks(size).zip(&heads) {
                        let (mut least, mut most) = ([0.0; SIDE], [0.0; SIDE]);
                        ends(&p, block, h, None, &mut least, &mut most);
                        out.extend(least.into_iter().zip(most));
                    }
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
