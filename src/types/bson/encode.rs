//! The encoding of values in the keys of indexes and sorts: `memcmp` orders it as `El::cmp` orders the values, and none is the start of
//! another.
use crate::types::collation;
use crate::types::dec::Dec;
use super::{BOOL, DATE, DEC, DOC, DOUBLE, El, I32, I64, MAXKEY, MINKEY, MISSING, NULL, OID, STR, class, iter, nul, rd32, rd64, scope};
use super::write::Write;

fn enc_bytes(p: &[u8], o: &mut Vec<u8>) {
    let mut rest = p;
    while let Some(i) = nul(rest) {
        o.extend_from_slice(&rest[..i]);
        o.extend_from_slice(&[0, 0xFF]);
        rest = &rest[i + 1..];
    }
    // the text and two zeros. Most are short, and a call to copy one would take longer than the copying.
    let n = rest.len();
    let mut b = [0; 18];
    if let (Some(x), Some(y), true) = (rest.first_chunk::<8>(), rest.last_chunk::<8>(), n <= 16) {
        b[..8].copy_from_slice(x);
        b[n - 8..n].copy_from_slice(y);
    } else if let (Some(x), Some(y), true) = (rest.first_chunk::<4>(), rest.last_chunk::<4>(), n <= 16) {
        b[..4].copy_from_slice(x);
        b[n - 4..n].copy_from_slice(y);
    } else {
        o.extend_from_slice(rest);
        o.extend_from_slice(&[0, 0]);
        return;
    }
    let at = o.len();
    o.extend_from_slice(&b);
    o.truncate(at + n + 2);
}
const TWO53: f64 = 9007199254740992.0;
fn enc_f64(d: f64, o: &mut Vec<u8>) {
    let b = if d.is_nan() {
        0
    } else {
        let b = (if d == 0.0 { 0.0 } else { d }).to_bits();
        if b >> 63 == 1 { !b } else { b | 1 << 63 }
    };
    o.extend_from_slice(&b.to_be_bytes());
}
/// The largest double at or below i, and what is left.
fn split_i64(i: i64) -> (f64, u16) {
    let mut d = i as f64;
    if d as i128 > i as i128 {
        d = d.next_down();
    }
    (d, (i as i128 - d as i128) as u16)
}

pub fn encode(e: &El, o: &mut Vec<u8>) {
    let c = class(e.t);
    // A missing field sorts and indexes as null.
    o.push(if e.t == MISSING { 5 } else { c });
    match c {
        10 => {
            // the largest double not above the number, for whole numbers a double cannot hold the distance to it, and
            // for decimals between two doubles their digits
            let (d, r, digits) = match e.t {
                I32 | I64 => {
                    let (d, r) = split_i64(e.as_i64().unwrap());
                    (d, r, None)
                }
                DEC => {
                    let x = Dec::read(e.v);
                    let (d, digits) = x.split();
                    match x.to_i64() {
                        Some((i, exact)) if d.abs() >= TWO53 && digits.is_some() => {
                            let i = if exact || i > 0 { i } else { i - 1 };
                            (d, (i as i128 - d as i128) as u16, if exact { None } else { digits })
                        }
                        _ => (d, 0, digits),
                    }
                }
                _ => (e.as_f64(), 0, None),
            };
            enc_f64(d, o);
            if d.abs() >= TWO53 {
                o.extend_from_slice(&r.to_be_bytes());
            }
            match digits {
                None => o.push(0),
                Some(x) => {
                    o.push(1);
                    o.extend_from_slice(&x);
                }
            }
        }
        15 if collation::current().is_some() => {
            // no zero bytes in there
            collation::current().unwrap().key(&e.text(), o);
            o.extend_from_slice(&[0, 0]);
        }
        15 | 60 => enc_bytes(e.str_bytes(), o),
        20 => {
            for x in iter(e.v) {
                o.push(class(x.t));
                enc_bytes(x.key, o);
                encode(&x, o);
            }
            o.push(0);
        }
        25 => {
            for x in iter(e.v) {
                encode(&x, o);
            }
            o.push(0);
        }
        30 => {
            o.extend_from_slice(&rd32(e.v).to_be_bytes());
            o.extend_from_slice(&e.v[4..]);
        }
        35 | 40 => o.extend_from_slice(e.v),
        45 => o.extend_from_slice(&((rd64(e.v) ^ 1 << 63).to_be_bytes())),
        47 => o.extend_from_slice(&rd64(e.v).to_be_bytes()),
        50 | 55 => enc_bytes(e.v, o),
        65 => {
            if let Some((code, scope)) = scope(e.v) {
                enc_bytes(&code[4..code.len() - 1], o);
                collation::under(None, || encode(&El { t: DOC, key: b"", v: scope }, o));
            }
        }
        _ => {}
    }
}
/// Encodes one index field; descending fields are stored inverted.
pub fn encode_dir(e: &El, desc: bool, o: &mut Vec<u8>) {
    let at = o.len();
    encode(e, o);
    if desc {
        o[at..].iter_mut().for_each(|b| *b = !*b);
    }
}

