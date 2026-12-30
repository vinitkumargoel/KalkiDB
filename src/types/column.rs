//! Columns: many values of one field in little space, as the buckets of a time series have them (binary data of subtype 7).
//! Each value is there as it is, or as what it differs by from the one before, in words of 64 bits that hold as many as fit.
mod read;
mod word;
mod write;
pub use read::{Room, Values, read};
pub use write::write;

use super::bson::{BIN, BOOL, CODE, DATE, DEC, DOUBLE, El, I32, I64, OID, STR, TS, rd32, rd64};

/// What a number with decimals is multiplied by to make it whole, by the first half of the byte in front of its words. In the
/// first one its bits are taken for a whole number instead.
const SCALES: [(u8, f64); 6] = [(0x9, 1.0), (0xA, 10.0), (0xB, 100.0), (0xC, 10_000.0), (0xD, 100_000_000.0), (BITS, 0.0)];
const BITS: u8 = 0x8;

/// A document taken apart follows, with arrays left whole.
const APART: u8 = 0xF0;
/// The same, with arrays taken apart too.
const APART_ALL: u8 = 0xF1;
/// An array taken apart.
const APART_ARRAY: u8 = 0xF2;

/// Differences of a kind that mostly stay the same are themselves told by how they differ.
fn steady(t: u8) -> bool {
    matches!(t, DATE | TS | OID)
}
/// A value as a whole number, from which another of its type differs by little. None: it has to be there as it is.
fn number(e: &El, scale: u8) -> Option<i128> {
    Some(match e.t {
        DOUBLE => scaled(f64::from_bits(rd64(e.v)), scale)? as i128,
        I32 => rd32(e.v) as i32 as i128,
        I64 | DATE | TS => rd64(e.v) as i64 as i128,
        BOOL => e.v[0] as i128,
        // what changes most comes last; the bytes in the middle are the same for all
        OID => i64::from_le_bytes([e.v[11], e.v[3], e.v[10], e.v[2], e.v[9], e.v[1], e.v[0], 0]) as i128,
        DEC => i128::from_le_bytes(e.v.try_into().ok()?),
        STR | CODE => {
            let s = &e.v[4..e.v.len() - 1];
            if s.len() > 16 || s.first() == Some(&0) {
                return None;
            }
            s.iter().fold(0u128, |n, b| n << 8 | *b as u128) as i128
        }
        BIN if e.v[4] != 2 && e.v.len() <= 5 + 16 => {
            let mut b = [0; 16];
            b[..e.v.len() - 5].copy_from_slice(&e.v[5..]);
            i128::from_le_bytes(b)
        }
        _ => return None,
    })
}
fn scaled(x: f64, scale: u8) -> Option<i64> {
    let by = SCALES.iter().find(|s| s.0 == scale)?.1;
    if scale == BITS {
        return Some(x.to_bits() as i64);
    }
    let n = x * by;
    // false for NaN too
    if !(n.abs() < (1u64 << 53) as f64) {
        return None;
    }
    let n = n.round() as i64;
    (unscaled(n, scale).to_bits() == x.to_bits()).then_some(n)
}
fn unscaled(n: i64, scale: u8) -> f64 {
    if scale == BITS { f64::from_bits(n as u64) } else { n as f64 / SCALES.iter().find(|s| s.0 == scale).map_or(1.0, |s| s.1) }
}
/// Small numbers below and above zero become small ones without a sign.
fn fold(n: i128) -> u128 {
    (n << 1 ^ n >> 127) as u128
}
fn unfold(n: u128) -> i128 {
    (n >> 1) as i128 ^ -((n & 1) as i128)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::bson::{ARRAY, DOC, V, doc};

    fn there_and_back(vals: &[Option<V>]) -> usize {
        let col = write(vals.len(), &vals.iter().enumerate().filter_map(|(i, v)| Some((i, v.as_ref()?.el()))).collect::<Vec<_>>());
        let back = read(&col, &mut Room { count: usize::MAX, left: 1 << 30 }).unwrap();
        assert_eq!(back.len(), vals.len());
        for (i, v) in vals.iter().enumerate() {
            assert_eq!(back.get(i).map(|e| (e.t, e.v.to_vec())), v.as_ref().map(|v| (v.el().t, v.el().v.to_vec())), "value {i}");
        }
        col.len()
    }
    #[test]
    fn values_come_back() {
        let mut seed = 7u64;
        let mut any = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for round in 0..3000 {
            let (kind, holes, wide) = (any(12), any(3), any(30));
            let wide = 1 + any(2 << wide);
            let vals: Vec<Option<V>> = (0..any(700))
                .map(|i| {
                    if holes > 0 && any(1 + holes * 4) == 0 {
                        return None;
                    }
                    let n = any(wide) as i64 - wide as i64 / 2;
                    Some(match if kind == 11 { any(11) } else { kind } {
                        0 => V::i32(n as i32),
                        1 => V::i64(n.wrapping_mul(1 << any(62))),
                        2 => V::f64(n as f64 / 100.0),
                        3 => V::f64(f64::from_bits((n as u64).wrapping_mul(0x9E3779B97F4A7C15))),
                        4 => V::date(1_700_000_000_000 + i as i64 * 1000 + n % 3),
                        5 => V::bool(n % 2 == 0),
                        6 => V::str(&"abcdefghijklmnopqrstuvwxyz"[..(n.unsigned_abs() % 20) as usize]),
                        7 => V::new(OID, &[n as u8, 2, 3, 4, 5, 6, 7, 8, (round % 2) as u8, 0, i as u8, n as u8]),
                        8 => V::new(BIN, &crate::types::bson::binary((n % 3) as u8, &[n as u8; 20][..(n.unsigned_abs() % 20) as usize])),
                        9 => V::new(DEC, &(n as i128 * 77 << any(100)).to_le_bytes()),
                        _ => V::new(if n % 5 == 0 { DOC } else { ARRAY }, &doc(|_| ())),
                    })
                })
                .collect();
            there_and_back(&vals);
        }
    }
    #[test]
    fn steady_values_take_little() {
        let many = |f: fn(i64) -> V<'static>| there_and_back(&(0..1000).map(|i| Some(f(i))).collect::<Vec<_>>());
        assert!(many(|i| V::date(1_700_000_000_000 + i * 1000)) < 80);
        assert!(many(|_| V::str("a text that is too long to be a number")) < 90);
        assert!(many(|i| V::f64(20.0 + (i % 7) as f64 / 10.0)) < 900);
        assert!(there_and_back(&(0..1000).map(|_| None).collect::<Vec<_>>()) < 80);
    }
    #[test]
    fn what_is_no_column_is_refused() {
        for bad in [&b""[..], b"\x80", b"\x10\0\x01\0\0", b"\xF1\x05\0\0\0\0\0\0", b"\x80\x10\0\0\0\0\0\0\0\0"] {
            assert!(read(bad, &mut Room { count: usize::MAX, left: 1 << 20 }).is_none(), "{bad:?}");
        }
        // little that would become much
        let long = V::str(&"x".repeat(100_000));
        let one = doc(|o| crate::types::bson::Write::el(o, &El { key: b"a", ..long.el() }));
        let mut col = vec![APART_ALL];
        col.extend(&one);
        col.push(0x80);
        col.extend(&0xFFu64.to_le_bytes());
        col.extend(&[0, 0]);
        assert!(read(&col, &mut Room { count: usize::MAX, left: 1 << 20 }).is_none());
    }
}
