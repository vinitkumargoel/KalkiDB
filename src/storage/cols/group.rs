//! What the columns give to those that group.
use crate::types::bson::*;
use std::sync::Arc;
use super::beside::{At, Wide};
use super::table::Store;
use super::column::{Body, Column};
use super::dict::{Dict, Order};
use super::lists::{List, in_list};
use super::num::{EMPTY_F, EMPTY_I, Num, PLAIN};

/// The dates of a field, in milliseconds.
pub enum Moments<'a> {
    /// One for each row, and whether it has another value: anything but zero is none.
    Rows(&'a [u64], Option<&'a [u8]>),
    Codes(&'a [u16], Vec<Option<i64>>),
}
/// Is a date so near that the difference of two such can't overflow?
fn near(ms: i64) -> bool {
    ms.unsigned_abs() < 1 << 61
}
impl Moments<'_> {
    #[inline(always)]
    pub fn of(&self, row: usize) -> Option<i64> {
        match self {
            Moments::Rows(v, tags) => tags.is_none_or(|t| t[row] == PLAIN).then_some(v[row] as i64),
            Moments::Codes(c, of) => of[c[row] as usize],
        }
    }
    pub fn held(&self) -> usize {
        if let Moments::Codes(_, of) = self { of.len() * 16 } else { 0 }
    }
}
/// A column that can give every row's value. With where to look for the items of a list, if the field is beside that.
#[derive(Clone, Copy)]
pub struct Field<'a>(&'a Column, Option<At<'a>>);
impl<'a> Field<'a> {
    pub fn value(&self, i: usize) -> V<'a> {
        self.1.map_or_else(|| self.0.value(i), |w| w.value(self.0, i))
    }
    /// The bits of its numbers.
    fn vals(&self, n: &'a Num) -> &'a [u64] {
        self.1.map_or(&n.vals, |w| w.vals())
    }
    fn places(&self, d: &'a Dict) -> &'a [u16] {
        self.1.map_or(&d.codes, |w| w.codes())
    }
    /// Another one when the numbers of its values, or their bits, may stand for others than before.
    pub fn id(&self) -> u64 {
        match &self.0.body {
            Body::Dict(d) => d.id,
            Body::Num(n) => u64::MAX - n.t as u64,
            Body::Hash(_) => 0,
        }
    }
    /// Its values are numbered, from 0 up to this.
    pub fn numbered(&self) -> Option<usize> {
        if let Body::Dict(d) = &self.0.body { Some(d.vals.len()) } else { None }
    }
    pub fn codes(&self) -> Option<&'a [u16]> {
        if let Body::Dict(d) = &self.0.body { Some(self.places(d)) } else { None }
    }
    pub fn of_code(&self, c: usize) -> V<'a> {
        if let Body::Dict(d) = &self.0.body { V::of(d.el(c as u16)) } else { V::missing() }
    }
    /// The bits of doubles, when all rows have one.
    pub fn reals(&self) -> Option<&'a [u64]> {
        if let Body::Num(n) = &self.0.body { (n.is_double() && n.tags.is_none()).then(|| self.vals(n)) } else { None }
    }
    /// Whole numbers, when all rows have one of the same type, and whether they are longs.
    pub fn wholes(&self) -> Option<(&'a [u64], bool)> {
        if let Body::Num(n) = &self.0.body { (matches!(n.t, I32 | I64) && n.tags.is_none()).then(|| (self.vals(n), n.t == I64)) } else { None }
    }
    /// The least and the greatest of its whole numbers, when all rows have one of the same type.
    pub fn range(&self) -> Option<(i64, i64)> {
        self.wholes()?;
        let Body::Num(n) = &self.0.body else { return None };
        let (lo, hi) = n.zones.iter().fold((i64::MAX, i64::MIN), |a, z| (a.0.min(z.0 as i64), a.1.max(z.1 as i64)));
        (lo <= hi).then_some((lo, hi))
    }
    /// Dates, when all rows have one, with the least and the greatest.
    pub fn dates(&self) -> Option<(&'a [u64], i64, i64)> {
        let Body::Num(n) = &self.0.body else { return None };
        let (lo, hi) = n.zones.iter().fold(EMPTY_I, |a, z| ((a.0 as i64).min(z.0 as i64) as u64, (a.1 as i64).max(z.1 as i64) as u64));
        (n.t == DATE && n.tags.is_none() && lo as i64 <= hi as i64).then(|| (self.vals(n), lo as i64, hi as i64))
    }
    /// Dates, in rows that may also have none or null, and no others.
    pub fn moments(&self) -> Option<Moments<'a>> {
        match &self.0.body {
            // (those marks are not at hand for the items of a list)
            Body::Num(n) if self.1.is_some() && n.tags.is_some() => None,
            Body::Num(n) => (n.t == DATE && n.zones.iter().all(|z| *z == EMPTY_I || near(z.0 as i64) && near(z.1 as i64))).then(|| Moments::Rows(self.vals(n), n.tags.as_deref())),
            Body::Dict(d) => {
                let of = d.vals.iter().map(|(t, v)| match *t {
                    MISSING | NULL => Some(None),
                    DATE => Some(Some(rd64(v) as i64)).filter(|x| x.is_some_and(near)),
                    _ => None,
                });
                Some(Moments::Codes(self.places(d), of.collect::<Option<_>>()?))
            }
            Body::Hash(_) => None,
        }
    }
    /// No number of it is farther from zero. NaN is not looked at.
    pub fn size(&self) -> f64 {
        match &self.0.body {
            Body::Num(n) => {
                let real = |x: u64| if n.is_double() { f64::from_bits(x) } else { x as i64 as f64 };
                let empty = if n.is_double() { EMPTY_F } else { EMPTY_I };
                n.zones.iter().filter(|z| **z != empty).fold(0.0, |m, z| m.max(real(z.0).abs()).max(real(z.1).abs()))
            }
            Body::Dict(d) => d.vals.iter().filter(|v| matches!(v.0, I32 | I64 | DOUBLE)).fold(0.0, |m, v| m.max(El { t: v.0, key: b"", v: &v.1 }.as_f64().abs())),
            Body::Hash(_) => 0.0,
        }
    }
    /// For the numbers of its values: numbers in the same order, with 0 for no value and null. None: different values are equal, and
    /// it matters which one is taken.
    pub fn ranks(&self, matters: bool) -> Option<Arc<Order>> {
        let Body::Dict(d) = &self.0.body else { return None };
        let o = d.order();
        (!matters || !o.equals).then_some(o)
    }
    /// The numbers of its values, and what puts these in the order of a sort. None: it has some that come before null, or arrays.
    pub fn sorted(&self) -> Option<(&'a [u16], Arc<Order>)> {
        let Body::Dict(d) = &self.0.body else { return None };
        Some((self.places(d), d.order())).filter(|x| !x.1.odd)
    }
    /// What tells a row's number from others.
    pub fn bits(&self, i: usize) -> (u64, u8) {
        let i = self.1.map_or(i, |w| w.row(i));
        if let Body::Num(n) = &self.0.body { (n.vals[i], n.tag(i)) } else { (0, 0) }
    }
}
/// The documents of a collection, or the items of a list that they have, as $unwind gives them: with fields beside the list, or without.
#[derive(Clone, Copy)]
pub struct Table<'a>(&'a Store, Option<&'a List>, Option<&'a Wide>);
impl<'a> Table<'a> {
    pub fn field(&self, path: &str) -> Option<Field<'a>> {
        match self.1 {
            Some(l) => match in_list(&l.path.s, path) {
                Some(p) => self.0.field(&p),
                None => self.2?.get(path).and_then(|w| Some(Field(self.0.field(path)?.0, Some(w)))),
            },
            None => self.0.field(path),
        }
    }
    pub fn with(self, w: &'a Wide) -> Table<'a> {
        Table(self.0, self.1, Some(w))
    }
    /// The column of a field beside the list.
    pub(super) fn beside(&self, path: &str) -> Option<&'a Body> {
        self.0.field(path).map(|f| &f.0.body)
    }
    /// How many places for items there are.
    pub(super) fn places(&self) -> usize {
        self.1.map_or(0, |l| l.places())
    }
    pub fn rows(&self) -> usize {
        self.1.map_or(self.0.rows, |l| l.live)
    }
    /// The places of all items that so many rows from one on have, if they lie side by side.
    pub fn span(&self, from: usize, n: usize) -> Option<(usize, usize)> {
        let at = self.1?.span(from, n)?;
        Some((at.start, at.len()))
    }
    /// The places of a row's items.
    pub fn items(&self, row: usize) -> std::ops::Range<u32> {
        let at = self.1.map_or(0..0, |l| l.at(row));
        at.start as u32..at.end as u32
    }
}
impl Store {
    pub fn field(&self, path: &str) -> Option<Field<'_>> {
        self.ready(path).map(|i| &self.cols[i]).filter(|c| c.tells()).map(|c| Field(c, None))
    }
    pub fn all(&self) -> Table<'_> {
        Table(self, None, None)
    }
    /// None: for some documents it can't tell what the list has.
    pub fn unwound(&self, list: &str) -> Option<Table<'_>> {
        self.lists.iter().find(|l| l.path.s == list && l.odd == 0 && l.late.is_empty() && l.rows == self.rows).map(|l| Table(self, Some(l), None))
    }
}
