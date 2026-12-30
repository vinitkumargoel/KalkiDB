//! Looks for equal values and for those in a range, 64 at a time: one bit for each.
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn can() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}
/// Asks each value.
#[inline(always)]
fn each<T: Copy>(v: &[T; 64], is: impl Fn(T) -> bool) -> u64 {
    v.iter().enumerate().fold(0, |m, (i, x)| m | (is(*x) as u64) << i)
}
/// The 32 bytes at i times 32.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn load<T>(v: &[T; 64], i: usize) -> __m256i {
    assert!((i + 1) * 32 <= size_of_val(v));
    // SAFETY: they are there, see above, and need not be aligned.
    unsafe { _mm256_loadu_si256(v.as_ptr().cast::<__m256i>().add(i)) }
}
/// Looks for several values at once.
pub fn eq8<const N: usize>(v: &[u8; 64], want: [u8; N]) -> [u64; N] {
    #[cfg(target_arch = "x86_64")]
    if can() {
        #[target_feature(enable = "avx2")]
        fn fast<const N: usize>(v: &[u8; 64], want: [u8; N]) -> [u64; N] {
            let (a, b) = (load(v, 0), load(v, 1));
            want.map(|x| {
                let w = _mm256_set1_epi8(x as i8);
                let half = |v| _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, w)) as u32 as u64;
                half(a) | half(b) << 32
            })
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, want) };
    }
    want.map(|w| each(v, |x| x == w))
}
pub fn eq16(v: &[u16; 64], want: u16) -> u64 {
    #[cfg(target_arch = "x86_64")]
    if can() {
        #[target_feature(enable = "avx2")]
        fn fast(v: &[u16; 64], want: u16) -> u64 {
            let w = _mm256_set1_epi16(want as i16);
            let half = |i| {
                let (a, b) = (_mm256_cmpeq_epi16(load(v, i), w), _mm256_cmpeq_epi16(load(v, i + 1), w));
                // packing goes by halves of 16 bytes
                _mm256_movemask_epi8(_mm256_permute4x64_epi64(_mm256_packs_epi16(a, b), 0b11_01_10_00)) as u32 as u64
            };
            half(0) | half(2) << 32
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, want) };
    }
    each(v, |x| x == want)
}
/// Those whose bit is set, of numbers below 256.
pub fn among(v: &[u16; 64], bits: &[u8; 32]) -> u64 {
    #[cfg(target_arch = "x86_64")]
    if can() {
        #[target_feature(enable = "avx2")]
        fn fast(v: &[u16; 64], bits: &[u8; 32]) -> u64 {
            let half = |i: usize| {
                let (lo, hi) = (u128::from_le_bytes(bits[..16].try_into().unwrap()), u128::from_le_bytes(bits[16..].try_into().unwrap()));
                let both = |x: u128| _mm256_set_epi64x((x >> 64) as i64, x as i64, (x >> 64) as i64, x as i64);
                // the upper five bits of a number say which byte, the lower three which bit of it
                let c = _mm256_permute4x64_epi64(_mm256_packus_epi16(load(v, i), load(v, i + 1)), 0b11_01_10_00);
                let byte = _mm256_and_si256(_mm256_srli_epi16(c, 3), _mm256_set1_epi8(31));
                let second = _mm256_cmpgt_epi8(byte, _mm256_set1_epi8(15));
                let have = _mm256_blendv_epi8(_mm256_shuffle_epi8(both(lo), byte), _mm256_shuffle_epi8(both(hi), byte), second);
                let bit = _mm256_shuffle_epi8(_mm256_set1_epi64x(0x8040_2010_0804_0201_u64 as i64), _mm256_and_si256(c, _mm256_set1_epi8(7)));
                _mm256_movemask_epi8(_mm256_cmpeq_epi8(_mm256_and_si256(have, bit), bit)) as u32 as u64
            };
            half(0) | half(2) << 32
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, bits) };
    }
    each(v, |x| bits[x as usize / 8] >> (x % 8) & 1 != 0)
}
/// Adds a bit for each value that is equal, for so many times 64 of them.
pub fn eq32(v: &[u32], want: u32, out: &mut [u64]) {
    assert!(v.len() == out.len() * 64);
    #[cfg(target_arch = "x86_64")]
    if can() {
        #[target_feature(enable = "avx2")]
        fn fast(v: &[u32], want: u32, out: &mut [u64]) {
            let w = _mm256_set1_epi32(want as i32);
            for (v, o) in v.as_chunks::<64>().0.iter().zip(out) {
                *o |= (0..8).fold(0, |m, i| m | (_mm256_movemask_ps(_mm256_castsi256_ps(_mm256_cmpeq_epi32(load(v, i), w))) as u64) << (8 * i));
            }
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, want, out) };
    }
    v.as_chunks::<64>().0.iter().zip(out).for_each(|(v, o)| *o |= each(v, |x| x == want));
}
/// Whole numbers from lo to hi, for so many times 64 values.
pub fn whole(v: &[u64], lo: i64, hi: i64, out: &mut [u64]) {
    assert!(v.len() == out.len() * 64);
    if lo > hi {
        return out.fill(0);
    }
    #[cfg(target_arch = "x86_64")]
    if can() {
        #[target_feature(enable = "avx2")]
        fn fast(v: &[u64], lo: i64, hi: i64, out: &mut [u64]) {
            // One comparison does for both ends: counted from lo without a sign, what lies below it is larger than all that is in
            // the range. The instruction compares with a sign, so both sides are moved by half of all numbers.
            let (from, most) = (_mm256_set1_epi64x(lo ^ i64::MIN), _mm256_set1_epi64x(hi.wrapping_sub(lo) ^ i64::MIN));
            for (v, o) in v.as_chunks::<64>().0.iter().zip(out) {
                *o = !(0..16).fold(0, |m, i| {
                    let above = _mm256_cmpgt_epi64(_mm256_sub_epi64(load(v, i), from), most);
                    m | (_mm256_movemask_pd(_mm256_castsi256_pd(above)) as u64) << (4 * i)
                });
            }
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, lo, hi, out) };
    }
    v.as_chunks::<64>().0.iter().zip(out).for_each(|(v, o)| *o = each(v, |x| (lo..=hi).contains(&(x as i64))));
}
/// The same for doubles, given as their bits. NaN is never among them.
pub fn real(v: &[u64], lo: f64, hi: f64, out: &mut [u64]) {
    assert!(v.len() == out.len() * 64);
    #[cfg(target_arch = "x86_64")]
    if can() {
        #[target_feature(enable = "avx2")]
        fn fast(v: &[u64], lo: f64, hi: f64, out: &mut [u64]) {
            let (lo, hi) = (_mm256_set1_pd(lo), _mm256_set1_pd(hi));
            for (v, o) in v.as_chunks::<64>().0.iter().zip(out) {
                *o = (0..16).fold(0, |m, i| {
                    let x = _mm256_castsi256_pd(load(v, i));
                    let is = _mm256_and_pd(_mm256_cmp_pd::<_CMP_GE_OQ>(x, lo), _mm256_cmp_pd::<_CMP_LE_OQ>(x, hi));
                    m | (_mm256_movemask_pd(is) as u64) << (4 * i)
                });
            }
        }
        // SAFETY: the processor has these instructions.
        return unsafe { fast(v, lo, hi, out) };
    }
    v.as_chunks::<64>().0.iter().zip(out).for_each(|(v, o)| *o = each(v, |x| (lo..=hi).contains(&f64::from_bits(x))));
}
