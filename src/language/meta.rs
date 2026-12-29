//! What stages know about a document that is not in it, which `$meta` gives: scores.
use crate::pipeline::{env::Env, stage::{Sink, Stage, Step}};
use crate::types::bson::*;
use crate::types::collation;
use crate::base::err::*;
use crate::language::expr::{Ex, SortSpec};
use crate::storage::index::Def;
use crate::language::query::{M, Path};
use crate::base::work::Mem;
use std::cell::{Cell, RefCell};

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
/// Everything that has a value only in some places.
pub const ANY: u8 = SCORE | DETAILS | TEXT | GEO | SORT;
/// Never known beforehand, only asked for: the record's number and the index key it was found by.
pub const RECORD: u8 = 32;
pub const INDEX: u8 = 64;
pub const UNSORTED: &str = "cannot use sortKey $meta projection without a sort";
/// Starts the name of a sort key that is not a field. No field name has it.
const MARK: u8 = 0;
const FOREIGN: &[u8] = b"foreign";

thread_local! {
    /// What is known of the document now going through the stages: `{score, scoreDetails}`, or no bytes at all.
    static NOW: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
    /// What the stages parsed so far tell the next one.
    static KNOWN: Cell<u8> = const { Cell::new(0) };
    /// What the parts parsed so far ask for.
    static ASKED: Cell<u8> = const { Cell::new(0) };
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
/// Gives also what the part it parses asks for.
pub fn asking<T>(f: impl FnOnce() -> Res<T>) -> Res<(T, u8)> {
    let was = ASKED.replace(0);
    let t = f();
    let asked = ASKED.replace(was);
    Ok((t?, asked))
}
pub fn ask(what: u8) {
    ASKED.set(ASKED.get() | what);
}
fn missing<T>(what: &str) -> Res<T> {
    err(40218, format!("query requires {what} metadata, but it is not available"))
}
const NAMES: [&str; 14] = ["timeseriesBucketMaxTime", "textScore", "geoNearDistance", "geoNearPoint", "sortKey", "score", "scoreDetails", "randVal", "recordId", "indexKey", "searchHighlights", "searchScoreDetails", "searchSequenceToken", "timeseriesBucketMinTime"];
/// The argument of a `$meta` expression.
pub fn parse(e: &El) -> Res<Ex> {
    let Some(name) = e.as_str() else { return err(17307, "$meta only supports string arguments") };
    match name {
        "score" if known() & (SCORE | TEXT) == 0 => return missing("score"),
        "scoreDetails" if known() & DETAILS == 0 => return missing("scoreDetails"),
        "textScore" if known() & TEXT == 0 => return missing("text score"),
        "searchScore" => return missing("$search score"),
        "vectorSearchScore" => return missing("$vectorSearch score"),
        "geoNearDistance" if known() & GEO == 0 => return missing("$geoNear distance"),
        "geoNearPoint" if known() & GEO == 0 => return missing("$geoNear point"),
        "geoNearDistance" | "geoNearPoint" => ask(GEO),
        "textScore" | "score" | "scoreDetails" => ask(TEXT & known()),
        "searchRootDocumentId" => return missing("$search root document id"),
        "stream" => return err(9692105, "Unsupported $meta field: stream"),
        "sortKey" if known() & SORT == 0 && known() & (FIND | FRESH) != 0 => {
            let place = if known() & FIND != 0 { "" } else { "Failed to determine whether query system can provide a DISTINCT_SCAN grouping :: caused by :: " };
            return err(BAD_VALUE, format!("{place}{UNSORTED}"));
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
    if matches!(m.as_str(), Some("score" | "textScore")) {
        ask(TEXT & known());
    }
    match m.as_str() {
        Some("score") if known() & (SCORE | TEXT) != 0 => by("\0score"),
        Some("textScore") if known() & TEXT != 0 => by("\0textScore"),
        Some("geoNearDistance") if known() & GEO != 0 => {
            ask(GEO);
            by("\0geoNearDistance")
        }
        Some("score") => missing("score"),
        Some("textScore") => missing("text score"),
        Some("searchScore") => missing("$search score"),
        Some("vectorSearchScore") => missing("$vectorSearch score"),
        Some("geoNearDistance") => missing("$geoNear distance"),
        // no document has such a number, so they are all the same
        Some("randVal") => by("\0randVal"),
        _ => err(31138, format!("Illegal $meta sort: {}", crate::language::args::shown_field(m))),
    }
}

// ---- running ----

/// What `$meta` gives. Documents of another collection may come without a score.
pub fn value(name: &str) -> Res<V<'static>> {
    if name.starts_with("$$") {
        return err(51144, format!("Builtin variable '{name}' is not available"));
    }
    // it may be the document around a sub-pipeline of which it tells something
    crate::base::work::chance();
    let v = NOW.with_borrow(|m| get(m, name.as_bytes()).map(|e| V::of(e).owned()));
    match v {
        None if matches!(name, "score" | "scoreDetails") && is_foreign() => missing(name),
        None if name == "textScore" && is_foreign() => missing("text score"),
        None if name.starts_with("geoNear") && is_foreign() => missing(if name == "geoNearPoint" { "$geoNear point" } else { "$geoNear distance" }),
        v => Ok(v.unwrap_or(V::new(MISSING, b""))),
    }
}
/// Did the document come from the collection of a `$unionWith`?
fn is_foreign() -> bool {
    NOW.with_borrow(|m| get(m, FOREIGN).is_some())
}
/// The value to sort by when the name is one from `sort_path`.
pub fn sorted_by(seg: &[u8]) -> Option<V<'static>> {
    let name = seg.strip_prefix(&[MARK])?;
    crate::base::work::chance();
    Some(NOW.with_borrow(|m| get(m, name).map(|e| V::of(e).owned())).unwrap_or(V::new(MISSING, b"")))
}
/// What a filter tells the parts after it.
pub fn of_filter(m: &M) -> u8 {
    (if m.has_text() { TEXT } else { 0 }) | (if m.near().is_some() { GEO } else { 0 })
}
/// What is known of the document now going through.
pub fn now() -> Vec<u8> {
    NOW.with_borrow(Vec::clone)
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
/// Runs the stages that follow with more known of the document.
pub fn also<T>(more: impl FnOnce(&mut Vec<u8>), f: impl FnOnce() -> T) -> T {
    let mut o = vec![];
    let a = o.begin();
    NOW.with_borrow(|m| if !m.is_empty() { iter(m).for_each(|e| o.el(&e)) });
    more(&mut o);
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
    if fields.len() > 1 && crate::engine::exec::over_array(doc, &fields) || fields.iter().any(|(p, _)| p.placed()) {
        let def = Def { key: fields, rule: collation::current(), ..Default::default() };
        joint = def.keys(doc)?.v.into_iter().min().and_then(|k| def.values_of(doc, &k));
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
                    None => crate::engine::exec::sort_value(doc, one),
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

/// The first of a pipeline's stages when others ask for things that only the query knows.
#[derive(Clone)]
pub struct Asks(pub u8);
impl Step for Asks {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        sink(doc, env)
    }
    fn asks(&self) -> u8 {
        self.0
    }
}
/// Marks a document of a `$unionWith`, which has no scores to give.
pub fn foreign(o: &mut Vec<u8>) {
    o.bool("foreign", true);
}
/// Comes last in the pipeline of a `$unionWith`.
#[derive(Clone)]
struct Foreign;
impl Step for Foreign {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        also(foreign, || sink(doc, env))
    }
}
/// Follows a sort when a later stage asks for its key.
#[derive(Clone)]
struct SortKey(SortSpec);
impl Step for SortKey {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let mut key = vec![];
        sort_values(doc, &self.0, &mut key)?;
        also(|o| o.extend_from_slice(&key), || sink(doc, env))
    }
}
/// Puts these stages in place.
pub fn place(v: &mut Vec<Stage>, asked: u8) {
    let near = matches!(v.first(), Some(Stage::GeoNear(_)));
    for s in v.iter_mut() {
        let Stage::Union(_, pipe, far) = s else { continue };
        far.iter_mut().for_each(|f| f.2 = asked & (RECORD | INDEX | GEO | TEXT));
        place(pipe, asked & (RECORD | INDEX));
        if asked & (GEO | TEXT) != 0 {
            pipe.push(Stage::Step(Box::new(Foreign)));
        }
    }
    // the first sort that MongoDB's query engine makes stays, and that of $geoNear is one
    if asked & SORT != 0 && !near {
        let mut i = 0;
        while i < v.len() {
            if let Stage::Sort(s) | Stage::Window { by: Ex::Const(_), sort: s, .. } = &v[i] {
                let key = SortKey(s.clone());
                i += 1;
                while matches!(v.get(i), Some(Stage::Limit(_) | Stage::Skip(_))) {
                    i += 1;
                }
                v.insert(i, Stage::Step(Box::new(key)));
            }
            i += 1;
        }
    }
    if asked & (GEO | SORT) != 0
        && let Some(Stage::GeoNear(g)) = v.first_mut()
    {
        g.tell = true;
    }
    if asked & (RECORD | INDEX | TEXT) != 0 && !v.first().is_some_and(Stage::source) {
        v.insert(0, Stage::Step(Box::new(Asks(asked & (RECORD | INDEX | TEXT)))));
    }
}
