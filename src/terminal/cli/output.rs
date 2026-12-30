//! What goes in and comes out: JSON from arguments and files, and results as lines of it.
use crate::language::ejson;
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::{Asked, BYTES, Done, Fail, LIMIT, REFUSED, fail, usage};
use crate::types::bson::*;
use std::io::Read;
use std::io::Write as _;

// ---- in and out ----

/// Writes to the standard output. Whoever read it may have gone, as `head` does: that is no failure.
pub(super) fn put(b: &[u8]) {
    let mut o = std::io::stdout().lock();
    if o.write_all(b).and_then(|_| o.flush()).is_err() {
        std::process::exit(0)
    }
}
pub(super) fn text(d: &[u8]) -> Done<Vec<u8>> {
    crate::base::work::begin(false, None, vec![]);
    let mut o = vec![];
    ejson::write_exact(d, &mut o)?;
    Ok(o)
}
pub(super) fn show(d: &[u8]) -> Done<()> {
    let mut o = text(d)?;
    o.push(b'\n');
    put(&o);
    Ok(())
}
/// Shows a result that says by itself that all went well.
pub(super) fn tell(f: impl FnOnce(&mut Vec<u8>)) -> Done<Option<Fail>> {
    show(&doc(|o| {
        o.i32("ok", 1);
        f(o)
    }))?;
    Ok(None)
}
/// What an argument stands for: itself, "-" the standard input, and "@name" a file.
pub(super) fn source(s: &str) -> Done<String> {
    let mut o = String::new();
    match s.strip_prefix('@') {
        _ if s == "-" => std::io::stdin().read_to_string(&mut o).map(|_| o).or_else(|e| usage(format!("the standard input: {e}"))),
        Some(f) => std::fs::read_to_string(f).or_else(|e| usage(format!("{f}: {e}"))),
        None => Ok(s.into()),
    }
}
/// One value of these types from extended JSON.
pub(super) fn parse(what: &str, s: &str, kinds: &[u8]) -> Done<V<'static>> {
    // the reader takes documents only
    let d = ejson::read_document(format!("{{\"v\":{s}\n}}").as_bytes()).or_else(|e| usage(format!("{what} is not valid JSON: {}. It needs double quotes around names and text, as in {{\"city\": \"Pune\"}}", e.msg)))?;
    let mut all = iter(&d);
    match (all.next(), all.next()) {
        (Some(e), None) if kinds.contains(&e.t) => Ok(V::of(e).owned()),
        (Some(e), None) => usage(format!("{what} has to be {}, not {}", kinds.iter().map(|t| if *t == DOC { "an object {..}" } else { "an array [..]" }).collect::<Vec<_>>().join(" or "), type_name(e.t))),
        _ => usage(format!("{what} is not one JSON value")),
    }
}
pub(super) fn json(what: &str, s: &str, kinds: &[u8]) -> Done<V<'static>> {
    parse(what, &source(s)?, kinds)
}
/// Several documents: an array, a single one, or one on each line.
pub(super) fn documents(what: &str, s: &str) -> Done<Vec<Vec<u8>>> {
    let s = source(s)?;
    let t = s.trim_start_matches('\u{feff}').trim();
    if t.starts_with('[') {
        let list = parse(what, t, &[ARRAY])?;
        return iter(&list.b).map(|e| if e.t == DOC { Ok(e.v.to_vec()) } else { usage(format!("{what}: item {} is {}, not an object", e.text_key(), type_name(e.t))) }).collect();
    }
    let lines: Vec<(usize, &str)> = t.lines().enumerate().filter(|l| !l.1.trim().is_empty()).collect();
    if lines.len() > 1 && lines.iter().all(|l| l.1.trim_start().starts_with('{') && l.1.trim_end().ends_with('}')) {
        return lines.iter().map(|(i, l)| parse(&format!("{what}, line {}", i + 1), l, &[DOC]).map(|v| v.b.into_owned())).collect();
    }
    if t.is_empty() { Ok(vec![]) } else { Ok(vec![parse(what, t, &[DOC])?.b.into_owned()]) }
}
/// The database and collection of an argument such as shop.orders. With --db, all of it is the collection, which may have dots. A database in the
/// address only counts when the argument names none: who writes shop.orders means the database shop, whatever the address says.
pub(super) fn target(a: &Asked, w: &Wire, i: usize) -> Done<(String, String)> {
    let s = a.need(i, "a collection")?;
    let (db, coll) = match (w.given(), s.split_once('.'), w.db()) {
        (Some(db), ..) => (db.to_string(), s),
        (None, Some((db, c)), _) => (db.to_string(), c),
        (None, None, Some(db)) => (db.to_string(), s),
        _ => return usage(format!("'{s}' names no database: write <database>.<collection>, such as shop.orders, or add --db")),
    };
    if db.is_empty() || coll.is_empty() || s.contains('\0') {
        return usage(format!("'{s}' is no collection: write <database>.<collection>, such as shop.orders"));
    }
    Ok((db, coll.into()))
}
pub(super) fn database(a: &Asked, w: &Wire) -> Done<String> {
    match (a.word(0), w.db()) {
        (Some(d), _) | (None, Some(d)) => Ok(d.into()),
        _ => a.need(0, "a database").map(String::from),
    }
}
/// The filter at this place, which may be left out where that harms nobody.
pub(super) fn filter(a: &Asked, i: usize) -> Done<Vec<u8>> {
    a.word(i).map_or(Ok(EMPTY.to_vec()), |s| Ok(json("the filter", s, &[DOC])?.b.into_owned()))
}
pub(super) fn copy(o: &mut Vec<u8>, name: &str, v: &Option<V>) {
    if let Some(v) = v {
        o.raw(v.t, name.as_bytes(), &v.b);
    }
}
/// An index is named by its name or its key.
pub(super) fn hint(a: &Asked, o: &mut Vec<u8>) -> Done<()> {
    match a.options.get("--hint") {
        Some(h) if h.trim_start().starts_with('{') => copy(o, "hint", &Some(json("--hint", h, &[DOC])?)),
        Some(h) => o.str("hint", h),
        None => {}
    }
    Ok(())
}

