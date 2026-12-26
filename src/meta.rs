//! What stages know about a document that is not in it, which `$meta` gives: scores.
use crate::bson::*;
use crate::err::*;
use crate::expr::Ex;
use crate::query::Path;
use std::cell::{Cell, RefCell};

pub const SCORE: u8 = 1;
pub const DETAILS: u8 = 2;
/// Starts the name of a sort key that is not a field. No field name has it.
const MARK: u8 = 0;

thread_local! {
    /// What is known of the document now going through the stages: `{score, scoreDetails}`, or no bytes at all.
    static NOW: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
    /// What the stages parsed so far tell the next one.
    static KNOWN: Cell<u8> = const { Cell::new(0) };
}

// ---- parsing ----

pub fn known() -> u8 {
    KNOWN.get()
}
pub fn set_known(what: u8) {
    KNOWN.set(what);
}
/// Parses a part whose documents carry only what `what` says.
pub fn knowing<T>(what: u8, f: impl FnOnce() -> T) -> T {
    let was = KNOWN.replace(what);
    let t = f();
    KNOWN.set(was);
    t
}
fn missing<T>(what: &str) -> Res<T> {
    err(40218, format!("query requires {what} metadata, but it is not available"))
}
const NAMES: [&str; 9] = ["score", "scoreDetails", "randVal", "recordId", "indexKey", "searchHighlights", "searchScoreDetails", "searchSequenceToken", "timeseriesBucketMinTime"];
/// The argument of a `$meta` expression.
pub fn parse(e: &El) -> Res<Ex> {
    let Some(name) = e.as_str() else { return err(17307, "$meta only supports string arguments") };
    match name {
        "score" if known() & SCORE == 0 => return missing("score"),
        "scoreDetails" if known() & DETAILS == 0 => return missing("scoreDetails"),
        "textScore" => return missing("text score"),
        "searchScore" => return missing("$search score"),
        "vectorSearchScore" => return missing("$vectorSearch score"),
        "geoNearDistance" => return missing("$geoNear distance"),
        "geoNearPoint" => return missing("$geoNear point"),
        "searchRootDocumentId" => return missing("$search root document id"),
        "stream" => return err(9692105, "Unsupported $meta field: stream"),
        "sortKey" => return Ok(Ex::Const(V::own(ARRAY, EMPTY.to_vec()))),
        _ => {}
    }
    match NAMES.iter().find(|n| **n == name) {
        Some(n) => Ok(Ex::Meta(n)),
        None => err(17308, format!("Unsupported $meta field: {name}")),
    }
}
/// The sort key for `{field: {$meta: ...}}`.
pub fn sort_path(m: &El) -> Res<Path> {
    match m.as_str() {
        Some("score") if known() & SCORE != 0 => Ok(Path { s: "\0score".into(), segs: vec![b"\0score"[..].into()] }),
        Some("score") => missing("score"),
        Some("textScore") => missing("text score"),
        Some("searchScore") => missing("$search score"),
        Some("vectorSearchScore") => missing("$vectorSearch score"),
        Some("geoNearDistance") => missing("$geoNear distance"),
        _ => err(31138, format!("Illegal $meta sort: {}", crate::stage::shown_field(m))),
    }
}

// ---- running ----

/// What `$meta` gives. Documents of another collection may come without a score.
pub fn value(name: &str) -> Res<V<'static>> {
    if name.starts_with("$$") {
        return err(51144, format!("Builtin variable '{name}' is not available"));
    }
    let v = NOW.with_borrow(|m| get(m, name.as_bytes()).map(|e| V::of(e).owned()));
    match v {
        None if matches!(name, "score" | "scoreDetails") => missing(name),
        v => Ok(v.unwrap_or(V::new(MISSING, b""))),
    }
}
/// The value to sort by when the name is one from `sort_path`.
pub fn sorted_by(seg: &[u8]) -> Option<V<'static>> {
    let name = seg.strip_prefix(&[MARK])?;
    Some(NOW.with_borrow(|m| get(m, name).map(|e| V::of(e).owned())).unwrap_or(V::new(MISSING, b"")))
}
/// Runs the stages that follow on a document that these things are known of.
pub fn with<T>(meta: Vec<u8>, f: impl FnOnce() -> T) -> T {
    let was = NOW.replace(meta);
    let t = f();
    NOW.set(was);
    t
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
/// Like `keep`, but writes an empty document when nothing is known.
pub fn keep_apart(o: &mut Vec<u8>) {
    let had = o.len();
    keep(o);
    if o.len() == had {
        o.extend_from_slice(EMPTY);
    }
}
