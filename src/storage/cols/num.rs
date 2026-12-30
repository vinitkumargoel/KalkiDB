//! The values of a column of numbers or dates.
use crate::types::bson::*;
use super::ZONE;

/// How the row of a column of numbers differs from the others. Those that are absent look like any other: `live` knows them.
pub(super) const PLAIN: u8 = 0;
pub(super) const NONE: u8 = 1;
pub(super) const NIL: u8 = 2;
pub(super) const SHORT: u8 = 3; // an int among doubles or longs
pub(super) const OTHER: u8 = 4;
pub(super) struct Num {
    /// The type of the plain ones.
    pub(super) t: u8,
    /// The bits of a double, or a whole number.
    pub(super) vals: Vec<u64>,
    pub(super) tags: Option<Vec<u8>>,
    /// The least and greatest of each zone. They may lie farther apart than the values do. NaN is not among them.
    pub(super) zones: Vec<(u64, u64)>,
}
impl Num {
    pub(super) fn new(t: u8) -> Num {
        Num { t, vals: vec![], tags: None, zones: vec![] }
    }
    pub(super) fn tag(&self, i: usize) -> u8 {
        self.tags.as_ref().map_or(PLAIN, |t| t[i])
    }
    pub(super) fn set_tag(&mut self, i: usize, tag: u8) {
        if tag != PLAIN && self.tags.is_none() {
            self.tags = Some(vec![PLAIN; self.vals.len()]);
        }
        if let Some(t) = &mut self.tags {
            t[i] = tag;
        }
    }
    pub(super) fn is_double(&self) -> bool {
        self.t == DOUBLE
    }
    pub(super) fn value(&self, i: usize) -> V<'static> {
        let (x, tag) = (self.vals[i], self.tag(i));
        match tag {
            NIL => V::null(),
            NONE | OTHER => V::missing(),
            SHORT if self.is_double() => V::i32(f64::from_bits(x) as i32),
            SHORT => V::i32(x as i32),
            _ => match self.t {
                DOUBLE => V::f64(f64::from_bits(x)),
                I32 => V::i32(x as i32),
                DATE => V::date(x as i64),
                _ => V::i64(x as i64),
            },
        }
    }
    /// Longs or doubles from here on, with the ints there are among them.
    fn widen(&mut self, t: u8, rows: usize) {
        for i in 0..rows {
            if t == DOUBLE {
                self.vals[i] = (self.vals[i] as i64 as f64).to_bits();
            }
            if self.tag(i) == PLAIN {
                self.set_tag(i, SHORT);
            }
        }
        if t == DOUBLE {
            self.zones.iter_mut().for_each(|z| *z = if z.0 as i64 <= z.1 as i64 { ((z.0 as i64 as f64).to_bits(), (z.1 as i64 as f64).to_bits()) } else { EMPTY_F });
        }
        self.t = t;
    }
    /// Notes a value in its zone.
    fn note(&mut self, i: usize, x: u64) {
        let empty = if self.is_double() { EMPTY_F } else { EMPTY_I };
        if self.zones.len() <= i / ZONE {
            self.zones.resize(i / ZONE + 1, empty);
        }
        let z = &mut self.zones[i / ZONE];
        if self.t == DOUBLE {
            let x = f64::from_bits(x);
            if x < f64::from_bits(z.0) {
                z.0 = x.to_bits();
            }
            if x > f64::from_bits(z.1) {
                z.1 = x.to_bits();
            }
        } else {
            *z = ((z.0 as i64).min(x as i64) as u64, (z.1 as i64).max(x as i64) as u64);
        }
    }
    pub(super) fn put(&mut self, i: usize, e: &El, rows: usize) {
        match (self.t, e.t) {
            (I32, DOUBLE | I64) => self.widen(e.t, rows),
            _ => {}
        }
        let (x, tag) = match (self.t, e.t) {
            (a, b) if a == b && a == I32 => (rd32(e.v) as i32 as i64 as u64, PLAIN),
            (a, b) if a == b => (rd64(e.v), PLAIN),
            (DOUBLE, I32) => ((rd32(e.v) as i32 as f64).to_bits(), SHORT),
            (I64, I32) => (rd32(e.v) as i32 as i64 as u64, SHORT),
            (_, MISSING) => (0, NONE),
            (_, NULL) => (0, NIL),
            _ => (0, OTHER),
        };
        self.vals[i] = x;
        self.set_tag(i, tag);
        if matches!(tag, PLAIN | SHORT) {
            self.note(i, x);
        }
    }
}
pub(super) const EMPTY_F: (u64, u64) = (0x7FF0_0000_0000_0000, 0xFFF0_0000_0000_0000); // infinity to minus infinity
pub(super) const EMPTY_I: (u64, u64) = (i64::MAX as u64, i64::MIN as u64);
