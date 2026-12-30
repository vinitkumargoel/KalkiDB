//! An update of a few fields as edits to the document's bytes, so that a large document need not be written anew.
use super::edit::{Cx, Way};
use super::{Item, Op, Update};
use crate::types::bson::*;
use crate::types::edits::{Edit, between};
use std::cell::Cell;

/// What an update changes: the edits, the paths of all fields it is about, and whether it counts as a change even if there is nothing
/// to do.
type Edits<'a> = (Vec<Edit>, Vec<&'a [Box<[u8]>]>, bool);

impl Update {
    /// For an update of a few fields: what to put in the place of what in the document, in order. None: it does more than that, or may fail.
    pub fn edits(&self, old: &[u8]) -> Option<Edits<'_>> {
        let Update::Ops { items, positional: false, filters } = self else { return None };
        if items.len() > 16 || !filters.is_empty() {
            return None;
        }
        let mut small = Small { cx: Cx { root: old, filters, insert: false, forced: Cell::new(false), named: Cell::new(false), tells: false }, edits: vec![], sizes: vec![] };
        let mut paths = vec![];
        for i in items.iter().filter(|i| !i.insert_only) {
            if &*i.segs[0] == b"_id" || matches!(i.op, Op::Rename(_)) || i.segs.iter().any(|s| s.is_empty() || s[0] == b'$') {
                return None;
            }
            paths.push(&i.segs[..]);
            small.item(i)?;
        }
        let Small { cx, mut edits, sizes } = small;
        if sizes.first().is_some_and(|s| s.1 as i64 + s.2 > MAX_DOC as i64) {
            return None;
        }
        edits.extend(sizes.iter().filter(|s| s.2 != 0).map(|s| Edit { at: s.0, out: 4, new: ((s.1 as i64 + s.2) as u32).to_le_bytes().to_vec() }));
        edits.sort_by_key(|e| e.at); // (what comes at one place stays in its order)
        // "a.0" and "a.00" may be one place, but only the first is looked up here
        edits.windows(2).all(|w| w[0].at + w[0].out <= w[1].at).then_some((edits, paths, cx.forced.get()))
    }
}

struct Small<'a> {
    cx: Cx<'a>,
    edits: Vec<Edit>,
    /// The documents and arrays that get longer or shorter: where they are, their size, and by how much.
    sizes: Vec<(u32, u32, i64)>,
}
impl<'a> Small<'a> {
    /// Where a part of the document is in it.
    fn place(&self, part: &[u8]) -> u32 {
        (part.as_ptr() as usize - self.cx.root.as_ptr() as usize) as u32
    }
    fn item(&mut self, i: &Item) -> Option<()> {
        let (mut d, mut array) = (self.cx.root, false);
        // what the way there leads through
        let mut through = vec![d];
        for (n, s) in i.segs.iter().enumerate() {
            let last = n + 1 == i.segs.len();
            // (a field may be there twice, and then both change)
            let mut there = iter(d).filter(|e| e.key == &**s);
            let (e, None) = (there.next(), if array { None } else { there.next() }) else { return None };
            let by = match e {
                None if array => return None,
                None if !i.op.creates() => 0,
                None if !last => return None,
                None => self.added(i, d)?,
                Some(e) if !last => {
                    if !matches!(e.t, DOC | ARRAY) {
                        return None;
                    }
                    (d, array) = (e.v, e.t == ARRAY);
                    through.push(d);
                    continue;
                }
                Some(e) => {
                    // at the end of an array, the most frequent change of all, nothing has to be read but how many there are
                    if let Op::Push { each, slice: None, sort: None, pos: None } = &i.op
                        && e.t == ARRAY
                    {
                        through.push(e.v);
                        self.pushed(i, each, &e)?
                    } else {
                        self.changed(i, e, array)?
                    }
                }
            };
            self.grown(&through, by);
            break;
        }
        Some(())
    }
    /// Counts what went into the last of these documents or arrays, and so into all of them.
    fn grown(&mut self, through: &[&[u8]], by: i64) {
        if by == 0 {
            return;
        }
        for d in through {
            let at = self.place(d);
            match self.sizes.iter_mut().find(|x| x.0 == at) {
                Some(x) => x.2 += by,
                None => self.sizes.push((at, d.len() as u32, by)),
            }
        }
    }
    // The next three note the edit of one item, and give by how much what it is in gets longer.

    /// A field that was not there, at the end of `d`.
    fn added(&mut self, i: &Item, d: &[u8]) -> Option<i64> {
        let key = i.segs.last()?;
        let Some(new) = i.op.apply(&self.cx, None, &Way { up: None, key }).ok()? else { return Some(0) };
        let mut b = Vec::with_capacity(key.len() + new.b.len() + 2);
        b.raw(new.t, key, &new.b);
        if new.b.len() / 7 + i.segs.len() >= MAX_DEPTH && deeper(&b[key.len() + 2..], MAX_DEPTH - i.segs.len()) && matches!(new.t, DOC | ARRAY) {
            return None;
        }
        let by = b.len() as i64;
        self.edits.push(Edit { at: self.place(d) + d.len() as u32 - 1, out: 0, new: b });
        Some(by)
    }
    /// $push at the end of the array `e`.
    fn pushed(&mut self, i: &Item, each: &[V<'static>], e: &El) -> Option<i64> {
        if each.iter().any(|v| matches!(v.t, DOC | ARRAY) && deeper(&v.b, MAX_DEPTH.saturating_sub(i.segs.len() + 1))) {
            return None;
        }
        if each.is_empty() {
            return Some(0);
        }
        let (mut b, n) = (vec![], iter(e.v).count());
        each.iter().enumerate().for_each(|(k, v)| b.raw(v.t, &idx(n + k), &v.b));
        let by = b.len() as i64;
        self.edits.push(Edit { at: self.place(e.v) + e.v.len() as u32 - 1, out: 0, new: b });
        self.cx.forced.set(true);
        Some(by)
    }
    /// Another value for the field or array item `e`, or none.
    fn changed(&mut self, i: &Item, e: El, array: bool) -> Option<i64> {
        let (from, end) = (self.place(e.key) - 1, self.place(e.v) + e.v.len() as u32);
        let new = match i.op.apply(&self.cx, Some(e), &Way { up: None, key: i.segs.last()? }).ok()? {
            None if array => V::new(NULL, &[]),
            None => {
                self.edits.push(Edit { at: from, out: end - from, new: vec![] });
                return Some(from as i64 - end as i64);
            }
            Some(v) => v,
        };
        if new.t == e.t && new.b[..] == *e.v {
            return Some(0);
        }
        let holds = matches!(new.t, DOC | ARRAY);
        if holds && deeper(&new.b, MAX_DEPTH.saturating_sub(i.segs.len())) {
            return None;
        }
        let at = self.place(e.v);
        if holds && new.t == e.t {
            self.edits.extend(between(e.v, &new.b, self.cx.root.len() / 4)?.into_iter().map(|x| Edit { at: x.at + at, ..x }));
        } else if new.t == e.t {
            self.edits.push(Edit { at, out: e.v.len() as u32, new: new.b.to_vec() });
        } else {
            let mut b = Vec::with_capacity(e.key.len() + new.b.len() + 2);
            b.raw(new.t, e.key, &new.b);
            self.edits.push(Edit { at: from, out: end - from, new: b });
        }
        Some(new.b.len() as i64 - e.v.len() as i64)
    }
}
