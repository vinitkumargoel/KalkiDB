//! Reads vectors out of documents and compares them. In what order documents are compared, and which need not be, is up to
//! storage/vectors.rs and pipeline/stages/search/nearest.rs.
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
wide! {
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
}
impl Asked {
    pub fn new(v: Vec<f64>, similarity: Similarity) -> Asked {
        Asked { square: dot(&v, &v), v, similarity }
    }
    /// The score as Atlas gives it, between 0 and 1 for vectors of length 1, higher for nearer. None: it has no direction.
    pub fn score(&self, b: &[f64]) -> Option<f64> {
        match self.similarity {
            Similarity::Euclidean => Some(1.0 / (1.0 + apart(&self.v, b).sqrt())),
            Similarity::Dot => Some((1.0 + dot(&self.v, b)) / 2.0),
            Similarity::Cosine => {
                let square = dot(b, b);
                (self.square > 0.0 && square > 0.0).then(|| (1.0 + dot(&self.v, b) / (self.square.sqrt() * square.sqrt())) / 2.0)
            }
        }
    }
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
    #[test]
    fn sums() {
        let (a, b): (Vec<f64>, Vec<f64>) = (0..100).map(|i| (i as f64, (i % 7) as f64)).unzip();
        for n in 0..100 {
            assert_eq!(dot(&a[..n], &b[..n]), a[..n].iter().zip(&b).map(|(x, y)| x * y).sum());
            assert_eq!(apart(&a[..n], &b[..n]), a[..n].iter().zip(&b).map(|(x, y)| (x - y) * (x - y)).sum());
        }
    }
}
