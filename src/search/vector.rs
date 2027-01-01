//! Compares vectors. Every document with a vector is compared with the query, so what comes out are the nearest ones, not nearly so.
use crate::base::err::*;
use crate::search::def::Similarity;
use crate::types::bson::*;

/// The numbers of a vector: an array of numbers, or binary data of the subtype for vectors. False if the value is neither or has
/// another number of dimensions.
pub fn read(e: &El, dims: usize, out: &mut Vec<f64>) -> bool {
    out.clear();
    match e.t {
        ARRAY => {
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
                0x27 if data.len() == dims * 4 => out.extend(data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()) as f64)),
                0x03 if data.len() == dims => out.extend(data.iter().map(|&b| b as i8 as f64)),
                0x10 if padding < 8 && (data.len() * 8).checked_sub(padding) == Some(dims) => out.extend((0..dims).map(|i| f64::from(data[i / 8] >> (7 - i % 8) & 1))),
                _ => return false,
            }
        }
        _ => return false,
    }
    out.len() == dims && out.iter().all(|x| x.is_finite())
}
/// The score as Atlas gives it, between 0 and 1 for vectors of length 1, higher for nearer. None: it has no direction.
pub fn score(a: &[f64], b: &[f64], similarity: Similarity) -> Option<f64> {
    match similarity {
        Similarity::Euclidean => Some(1.0 / (1.0 + a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>().sqrt())),
        Similarity::Dot => {
            let dot = a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
            if dot.is_finite() && dot.abs() < MOST {
                return Some((1.0 + dot) / 2.0);
            }
            // too large for a number on the way, if not at the end
            let ((a, m), (b, n)) = (scaled(a), scaled(b));
            let dot = a.iter().zip(&b).map(|(x, y)| x * y).sum::<f64>() * m * n;
            Some((1.0 + if dot.is_nan() { 0.0 } else { dot.clamp(-MOST, MOST) }) / 2.0)
        }
        Similarity::Cosine => {
            let (mut dot, mut aa, mut bb) = (0.0, 0.0, 0.0);
            for (x, y) in a.iter().zip(b) {
                dot += x * y;
                aa += x * x;
                bb += y * y;
            }
            if !(aa.is_normal() && bb.is_normal()) {
                let ((a, m), (b, n)) = (scaled(a), scaled(b));
                // now the largest number of each is 1
                return if m == 0.0 || n == 0.0 { None } else { score(&a, &b, similarity) };
            }
            (aa > 0.0 && bb > 0.0).then(|| (1.0 + dot / (aa.sqrt() * bb.sqrt())) / 2.0)
        }
    }
}
/// No score is larger, so that the difference of two is still a number.
const MOST: f64 = f64::MAX / 4.0;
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
}
