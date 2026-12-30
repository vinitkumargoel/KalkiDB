//! Copies a document with the changes that update operators make.
use super::told::{Deed, Did, Turn, in_turn};
use super::{Item, NO_ITEM, apart, clash, filter_of, joined, path_cmp, place, shown, text};
use crate::base::err::*;
use crate::base::work;
use crate::language::query::M;
use crate::types::bson::*;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;

/// What the parts of an edit share.
pub(super) struct Cx<'a> {
    pub(super) root: &'a [u8],
    pub(super) filters: &'a [(String, M)],
    pub(super) insert: bool,
    /// Something counts as changed whatever its value is.
    pub(super) forced: Cell<bool>,
    /// Only the first error in the order of the paths is wanted, and what is written does not matter.
    pub(super) ordered: Cell<bool>,
    /// What an operator just did is told like a change, though it doesn't count as one.
    pub(super) named: Cell<bool>,
    /// The deeds are asked for.
    pub(super) tells: bool,
    /// The filter found no item for a "$" that comes after an array filter: a mistake only if a path gets there.
    pub(super) lost: bool,
}
impl<'a> Cx<'a> {
    pub(super) fn new(root: &'a [u8], filters: &'a [(String, M)], insert: bool, tells: bool) -> Cx<'a> {
        Cx { root, filters, insert, forced: Cell::new(false), ordered: Cell::new(false), named: Cell::new(false), tells, lost: false }
    }
    /// The item makes the field when it is missing.
    fn creates(&self, i: &Item) -> bool {
        i.op.creates() && (self.insert || !i.insert_only)
    }
    /// These parts of a path are reached, maybe with a "$" that stands for nothing.
    fn found(&self, segs: &[Box<[u8]>]) -> Res<()> {
        let lost = self.lost && segs.iter().take_while(|s| filter_of(s).is_none()).any(|s| &**s == b"$");
        if lost { err(BAD_VALUE, NO_ITEM) } else { Ok(()) }
    }
    /// Does the array filter of this name take the item? "$[]" has no name and takes every one.
    fn takes(&self, name: &[u8], e: &El) -> bool {
        name.is_empty()
            || self.filters.iter().find(|f| f.0.as_bytes() == name).is_some_and(|(_, f)| {
                let mut w = Vec::new();
                let a = w.begin();
                w.raw(e.t, name, e.v);
                w.end(a);
                f.matches(&w)
            })
    }
    pub(super) fn id(&self) -> String {
        get(self.root, b"_id").map_or("{no id}".into(), |i| format!("{{{}}}", shown(&i)))
    }
}
/// The names on the way to where an edit is, for messages.
#[derive(Clone, Copy)]
pub(super) struct Way<'a> {
    pub(super) up: Option<&'a Way<'a>>,
    pub(super) key: &'a [u8],
}
impl Way<'_> {
    pub(super) fn path(&self) -> String {
        match self.up {
            Some(u) => format!("{}.{}", u.path(), text(self.key)),
            None => text(self.key).into(),
        }
    }
}
fn on(way: Option<&Way>, segs: &[Box<[u8]>]) -> String {
    match way {
        Some(w) if segs.is_empty() => w.path(),
        Some(w) => format!("{}.{}", w.path(), joined(segs)),
        None => joined(segs),
    }
}
/// Why the items, which go on from segs[d], cannot go through a value that is no document or array, or is missing.
fn blocked(cx: &Cx, e: Option<&El>, way: &Way, items: &[&Item], d: usize) -> Res<()> {
    for i in items {
        let rest = &i.segs[d..];
        cx.found(rest)?;
        if let Some(k) = rest.iter().position(|s| filter_of(s).is_some()) {
            return bad(match e {
                Some(e) if k == 0 => format!("Cannot apply array updates to non-array element {}", shown(e)),
                _ => format!("The path '{}' must exist in the document in order to apply array updates.", on(Some(way), &rest[..k])),
            });
        }
        let Some(e) = e else { continue };
        if cx.creates(i) {
            return err(PATH_NOT_VIABLE, format!("Cannot create field '{}' in element {{{}}}", text(&rest[0]), shown(e)));
        }
        if i.op.strict() {
            return err(PATH_NOT_VIABLE, format!("Cannot use the part ({}) of ({}) to traverse the element ({{{}}})", text(&rest[0]), on(Some(way), rest), shown(e)));
        }
    }
    Ok(())
}