// ---- documents of a cursor ----

/// Shows documents until there are enough.
pub(super) struct Shown {
    pub(super) lines: bool,
    pub(super) limit: i64,
    most: usize,
    text: Vec<u8>,
    n: i64,
    bytes: usize,
    more: bool,
}
impl Shown {
    pub(super) fn new(a: &Asked) -> Done<Shown> {
        let limit = a.number::<i64>("--limit")?.unwrap_or(LIMIT);
        if limit < 0 {
            return usage("--limit needs a number from 0, which stands for all");
        }
        Ok(Shown { lines: a.has("--lines"), limit, most: a.number("--maxBytes")?.unwrap_or(BYTES), text: vec![], n: 0, bytes: 0, more: false })
    }
    pub(super) fn full(&self) -> bool {
        self.limit > 0 && self.n >= self.limit
    }
    /// Takes one more document. False: there is no room for it.
    pub(super) fn take(&mut self, d: &[u8]) -> Done<bool> {
        let t = text(d)?;
        // (the first one always has room, or nothing would ever come)
        if self.full() || self.most > 0 && self.n > 0 && self.bytes + t.len() > self.most {
            self.more = true;
            return Ok(false);
        }
        self.n += 1;
        self.bytes += t.len();
        if !self.lines && self.n > 1 {
            self.text.push(b',');
        }
        self.text.extend_from_slice(&t);
        if self.lines {
            self.text.push(b'\n');
            if self.text.len() > 1 << 16 {
                self.flush();
            }
        }
        Ok(true)
    }
    pub(super) fn flush(&mut self) {
        put(&std::mem::take(&mut self.text));
    }
    /// The end of the answer. `rest`: more fields for it.
    pub(super) fn end(mut self, rest: &[u8]) -> Done<()> {
        let tail = doc(|o| {
            o.int("count", self.n);
            o.bool("more", self.more);
            iter(rest).for_each(|e| o.el(&e));
        });
        let tail = text(&tail)?;
        if self.lines {
            self.flush();
            // the lines are documents only, so that programs can read them
            if self.more || !is_empty(rest) {
                let _ = std::io::stderr().write_all(&[&tail[..], b"\n"].concat());
            }
            return Ok(());
        }
        put(&[b"{\"ok\":1,\"documents\":[", &self.text[..], b"],", &tail[1..], b"\n"].concat());
        Ok(())
    }
}
/// All that a cursor gives, up to the limits. What is left of it is closed.
pub(super) fn drain(w: &mut Wire, db: &str, body: &[u8], s: &mut Shown) -> Done<()> {
    let mut d = w.call(db, body)?;
    loop {
        let Some(c) = get(&d, b"cursor").filter(|c| c.t == DOC) else { return Err(fail(REFUSED, "NoCursor", "the answer holds no documents")) };
        let (id, ns) = (get(c.v, b"id").map_or(0, |e| e.whole()), opt_str(c.v, "ns").unwrap_or("").to_string());
        let mut enough = false;
        for x in get(c.v, b"firstBatch").or_else(|| get(c.v, b"nextBatch")).into_iter().flat_map(|l| iter(l.v)) {
            if !s.take(x.v)? {
                enough = true;
                break;
            }
        }
        let coll = ns.split_once('.').map_or("", |n| n.1);
        if id == 0 {
            return Ok(());
        }
        if enough {
            let _ = w.call(
                db,
                &doc(|o| {
                    o.str("killCursors", coll);
                    o.raw(ARRAY, b"cursors", &V::array([V::i64(id)]).b);
                }),
            );
            return Ok(());
        }
        d = w.call(
            db,
            &doc(|o| {
                o.i64("getMore", id);
                o.str("collection", coll);
            }),
        )?;
    }
}
/// The documents of a list that is not limited, such as that of the indexes.
pub(super) fn all(w: &mut Wire, db: &str, body: &[u8]) -> Done<Vec<Vec<u8>>> {
    let mut d = w.call(db, body)?;
    let mut v = vec![];
    loop {
        let c = get(&d, b"cursor").map_or(EMPTY, |c| c.v);
        v.extend(get(c, b"firstBatch").or_else(|| get(c, b"nextBatch")).into_iter().flat_map(|l| iter(l.v)).map(|e| e.v.to_vec()));
        let id = get(c, b"id").map_or(0, |e| e.whole());
        if id == 0 {
            return Ok(v);
        }
        let ns = opt_str(c, "ns").unwrap_or("").to_string();
        d = w.call(
            db,
            &doc(|o| {
                o.i64("getMore", id);
                o.str("collection", ns.split_once('.').map_or("", |n| n.1));
            }),
        )?;
    }
}
pub(super) fn list(o: &mut Vec<u8>, name: &str, docs: impl Iterator<Item = Vec<u8>>) {
    let l = o.begin_el(ARRAY, name.as_bytes());
    docs.enumerate().for_each(|(i, d)| o.raw(DOC, &idx(i), &d));
    o.end(l);
}
