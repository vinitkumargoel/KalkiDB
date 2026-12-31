//! What stages know about a document that is not in it, which `$meta` gives: scores.
pub use crate::language::context::{ask, asking, ending, joined, known, knowing, lacking, set_joined, set_known_meta as set_known, set_searched, unsearched};
use crate::language::context::searched;
use crate::types::bson::*;
use crate::types::collation;
use crate::base::err::*;
use crate::language::expr::Ex;
use crate::language::joint::least_values;
use crate::language::sort_key::{over_array, sort_value};
use crate::language::query::{M, Path};
use std::cell::RefCell;

pub const SCORE: u8 = 1;
pub const DETAILS: u8 = 2;
pub const TEXT: u8 = 4;
/// The distance and the place that $geoNear and $near found.
pub const GEO: u8 = 8;
/// The documents come out of a sort.
pub const SORT: u8 = 16;
/// Nothing but a `$match` came before.
pub const FRESH: u8 = 32;
/// This is a find.
pub const FIND: u8 = 64;
/// The documents come from no collection: nobody checks what is known of them, and what is not is missing.
pub const UNTOLD: u8 = 128;
/// What a router says of documents that shards give: they may know anything.
pub const AFAR: u8 = !UNTOLD;
/// Everything that has a value only in some places.
pub const ANY: u8 = SCORE | DETAILS | TEXT | GEO | SORT;
/// Never known beforehand, only asked for: the record's number and the index key it was found by.
pub const RECORD: u8 = 32;
pub const INDEX: u8 = 64;
pub const UNSORTED: &str = "cannot use sortKey $meta projection without a sort";
/// How MongoDB begins an error in the first stages, which its query engine looks at first.
const UNDECIDED: &str = "Failed to determine whether query system can provide a DISTINCT_SCAN grouping";
/// Starts the name of a sort key that is not a field. No field name has it.
const MARK: u8 = 0;

thread_local! {
    /// What is known of the document now going through the stages: `{score, scoreDetails}`, or no bytes at all. Stages hand on documents
    /// alone, and most of them know nothing of this. Only `with` changes it. A stage that hands on a document of its own making while
    /// another goes through does so with `unknown`.
    static NOW: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
}

// ---- parsing ----

pub fn missing<T>(what: &str) -> Res<T> {
    err(40218, format!("query requires {what} metadata, but it is not available"))
}
const NAMES: [&str; 16] = ["searchScore", "vectorSearchScore", "timeseriesBucketMaxTime", "textScore", "geoNearDistance", "geoNearPoint", "sortKey", "score", "scoreDetails", "randVal", "recordId", "indexKey", "searchHighlights", "searchScoreDetails", "searchSequenceToken", "timeseriesBucketMinTime"];
/// Refuses to tell what no document has here, and notes when those of another pipeline lack it.
fn needs(bits: u8, what: &'static str) -> Res<()> {
    if known() & bits == 0 {
        return missing(what);
    }
    if joined() & bits == 0 {
        crate::language::context::lack(what);
    }
    ask(bits);
    Ok(())
}
/// The kinds that have a value only behind certain stages, and what the messages call them.
fn told(name: &str) -> Option<(u8, &'static str)> {
    Some(match name {
        "score" => (SCORE, "score"),
        "scoreDetails" => (DETAILS, "scoreDetails"),
        "textScore" => (TEXT, "text score"),
        "geoNearDistance" => (GEO, "$geoNear distance"),
        "geoNearPoint" => (GEO, "$geoNear point"),
        // without a search before, nothing has these, whatever else gives scores
        "searchScore" => (if searched() { SCORE } else { 0 }, "$search score"),
        "vectorSearchScore" => (if searched() { SCORE } else { 0 }, "$vectorSearch score"),
        // nothing here gives this one
        "searchRootDocumentId" => (0, "$search root document id"),
        _ => return None,
    })
}
/// Is this one of the kinds that need a stage before, where nobody checks that there was one?
fn untold(name: &str) -> bool {
    known() & UNTOLD != 0 && if name == "sortKey" { known() & SORT == 0 } else { told(name).is_some_and(|t| known() & t.0 == 0) }
}
/// The argument of a `$meta` expression.
pub fn parse(e: &El) -> Res<Ex> {
    let Some(name) = e.as_str() else { return err(17307, "$meta only supports string arguments") };
    if untold(name) {
        return Ok(Ex::Const(V::new(MISSING, b"")));
    }
    if let Some((bits, what)) = told(name) {
        needs(bits, what)?;
    }
    match name {
        // without a stage that gives scores it is that of the text
        "score" => ask(TEXT & known()),
        "stream" => return err(9692105, "Unsupported $meta field: stream"),
        "sortKey" if known() & SORT == 0 && known() & (FIND | FRESH) != 0 => {
            let e = Err { code: BAD_VALUE, msg: UNSORTED.into(), extra: vec![] };
            return Err(if known() & FIND != 0 { e } else { e.inside(UNDECIDED) });
        }
        "sortKey" if known() & SORT == 0 => return Ok(Ex::Const(V::own(ARRAY, EMPTY.to_vec()))),
        "sortKey" => ask(SORT),
        "recordId" => ask(RECORD),
        "indexKey" => ask(INDEX),
        _ => {}
    }
    match NAMES.iter().find(|n| **n == name) {
        Some(n) => Ok(Ex::Meta(n)),
        None => err(17308, format!("Unsupported $meta field: {name}")),
    }
}
/// The sort key for `{field: {$meta: ...}}`.
pub fn sort_path(m: &El) -> Res<Path> {
    let by = |s: &str| Ok(Path { s: s.into(), segs: vec![s.as_bytes().into()] });
    if let Some((bits, what)) = m.as_str().and_then(told).filter(|t| t.0 != DETAILS && t.1 != "$geoNear point" && t.1 != "$search root document id") {
        if m.as_str().is_some_and(untold) {
            // nor has any document this
            return by("\0randVal");
        }
        needs(bits, what).map_err(|e| if known() & FRESH != 0 { e.inside(UNDECIDED) } else { e })?;
    }
    match m.as_str() {
        Some("score") => {
            ask(TEXT & known());
            by("\0score")
        }
        Some("textScore") => by("\0textScore"),
        Some("searchScore") => by("\0searchScore"),
        Some("vectorSearchScore") => by("\0vectorSearchScore"),
        Some("geoNearDistance") => by("\0geoNearDistance"),
        // no document has such a number, so they are all the same
        Some("randVal") => by("\0randVal"),
        _ => err(31138, format!("Illegal $meta sort: {}", crate::language::args::shown_field(m))),
    }
}