/// Copies a document or array into o with the items (which share segs[..d]) applied. Returns what they did, if that is asked for.
/// None: it is told as a new value for all of it.
pub(super) fn edit<'a>(cx: &Cx, way: Option<&Way>, old: &'a [u8], array: bool, items: &[&'a Item], d: usize, o: &mut Vec<u8>) -> Res<Option<Vec<Deed<'a>>>> {
    items.iter().try_for_each(|i| cx.found(&i.segs[d..=d]))?;
    let start = o.begin();
    if !array && cx.ordered.get() && items.windows(2).any(|w| w[0].segs[d] != w[1].segs[d]) {
        for (small, group) in apart(old, items, d) {
            edit(cx, way, &small, false, group, d, &mut vec![])?;
        }
        o.end(start);
        return Ok(None);
    }
    let mut used = vec![false; items.len()];
    let mut n = 0;
    let mut deeds = vec![];
    // how many items of an array the filters take, whether they change or not
    let mut taken = 0;
    // many fields of a document are looked up by their names
    let named = (!array && items.len() > 16).then(|| {
        let mut m: HashMap<&[u8], Vec<usize>> = HashMap::new();
        items.iter().enumerate().for_each(|(k, i)| m.entry(&i.segs[d]).or_default().push(k));
        m
    });
    for e in iter(old) {
        let near = named.as_ref().map(|m| m.get(e.key).map_or(&[][..], |v| v));
        let count = near.map_or(items.len(), <[usize]>::len);
        work::spend(1 + count)?;
        let mut mine: Vec<&'a Item> = vec![];
        let mut by_filter = false;
        for k in (0..count).map(|k| near.map_or(k, |v| v[k])) {
            let i = items[k];
            let s = &i.segs[d];
            let hit = if &**s == e.key {
                true
            } else if !array {
                false
            } else if let Some(name) = filter_of(s) {
                by_filter = true;
                used[k] = true;
                cx.takes(name, &e)
            } else {
                s[0] == b'0' && place(s) == Some(n)
            };
            if hit {
                used[k] = true;
                mine.push(i);
            }
        }
        n += 1;
        if mine.is_empty() {
            o.el(&e);
            continue;
        }
        let here = Way { up: way, key: if by_filter { e.key } else { &mine[0].segs[d] } };
        // "a.0" and "a.$[]" only turn out to be one place here
        if mine.len() > 1 {
            // but "a.0" and "a.00" are two, one after the other
            let apart = !by_filter && mine.windows(2).all(|w| w[0].segs[d] != w[1].segs[d]) && mine.iter().all(|i| i.segs.len() == d + 1);
            if !apart && mine.iter().any(|i| i.segs.len() == d + 1) {
                return err(CONFLICTING_UPDATE_OPERATORS, format!("Update created a conflict at '{}'", here.path()));
            }
            if by_filter {
                mine.sort_by(|a, b| path_cmp(&a.segs[d + 1..], &b.segs[d + 1..]));
                // paths that went by different filters are one from here on, and have to fit like any two paths of an update
                if let Some((path, n)) = mine.windows(2).find_map(|w| clash(&w[0].segs[d + 1..], &w[1].segs[d + 1..]).map(|n| (&w[1].segs[d + 1..], n))) {
                    return err(CONFLICTING_UPDATE_OPERATORS, format!("Update created a conflict at '{}'", on(Some(&here), &path[..n])));
                }
            }
        }
        taken += by_filter as usize;
        let from = o.len();
        if let Some((did, turn)) = change(cx, &here, &e, array, &mine, d, o)? {
            deeds.push(Deed { key: Cow::Borrowed(e.key), did, turn, at: from..o.len() });
        }
    }
    // when filters take several items, one that changes is told whole, and more of them as the whole array
    let whole = taken > 1 && deeds.len() > 1;
    if taken > 1 && let [x] = &mut deeds[..] {
        x.did = Did::Gave;
    }
    add(cx, way, old, array.then_some(n), items, &used, d, o, &mut deeds)?;
    o.end(start);
    if !array {
        in_turn(&mut deeds, d);
    }
    Ok((!whole).then_some(deeds))
}
/// Writes what the items make of a field or array item that is there. Returns what they did to it and whose turn it was, if they did something.
fn change<'a>(cx: &Cx, here: &Way, e: &El<'a>, array: bool, mine: &[&'a Item], d: usize, o: &mut Vec<u8>) -> Res<Option<(Did<'a>, Turn<'a>)>> {
    let turn = Turn::of(mine[0]);
    if mine[0].segs.len() == d + 1 {
        let earlier = cx.forced.replace(false);
        cx.named.set(false);
        let does = |i: &Item| cx.insert || !i.insert_only;
        let mut now = if does(mine[0]) { mine[0].op.apply(cx, Some(*e), here)? } else { Some(V::of(*e)) };
        for i in mine[1..].iter().filter(|i| does(i)) {
            now = i.op.apply(cx, now.as_ref().map(|v| El { key: e.key, ..v.el() }), here)?;
        }
        let forced = cx.forced.replace(cx.forced.get() || earlier);
        let did = match &now {
            Some(v) if !forced && !cx.named.get() && v.t == e.t && v.b[..] == *e.v => None,
            Some(v) if v.t == ARRAY => Some(mine[0].op.adds(e, v).map_or(Did::Gave, Did::Longer)),
            None if !array => Some(Did::Took),
            _ => Some(Did::Gave),
        };
        match now {
            Some(v) => o.raw(v.t, e.key, &v.b),
            None if array => o.raw(NULL, e.key, &[]),
            None => {}
        }
        return Ok(did.filter(|_| cx.tells).map(|d| (d, turn)));
    } else if e.t == ARRAY || e.t == DOC && filter_of(&mine[0].segs[d + 1]).is_none() {
        o.raw(e.t, e.key, &[]);
        return Ok(match edit(cx, Some(here), e.v, e.t == ARRAY, mine, d + 1, o)? {
            None => Some((Did::Gave, turn)),
            Some(v) => v.first().map(|x| x.turn).map(|t| (Did::Inside(v), t)),
        });
    } else {
        blocked(cx, Some(e), here, mine, d + 1)?;
        o.el(e);
    }
    Ok(None)
}
/// Writes the fields that were not there. In an array, which has `len` items so far, their places are filled up with nulls.
#[allow(clippy::too_many_arguments)]
fn add<'a>(cx: &Cx, way: Option<&Way>, old: &[u8], len: Option<usize>, items: &[&'a Item], used: &[bool], d: usize, o: &mut Vec<u8>, deeds: &mut Vec<Deed<'a>>) -> Res<()> {
    let (array, mut n) = (len.is_some(), len.unwrap_or(0));
    let mut k = 0;
    while k < items.len() {
        let s: &'a [u8] = &items[k].segs[d];
        if used[k] || array && filter_of(s).is_some() {
            k += 1;
            continue;
        }
        let end = (k..items.len()).find(|&j| *items[j].segs[d] != *s).unwrap_or(items.len());
        let group = &items[k..end];
        work::spend(1 + (end - k))?;
        if o.len() > 2 * MAX_DOC {
            return err(BSON_OBJECT_TOO_LARGE, format!("Resulting document after update is larger than {MAX_DOC}"));
        }
        k = end;
        let here = Way { up: way, key: s };
        blocked(cx, None, &here, group, d + 1)?;
        let i = if array { place(s) } else { None };
        if let (true, None, Some(way)) = (array, i, way) {
            blocked(cx, Some(&El { t: ARRAY, key: way.key, v: old }), way, group, d)?;
        }
        if !group.iter().any(|i| cx.creates(i)) {
            continue;
        }
        if group.len() > 1 && group.iter().any(|i| i.segs.len() == d + 1) || i.is_some_and(|i| i < n) {
            return err(CONFLICTING_UPDATE_OPERATORS, format!("Update created a conflict at '{}'", here.path()));
        }
        let at;
        let mut key: &[u8] = s;
        if let Some(i) = i {
            if i > n + 1_500_000 {
                return err(CANNOT_BACKFILL_ARRAY, "can't backfill more than 1500000 elements");
            }
            while n < i {
                o.raw(NULL, &idx(n), &[]);
                n += 1;
            }
            at = idx(n);
            key = &at;
            n += 1;
        }
        let from = o.len();
        if group[0].segs.len() == d + 1 {
            if let Some(v) = group[0].op.apply(cx, None, &here)? {
                o.raw(v.t, key, &v.b);
            }
        } else {
            o.raw(DOC, key, &[]);
            edit(cx, Some(&here), EMPTY, false, group, d + 1, o)?;
        }
        if let Some(first) = group.iter().find(|i| cx.tells && cx.creates(i)) {
            deeds.push(Deed { key: Cow::Owned(key.to_vec()), did: Did::Made, turn: Turn::of(first), at: from..o.len() });
        }
    }
    Ok(())
}
