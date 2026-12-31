//! Follows several paths through a document at once, as the fields of an index and of a sort need it: when some of them meet an array,
//! its items are taken one after the other, for all of these paths together.
use crate::base::err::*;
use crate::language::query::{Path, seg_index};
use crate::types::bson::*;
use crate::types::key::{MAX_KEY, cut_key, too_large};

/// How far a path has been followed.
#[derive(Clone, Copy)]
pub struct Part<'a> {
    pub e: El<'a>,
    pub rest: &'a [Box<[u8]>],
    /// Its value was found just now and is an array, which may be the end of the path or not.
    open: bool,
    /// The item at a place that the path names, in the array around the document where it goes on.
    place: Option<Place<'a>>,
}
/// Where a path leads that names a place in an array: from there up to its end or to the next array.
#[derive(Clone, Copy)]
struct Place<'a> {
    e: El<'a>,
    rest: &'a [Box<[u8]>],
    /// The item is an array itself. At the end of a path it stays whole.
    nested: bool,
    of: El<'a>,
}
impl Part<'_> {
    /// Does it take the items of the array one after the other? (Not if it names a place.)
    pub fn through(&self) -> bool {
        self.open && self.place.is_none()
    }
}
/// Goes down to the value, or to an array on the way.
fn descend<'a>(mut e: El<'a>, mut path: &'a [Box<[u8]>]) -> (El<'a>, &'a [Box<[u8]>]) {
    while let Some((s, rest)) = path.split_first() {
        match e.t {
            DOC => (e, path) = (get(e.v, s).unwrap_or(El::MISSING), rest),
            ARRAY => return (e, path),
            _ => return (El::MISSING, &[]),
        }
    }
    (e, path)
}
/// What stands in a key for an empty array.
const NOTHING: El = El { t: UNDEF, key: b"", v: b"" };

