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
}
/// The name that marks an array's own item, or one taken by its place: it is not expanded again.
const TAKEN: &[u8] = b"\0";
impl<'a> Part<'a> {
    /// Does it go through this array, which some path has met?
    pub fn through(&self, a: &El) -> bool {
        self.e.t == ARRAY && (self.e.key != TAKEN && self.e.v.as_ptr() == a.v.as_ptr() || !self.rest.is_empty())
    }
    /// Goes down to the value, or to an array that has to be expanded, which it gives.
    fn descend(&mut self) -> Res<Option<El<'a>>> {
        loop {
            match (self.e.t, self.rest.split_first()) {
                (DOC, Some((s, rest))) => {
                    self.e = get(self.e.v, s).unwrap_or(El::MISSING);
                    self.rest = if self.e.t == MISSING { &[] } else { rest };
                }
                (ARRAY, Some((s, rest))) if let Some(item) = seg_index(s).and_then(|i| iter(self.e.v).nth(i)) => {
                    if iter(self.e.v).any(|x| x.t == DOC && get(x.v, s).is_some()) {
                        let (name, items) = (String::from_utf8_lossy(s), crate::types::show::json(&El { t: DOC, ..self.e }));
                        return err(16746, format!("Ambiguous field name found in array (do not use numeric field names in embedded elements in an array), field: '{name}' for array: {items}"));
                    }
                    self.e = El { key: TAKEN, ..item };
                    self.rest = rest;
                    if rest.is_empty() && self.e.t == ARRAY && is_empty(self.e.v) {
                        self.e = NOTHING;
                    }
                }
                (ARRAY, _) if self.e.key != TAKEN || !self.rest.is_empty() => return Ok(Some(self.e)),
                (_, Some(_)) => {
                    self.e = El::MISSING;
                    self.rest = &[];
                }
                _ => return Ok(None),
            }
        }
    }
    /// Its place for one item of the array it goes through.
    fn item(&self, x: El<'a>) -> Part<'a> {
        match x.t {
            _ if self.rest.is_empty() => Part { e: El { key: TAKEN, ..x }, rest: &[] },
            DOC => Part { e: x, rest: self.rest },
            _ => Part { e: El::MISSING, rest: &[] },
        }
    }
}
/// What stands in a key for an empty array.
const NOTHING: El = El { t: UNDEF, key: b"", v: b"" };

/// What is done with the values.
pub trait Joint {
    /// Some of the paths have met this array.
    fn array(&mut self, parts: &[Part], a: &El) -> Res<()>;
    /// All paths are at their ends.
    fn values(&mut self, parts: &[Part]) -> Res<()>;
}
/// Gives `to` every combination of values that the paths have together in a document.
pub fn follow(doc: &[u8], paths: &[(Path, bool)], to: &mut impl Joint) -> Res<()> {
    let root = El { t: DOC, key: b"", v: doc };
    go(paths.iter().map(|(p, _)| Part { e: root, rest: &p.segs }).collect(), to)
}
fn go(mut parts: Vec<Part>, to: &mut impl Joint) -> Res<()> {
    let mut array: Option<El> = None;
    for p in &mut parts {
        let Some(b) = p.descend()? else { continue };
        if let Some(a) = array.filter(|a| a.v.as_ptr() != b.v.as_ptr()) {
            return err(CANNOT_INDEX_PARALLEL_ARRAYS, format!("cannot index parallel arrays [{}] [{}]", String::from_utf8_lossy(b.key), String::from_utf8_lossy(a.key)));
        }
        array = Some(b);
    }
    let Some(a) = array else { return to.values(&parts) };
    to.array(&parts, &a)?;
    for x in iter(a.v) {
        go(parts.iter().map(|p| if p.through(&a) { p.item(x) } else { *p }).collect(), to)?;
    }
    if is_empty(a.v) {
        let none = |p: &Part| Part { e: if p.rest.is_empty() { NOTHING } else { El::MISSING }, rest: &[] };
        go(parts.iter().map(|p| if p.through(&a) { none(p) } else { *p }).collect(), to)?;
    }
    Ok(())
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
    fn array(&mut self, _: &[Part], _: &El) -> Res<()> {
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
