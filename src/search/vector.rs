//! Reads vectors out of documents and compares them. In what order documents are compared, and which need not be, is up to
//! storage/vectors.rs and pipeline/stages/search/nearest.rs.
use crate::base::cache::prefetch;
use crate::base::err::*;
use crate::search::def::Similarity;
use crate::types::bson::*;

/// Makes two of each function: one for processors with wide registers (AVX2), and one for all others. The loops are written so that the
/// compiler can use such registers: with several sums side by side, as it may not change the order in which one adds up.
macro_rules! wide {
    ($($(#[$doc:meta])* $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)? $body:block)*) => {$(
        $(#[$doc])*
        #[inline]
        pub fn $name($($a: $t),*) $(-> $r)? {
            #[inline(always)]
            fn plain($($a: $t),*) $(-> $r)? $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2,popcnt")]
                fn fast($($a: $t),*) $(-> $r)? {
                    plain($($a),*)
                }
                if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("popcnt") {
                    // SAFETY: the processor has these instructions.
                    return unsafe { fast($($a),*) };
                }
            }
            plain($($a),*)
        }
    )*};
}
pub(crate) use wide;

/// Sums that a loop has side by side.
const LANES: usize = 16;
/// Adds up what `f` makes of the numbers that stand at the same place of two vectors.
#[inline(always)]
fn sum(a: &[f64], b: &[f64], f: impl Fn(f64, f64) -> f64) -> f64 {
    let ((a, a_end), (b, b_end)) = (a.as_chunks::<LANES>(), b.as_chunks::<LANES>());
    let mut sums = [0.0; LANES];
    for (a, b) in a.iter().zip(b) {
        for i in 0..LANES {
            sums[i] += f(a[i], b[i]);
        }
    }
    sums.iter().sum::<f64>() + a_end.iter().zip(b_end).map(|(x, y)| f(*x, *y)).sum::<f64>()
}
/// Sums of numbers with half the digits, which are quick to work out from the bytes of a vector.
const SHORT: usize = 32;
/// So many numbers ahead it has the processor fetch what it will need. It does that by itself only up to the end of a page.
const AHEAD: usize = 256;
#[inline(always)]
fn short(a: &[f32], b: &[[u8; 4]], f: impl Fn(f32, f32) -> (f32, f32)) -> (f32, f32) {
    let ((a, a_end), (b, b_end)) = (a.as_chunks::<SHORT>(), b.as_chunks::<SHORT>());
    let (mut x, mut y) = ([0.0; SHORT], [0.0; SHORT]);
    for (a, b) in a.iter().zip(b) {
        // what comes next: of this vector, or of the next document, which mostly lies behind this one
        prefetch(b.as_ptr().wrapping_add(AHEAD));
        prefetch(b.as_ptr().wrapping_add(AHEAD + SHORT / 2));
        for i in 0..SHORT {
            let two = f(a[i], f32::from_le_bytes(b[i]));
            x[i] += two.0;
            y[i] += two.1;
        }
    }
    let end = a_end.iter().zip(b_end).map(|(a, b)| f(*a, f32::from_le_bytes(*b))).fold((0.0, 0.0), |s, t| (s.0 + t.0, s.1 + t.1));
    (x.iter().sum::<f32>() + end.0, y.iter().sum::<f32>() + end.1)
}
wide! {
    /// The product of both, and that of the second with itself.
    short_dot(a: &[f32], b: &[[u8; 4]]) -> (f32, f32) {
        short(a, b, |a, b| (a * b, b * b))
    }
    /// The square of how far they are apart.
    short_apart(a: &[f32], b: &[[u8; 4]]) -> (f32, f32) {
        short(a, b, |a, b| ((a - b) * (a - b), b * b))
    }
    dot(a: &[f64], b: &[f64]) -> f64 {
        sum(a, b, |x, y| x * y)
    }
    /// The square of how far they are apart.
    apart(a: &[f64], b: &[f64]) -> f64 {
        sum(a, b, |x, y| (x - y) * (x - y))
    }
    finite(v: &[f64]) -> bool {
        v.iter().fold(0, |odd, x| odd | !x.is_finite() as u64) == 0
    }
    floats(data: &[[u8; 4]], out: &mut [f64]) {
        data.iter().zip(out).for_each(|(c, o)| *o = f32::from_le_bytes(*c) as f64);
    }
}
/// Places in an array whose names have been worked out: more than a vector can have.
const PLACES: usize = 1 << 13;
/// An array of `dims` doubles, as drivers write it: with "0", "1" and so on as names. Each element is then as long as the one
/// before, so nothing has to be looked for. False: it is not like that, and has to be read one by one.
fn doubles(v: &[u8], dims: usize, out: &mut Vec<f64>) -> bool {
    // the type and the name of each place with its end, and how many bytes these are
    static HEADS: std::sync::OnceLock<Vec<(u64, u8)>> = std::sync::OnceLock::new();
    let heads = HEADS.get_or_init(|| {
        (0..PLACES)
            .map(|i| {
                let mut b = [0; 8];
                b[0] = DOUBLE;
                let name = i.to_string();
                b[1..=name.len()].copy_from_slice(name.as_bytes());
                (u64::from_le_bytes(b), name.len() as u8 + 2)
            })
            .collect()
    });
    let Some(heads) = heads.get(..dims) else { return false };
    // (the length comes first, and a zero last)
    let size = heads.iter().map(|h| h.1 as usize + 8).sum::<usize>() + 5;
    if v.len() != size {
        return false;
    }
    let mut at = 4;
    for &(head, n) in heads {
        // these eight bytes are there: the head has at least three, and eight follow
        let b = rd64(&v[at..at + 8]);
        if (b ^ head) << (64 - 8 * n as u32) != 0 {
            return false;
        }
        at += n as usize;
        out.push(f64::from_bits(rd64(&v[at..at + 8])));
        at += 8;
    }
    true
}
/// The numbers of a vector: an array of numbers, or binary data of the subtype for vectors. False if the value is neither or has
/// another number of dimensions.
pub fn read(e: &El, dims: usize, out: &mut Vec<f64>) -> bool {
    out.clear();
    match e.t {
        // (a number takes seven bytes at least, and a document may have a million of other arrays there)
        ARRAY if e.v.len() < 7 * dims => return false,
        ARRAY if doubles(e.v, dims, out) => {}
        ARRAY => {
            out.clear();
            for x in e.items() {
                let n = match x.t {
                    DOUBLE => f64::from_bits(rd64(x.v)),
                    _ if x.is_num() => x.as_f64(),
                    _ => return false,
                };
                if out.len() == dims || !n.is_finite() {
                    return false;
                }
                out.push(n);
            }
        }
        // the length, the subtype 9, the kind of numbers and the padding, and then the numbers
        BIN if e.v.len() >= 7 && e.v[4] == 9 => {
            let (kind, padding, data) = (e.v[5], e.v[6] as usize, &e.v[7..]);
            match kind {
                0x27 if data.len() == dims * 4 => {
                    out.resize(dims, 0.0);
                    floats(data.as_chunks().0, out);
                }
                0x03 if data.len() == dims => out.extend(data.iter().map(|&b| b as i8 as f64)),
                0x10 if padding < 8 && (data.len() * 8).checked_sub(padding) == Some(dims) => out.extend((0..dims).map(|i| f64::from(data[i / 8] >> (7 - i % 8) & 1))),
                _ => return false,
            }
        }
        _ => return false,
    }
    out.len() == dims && finite(out)
}
/// The score of one vector for another.
#[cfg(test)]
pub fn score(a: &[f64], b: &[f64], similarity: Similarity) -> Option<f64> {
    Asked::new(a.to_vec(), similarity).score(b)
}
/// A vector that many others are compared with.
pub struct Asked {
    pub v: Vec<f64>,
    pub similarity: Similarity,
    /// The square of its length.
    square: f64,
    short: Vec<f32>,
}
impl Asked {
    pub fn new(v: Vec<f64>, similarity: Similarity) -> Asked {
        Asked { square: dot(&v, &v), short: v.iter().map(|x| *x as f32).collect(), v, similarity }
    }
    /// Is the score of this value surely below `floor`? Only asked of `float32`, and in half the digits: whatever could be lost by that is
    /// added, and when in doubt the answer is no.
    pub fn below(&self, e: &El, floor: f64) -> bool {
        if e.t != BIN || e.v.len() != 7 + 4 * self.short.len() || e.v[4] != 9 || e.v[5] != 0x27 || floor == f64::NEG_INFINITY {
            return false;
        }
        let b = e.v[7..].as_chunks().0;
        // each sum goes through no more steps than there are numbers, and each step loses at most one part in 2^24 of what there is
        let lost = (self.short.len() + 8) as f64 / (1 << 23) as f64;
        let (most, others) = match self.similarity {
            Similarity::Euclidean => {
                let (apart, square) = short_apart(&self.short, b);
                let least = (apart as f64 * (1.0 - lost)).sqrt() - (self.square.sqrt() + (square as f64).sqrt()) * 1e-6;
                (1.0 / (1.0 + least.max(0.0)), square)
            }
            Similarity::Dot => {
                let (dot, square) = short_dot(&self.short, b);
                ((1.0 + dot as f64 + lost * (self.square * square as f64 * (1.0 + lost)).sqrt()) / 2.0, square)
            }
            Similarity::Cosine => {
                let (dot, square) = short_dot(&self.short, b);
                if square < 1e-20 {
                    return false;
                }
                ((1.0 + dot as f64 / (self.square * square as f64).sqrt() + 2.0 * lost) / 2.0, square)
            }
        };
        // (not where a number is no number, or too large or small for this)
        most + 1e-12 < floor && most.is_finite() && others.is_finite() && self.square > 1e-20 && self.square < 1e30
    }
    /// The score as Atlas gives it, between 0 and 1 for vectors of length 1, higher for nearer. None: it has no direction.
    pub fn score(&self, b: &[f64]) -> Option<f64> {
        match self.similarity {
            Similarity::Euclidean => Some(1.0 / (1.0 + apart(&self.v, b).sqrt())),
            Similarity::Dot => {
                let sum = dot(&self.v, b);
                if sum.is_finite() && sum.abs() < MOST {
                    return Some((1.0 + sum) / 2.0);
                }
                // too large for a number on the way, if not at the end
                let ((a, m), (b, n)) = (scaled(&self.v), scaled(b));
                let sum = dot(&a, &b) * m * n;
                Some((1.0 + if sum.is_nan() { 0.0 } else { sum.clamp(-MOST, MOST) }) / 2.0)
            }
            Similarity::Cosine => {
                let square = dot(b, b);
                if !(self.square.is_normal() && square.is_normal()) {
                    let ((a, m), (b, n)) = (scaled(&self.v), scaled(b));
                    // now the largest number of each is 1
                    return if m == 0.0 || n == 0.0 { None } else { Asked::new(a, self.similarity).score(&b) };
                }
                (self.square > 0.0 && square > 0.0).then(|| (1.0 + dot(&self.v, b) / (self.square.sqrt() * square.sqrt())) / 2.0)
            }
        }
    }
}
/// No score is larger, so that the difference of two is still a number.
const MOST: f64 = f64::MAX / 4.0;
/// A vector with the direction of this one, and what makes its length 1, even if the squares of its numbers are none that a number can hold. None: it
/// has no direction.
pub fn direction(v: &[f64]) -> Option<(std::borrow::Cow<'_, [f64]>, f64)> {
    let square = dot(v, v);
    if square.is_normal() {
        return Some((v.into(), 1.0 / square.sqrt()));
    }
    let (v, most) = scaled(v);
    (most > 0.0 && most.is_finite()).then(|| {
        let by = 1.0 / dot(&v, &v).sqrt();
        (v.into(), by)
    })
}
/// A vector divided by its largest number, and that.
fn scaled(v: &[f64]) -> (Vec<f64>, f64) {
    let m = v.iter().fold(0.0, |m: f64, x| m.max(x.abs()));
    (v.iter().map(|x| if m == 0.0 { 0.0 } else { x / m }).collect(), m)
}
/// The query vector, checked.
pub fn query(e: &El, dims: usize, similarity: Similarity) -> Res<Vec<f64>> {
    let mut v = vec![];
    if !read(e, dims, &mut v) {
        return bad(format!("$vectorSearch: queryVector must be {dims} finite numbers, as the index has that many dimensions"));
    }
    if similarity == Similarity::Cosine && v.iter().all(|x| *x == 0.0) {
        return bad("$vectorSearch: a zero vector has no cosine similarity to anything");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores() {
        assert_eq!(score(&[1.0, 0.0], &[1.0, 0.0], Similarity::Cosine), Some(1.0));
        assert_eq!(score(&[1.0, 0.0], &[-1.0, 0.0], Similarity::Cosine), Some(0.0));
        assert_eq!(score(&[0.0, 0.0], &[3.0, 4.0], Similarity::Euclidean), Some(1.0 / 6.0));
        assert_eq!(score(&[1.0, 0.0], &[1.0, 0.0], Similarity::Dot), Some(1.0));
        assert_eq!(score(&[1e308, 1e308], &[1.0, 1.0], Similarity::Cosine).map(|s| (s * 1e9).round() / 1e9), Some(1.0));
        assert_eq!(score(&[5e-324, 0.0], &[1.0, 0.0], Similarity::Cosine), Some(1.0));
        assert!(score(&[1e308, 1e308], &[1e308, 1e308], Similarity::Dot).unwrap().is_finite());
        assert!(score(&[1e308, 1e308], &[1e308, -1e308], Similarity::Dot).unwrap().is_finite());
        assert_eq!(score(&[1e308], &[-1e308], Similarity::Euclidean), Some(0.0));
    }
    /// Arrays are read the same way whether they are as drivers write them or not, and so is binary data.
    #[test]
    fn reads() {
        for dims in [1, 9, 10, 11, 99, 100, 101, 1000, 1001, 8192] {
            let want: Vec<f64> = (0..dims).map(|i| i as f64 * 0.37 - 5.0).collect();
            let array = V::array(want.iter().map(|x| V::f64(*x)));
            let mut got = vec![];
            assert!(read(&array.el(), dims, &mut got) && got == want, "{dims}");
            assert!(doubles(&array.b, dims, &mut vec![]), "{dims}");
            assert!(!read(&array.el(), dims + 1, &mut got) && (dims == 1 || !read(&array.el(), dims - 1, &mut got)));
            // one whole number among them
            let mixed = V::array(want.iter().enumerate().map(|(i, x)| if i == dims / 2 { V::i64(7) } else { V::f64(*x) }));
            assert!(read(&mixed.el(), dims, &mut got) && got[dims / 2] == 7.0 && got.len() == dims);
            let odd = V::array(want.iter().enumerate().map(|(i, x)| V::f64(if i == dims - 1 { f64::NAN } else { *x })));
            assert!(!read(&odd.el(), dims, &mut got));
        }
        // names that are no numbers in order
        let d = doc(|o| ["0", "x", "2"].iter().for_each(|k| o.f64(k, 1.5)));
        let mut got = vec![];
        assert!(!doubles(&d, 3, &mut got) && read(&El { t: ARRAY, key: b"", v: &d }, 3, &mut got) && got == [1.5; 3]);
    }
    /// What is passed over as too far must be so.
    #[test]
    fn nothing_near_is_below() {
        let mut seed = 3u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.4
        };
        for similarity in [Similarity::Cosine, Similarity::Euclidean, Similarity::Dot] {
            for dims in [1, 7, 31, 33, 768, 3000] {
                let q = Asked::new((0..dims).map(|_| next()).collect(), similarity);
                let mut passed = 0;
                for n in 0..200 {
                    let by = [1e-3, 1.0, 50.0][n % 3];
                    let v: Vec<f32> = (0..dims).map(|_| (next() * by) as f32).collect();
                    let mut b = vec![0x27, 0];
                    v.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
                    let mut e = (b.len() as i32).to_le_bytes().to_vec();
                    e.push(9);
                    e.extend(b);
                    let e = El { t: BIN, key: b"", v: &e };
                    let mut w = vec![];
                    assert!(read(&e, dims, &mut w));
                    let s = q.score(&w).unwrap();
                    assert!(!q.below(&e, s) && !q.below(&e, f64::NEG_INFINITY), "{similarity:?} {dims}");
                    passed += q.below(&e, s + 0.01 * s.abs().max(0.1)) as usize;
                }
                assert!(passed > 150, "{similarity:?} {dims}: {passed}");
            }
        }
    }
    #[test]
    fn sums() {
        let (a, b): (Vec<f64>, Vec<f64>) = (0..100).map(|i| (i as f64, (i % 7) as f64)).unzip();
        for n in 0..100 {
            assert_eq!(dot(&a[..n], &b[..n]), a[..n].iter().zip(&b).map(|(x, y)| x * y).sum());
            assert_eq!(apart(&a[..n], &b[..n]), a[..n].iter().zip(&b).map(|(x, y)| (x - y) * (x - y)).sum());
        }
    }
}