/// Eight bytes of a key.
#[inline]
fn key8(p: &[u8], at: usize, desc: bool) -> Option<u64> {
    let b = u64::from_be_bytes(p.get(at..at + 8)?.try_into().unwrap());
    Some(if desc { !b } else { b })
}
/// How long the string at the start of p is in there, without the two zeros at its end.
#[inline]
fn key_text(p: &[u8], desc: bool) -> Option<usize> {
    let zero = if desc { 255 } else { 0 };
    let mut i = 0;
    loop {
        i += p[i..].iter().position(|b| *b == zero)?;
        if *p.get(i + 1)? == zero {
            return Some(i);
        }
        i += 2;
    }
}
/// The length of one encoded scalar, or None for those that decode() cannot rebuild.
#[inline]
pub fn encoded_len(p: &[u8], desc: bool) -> Option<usize> {
    let at = |i: usize| p.get(i).map(|&b| if desc { !b } else { b });
    Some(match at(0)? {
        1 | 5 | 127 => 1,
        10 => {
            let b = key8(p, 1, desc)?;
            // the numbers from 2^53 on, of either sign
            let n = if b != 0 && (if b >> 63 == 1 { b & !(1 << 63) } else { !b & !(1 << 63) }) >= TWO53.to_bits() { 12 } else { 10 };
            if at(n - 1)? != 0 {
                return None;
            }
            n
        }
        15 => key_text(&p[1..], desc)? + 3,
        35 => 13,
        40 => 2,
        45 => 9,
        _ => return None,
    })
}
/// Reads one encoded scalar back. `num` is the BSON type numbers had. Returns the bytes used, or None for
/// values that cannot be rebuilt (documents, arrays, regexes...).
#[inline]
pub fn decode(p: &[u8], desc: bool, num: u8, key: &[u8], o: &mut Vec<u8>) -> Option<usize> {
    let at = |i: usize| p.get(i).map(|&b| if desc { !b } else { b });
    let n = match at(0)? {
        1 => {
            o.raw(MINKEY, key, &[]);
            1
        }
        5 => {
            o.raw(NULL, key, &[]);
            1
        }
        10 => {
            let b = key8(p, 1, desc)?;
            let d = if b == 0 { f64::NAN } else { f64::from_bits(if b >> 63 == 1 { b & !(1 << 63) } else { !b }) };
            let big = d.abs() >= TWO53;
            let r = if big { u16::from_be_bytes([at(9)?, at(10)?]) } else { 0 };
            match num {
                I32 => o.raw(I32, key, &(d as i32).to_le_bytes()),
                // d is the largest double not above the number, so what is added to it cannot take it past the last one
                I64 => o.raw(I64, key, &(d as i64).wrapping_add(r as i64).to_le_bytes()),
                DOUBLE => o.raw(DOUBLE, key, &d.to_le_bytes()),
                _ => return None,
            }
            if big { 12 } else { 10 }
        }
        15 => {
            let n = key_text(&p[1..], desc)?;
            o.raw(STR, key, &[0; 4]);
            let from = o.len();
            if !desc && nul(&p[1..=n]).is_none() {
                o.extend_from_slice(&p[1..=n]);
            } else {
                let mut i = 1;
                while i <= n {
                    let b = at(i)?;
                    o.push(b);
                    i += 1 + (b == 0) as usize;
                }
            }
            o.push(0);
            let len = (o.len() - from) as u32;
            o[from - 4..from].copy_from_slice(&len.to_le_bytes());
            n + 3
        }
        35 => {
            let mut id: [u8; 12] = p.get(1..13)?.try_into().unwrap();
            if desc {
                id.iter_mut().for_each(|b| *b = !*b);
            }
            o.raw(OID, key, &id);
            13
        }
        40 => {
            o.raw(BOOL, key, &[at(1)?]);
            2
        }
        45 => {
            o.raw(DATE, key, &(key8(p, 1, desc)? ^ 1 << 63).to_le_bytes());
            9
        }
        127 => {
            o.raw(MAXKEY, key, &[]);
            1
        }
        _ => return None,
    };
    Some(n)
}
