//! What an update says that it did, in the oplog's own form. Change streams make their `updateDescription` from it.
//!
//! Operators note each thing they do while they do it ([Deed]). It can't be told from the document before and after: an operator may
//! give a field the value it had, which counts as a change, and an array filter may take items that then stay as they are, which decides how
//! the others are named. Only a pipeline is described by comparing, as in MongoDB, and then with what the pipeline gave.
use super::{Op, path_cmp};
use crate::types::bson::*;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::ops::Range;

/// How the oplog is to show an update.
#[derive(Default)]
pub enum Told {
    /// Nobody said: the documents are to be compared.
    #[default]
    Unsaid,
    /// As a new document in the place of the old one.
    Whole,
    /// By what it changed.
    Diff(Vec<u8>),
}
impl Told {
    /// For a pipeline that made `new` of `old`, before its _id went back to where it belongs.
    pub fn pipeline(old: &[u8], new: &[u8]) -> Told {
        let mut b = vec![];
        diff(old, new, &mut b);
        // one that takes more room than the document, by MongoDB's count, is told as the document
        if b.len() + 15 >= new.len() { Told::Whole } else { Told::Diff(b) }
    }
}

/// What operators did to one field or item.
pub(super) enum Did<'a> {
    /// Gave it a value, which may be the one it had.
    Gave,
    /// Made it.
    Made,
    /// Took it away.
    Took,
    /// Put items at the end of this array, which had so many.
    Longer(usize),
    /// Changed what is in it.
    Inside(Vec<Deed<'a>>),
}
pub(super) struct Deed<'a> {
    pub(super) key: Cow<'a, [u8]>,
    pub(super) did: Did<'a>,
    /// The path whose turn it was.
    pub(super) turn: Turn<'a>,
    /// Where the new document has the field.
    pub(super) at: Range<usize>,
}
/// Operators work through their paths in order. A $rename has its turn at the new name, and takes the old one away last.
#[derive(Clone, Copy)]
pub(super) struct Turn<'a> {
    path: &'a [Box<[u8]>],
    moved: bool,
}
impl<'a> Turn<'a> {
    pub(super) fn of(i: &'a super::Item) -> Turn<'a> {
        if let Op::Rename(to) = &i.op { Turn { path: &to.segs, moved: true } } else { Turn { path: &i.segs, moved: false } }
    }
    /// Which comes first, of two in the same document, whose fields are part `d` of the paths?
    fn cmp(&self, o: &Turn, d: usize) -> Ordering {
        // what leads to the document may be written in two ways, but not in the paths of a $rename
        let d = if self.moved || o.moved { 0 } else { d };
        path_cmp(&self.path[d..], &o.path[d..]).then(self.moved.cmp(&o.moved))
    }
}
/// Puts what was done in one document in the order of its turns. The items of an array stay in theirs.
pub(super) fn in_turn(deeds: &mut [Deed], d: usize) {
    deeds.sort_by(|a, b| a.turn.cmp(&b.turn, d));
}
/// The form for the oplog: d (removed), u (changed), i (new) and s<field> for what happened inside a field; for arrays a: true,
/// u<index> and s<index>. `new`: the document that the deeds led to.
pub(super) fn put_deeds(deeds: &[Deed], array: bool, new: &[u8], o: &mut Vec<u8>) {
    let d = o.begin();
    let value = |x: &Deed| (new[x.at.start], &new[x.at.start + x.key.len() + 2..x.at.end]);
    let inside = |x: &Deed, o: &mut Vec<u8>| match &x.did {
        Did::Inside(v) => {
            o.raw(DOC, &[b"s", &*x.key].concat(), &[]);
            put_deeds(v, value(x).0 == ARRAY, new, o);
        }
        Did::Longer(n) => {
            let s = o.begin_el(DOC, &[b"s", &*x.key].concat());
            o.bool("a", true);
            iter(value(x).1).enumerate().skip(*n).for_each(|(i, e)| o.raw(e.t, &[b"u", &idx(i)[..]].concat(), e.v));
            o.end(s);
        }
        _ => {}
    };
    if array {
        o.bool("a", true);
        for x in deeds {
            match x.did {
                Did::Inside(_) | Did::Longer(_) => inside(x, o),
                _ => {
                    let (t, v) = value(x);
                    o.raw(t, &[b"u", &*x.key].concat(), v);
                }
            }
        }
        return o.end(d);
    }
    let some = |f: fn(&Did) -> bool| deeds.iter().filter(move |x| f(&x.did));
    if some(|x| matches!(x, Did::Took)).next().is_some() {
        let x = o.begin_el(DOC, b"d");
        some(|x| matches!(x, Did::Took)).for_each(|e| o.raw(BOOL, &e.key, &[0]));
        o.end(x);
    }
    for (k, f) in [(b"u", (|x| matches!(x, Did::Gave)) as fn(&Did) -> bool), (b"i", |x| matches!(x, Did::Made))] {
        if some(f).next().is_some() {
            let x = o.begin_el(DOC, k);
            for e in some(f) {
                let (t, v) = value(e);
                o.raw(t, &e.key, v);
            }
            o.end(x);
        }
    }
    deeds.iter().for_each(|x| inside(x, o));
    o.end(d);
}

// ---- comparing ----

/// The difference between two versions of a field, if it is one inside it that takes less room than the new value.
fn inner(w: &El, n: &El) -> Option<Vec<u8>> {
    if w.t != n.t || !matches!(n.t, DOC | ARRAY) {
        return None;
    }
    let mut b = vec![];
    if n.t == DOC { diff(w.v, n.v, &mut b) } else { diff_array(w.v, n.v, &mut b) }
    (b.len() < n.v.len()).then_some(b)
}
/// The difference between two versions of a document, as MongoDB finds it: a field that isn't where it was, compared with its
/// neighbours, counts as removed and made again.
pub fn diff(old: &[u8], new: &[u8], o: &mut Vec<u8>) {
    let (mut gone, mut changed, mut inside) = (vec![], vec![], vec![]);
    let mut news = iter(new).peekable();
    let mut rest = vec![];
    for w in iter(old) {
        if news.peek().is_none() {
            rest.push(w);
            continue;
        }
        match news.next_if(|n| n.key == w.key) {
            Some(n) if w.t == n.t && w.v == n.v => {}
            Some(n) => match inner(&w, &n) {
                Some(b) => inside.push((n.key, b)),
                None => changed.push(n),
            },
            None => gone.push(w),
        }
    }
    let made: Vec<El> = news.collect();
    // what is missing behind the last field that stayed comes first, and the others by name
    gone.sort_by(|a, b| a.key.cmp(b.key));
    rest.append(&mut gone);
    if !rest.is_empty() {
        let back: std::collections::HashSet<&[u8]> = made.iter().map(|n| n.key).collect();
        rest.retain(|w| !back.contains(w.key));
    }
    let d = o.begin();
    if !rest.is_empty() {
        let x = o.begin_el(DOC, b"d");
        rest.iter().for_each(|e| o.raw(BOOL, e.key, &[0]));
        o.end(x);
    }
    for (k, list) in [(b"u", changed), (b"i", made)] {
        if !list.is_empty() {
            let x = o.begin_el(DOC, k);
            list.iter().for_each(|e| o.el(e));
            o.end(x);
        }
    }
    inside.iter().for_each(|(k, b)| o.raw(DOC, &[b"s", *k].concat(), b));
    o.end(d);
}
/// The same for arrays: l is the new length, when it is shorter.
fn diff_array(old: &[u8], new: &[u8], o: &mut Vec<u8>) {
    let d = o.begin();
    o.bool("a", true);
    let n = iter(new).count();
    if n < iter(old).count() {
        o.i32("l", n as i32);
    }
    let mut olds = iter(old);
    for (i, e) in iter(new).enumerate() {
        let was = olds.next();
        if was.is_some_and(|w| w.t == e.t && w.v == e.v) {
            continue;
        }
        match was.and_then(|w| inner(&w, &e)) {
            Some(b) => o.raw(DOC, &[b"s", &idx(i)[..]].concat(), &b),
            None => o.raw(e.t, &[b"u", &idx(i)[..]].concat(), e.v),
        }
    }
    o.end(d);
}
