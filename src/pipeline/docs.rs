//! Documents on their way through a pipeline.
use crate::base::err::*;
use crate::language::sort_key::sort_key;
use crate::language::{meta, query::Path};
use crate::types::bson::*;

/// Looks at a document that leaves the pipeline.
pub fn fits(doc: &[u8]) -> Res<()> {
    const MOST: usize = MAX_DOC + 16384;
    if doc.len() > MOST { err(BSON_OBJECT_TOO_LARGE, format!("Serializing Document failed :: caused by :: Size {} exceeds maximum {MOST}", doc.len())) } else { Ok(()) }
}
/// The value at a path, which arrays end.
pub fn under<'a>(doc: &'a [u8], segs: &[Box<[u8]>]) -> Option<El<'a>> {
    let (last, first) = segs.split_last()?;
    let d = first.iter().try_fold(doc, |d, s| get(d, s).filter(|e| e.t == DOC).map(|e| e.v))?;
    get(d, last)
}
/// The documents that follow one another.
pub fn docs(mut d: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let n = if d.is_empty() { return None } else { rd32(d) as usize };
        let (one, rest) = d.split_at(n);
        d = rest;
        Some(one)
    })
}
pub fn each_doc(mut d: &[u8], mut f: impl FnMut(usize, &[u8])) {
    let mut i = 0;
    while !d.is_empty() {
        let n = rd32(d) as usize;
        f(i, &d[..n]);
        d = &d[n..];
        i += 1;
    }
}
/// The key a document has among others in a sort.
pub fn order_key(doc: &[u8], by: &[(Path, bool)], k: &mut Vec<u8>) -> Res<()> {
    match by {
        // an _id that is an array counts as a whole
        [(p, down)] if p.s == "_id" => encode_dir(&get(doc, b"_id").unwrap_or(El { t: NULL, key: b"", v: b"" }), *down, k),
        _ => sort_key(doc, by, k)?,
    }
    Ok(())
}
/// Just these fields of a document, and what `path` is in.
pub(super) fn cut(doc: &[u8], names: &[String], path: &Path, o: &mut Vec<u8>) {
    let a = o.begin();
    iter(doc).filter(|e| names.iter().any(|n| n.as_bytes() == e.key) || path.s.as_bytes().starts_with(e.key)).for_each(|e| o.raw(e.t, e.key, e.v));
    o.end(a);
}
/// A copy of a document, with what is known of it.
pub(super) fn held(doc: &[u8]) -> Vec<u8> {
    let mut o = doc.to_vec();
    meta::keep(&mut o);
    o
}
