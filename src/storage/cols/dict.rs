//! The values of a column with few different ones, each kept once and numbered.
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering::*};
use super::{LONG, MOST, ROOM};
use super::column::hash32;

/// Numbers that stand for values begin with those for rows without a document and rows of which only the document can tell.
pub(super) const ABSENT: u16 = 0;
pub(super) const ODD: u16 = 1;
pub(super) const FIRST: usize = 2;
#[derive(Default)]
pub(super) struct Dict {
    /// Another one whenever a number may stand for another value than before, which new values do not do.
    pub(super) id: u64,
    pub(super) codes: Vec<u16>,
    pub(super) vals: Vec<(u8, Box<[u8]>)>,
    pub(super) find: HashMap<u64, u16, std::hash::BuildHasherDefault<crate::base::hash::Hash64>>,
    pub(super) bytes: usize,
    /// Short values met lately and their numbers, which spares most rows a search in `find`.
    pub(super) lately: Vec<(u128, u16)>,
    /// Worked out when it is asked for, and brought up to date after new values.
    order: Mutex<Arc<Order>>,
}
/// How many values of a dictionary have a place among those met lately.
const LATELY: usize = 256;
/// A value of up to 15 bytes with its type as one number, another one for each. Not for types whose bytes don't tell how many there are.
#[inline]
fn short(e: &El) -> Option<u128> {
    let v = e.v;
    let x = match v.len() {
        8 => rd64(v) as u128,
        4 => rd32(v) as u128,
        0 => 0,
        // two parts that overlap
        9..=15 => rd64(v) as u128 | (rd64(&v[v.len() - 8..]) as u128) << (8 * (v.len() - 8)),
        5..=7 => rd32(v) as u128 | (rd32(&v[v.len() - 4..]) as u128) << (8 * (v.len() - 4)),
        1 => v[0] as u128,
        _ => return None,
    };
    (e.t != REGEX).then_some(x | (e.t as u128) << 120)
}
/// The places of a column's different values in the order of a sort.
#[derive(Default)]
pub struct Order {
    /// The numbers of the values in this order, without those that count as null.
    by: Vec<u16>,
    /// The least is 1, and what sorts as null does has 0. Equal ones have the same.
    pub of: Vec<u32>,
    /// Some look different, but are equal, as 1 and 1.0.
    pub(super) equals: bool,
    /// Some come before null, or are arrays, which sort by their items.
    pub(super) odd: bool,
}
fn mixed(x: u128) -> usize {
    ((x as u64 ^ ((x >> 64) as u64).rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize
}
impl Dict {
    pub(super) fn new() -> Dict {
        static IDS: AtomicU64 = AtomicU64::new(1);
        Dict { id: IDS.fetch_add(1, Relaxed), vals: vec![(MISSING, Box::default()); FIRST], ..Dict::default() }
    }
    pub(super) fn el(&self, c: u16) -> El<'_> {
        let (t, v) = &self.vals[c as usize];
        El { t: *t, key: b"", v }
    }
    /// The number of a value, and whether it is a new one. None: there are too many different ones.
    pub(super) fn code(&mut self, e: &El) -> Option<(u16, bool)> {
        let Some(x) = short(e) else { return self.search(e) };
        let at = mixed(x) % LATELY;
        if let Some((y, c)) = self.lately.get(at)
            && *y == x
            && *c >= FIRST as u16
        {
            return Some((*c, false));
        }
        let r = self.search(e);
        if let Some((c, _)) = r {
            self.lately.resize(LATELY, (0, ABSENT));
            self.lately[at] = (x, c);
        }
        r
    }
    fn search(&mut self, e: &El) -> Option<(u16, bool)> {
        if e.v.len() > LONG {
            return Some((ODD, false));
        }
        let h = hash_secret(e.t as u64, e.v);
        if let Some(&c) = self.find.get(&h) {
            let (t, v) = &self.vals[c as usize];
            // two values with one hash are next to impossible, but must not be taken for one
            return Some((if *t == e.t && **v == *e.v { c } else { ODD }, false));
        }
        if self.vals.len() >= MOST || self.bytes > ROOM {
            return None;
        }
        let c = self.vals.len() as u16;
        self.vals.push((e.t, e.v.into()));
        self.find.insert(h, c);
        self.bytes += e.v.len() + 48;
        Some((c, true))
    }
    pub(super) fn order(&self) -> Arc<Order> {
        let mut now = self.order.lock().unwrap();
        let (n, old) = (self.vals.len(), &**now);
        let had = old.of.len().max(FIRST);
        if had < n || old.of.is_empty() {
            let el = |c: u16| self.el(c);
            let mut new: Vec<u16> = (had..n).map(|c| c as u16).filter(|c| !el(*c).is_nullish()).collect();
            new.sort_by(|a, b| el(*a).cmp(&el(*b)));
            // each goes behind the last of those before that is not greater
            let (mut by, mut from) = (Vec::with_capacity(old.by.len() + new.len()), 0);
            for c in &new {
                let to = from + old.by[from..].partition_point(|x| el(*x).cmp(&el(*c)).is_le());
                by.extend_from_slice(&old.by[from..to]);
                by.push(*c);
                from = to;
            }
            by.extend_from_slice(&old.by[from..]);
            let (mut of, mut equals) = (vec![0; n], old.equals);
            for (k, c) in by.iter().enumerate() {
                let same = k > 0 && {
                    let (a, b) = (by[k - 1] as usize, *c as usize);
                    if a < had && b < had { old.of[a] == old.of[b] } else { el(by[k - 1]).cmp(&el(*c)).is_eq() }
                };
                equals |= same;
                of[*c as usize] = if same { of[by[k - 1] as usize] } else { k as u32 + 1 };
            }
            let odd = old.odd || self.vals[had..].iter().any(|v| matches!(v.0, ARRAY | MINKEY | UNDEF));
            *now = Arc::new(Order { by, of, equals, odd });
        }
        now.clone()
    }
    /// What a column of hashes has in the place of the numbers.
    pub(super) fn hashes(&self) -> Vec<u32> {
        let to: Vec<u32> = (0..self.vals.len()).map(|c| if c < FIRST { c as u32 } else { hash32(&self.el(c as u16)) }).collect();
        self.codes.iter().map(|c| to[*c as usize]).collect()
    }
    /// Drops the values that no row has any more.
    pub(super) fn compact(&mut self) {
        let mut to = vec![0; self.vals.len()];
        self.codes.iter().for_each(|c| to[*c as usize] = 1);
        let old = std::mem::replace(self, Dict::new());
        self.codes = old.codes;
        for (i, (t, v)) in old.vals.into_iter().enumerate() {
            to[i] = if i < FIRST {
                i as u16
            } else if to[i] == 1 {
                self.code(&El { t, key: b"", v: &v }).map_or(ODD, |c| c.0)
            } else {
                ABSENT
            };
        }
        self.codes.iter_mut().for_each(|c| *c = to[*c as usize]);
    }
}
