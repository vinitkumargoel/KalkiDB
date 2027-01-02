//! The fields that documents have beside a list, as $unwind repeats them for each of its items.
use super::column::{Body, Column};
use super::group::Table;
use crate::types::bson::V;

/// What such fields have at the places of the items. Only places of the rows that it was made for have something.
pub struct Wide {
    /// The row of each place.
    of: Vec<u32>,
    cols: Vec<(String, Spread)>,
}
/// The numbers of a column's values, or the bits of its numbers, one for each place.
struct Spread {
    codes: Vec<u16>,
    vals: Vec<u64>,
}
impl Wide {
    /// `rows`: those whose items are to be looked at. None: a column can't tell what each of them has.
    pub fn new(t: &Table, names: &[String], rows: &[u32]) -> Option<Wide> {
        let places = t.places();
        // (what nobody looks at takes no memory: the system gives it only where something is written)
        let mut of = vec![0u32; places];
        rows.iter().for_each(|r| t.items(*r as usize).for_each(|i| of[i as usize] = *r));
        fn spread<T: Copy + Default>(v: &[T], t: &Table, rows: &[u32]) -> Vec<T> {
            let mut o = vec![T::default(); t.places()];
            for r in rows {
                let at = t.items(*r as usize);
                o[at.start as usize..at.end as usize].fill(v[*r as usize]);
            }
            o
        }
        let one = |name: &String| {
            let s = match t.beside(name)? {
                Body::Dict(d) => Spread { codes: spread(&d.codes, t, rows), vals: vec![] },
                Body::Num(n) => Spread { codes: vec![], vals: spread(&n.vals, t, rows) },
                Body::Hash(_) => return None,
            };
            Some((name.clone(), s))
        };
        Some(Wide { cols: names.iter().map(one).collect::<Option<_>>()?, of })
    }
    /// The bytes that so many items take.
    pub fn held(&self, items: usize) -> usize {
        items * (4 + self.cols.iter().map(|c| if c.1.vals.is_empty() { 2 } else { 8 }).sum::<usize>())
    }
    pub(super) fn get(&self, name: &str) -> Option<At<'_>> {
        self.cols.iter().find(|c| c.0 == name).map(|c| At(&self.of, &c.1))
    }
}
/// One of the fields.
#[derive(Clone, Copy)]
pub(super) struct At<'a>(&'a [u32], &'a Spread);
impl<'a> At<'a> {
    pub(super) fn codes(&self) -> &'a [u16] {
        &self.1.codes
    }
    pub(super) fn vals(&self) -> &'a [u64] {
        &self.1.vals
    }
    pub(super) fn row(&self, i: usize) -> usize {
        self.0[i] as usize
    }
    pub(super) fn value(&self, c: &'a Column, i: usize) -> V<'a> {
        c.value(self.row(i))
    }
}
/// Does $unwind leave this field as it was, when it takes apart this list?
pub fn beside(list: &str, path: &str) -> bool {
    let within = |a: &str, b: &str| b.strip_prefix(a).is_some_and(|r| r.is_empty() || r.starts_with('.'));
    !within(list, path) && !within(path, list)
}