// ---- running ----

/// What `$meta` gives: missing for a document that came without it.
pub fn value(name: &str) -> Res<V<'static>> {
    if name.starts_with("$$") {
        return err(51144, format!("Builtin variable '{name}' is not available"));
    }
    Ok(told_now(name.as_bytes()))
}
fn told_now(name: &[u8]) -> V<'static> {
    // it is not in the document, so nobody may take the document's fields for all that a result comes from
    crate::base::work::chance();
    NOW.with_borrow(|m| get(m, name).map(|e| V::of(e).owned())).unwrap_or(V::new(MISSING, b""))
}
/// The value to sort by when the name is one from `sort_path`.
pub fn sorted_by(seg: &[u8]) -> Option<V<'static>> {
    seg.strip_prefix(&[MARK]).map(told_now)
}
/// What a filter tells the parts after it.
pub fn of_filter(m: &M) -> u8 {
    (if m.has_text() { TEXT | SCORE } else { 0 }) | (if m.near().is_some() { GEO } else { 0 })
}
/// What is known of the document now going through.
pub fn now() -> Vec<u8> {
    NOW.with_borrow(Vec::clone)
}
/// Runs the stages that follow on a document that these things are known of.
pub fn with<T>(meta: Vec<u8>, f: impl FnOnce() -> T) -> T {
    struct Back(Vec<u8>);
    impl Drop for Back {
        fn drop(&mut self) {
            NOW.set(std::mem::take(&mut self.0));
        }
    }
    let _back = Back(NOW.replace(meta));
    f()
}
/// Runs them on a document that nothing is known of: a stage made it, or another pipeline begins.
pub fn unknown<T>(f: impl FnOnce() -> T) -> T {
    with(vec![], f)
}
/// Writes what is known after the document it belongs to, for a stage that holds documents back.
pub fn keep(o: &mut Vec<u8>) {
    NOW.with_borrow(|m| o.extend_from_slice(m));
}
/// Passes on a document that a stage held.
pub fn give<T>(held: &[u8], f: impl FnOnce(&[u8]) -> T) -> T {
    let (doc, meta) = held.split_at(rd32(held) as usize);
    let meta = if meta.len() > EMPTY.len() { meta.to_vec() } else { vec![] };
    with(meta, || f(doc))
}
/// The field in which a shard's documents carry this to a router: always the last.
const FIELD: &str = "$meta";
/// Adds it to the document that begins at `at` and ends `o`.
pub fn tag(o: &mut Vec<u8>, at: usize, what: &[u8]) {
    o.pop();
    o.doc(FIELD, if what.is_empty() { EMPTY } else { what });
    o.end(at);
}
/// Takes a document and what a shard knows of it apart.
pub fn untag(d: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let Some(e) = iter(d).last().filter(|e| e.key == FIELD.as_bytes() && e.t == DOC) else { return (d.to_vec(), vec![]) };
    let mut o = d[..d.len() - 1 - e.v.len() - FIELD.len() - 2].to_vec();
    o.end(0);
    (o, if is_empty(e.v) { vec![] } else { e.v.to_vec() })
}
/// Like `keep`, but writes an empty document when nothing is known.
pub fn keep_apart(o: &mut Vec<u8>) {
    let had = o.len();
    keep(o);
    if o.len() == had {
        o.extend_from_slice(EMPTY);
    }
}
/// Runs the stages that follow with more known of the document. What it says anew takes the place of what was known.
pub fn also<T>(more: impl FnOnce(&mut Vec<u8>), f: impl FnOnce() -> T) -> T {
    let mut o = vec![];
    let a = o.begin();
    more(&mut o);
    let mut old = vec![];
    NOW.with_borrow(|m| iter(m).filter(|e| !elements(&o[a + 4..]).any(|n| n.key == e.key)).for_each(|e| old.el(&e)));
    o.extend_from_slice(&old);
    o.end(a);
    with(o, f)
}
/// The same with less: a new document is no record.
pub fn anew<T>(f: impl FnOnce() -> T) -> T {
    let mut o = vec![];
    let record = |e: &El| e.key == b"recordId";
    if !NOW.with_borrow(|m| !m.is_empty() && iter(m).any(|e| record(&e))) {
        return f();
    }
    let a = o.begin();
    NOW.with_borrow(|m| iter(m).filter(|e| !record(e)).for_each(|e| o.el(&e)));
    o.end(a);
    with(o, f)
}
/// Writes a value with its texts, at any depth, as the bytes that the collation compares. They need not be valid UTF-8.
fn collated(c: &collation::Collation, key: &[u8], v: &El, o: &mut Vec<u8>) {
    match v.t {
        STR => {
            let a = o.begin_el(STR, key);
            c.key(&v.text(), o);
            o.push(0);
            let n = (o.len() - a - 4) as u32;
            o[a..a + 4].copy_from_slice(&n.to_le_bytes());
        }
        DOC | ARRAY => {
            let a = o.begin_el(v.t, key);
            iter(v.v).for_each(|e| collated(c, e.key, &e, o));
            o.end(a);
        }
        t => o.raw(t, key, v.v),
    }
}
/// The values a document was sorted by. Under a collation they compare byte by byte as they were sorted, as in MongoDB.
pub fn sort_values(doc: &[u8], sort: &[(Path, bool)], o: &mut Vec<u8>) -> Res<()> {
    // fields inside one array are compared item by item, together, and an item an array gives by its place whole
    let fields: Vec<_> = sort.iter().filter(|s| s.0.segs.first().is_none_or(|s| sorted_by(s).is_none())).cloned().collect();
    let mut joint = None;
    if fields.len() > 1 && over_array(doc, &fields) || fields.iter().any(|(p, _)| p.placed()) {
        joint = Some(least_values(doc, &fields)?);
    }
    let mut joint = joint.as_deref().map(iter);
    let a = o.begin_el(ARRAY, b"sortKey");
    for (i, one) in sort.iter().enumerate() {
        match one.0.segs.first().and_then(|s| sorted_by(s)) {
            Some(v) => {
                let v = v.el();
                o.raw(if v.t == MISSING { NULL } else { v.t }, i.to_string().as_bytes(), v.v);
            }
            None => {
                let v = match joint.as_mut().and_then(Iterator::next) {
                    Some(e) if e.t == MISSING => V::null(),
                    Some(e) => V::of(e).owned(),
                    None => sort_value(doc, one),
                };
                match collation::current() {
                    Some(c) => collated(c, i.to_string().as_bytes(), &v.el(), o),
                    None => o.raw(v.t, i.to_string().as_bytes(), &v.b),
                }
            }
        }
    }
    o.end(a);
    Ok(())
}
