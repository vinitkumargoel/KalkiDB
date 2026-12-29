//! The bytes and values by which documents are sorted.
use crate::base::err::*;
use crate::language::query::Path;
use crate::types::bson::*;

/// The bytes a sort compares.
pub fn sort_key(doc: &[u8], sort: &[(Path, bool)], o: &mut Vec<u8>) -> Res<()> {
    let root = El { t: DOC, key: b"", v: doc };
    // an item an array gives by its place is compared whole, as in an index
    if let [(p, _)] = sort
        && p.placed()
    {
        let k = crate::storage::index::sort_keys(doc, sort)?;
        o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
        return Ok(());
    }
    if sort.len() > 1 {
        let (mut one, mut n) = (None, 0);
        let numbered = sort.iter().any(|(p, _)| p.placed());
        for (p, _) in sort {
            if let Some(a) = first_array(root, &p.segs) {
                n += 1;
                if one.replace(a).is_some_and(|b| a != b) && !numbered {
                    return bad("cannot sort with keys that are parallel arrays");
                }
            }
        }
        if n > 1 || n == 1 && numbered {
            // fields inside one array are compared item by item, together
            let k = match crate::storage::index::sort_keys(doc, sort) {
                Err(e) if e.code == CANNOT_INDEX_PARALLEL_ARRAYS => return bad("cannot sort with keys that are parallel arrays"),
                k => k?,
            };
            o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
            return Ok(());
        }
    }
    for (p, desc) in sort {
        if let Some(v) = p.segs.first().and_then(|s| crate::language::meta::sorted_by(s)) {
            encode_dir(&v.el(), *desc, o);
            continue;
        }
        // arrays sort by their lowest item, or highest when descending
        let mut best: Option<Vec<u8>> = None;
        let mut add = |e: &El| {
            let mut k = vec![];
            encode(e, &mut k);
            if best.as_ref().is_none_or(|b| if *desc { k > *b } else { k < *b }) {
                best = Some(k);
            }
        };
        if let [s] = &p.segs[..] {
            match get(doc, s) {
                Some(e) if e.t == ARRAY => {
                    if is_empty(e.v) {
                        add(&El { t: UNDEF, key: b"", v: b"" });
                    }
                    iter(e.v).for_each(|x| add(&x));
                }
                Some(e) => {
                    encode_dir(&e, *desc, o);
                    continue;
                }
                None => add(&El::MISSING),
            }
        } else {
            at_path(&root, &p.segs, false, &mut add);
        }
        let k = best.unwrap_or(vec![5]);
        o.extend(k.iter().map(|b| if *desc { !b } else { *b }));
    }
    Ok(())
}
/// The value a document sorts by at one path: of an array the lowest item, or the highest when descending.
pub fn sort_value(doc: &[u8], (p, desc): &(Path, bool)) -> V<'static> {
    let mut best: Option<V<'static>> = None;
    at_path(&El { t: DOC, key: b"", v: doc }, &p.segs, false, &mut |e| {
        let e = if e.t == MISSING { &El { t: NULL, key: b"", v: b"" } } else { e };
        if best.as_ref().is_none_or(|b| if *desc { e.cmp(&b.el()).is_gt() } else { e.cmp(&b.el()).is_lt() }) {
            best = Some(V::of(*e).owned());
        }
    });
    best.unwrap_or_else(V::null)
}
/// Does any of these paths run into an array?
pub fn over_array(doc: &[u8], sort: &[(Path, bool)]) -> bool {
    sort.iter().any(|(p, _)| first_array(El { t: DOC, key: b"", v: doc }, &p.segs).is_some())
}
/// The array a path runs into first, by address.
fn first_array(mut e: El, segs: &[Box<[u8]>]) -> Option<*const u8> {
    for s in segs {
        if e.t != DOC {
            break;
        }
        e = get(e.v, s)?;
    }
    (e.t == ARRAY).then_some(e.v.as_ptr())
}
/// Values at a path the way index keys see them, except that an array found at a position in another is opened as well,
/// and that an empty one has none.
pub fn values(v: &El, segs: &[Box<[u8]>], f: &mut dyn FnMut(&El)) {
    at_path(v, segs, true, f)
}
fn at_path(v: &El, segs: &[Box<[u8]>], open: bool, f: &mut dyn FnMut(&El)) {
    match (segs.split_first(), v.t) {
        (None, ARRAY) => {
            if is_empty(v.v) && !open {
                f(&El { t: UNDEF, key: b"", v: b"" });
            }
            iter(v.v).for_each(|x| f(&x))
        }
        (None, _) => f(v),
        (Some((s, rest)), DOC) => match get(v.v, s) {
            Some(e) => at_path(&e, rest, open, f),
            None => f(&El::MISSING),
        },
        (Some((s, rest)), ARRAY) => {
            if let Some(e) = crate::language::query::seg_index(s).and_then(|i| iter(v.v).nth(i)) {
                if rest.is_empty() && !open {
                    return f(&e); // it counts as one value
                }
                return at_path(&e, rest, open, f);
            }
            let mut any = false;
            for x in iter(v.v) {
                any = true;
                if x.t == DOC { at_path(&x, segs, open, f) } else { f(&El::MISSING) }
            }
            if !any {
                f(&El::MISSING);
            }
        }
        _ => f(&El::MISSING),
    }
}
