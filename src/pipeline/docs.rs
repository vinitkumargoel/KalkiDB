//! Documents on their way through a pipeline.
use crate::base::{err::*, work};
use crate::engine::exec::sort_key;
use crate::language::{meta, query::Path};
use crate::types::{bson::*, show};

/// Looks at a document that leaves the pipeline.
pub fn fits(doc: &[u8]) -> Res<()> {
    const MOST: usize = MAX_DOC + 16384;
    if doc.len() > MOST { err(BSON_OBJECT_TOO_LARGE, format!("Serializing Document failed :: caused by :: Size {} exceeds maximum {MOST}", doc.len())) } else { Ok(()) }
}
/// Looks at a document a stage made: later stages and clients must be able to handle it.
pub fn made(doc: &[u8]) -> Res<()> {
    work::spend(doc.len() / 64 + 1)?;
    work::room(doc.len())?;
    if runs_deep(doc) {
        return err(OVERFLOW, "cannot convert document to BSON because it exceeds the limit of 200 levels of nesting");
    }
    Ok(())
}
/// The value at a path, which arrays end.
pub fn under<'a>(doc: &'a [u8], segs: &[Box<[u8]>]) -> Option<El<'a>> {
    let (last, first) = segs.split_last()?;
    let d = first.iter().try_fold(doc, |d, s| get(d, s).filter(|e| e.t == DOC).map(|e| e.v))?;
    get(d, last)
}
/// A value as messages of running stages show it.
pub fn shown(e: &El) -> String {
    let list = |names: bool| {
        let one = |x: El| if names { format!("{}: {}", String::from_utf8_lossy(x.key), shown(&x)) } else { shown(&x) };
        iter(e.v).take(100).map(one).collect::<Vec<_>>().join(", ")
    };
    match e.t {
        MISSING => "MISSING".into(),
        CODEWS => {
            let (code, scope) = code_of(e);
            format!("CodeWScope(\"{}\", {})", String::from_utf8_lossy(code), shown(&scope))
        }
        DOC => format!("{{{}}}", list(true)),
        ARRAY => format!("[{}]", list(false)),
        DATE => crate::types::date_format::iso(e.millis(), "Z").unwrap_or_default(),
        _ => show::json(e),
    }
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
