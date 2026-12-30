//! Makes a column of values.
use super::word::{fits, pack};
use super::{BITS, SCALES, fold, number, steady};
use crate::types::bson::{BIN, DOUBLE, El, OID, STR, CODE, DEC};

/// The column of a field in `n` documents, of which these have it. The numbers tell which, and grow.
pub fn write(n: usize, vals: &[(usize, El)]) -> Vec<u8> {
    let mut o = vec![];
    let mut last: Option<El> = None;
    let mut scale = BITS;
    // what comes after `last`, by how much each differs
    let mut diffs: Vec<Option<u128>> = vec![];
    let (mut step, mut fresh) = (0, true);
    let mut next = 0;
    for (i, (at, v)) in vals.iter().enumerate() {
        diffs.extend((next..*at).map(|_| None));
        next = at + 1;
        if let Some(l) = &last {
            if let Some(d) = diff(l, v, scale, step).filter(|d| fits(*d)) {
                diffs.push(Some(d));
                if steady(v.t) {
                    step = change(l, v, scale).unwrap_or(0);
                }
                last = Some(*v);
                continue;
            }
        }
        put(&mut o, &mut diffs, scale, fresh);
        // the next few numbers may do with another scale
        if let Some(l) = last.filter(|l| l.t == DOUBLE && v.t == DOUBLE) {
            let new = best(&l, &vals[i..]);
            if let Some(d) = diff(&l, v, new, 0).filter(|d| new != scale && fits(*d)) {
                (scale, fresh) = (new, false);
                diffs.push(Some(d));
                last = Some(*v);
                continue;
            }
        }
        o.push(v.t);
        o.push(0);
        o.extend_from_slice(v.v);
        scale = if v.t == DOUBLE { best(v, &vals[i + 1..]) } else { BITS };
        (last, step, fresh) = (Some(*v), 0, true);
    }
    diffs.extend((next..n).map(|_| None));
    put(&mut o, &mut diffs, scale, fresh);
    o.push(0);
    o
}
fn put(o: &mut Vec<u8>, diffs: &mut Vec<Option<u128>>, scale: u8, fresh: bool) {
    let (mut at, mut n) = (0, 16);
    pack(diffs, fresh, |w| {
        if n == 16 {
            (at, n) = (o.len(), 0);
            o.push(0);
        }
        o[at] = scale << 4 | n;
        o.extend_from_slice(&w.to_le_bytes());
        n += 1;
    });
    diffs.clear();
}
/// By how much `v` is more than `l`, if that can be told with a number.
fn change(l: &El, v: &El, scale: u8) -> Option<i128> {
    let alike = l.t == v.t && match v.t {
        OID => l.v[4..9] == v.v[4..9],
        BIN => l.v[..5] == v.v[..5],
        _ => true,
    };
    if !alike {
        return None;
    }
    let (a, b) = (number(l, scale)?, number(v, scale)?);
    Some(if wide(v.t) { b.wrapping_sub(a) } else { (b as i64).wrapping_sub(a as i64) as i128 })
}
fn diff(l: &El, v: &El, scale: u8, step: i128) -> Option<u128> {
    if !steady(v.t) && l.t == v.t && l.v == v.v {
        return Some(0);
    }
    let d = change(l, v, scale)?;
    if wide(v.t) { Some(fold(d)) } else { Some(fold((d as i64).wrapping_sub(step as i64) as i128) as u64 as u128) }
}
fn wide(t: u8) -> bool {
    matches!(t, DEC | STR | CODE | BIN)
}
/// The scale that goes furthest from `v` on. The smaller ones come first.
fn best(v: &El, next: &[(usize, El)]) -> u8 {
    let far = |s: u8| {
        if number(v, s).is_none() { 0 } else { 1 + next.iter().take_while(|(_, n)| n.t == DOUBLE && number(n, s).is_some()).count() }
    };
    let (mut most, mut scale) = (0, BITS);
    for (s, _) in &SCALES[..SCALES.len() - 1] {
        let n = far(*s);
        if n > most {
            (most, scale) = (n, *s);
        }
    }
    // for a single number a scale is not worth it
    if most > 1 { scale } else { BITS }
}
