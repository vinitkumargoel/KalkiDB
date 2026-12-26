//! What stages know about a document that is not in it, which `$meta` gives: scores.
use crate::bson::*;
use crate::collation;
use crate::err::*;
use crate::expr::Ex;
use crate::index::Def;
use crate::query::{M, Path};
use std::cell::{Cell, RefCell};

pub const SCORE: u8 = 1;
pub const DETAILS: u8 = 2;
pub const TEXT: u8 = 4;
/// The distance and the place that $geoNear and $near found.
pub const GEO: u8 = 8;
/// The documents come out of a sort.
pub const SORT: u8 = 16;
/// Never known beforehand, only asked for: the record's number and the index key it was found by.
pub const RECORD: u8 = 32;
pub const INDEX: u8 = 64;
/// A find with no sort, which must not ask for its keys.
pub const UNSORTED: u8 = 128;
/// Starts the name of a sort key that is not a field. No field name has it.
const MARK: u8 = 0;

thread_local! {
    /// What is known of the document now going through the stages: `{score, scoreDetails}`, or no bytes at all.
    static NOW: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
    /// What the stages parsed so far tell the next one.
    static KNOWN: Cell<u8> = const { Cell::new(0) };
    /// What the running command asks for of the things that take work to find: all but SCORE and DETAILS.
    static ASKED: Cell<u8> = const { Cell::new(0) };
}

// ---- parsing ----

pub fn known() -> u8 {
    KNOWN.get()
}
pub fn set_known(what: u8) {
    KNOWN.set(what);
}
/// A command starts with 0; each `$meta` it has adds what it needs.
pub fn asked() -> u8 {
    ASKED.get()
}
pub fn set_asked(what: u8) {
    ASKED.set(what);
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
/// The argument of a `$meta` expression.
pub fn parse(e: &El) -> Res<Ex> {
    let Some(name) = e.as_str() else { return err(17307, "$meta only supports string arguments") };
    match name {
        "score" if known() & SCORE == 0 => return missing("score"),
        "scoreDetails" if known() & DETAILS == 0 => return missing("scoreDetails"),
        "textScore" if known() & TEXT == 0 => return missing("text score"),
        "searchScore" => return missing("$search score"),
        "vectorSearchScore" => return missing("$vectorSearch score"),
        "geoNearDistance" if known() & GEO == 0 => return missing("$geoNear distance"),
        "geoNearPoint" if known() & GEO == 0 => return missing("$geoNear point"),
        "searchRootDocumentId" => return missing("$search root document id"),
        "stream" => return err(9692105, "Unsupported $meta field: stream"),
        "sortKey" if known() & UNSORTED != 0 => return bad("cannot use sortKey $meta projection without a sort"),
        "sortKey" if known() & SORT == 0 => return Ok(Ex::Const(V::own(ARRAY, EMPTY.to_vec()))),
        "sortKey" => ASKED.set(asked() | SORT),
        "recordId" => ASKED.set(asked() | RECORD),
        "indexKey" => ASKED.set(asked() | INDEX),
        "textScore" => ASKED.set(asked() | TEXT),
        "geoNearDistance" | "geoNearPoint" => ASKED.set(asked() | GEO),
        "score" | "scoreDetails" => {}
        "randVal" | "searchHighlights" | "searchScoreDetails" | "searchSequenceToken" | "timeseriesBucketMinTime" => {}
        _ => return err(17308, format!("Unsupported $meta field: {name}")),
    }
    Ok(Ex::Fn("$meta", vec![Ex::Const(V::own(STR, e.v.to_vec()))]))
}
/// The sort key for `{field: {$meta: ...}}`.
pub fn sort_path(m: &El) -> Res<Path> {
    let key = |s: &str| Ok(Path { s: s.into(), segs: vec![s.as_bytes().into()] });
    match m.as_str() {
        Some("score") if known() & SCORE != 0 => key("\0score"),
        Some("textScore") if known() & TEXT != 0 => {
            ASKED.set(asked() | TEXT);
            key("\0textScore")
        }
        Some("geoNearDistance") if known() & GEO != 0 => {
            ASKED.set(asked() | GEO);
            key("\0geoNearDistance")
        }
        Some("score") => missing("score"),
        Some("textScore") => missing("text score"),
        Some("searchScore") => missing("$search score"),
        Some("vectorSearchScore") => missing("$vectorSearch score"),
        Some("geoNearDistance") => missing("$geoNear distance"),
        // Nothing gives documents such a number, so they are all the same.
        Some("randVal") => key("\0randVal"),
        _ => err(31138, format!("Illegal $meta sort: {}", crate::stage::shown_field(m))),
    }
}

/// What a filter tells the stages after it.
pub fn of_filter(m: &M) -> u8 {
    (if m.has_text() { TEXT } else { 0 }) | (if m.near().is_some() { GEO } else { 0 })
}

// ---- running ----

/// Adds the values a document is sorted by to what is known of it.
pub fn sorted(doc: &[u8], sort: &[(Path, bool)], o: &mut Vec<u8>) -> Res<()> {
    let fields: Vec<_> = sort.iter().filter(|s| !s.0.s.starts_with(MARK as char)).cloned().collect();
    let def = Def { key: fields, rule: collation::current(), ..Default::default() };
    let found = def.keys(doc)?.v.into_iter().min().and_then(|k| def.values_of(doc, &k)).unwrap_or(EMPTY.to_vec());
    let mut found = iter(&found);
    let none = El { t: NULL, key: b"", v: b"" };
    let of = |s: &(Path, bool)| match s.0.segs.first().and_then(|s| sorted_by(s)) {
        Some(v) => v,
        None => V::of(found.next().filter(|e| e.t != MISSING).unwrap_or(none)).owned(),
    };
    let values = V::array(sort.iter().map(of));
    o.raw(ARRAY, b"sortKey", &values.b);
    Ok(())
}
/// What is known of the document now going through.
pub fn now() -> Vec<u8> {
    NOW.with_borrow(Vec::clone)
}

/// What `$meta` gives. Documents of another collection may come without a score.
pub fn value(name: &str) -> Res<V<'static>> {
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