/// What is done with the values.
pub trait Joint {
    /// Some of the paths have met an array.
    fn array(&mut self, parts: &[Part]) -> Res<()>;
    /// All paths are at their ends.
    fn values(&mut self, parts: &[Part]) -> Res<()>;
}
/// Gives `to` every combination of values that the paths have together in a document.
///
/// All go down until they have a value or meet an array, which must be the same one. Then they go on together in each of its items.
/// One that names a place in it has its own item in all of them, and what it finds there counts as found one step later: so MongoDB does it, and
/// which arrays are parallel depends on that.
pub fn follow(doc: &[u8], paths: &[(Path, bool)], to: &mut impl Joint) -> Res<()> {
    let root = El { t: DOC, key: b"", v: doc };
    go(root, paths.iter().map(|(p, _)| Part { e: root, rest: &p.segs, open: false, place: None }).collect(), to)
}
/// `d`: where those paths go on that are not at their ends.
fn go<'a>(d: El<'a>, mut parts: Vec<Part<'a>>, to: &mut impl Joint) -> Res<()> {
    let mut array: Option<El> = None;
    let mut whole = false;
    for p in &mut parts {
        p.open = false;
        let Some(s) = p.rest.first() else { continue };
        let there = d.t == DOC && get(d.v, s).is_some();
        (p.e, p.rest) = match p.place.take() {
            Some(x) if there => return ambiguous(s, &x.of),
            Some(x) => {
                whole |= x.nested;
                (x.e, x.rest)
            }
            None => descend(d, p.rest),
        };
        if p.e.t != ARRAY {
            continue;
        }
        if let Some(a) = array.filter(|a| a.v.as_ptr() != p.e.v.as_ptr()) {
            return err(CANNOT_INDEX_PARALLEL_ARRAYS, format!("cannot index parallel arrays [{}] [{}]", String::from_utf8_lossy(p.e.key), String::from_utf8_lossy(a.key)));
        }
        array = Some(p.e);
        p.open = true;
    }
    let Some(a) = array else { return to.values(&parts) };
    for p in parts.iter_mut().filter(|p| p.open) {
        let item = p.rest.first().and_then(|s| seg_index(s)).and_then(|i| iter(a.v).nth(i));
        p.place = item.map(|x| {
            let (e, rest) = descend(x, &p.rest[1..]);
            Place { e, rest, nested: x.t == ARRAY, of: a }
        });
    }
    to.array(&parts)?;
    if is_empty(a.v) {
        for p in parts.iter_mut().filter(|p| p.open) {
            (p.e, p.rest) = (if p.rest.is_empty() { NOTHING } else { El::MISSING }, &[]);
        }
        return go(El::MISSING, parts, to);
    }
    // whether the items make any difference
    let vary = parts.iter().any(|p| p.through() && !(whole && p.rest.is_empty()));
    for (i, x) in iter(a.v).enumerate() {
        if i > 0 && !vary {
            // they only have to have no field that is named like a place
            match parts.iter().filter(|p| p.place.is_some()).find(|p| x.t == DOC && get(x.v, &p.rest[0]).is_some()) {
                Some(p) => return ambiguous(&p.rest[0], &a),
                None => continue,
            }
        }
        let mut next = parts.clone();
        for p in next.iter_mut().filter(|p| p.open && p.rest.is_empty() && !whole) {
            p.e = x;
        }
        go(if x.t == DOC { x } else { El::MISSING }, next, to)?;
    }
    Ok(())
}
fn ambiguous<T>(name: &[u8], items: &El) -> Res<T> {
    let (name, items) = (String::from_utf8_lossy(name), crate::types::show::json(&El { t: DOC, ..*items }));
    err(16746, format!("Ambiguous field name found in array (do not use numeric field names in embedded elements in an array), field: '{name}' for array: {items}"))
}
/// The key that these values make, and whether it had to be cut.
pub fn key(parts: &[Part], paths: &[(Path, bool)]) -> (Vec<u8>, bool) {
    let mut o = Vec::with_capacity(32);
    parts.iter().zip(paths).for_each(|(p, (_, desc))| encode_dir(&p.e, *desc, &mut o));
    let long = o.len() > MAX_KEY;
    if long {
        cut_key(&mut o);
    }
    (o, long)
}
/// Writes the values as a document, with their paths as names.
pub fn write(parts: &[Part], paths: &[(Path, bool)], o: &mut Vec<u8>) {
    let d = o.begin();
    for (p, (path, _)) in parts.iter().zip(paths) {
        o.raw(if p.e.t == MISSING { NULL } else { p.e.t }, path.s.as_bytes(), p.e.v);
    }
    o.end(d);
}

/// Finds the lowest key.
struct Least<'a> {
    sort: &'a [(Path, bool)],
    key: Option<Vec<u8>>,
    /// The values that gave it, if they are asked for.
    values: Option<Vec<u8>>,
    size: usize,
}
impl Joint for Least<'_> {
    fn array(&mut self, _: &[Part]) -> Res<()> {
        Ok(())
    }
    fn values(&mut self, parts: &[Part]) -> Res<()> {
        let (k, _) = key(parts, self.sort);
        // as many as an index may have
        self.size += k.len() + 24;
        too_large(self.size, "")?;
        if self.key.as_ref().is_none_or(|had| k < *had) {
            if let Some(v) = &mut self.values {
                v.clear();
                write(parts, self.sort, v);
            }
            self.key = Some(k);
        }
        Ok(())
    }
}
/// The lowest key that a sort by several fields could give a document in which they share an array.
pub fn least_key(doc: &[u8], sort: &[(Path, bool)]) -> Res<Vec<u8>> {
    let mut l = Least { sort, key: None, values: None, size: 0 };
    follow(doc, sort, &mut l)?;
    Ok(l.key.unwrap_or_default())
}
/// The values that gave this key, as a document.
pub fn least_values(doc: &[u8], sort: &[(Path, bool)]) -> Res<Vec<u8>> {
    let mut l = Least { sort, key: None, values: Some(vec![]), size: 0 };
    follow(doc, sort, &mut l)?;
    Ok(l.values.unwrap_or_default())
}
