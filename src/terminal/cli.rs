//! `kalkidb find`, `kalkidb insert` and the others: one operation on a running server from the command line, for AI agents and scripts.
//! What goes in and comes out is JSON, errors too, and each kind of failure ends with a number of its own. docs/cli.md says how to use them.
use crate::types::bson::*;
use crate::language::ejson;
use crate::base::err::{Err, code_text};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write as _};
use std::time::{Duration, Instant};

mod check;
mod help;
mod wire;
use help::VERBS;
use wire::Wire;

/// The numbers that the program ends with.
const REFUSED: i32 = 1;
const USAGE: i32 = 2;
const UNREACHABLE: i32 = 3;
const SIGN_IN: i32 = 4;
const READ_ONLY: i32 = 5;

/// So many documents are shown unless --limit says otherwise, and so many bytes of them unless --maxBytes does: an agent reads all it gets.
const LIMIT: i64 = 100;
const BYTES: usize = 1_000_000;
/// How long a read may take unless --timeout says otherwise. Writes are not cut short on their own.
const SECONDS: u64 = 60;
/// The documents of an insert go in parts of so many, or of so many bytes.
const PART: usize = 1000;
const PART_BYTES: usize = 16 << 20;
/// More new ids than this are only counted.
const IDS: usize = 1000;
/// How often a transaction that came into conflict with another one is tried.
const TRIES: usize = 5;

/// Why the program ends without having done all.
struct Fail {
    exit: i32,
    code: i32,
    name: String,
    msg: String,
    /// The error labels and other fields of the server's answer
    reply: Vec<u8>,
}
type Done<T> = Result<T, Fail>;
fn fail(exit: i32, name: &str, msg: impl Into<String>) -> Fail {
    Fail { exit, code: 0, name: name.into(), msg: msg.into(), reply: vec![] }
}
fn usage<T>(msg: impl Into<String>) -> Done<T> {
    Err(fail(USAGE, "Usage", msg))
}
impl From<Err> for Fail {
    fn from(e: Err) -> Fail {
        Fail { exit: REFUSED, code: e.code, name: code_text(e.code).into(), msg: e.msg, reply: vec![] }
    }
}
impl Fail {
    /// An error as the server tells it, of a whole command or of a single statement.
    fn told(d: &[u8]) -> Fail {
        let code = opt_int(d, "code", 8) as i32;
        let name = opt_str(d, "codeName").map_or_else(|| code_text(code).to_string(), String::from);
        Fail { exit: REFUSED, code, name, msg: opt_str(d, "errmsg").unwrap_or("the command failed").into(), reply: d.into() }
    }
    fn show(&self) {
        let d = doc(|o| {
            o.i32("ok", 0);
            let e = o.begin_el(DOC, b"error");
            if self.code != 0 {
                o.i32("code", self.code);
            }
            o.str("name", &self.name);
            o.str("message", &self.msg);
            for k in ["errorLabels", "keyPattern", "keyValue", "errInfo"] {
                get(&self.reply, k.as_bytes()).into_iter().for_each(|e| o.el(&e));
            }
            o.end(e);
        });
        let mut line = text(&d).unwrap_or_default();
        line.push(b'\n');
        let _ = std::io::stderr().write_all(&line);
    }
}

/// What the command line says.
struct Asked {
    verb: &'static help::Verb,
    words: Vec<String>,
    /// The options with a value, and the flags with an empty one
    options: BTreeMap<String, String>,
    read_only: bool,
}
impl Asked {
    fn has(&self, k: &str) -> bool {
        self.options.contains_key(k)
    }
    fn number<T: std::str::FromStr>(&self, k: &str) -> Done<Option<T>> {
        self.options.get(k).map_or(Ok(None), |v| v.parse().map(Some).or_else(|_| usage(format!("{k} needs a number, not '{v}'"))))
    }
    fn json(&self, k: &str, kinds: &[u8]) -> Done<Option<V<'static>>> {
        self.options.get(k).map(|v| json(k, v, kinds)).transpose()
    }
    fn word(&self, i: usize) -> Option<&str> {
        self.words.get(i).map(|s| &s[..])
    }
    /// A word that has to be there, as the description of the operation names it.
    fn need(&self, i: usize, what: &str) -> Done<&str> {
        self.word(i).map_or_else(|| usage(format!("{} needs {what}. It is used as: kalkidb {} {}", self.verb.name, self.verb.name, self.verb.takes)), Ok)
    }
}

/// Is this the name of an operation?
pub fn is(name: &str) -> bool {
    name == "help" || VERBS.iter().any(|v| v.name == name)
}
pub fn command(name: &str, args: impl Iterator<Item = String>) -> ! {
    let end = match run(name, args) {
        Ok(None) => 0,
        Ok(Some(f)) | Err(f) => {
            f.show();
            // the server has noted its own
            if matches!(f.exit, UNREACHABLE | SIGN_IN) || f.exit == REFUSED && f.reply.is_empty() {
                crate::commands::diary::tool(name, &f.msg);
            }
            f.exit
        }
    };
    std::process::exit(end)
}
fn run(name: &str, args: impl Iterator<Item = String>) -> Done<Option<Fail>> {
    let args: Vec<String> = args.collect();
    if name == "help" || args.iter().any(|a| a == "--help" || a == "-h") {
        let of = if name == "help" { args.iter().find(|a| !a.starts_with('-')).map_or("", |a| a) } else { name };
        put(help::text(of).map_or_else(|| usage(format!("there is no operation '{of}'. There are: {}", help::names())), Ok)?.as_bytes());
        return Ok(None);
    }
    let Some(verb) = VERBS.iter().find(|v| v.name == name) else { return usage(format!("there is no operation '{name}'")) };
    let mut a = Asked { verb, words: vec![], options: BTreeMap::new(), read_only: std::env::var("KALKIDB_READ_ONLY").is_ok_and(|v| !matches!(&v[..], "" | "0" | "false")) };
    let mut args = args;
    let mut place = wire::Place::take(&mut args)?;
    let mut args = args.into_iter();
    while let Some(w) = args.next() {
        // "-" is the standard input
        if !w.starts_with("--") && (w == "-" || !w.starts_with('-') || w.parse::<f64>().is_ok()) {
            a.words.push(w);
            continue;
        }
        let (k, v) = w.split_once('=').map_or((w.clone(), None), |(k, v)| (k.into(), Some(v.to_string())));
        if k == "--readOnly" {
            a.read_only = true;
            continue;
        }
        let mut val = || v.clone().or_else(|| args.next()).map_or_else(|| usage(format!("{k} needs a value")), Ok);
        if k == "--db" {
            place.db = Some(val()?);
            continue;
        }
        let Some(o) = help::OPTIONS.iter().find(|o| o.name == k) else { return usage(format!("unknown option {k}. kalkidb {name} --help lists those that there are")) };
        if !verb.options.contains(&o.name) {
            return usage(format!("{k} means nothing to {name}. It takes: {}", if verb.options.is_empty() { "no options of its own".into() } else { verb.options.join(", ") }));
        }
        let v = if o.value.is_empty() { String::new() } else { val()? };
        if a.options.insert(k.clone(), v).is_some() {
            return usage(format!("{k} is given twice"));
        }
    }
    let most = verb.takes.split_whitespace().count();
    if a.words.len() > most {
        return usage(format!("'{}' is one word too many: put JSON between single quotes. It is used as: kalkidb {name} {}", a.words[most], verb.takes));
    }
    if a.read_only && verb.writes {
        return Err(fail(READ_ONLY, "ReadOnly", format!("{name} changes data, and --readOnly or KALKIDB_READ_ONLY forbids that. Nothing was changed")));
    }
    let seconds = a.number::<u64>("--timeout")?;
    let mut w = Wire::new(place, a.read_only, seconds, verb)?;
    match name {
        "status" => status(&mut w),
        "databases" => databases(&mut w),
        "collections" => collections(&a, &mut w),
        "describe" => describe(&a, &mut w),
        "indexes" => indexes(&a, &mut w),
        "find" => find(&a, &mut w),
        "count" => count(&a, &mut w),
        "distinct" => distinct(&a, &mut w),
        "aggregate" => aggregate(&a, &mut w),
        "explain" => explain(&a, &mut w),
        "watch" => watch(&a, &mut w),
        "insert" => insert(&a, &mut w),
        "update" => update(&a, &mut w),
        "replace" => replace(&a, &mut w),
        "delete" => delete(&a, &mut w),
        "create" => create(&a, &mut w),
        "create-index" => create_index(&a, &mut w),
        "drop-index" => drop_index(&a, &mut w),
        "rename" => rename(&a, &mut w),
        "drop" => simple(&a, &mut w, "drop"),
        "drop-database" => drop_database(&a, &mut w),
        "run" => any(&a, &mut w),
        "batch" => batch(&a, &mut w),
        _ => usage(format!("there is no operation '{name}'")),
    }
}

// ---- in and out ----

/// Writes to the standard output. Whoever read it may have gone, as `head` does: that is no failure.
fn put(b: &[u8]) {
    let mut o = std::io::stdout().lock();
    if o.write_all(b).and_then(|_| o.flush()).is_err() {
        std::process::exit(0)
    }
}
fn text(d: &[u8]) -> Done<Vec<u8>> {
    crate::base::work::begin(false, None, vec![]);
    let mut o = vec![];
    ejson::write_exact(d, &mut o)?;
    Ok(o)
}
fn show(d: &[u8]) -> Done<()> {
    let mut o = text(d)?;
    o.push(b'\n');
    put(&o);
    Ok(())
}
/// Shows a result that says by itself that all went well.
fn tell(f: impl FnOnce(&mut Vec<u8>)) -> Done<Option<Fail>> {
    show(&doc(|o| {
        o.i32("ok", 1);
        f(o)
    }))?;
    Ok(None)
}
/// What an argument stands for: itself, "-" the standard input, and "@name" a file.
fn source(s: &str) -> Done<String> {
    let mut o = String::new();
    match s.strip_prefix('@') {
        _ if s == "-" => std::io::stdin().read_to_string(&mut o).map(|_| o).or_else(|e| usage(format!("the standard input: {e}"))),
        Some(f) => std::fs::read_to_string(f).or_else(|e| usage(format!("{f}: {e}"))),
        None => Ok(s.into()),
    }
}
/// One value of these types from extended JSON.
fn parse(what: &str, s: &str, kinds: &[u8]) -> Done<V<'static>> {
    // the reader takes documents only
    let d = ejson::read_document(format!("{{\"v\":{s}\n}}").as_bytes()).or_else(|e| usage(format!("{what} is not valid JSON: {}. It needs double quotes around names and text, as in {{\"city\": \"Pune\"}}", e.msg)))?;
    let mut all = iter(&d);
    match (all.next(), all.next()) {
        (Some(e), None) if kinds.contains(&e.t) => Ok(V::of(e).owned()),
        (Some(e), None) => usage(format!("{what} has to be {}, not {}", kinds.iter().map(|t| if *t == DOC { "an object {..}" } else { "an array [..]" }).collect::<Vec<_>>().join(" or "), type_name(e.t))),
        _ => usage(format!("{what} is not one JSON value")),
    }
}
fn json(what: &str, s: &str, kinds: &[u8]) -> Done<V<'static>> {
    parse(what, &source(s)?, kinds)
}
/// Several documents: an array, a single one, or one on each line.
fn documents(what: &str, s: &str) -> Done<Vec<Vec<u8>>> {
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
fn target(a: &Asked, w: &Wire, i: usize) -> Done<(String, String)> {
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
fn database(a: &Asked, w: &Wire) -> Done<String> {
    match (a.word(0), w.db()) {
        (Some(d), _) | (None, Some(d)) => Ok(d.into()),
        _ => a.need(0, "a database").map(String::from),
    }
}
/// The filter at this place, which may be left out where that harms nobody.
fn filter(a: &Asked, i: usize) -> Done<Vec<u8>> {
    a.word(i).map_or(Ok(EMPTY.to_vec()), |s| Ok(json("the filter", s, &[DOC])?.b.into_owned()))
}
fn copy(o: &mut Vec<u8>, name: &str, v: &Option<V>) {
    if let Some(v) = v {
        o.raw(v.t, name.as_bytes(), &v.b);
    }
}
/// An index is named by its name or its key.
fn hint(a: &Asked, o: &mut Vec<u8>) -> Done<()> {
    match a.options.get("--hint") {
        Some(h) if h.trim_start().starts_with('{') => copy(o, "hint", &Some(json("--hint", h, &[DOC])?)),
        Some(h) => o.str("hint", h),
        None => {}
    }
    Ok(())
}

// ---- documents of a cursor ----

/// Shows documents until there are enough.
struct Shown {
    lines: bool,
    limit: i64,
    most: usize,
    text: Vec<u8>,
    n: i64,
    bytes: usize,
    more: bool,
}
impl Shown {
    fn new(a: &Asked) -> Done<Shown> {
        let limit = a.number::<i64>("--limit")?.unwrap_or(LIMIT);
        if limit < 0 {
            return usage("--limit needs a number from 0, which stands for all");
        }
        Ok(Shown { lines: a.has("--lines"), limit, most: a.number("--maxBytes")?.unwrap_or(BYTES), text: vec![], n: 0, bytes: 0, more: false })
    }
    fn full(&self) -> bool {
        self.limit > 0 && self.n >= self.limit
    }
    /// Takes one more document. False: there is no room for it.
    fn take(&mut self, d: &[u8]) -> Done<bool> {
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
    fn flush(&mut self) {
        put(&std::mem::take(&mut self.text));
    }
    /// The end of the answer. `rest`: more fields for it.
    fn end(mut self, rest: &[u8]) -> Done<()> {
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
fn drain(w: &mut Wire, db: &str, body: &[u8], s: &mut Shown) -> Done<()> {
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
fn all(w: &mut Wire, db: &str, body: &[u8]) -> Done<Vec<Vec<u8>>> {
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
fn list(o: &mut Vec<u8>, name: &str, docs: impl Iterator<Item = Vec<u8>>) {
    let l = o.begin_el(ARRAY, name.as_bytes());
    docs.enumerate().for_each(|(i, d)| o.raw(DOC, &idx(i), &d));
    o.end(l);
}

// ---- looking around ----

fn status(w: &mut Wire) -> Done<Option<Fail>> {
    let hello = w.call("admin", &doc(|o| o.i32("hello", 1)))?;
    let build = w.call("admin", &doc(|o| o.i32("buildInfo", 1)))?;
    let who = w.call("admin", &doc(|o| o.i32("connectionStatus", 1)))?;
    // not everybody may see this
    let server = w.call("admin", &doc(|o| o.i32("serverStatus", 1)));
    tell(|o| {
        o.str("address", w.address());
        get(&build, b"version").into_iter().for_each(|e| o.raw(e.t, b"protocolVersion", e.v));
        for k in ["setName", "isWritablePrimary", "secondary", "primary", "hosts", "readOnly"] {
            get(&hello, k.as_bytes()).into_iter().for_each(|e| o.el(&e));
        }
        // transactions and change streams need a replica set, or a router
        o.bool("transactions", get(&hello, b"setName").is_some() || opt_str(&hello, "msg") == Some("isdbgrid"));
        if let Some(a) = get(&who, b"authInfo") {
            ["authenticatedUsers", "authenticatedUserRoles"].iter().filter_map(|k| get(a.v, k.as_bytes())).for_each(|e| o.el(&e));
        }
        match &server {
            Ok(s) => ["uptime", "connections", "opcounters", "mem"].iter().filter_map(|k| get(s, k.as_bytes())).for_each(|e| o.el(&e)),
            Err(e) => o.str("serverStatus", &e.msg),
        }
    })
}
fn databases(w: &mut Wire) -> Done<Option<Fail>> {
    let d = w.call("admin", &doc(|o| o.i32("listDatabases", 1)))?;
    tell(|o| get(&d, b"databases").into_iter().for_each(|e| o.el(&e)))
}
fn collections(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let db = database(a, w)?;
    let mut v = all(
        w,
        &db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.bool("authorizedCollections", true);
            o.bool("nameOnly", true);
        }),
    )?;
    v.sort_by(|a, b| opt_str(a, "name").cmp(&opt_str(b, "name")));
    let mut out = vec![];
    for c in &v {
        let name = opt_str(c, "name").unwrap_or("");
        // (a view would have to be run for this)
        let n = if opt_str(c, "type") == Some("collection") { w.call(&db, &doc(|o| o.str("count", name))).ok() } else { None };
        out.push(doc(|o| {
            o.str("name", name);
            get(c, b"type").into_iter().for_each(|e| o.el(&e));
            n.iter().filter_map(|d| get(d, b"n")).for_each(|e| o.raw(e.t, b"documents", e.v));
        }));
    }
    tell(|o| {
        o.str("database", &db);
        list(o, "collections", out.into_iter());
    })
}
fn index_list(w: &mut Wire, db: &str, coll: &str) -> Done<Vec<Vec<u8>>> {
    all(w, db, &doc(|o| o.str("listIndexes", coll)))
}
fn indexes(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let v = index_list(w, &db, &coll)?;
    tell(|o| list(o, "indexes", v.into_iter()))
}
/// What a field was found to be in the documents that were looked at
#[derive(Default)]
struct Field {
    docs: usize,
    types: BTreeMap<&'static str, usize>,
}
/// Notes the fields of a document under their paths, as queries name them. Those in an array of documents count once for each document.
fn note(d: &[u8], path: &str, depth: usize, seen: &mut HashSet<String>, all: &mut BTreeMap<String, Field>) {
    for e in iter(d) {
        let p = if path.is_empty() { e.text_key() } else { format!("{path}.{}", e.text_key()) };
        let f = all.entry(p.clone()).or_default();
        f.docs += seen.insert(p.clone()) as usize;
        *f.types.entry(type_name(e.t)).or_default() += 1;
        if depth > 1 && e.t == DOC {
            note(e.v, &p, depth - 1, seen, all);
        } else if depth > 1 && e.t == ARRAY {
            for x in iter(e.v).take(100).filter(|x| x.t == DOC) {
                note(x.v, &p, depth - 1, seen, all);
            }
        }
    }
}
fn describe(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    /// Collections with a field for each user or day have any number of them.
    const FIELDS: usize = 300;
    const DEPTH: usize = 6;
    let (db, coll) = target(a, w, 0)?;
    let size = a.number::<i64>("--sample")?.unwrap_or(100);
    if !(1..=10_000).contains(&size) {
        return usage("--sample needs a number from 1 to 10000");
    }
    let info = all(
        w,
        &db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", &coll)));
        }),
    )?;
    let Some(info) = info.first() else { return Err(fail(REFUSED, "NamespaceNotFound", format!("there is no collection {db}.{coll}. kalkidb collections {db} lists those that there are"))) };
    let kind = opt_str(info, "type").unwrap_or("collection");
    let n = if kind == "view" { None } else { Some(w.call(&db, &doc(|o| o.str("count", &coll)))?) };
    let index = if kind == "view" { vec![] } else { index_list(w, &db, &coll)? };
    let docs = {
        let d = w.call(
            &db,
            &doc(|o| {
                o.str("aggregate", &coll);
                let p = o.begin_el(ARRAY, b"pipeline");
                o.doc("0", &doc(|o| o.doc("$sample", &doc(|o| o.i64("size", size)))));
                o.end(p);
                o.doc("cursor", &doc(|o| o.i64("batchSize", size)));
            }),
        )?;
        let c = get(&d, b"cursor").map_or(EMPTY, |c| c.v);
        get(c, b"firstBatch").into_iter().flat_map(|l| iter(l.v)).map(|e| e.v.to_vec()).collect::<Vec<_>>()
    };
    let mut fields = BTreeMap::new();
    docs.iter().for_each(|d| note(d, "", DEPTH, &mut HashSet::new(), &mut fields));
    tell(|o| {
        o.str("namespace", &format!("{db}.{coll}"));
        o.str("type", kind);
        n.iter().filter_map(|d| get(d, b"n")).for_each(|e| o.raw(e.t, b"documents", e.v));
        get(info, b"options").filter(|e| !is_empty(e.v)).into_iter().for_each(|e| o.el(&e));
        list(o, "indexes", index.into_iter());
        // `in`: how many of the documents that were looked at have the field
        o.int("sampled", docs.len() as i64);
        let more = fields.len().saturating_sub(FIELDS);
        list(
            o,
            "fields",
            fields.into_iter().take(FIELDS).map(|(p, f)| {
                doc(|o| {
                    o.str("path", &p);
                    o.int("in", f.docs as i64);
                    o.doc("types", &doc(|o| f.types.iter().for_each(|(t, n)| o.int(t, *n as i64))));
                })
            }),
        );
        if more > 0 {
            o.int("fieldsNotShown", more as i64);
        }
    })
}

// ---- reading ----

fn find_body(a: &Asked, coll: &str, most: i64) -> Done<Vec<u8>> {
    let f = filter(a, 1)?;
    let (projection, sort, collation) = (a.json("--projection", &[DOC])?, a.json("--sort", &[DOC])?, a.json("--collation", &[DOC])?);
    let skip = a.number::<i64>("--skip")?;
    let mut o = vec![];
    let d = o.begin();
    o.str("find", coll);
    o.doc("filter", &f);
    copy(&mut o, "projection", &projection);
    copy(&mut o, "sort", &sort);
    copy(&mut o, "collation", &collation);
    skip.into_iter().for_each(|n| o.i64("skip", n));
    if most > 0 {
        o.i64("limit", most);
    }
    hint(a, &mut o)?;
    o.end(d);
    Ok(o)
}
fn find(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let mut s = Shown::new(a)?;
    // one more than is shown tells whether there are more
    let body = find_body(a, &coll, if s.limit > 0 { s.limit.saturating_add(1) } else { 0 })?;
    drain(w, &db, &body, &mut s)?;
    s.end(EMPTY).map(|_| None)
}
fn count(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let mut o = vec![];
    let d = o.begin();
    o.str("count", &coll);
    o.doc("query", &filter(a, 1)?);
    copy(&mut o, "collation", &a.json("--collation", &[DOC])?);
    hint(a, &mut o)?;
    o.end(d);
    let d = w.call(&db, &o)?;
    tell(|o| get(&d, b"n").into_iter().for_each(|e| o.raw(e.t, b"count", e.v)))
}
fn distinct(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let key = a.need(1, "a field")?;
    let (f, c) = (filter(a, 2)?, a.json("--collation", &[DOC])?);
    let d = w.call(
        &db,
        &doc(|o| {
            o.str("distinct", &coll);
            o.str("key", key);
            o.doc("query", &f);
            copy(o, "collation", &c);
        }),
    )?;
    tell(|o| get(&d, b"values").into_iter().for_each(|e| o.el(&e)))
}
fn aggregate_body(a: &Asked, coll: Option<&str>, pipeline: &V) -> Done<Vec<u8>> {
    let mut o = vec![];
    let d = o.begin();
    match coll {
        Some(c) => o.str("aggregate", c),
        None => o.i32("aggregate", 1),
    }
    o.raw(ARRAY, b"pipeline", &pipeline.b);
    copy(&mut o, "collation", &a.json("--collation", &[DOC])?);
    hint(a, &mut o)?;
    o.doc("cursor", EMPTY);
    o.end(d);
    Ok(o)
}
fn aggregate(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let p = json("the pipeline", a.need(1, "a pipeline")?, &[ARRAY])?;
    let mut s = Shown::new(a)?;
    drain(w, &db, &aggregate_body(a, Some(&coll), &p)?, &mut s)?;
    s.end(EMPTY).map(|_| None)
}
fn explain(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    // a filter is an object, and a pipeline an array
    let v = a.word(1).map(source).transpose()?;
    let body = match &v {
        Some(s) if s.trim_start().starts_with('[') => {
            if let Some(k) = ["--sort", "--projection", "--skip", "--limit"].into_iter().find(|k| a.has(k)) {
                return usage(format!("{k} goes with a filter; in a pipeline it is a stage"));
            }
            aggregate_body(a, Some(&coll), &parse("the pipeline", s, &[ARRAY])?)?
        }
        _ => {
            let f = v.map_or(Ok(V::new(DOC, EMPTY)), |s| parse("the filter", &s, &[DOC]))?;
            let most = a.number::<i64>("--limit")?.unwrap_or(0);
            let b = find_body(&Asked { verb: a.verb, words: a.words[..1].to_vec(), options: a.options.clone(), read_only: a.read_only }, &coll, most)?;
            doc(|o| iter(&b).for_each(|e| if e.key == b"filter" { o.doc("filter", &f.b) } else { o.el(&e) }))
        }
    };
    let how = a.options.get("--verbosity").map_or("executionStats", |s| s);
    let d = w.call(
        &db,
        &doc(|o| {
            o.doc("explain", &body);
            o.str("verbosity", how);
        }),
    )?;
    show(&d).map(|_| None)
}
/// Waits for changes. An agent can't read a stream without an end, so this one has one, and says how to go on after it.
fn watch(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = match a.word(0) {
        None => (w.db().unwrap_or("admin").to_string(), None),
        Some(s) if w.db().is_none() && !s.contains('.') => (s.to_string(), None),
        _ => target(a, w, 0).map(|(d, c)| (d, Some(c)))?,
    };
    let whole = a.word(0).is_none() && w.db().is_none();
    let stages = a.word(1).map(|s| json("the pipeline", s, &[ARRAY])).transpose()?;
    let after = a.json("--after", &[DOC])?;
    let end = Instant::now() + Duration::from_secs(a.number::<u64>("--seconds")?.unwrap_or(10).min(86_400));
    let mut s = Shown::new(a)?;
    let p = {
        let mut o = vec![];
        let l = o.begin();
        o.doc(
            "0",
            &doc(|o| {
                o.doc(
                    "$changeStream",
                    &doc(|o| {
                        if whole {
                            o.bool("allChangesForCluster", true);
                        }
                        if a.has("--fullDocument") {
                            o.str("fullDocument", "updateLookup");
                        }
                        copy(o, "resumeAfter", &after);
                    }),
                )
            }),
        );
        stages.iter().flat_map(|v| iter(&v.b)).enumerate().for_each(|(i, e)| o.raw(e.t, &idx(i + 1), e.v));
        o.end(l);
        V::own(ARRAY, o)
    };
    let mut d = w.call(&db, &aggregate_body(a, coll.as_deref(), &p)?)?;
    let mut token = None;
    loop {
        let c = get(&d, b"cursor").map_or(EMPTY, |c| c.v);
        let (id, ns) = (get(c, b"id").map_or(0, |e| e.whole()), opt_str(c, "ns").unwrap_or("").to_string());
        let mut enough = false;
        for x in get(c, b"firstBatch").or_else(|| get(c, b"nextBatch")).into_iter().flat_map(|l| iter(l.v)) {
            if !s.take(x.v)? {
                enough = true;
                break;
            }
            // whoever goes on after this one misses none of those that were not shown
            token = get(x.v, b"_id").map(|e| V::of(e).owned());
        }
        if !enough {
            token = get(c, b"postBatchResumeToken").map(|e| V::of(e).owned()).or(token);
        }
        if s.lines {
            s.flush();
        }
        let left = end.saturating_duration_since(Instant::now()).as_millis() as i64;
        let coll = ns.split_once('.').map_or("", |n| n.1);
        if enough || s.full() || left == 0 || id == 0 {
            if id != 0 {
                let _ = w.call(
                    &db,
                    &doc(|o| {
                        o.str("killCursors", coll);
                        o.raw(ARRAY, b"cursors", &V::array([V::i64(id)]).b);
                    }),
                );
            }
            break;
        }
        d = w.call(
            &db,
            &doc(|o| {
                o.i64("getMore", id);
                o.str("collection", coll);
                o.i64("maxTimeMS", left.clamp(1, 1000));
            }),
        )?;
    }
    s.end(&doc(|o| copy(o, "resumeToken", &token))).map(|_| None)
}

// ---- writing ----

/// The first thing that went wrong in an answer that is otherwise well.
fn wrong(d: &[u8]) -> Option<Fail> {
    if let Some(e) = get(d, b"writeErrors").and_then(|l| iter(l.v).next()) {
        return Some(Fail::told(e.v));
    }
    if let Some(e) = get(d, b"writeConcernError") {
        let mut f = Fail::told(e.v);
        f.msg = format!("{}. The change was made on this server, but it is not known whether enough others have it", f.msg);
        return Some(f);
    }
    // bulkWrite tells them in its cursor
    if opt_int(d, "nErrors", 0) > 0 {
        let l = get(d, b"cursor").and_then(|c| get(c.v, b"firstBatch"));
        return Some(l.and_then(|l| iter(l.v).find(|e| !opt_bool(e.v, "ok", true)).map(|e| Fail::told(e.v))).unwrap_or_else(|| fail(REFUSED, "WriteErrors", "some of the statements failed")));
    }
    None
}
fn insert(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let docs = documents("the documents", a.need(1, "the documents")?)?;
    if docs.is_empty() {
        return usage("there are no documents to insert");
    }
    // the ids are made here, so that they can be told
    let mut ids = vec![];
    let docs: Vec<Vec<u8>> = docs
        .into_iter()
        .map(|d| match get(&d, b"_id") {
            Some(e) => {
                ids.push(V::of(e).owned());
                d
            }
            None => {
                let id = V::new(OID, &crate::language::update::new_oid()).owned();
                let d = doc(|o| {
                    o.raw(id.t, b"_id", &id.b);
                    iter(&d).for_each(|e| o.el(&e));
                });
                ids.push(id);
                d
            }
        })
        .collect();
    let (mut at, mut n, mut errors, mut bad) = (0, 0, vec![], None);
    let mut missed = HashSet::new();
    // of a part whose answer was lost, nobody knows whether it is in
    let mut unknown = 0;
    let ordered = !a.has("--unordered");
    while at < docs.len() {
        let (mut to, mut bytes) = (at, 0);
        while to < docs.len() && to - at < PART && (to == at || bytes + docs[to].len() < PART_BYTES) {
            bytes += docs[to].len();
            to += 1;
        }
        let r = w.call(
            &db,
            &doc(|o| {
                o.str("insert", &coll);
                o.bool("ordered", ordered);
                list(o, "documents", docs[at..to].iter().cloned());
            }),
        );
        let d = match r {
            Ok(d) => d,
            // the parts before this one are in: that has to be told
            Err(f) if at == 0 => return Err(f),
            Err(f) => {
                if f.exit == UNREACHABLE {
                    unknown = to - at;
                }
                bad = Some(f);
                missed.extend(at..docs.len());
                break;
            }
        };
        n += opt_int(&d, "n", 0);
        for e in get(&d, b"writeErrors").into_iter().flat_map(|l| iter(l.v)) {
            let i = at + opt_int(e.v, "index", 0) as usize;
            missed.insert(i);
            errors.push(doc(|o| {
                o.int("index", i as i64);
                ["code", "errmsg"].iter().filter_map(|k| get(e.v, k.as_bytes())).for_each(|e| o.el(&e));
            }));
        }
        bad = bad.or_else(|| wrong(&d));
        if ordered && let Some(e) = errors.last() {
            missed.extend(opt_int(e, "index", 0) as usize..docs.len());
            break;
        }
        at = to;
    }
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.int("inserted", n);
        if unknown > 0 {
            o.int("unknown", unknown as i64);
        }
        if ids.len() <= IDS {
            let l = o.begin_el(ARRAY, b"insertedIds");
            ids.iter().enumerate().filter(|(i, _)| !missed.contains(i)).enumerate().for_each(|(i, (_, v))| o.raw(v.t, &idx(i), &v.b));
            o.end(l);
        }
        if !errors.is_empty() {
            list(o, "writeErrors", errors.into_iter());
        }
    }))?;
    Ok(bad)
}
/// Runs an update, and tells what became of it.
fn change(a: &Asked, w: &mut Wire, new: &V, many: bool) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let f = json("the filter", a.need(1, "a filter")?, &[DOC])?;
    let (arrays, collation) = (a.json("--arrayFilters", &[ARRAY])?, a.json("--collation", &[DOC])?);
    let mut o = vec![];
    let d = o.begin();
    o.str("update", &coll);
    let l = o.begin_el(ARRAY, b"updates");
    let u = o.begin_el(DOC, b"0");
    o.doc("q", &f.b);
    o.raw(new.t, b"u", &new.b);
    o.bool("multi", many);
    o.bool("upsert", a.has("--upsert"));
    copy(&mut o, "arrayFilters", &arrays);
    copy(&mut o, "collation", &collation);
    hint(a, &mut o)?;
    o.end(u);
    o.end(l);
    o.end(d);
    let d = w.call(&db, &o)?;
    let bad = wrong(&d);
    let up: Vec<El> = get(&d, b"upserted").into_iter().flat_map(|l| iter(l.v)).collect();
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.int("matched", opt_int(&d, "n", 0) - up.len() as i64);
        o.int("modified", opt_int(&d, "nModified", 0));
        up.iter().filter_map(|e| get(e.v, b"_id")).for_each(|e| o.raw(e.t, b"upsertedId", e.v));
    }))?;
    Ok(bad)
}
fn update(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let u = json("the update", a.need(2, "an update")?, &[DOC, ARRAY])?;
    if u.t == DOC && iter(&u.b).next().is_none_or(|e| !e.key.starts_with(b"$")) {
        return usage("the update has to begin with an operator, as in {\"$set\": {\"paid\": true}}. kalkidb replace puts another document in place of one");
    }
    change(a, w, &u, a.has("--many"))
}
fn replace(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let u = json("the document", a.need(2, "a document")?, &[DOC])?;
    if iter(&u.b).any(|e| e.key.starts_with(b"$")) {
        return usage("the new document has a field that begins with $. kalkidb update takes operators such as $set");
    }
    change(a, w, &u, false)
}
fn delete(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let f = json("the filter", a.need(1, "a filter")?, &[DOC])?;
    let collation = a.json("--collation", &[DOC])?;
    let mut o = vec![];
    let d = o.begin();
    o.str("delete", &coll);
    let l = o.begin_el(ARRAY, b"deletes");
    let u = o.begin_el(DOC, b"0");
    o.doc("q", &f.b);
    o.i32("limit", !a.has("--many") as i32);
    copy(&mut o, "collation", &collation);
    hint(a, &mut o)?;
    o.end(u);
    o.end(l);
    o.end(d);
    let d = w.call(&db, &o)?;
    let bad = wrong(&d);
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.int("deleted", opt_int(&d, "n", 0));
    }))?;
    Ok(bad)
}

// ---- collections and indexes ----

/// Runs a command whose answer has no more to say than that it is done.
fn plain(w: &mut Wire, db: &str, body: &[u8]) -> Done<Option<Fail>> {
    let d = w.call(db, body)?;
    let bad = wrong(&d);
    show(&d)?;
    Ok(bad)
}
fn simple(a: &Asked, w: &mut Wire, name: &str) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    // dropping what isn't there is no error for the server, but it may be a name that was mistyped
    let there = all(
        w,
        &db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", &coll)));
            o.bool("nameOnly", true);
            o.bool("authorizedCollections", true);
        }),
    )?;
    if there.is_empty() {
        return Err(Fail { exit: REFUSED, code: 26, name: "NamespaceNotFound".into(), msg: format!("there is no collection {db}.{coll}"), reply: vec![] });
    }
    plain(w, &db, &doc(|o| o.str(name, &coll)))
}
fn drop_database(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let db = a.need(0, "a database")?;
    plain(w, db, &doc(|o| o.i32("dropDatabase", 1)))
}
fn create(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let more = a.word(1).map(|s| json("the options", s, &[DOC])).transpose()?;
    plain(
        w,
        &db,
        &doc(|o| {
            o.str("create", &coll);
            more.iter().flat_map(|v| iter(&v.b)).for_each(|e| o.el(&e));
        }),
    )
}
fn rename(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (from, to) = (target(a, w, 0)?, target(a, w, 1)?);
    plain(
        w,
        "admin",
        &doc(|o| {
            o.str("renameCollection", &format!("{}.{}", from.0, from.1));
            o.str("to", &format!("{}.{}", to.0, to.1));
        }),
    )
}
/// The name that drivers give to an index: its fields and directions.
fn index_name(key: &[u8]) -> String {
    iter(key).map(|e| format!("{}_{}", e.text_key(), if e.t == STR { e.text().into_owned() } else { e.whole().to_string() })).collect::<Vec<_>>().join("_")
}
fn create_index(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let key = json("the key", a.need(1, "a key")?, &[DOC])?;
    let more = a.word(2).map(|s| json("the options", s, &[DOC])).transpose()?;
    let named = more.as_ref().and_then(|v| opt_str(&v.b, "name")).map_or_else(|| index_name(&key.b), String::from);
    let d = w.call(
        &db,
        &doc(|o| {
            o.str("createIndexes", &coll);
            list(
                o,
                "indexes",
                std::iter::once(doc(|o| {
                    o.doc("key", &key.b);
                    o.str("name", &named);
                    more.iter().flat_map(|v| iter(&v.b)).filter(|e| e.key != b"name").for_each(|e| o.el(&e));
                })),
            );
        }),
    )?;
    let bad = wrong(&d);
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.str("name", &named);
        o.bool("created", opt_int(&d, "numIndexesAfter", 0) > opt_int(&d, "numIndexesBefore", 0) || opt_bool(&d, "createdCollectionAutomatically", false));
    }))?;
    Ok(bad)
}
fn drop_index(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let which = a.need(1, "the name of an index")?;
    if which == "*" {
        return usage("this drops one index. For all of them: kalkidb run <database> '{\"dropIndexes\": \"<collection>\", \"index\": \"*\"}'");
    }
    plain(
        w,
        &db,
        &doc(|o| {
            o.str("dropIndexes", &coll);
            o.str("index", which);
        }),
    )
}

// ---- any command ----

/// A command and its database: the one in "$db", or else the one that the command line names.
fn placed(d: &[u8], db: Option<&str>) -> Done<(String, Vec<u8>)> {
    let Some(db) = opt_str(d, "$db").or(db) else { return usage("the command names no database: put it before the command, or in \"$db\". Commands for the whole server go to admin") };
    if iter(d).next().is_none_or(|e| e.key.starts_with(b"$")) {
        return usage("the first field has to be the name of a command, as in {\"dbStats\": 1}. kalkidb run admin '{\"listCommands\": 1}' lists them");
    }
    Ok((db.into(), doc(|o| iter(d).filter(|e| e.key != b"$db").for_each(|e| o.el(&e)))))
}
fn any(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    a.need(0, "a command")?;
    let (db, s) = if a.words.len() == 2 { (a.word(0), &a.words[1]) } else { (w.db(), &a.words[0]) };
    let c = json("the command", s, &[DOC])?;
    let (db, body) = placed(&c.b, db)?;
    plain(w, &db, &body)
}
fn batch(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let all = documents("the commands", a.need(0, "the commands")?)?;
    let all: Vec<_> = all.iter().map(|d| placed(d, w.db())).collect::<Done<_>>()?;
    // nothing is sent when one of them is not allowed
    for (_, b) in &all {
        w.allowed(b)?;
    }
    let whole = a.has("--transaction");
    let lsid = whole.then(|| doc(|o| o.bin("id", 4, &new_uuid())));
    let mut tries = 0;
    let (done, at, bad) = loop {
        tries += 1;
        let (mut done, mut bad) = (vec![], None);
        let begun = |o: &mut Vec<u8>, first: bool| {
            if let Some(s) = &lsid {
                o.doc("lsid", s);
                o.i64("txnNumber", tries as i64);
                o.bool("autocommit", false);
                if first {
                    o.bool("startTransaction", true);
                }
            }
        };
        let mut at = 0;
        for (i, (db, body)) in all.iter().enumerate() {
            at = i;
            let r = w.call(
                db,
                &doc(|o| {
                    iter(body).for_each(|e| o.el(&e));
                    begun(o, i == 0);
                }),
            );
            match r {
                Ok(d) => {
                    let f = wrong(&d);
                    done.push(d);
                    if f.is_some() {
                        // later errors don't hide the first
                        bad = bad.or(f);
                        if whole || !a.has("--unordered") {
                            break;
                        }
                    }
                }
                Err(f) => {
                    done.push(if f.reply.is_empty() {
                        doc(|o| {
                            o.i32("ok", 0);
                            o.str("errmsg", &f.msg)
                        })
                    } else {
                        f.reply.clone()
                    });
                    let lost = f.exit != REFUSED;
                    bad = bad.or(Some(f));
                    if lost || whole || !a.has("--unordered") {
                        break;
                    }
                }
            }
        }
        if whole && !all.is_empty() {
            let end = |name: &str| {
                doc(|o| {
                    o.i32(name, 1);
                    begun(o, false);
                })
            };
            match bad {
                Some(_) => drop(w.call("admin", &end("abortTransaction"))),
                None => {
                    // a commit may be sent again: it happens once
                    let mut r = w.call("admin", &end("commitTransaction"));
                    if r.as_ref().is_err_and(|f| f.labelled("UnknownTransactionCommitResult")) {
                        r = w.call("admin", &end("commitTransaction"));
                    }
                    bad = match r {
                        Ok(d) => wrong(&d),
                        Err(f) => Some(f),
                    };
                }
            }
        }
        if whole && tries < TRIES && bad.as_ref().is_some_and(|f| f.labelled("TransientTransactionError")) {
            std::thread::sleep(Duration::from_millis(20 << tries));
            continue;
        }
        break (done, at, bad);
    };
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        if whole {
            o.bool("committed", bad.is_none());
        }
        if bad.is_some() {
            o.int("stoppedAt", at as i64);
        }
        list(o, "results", done.into_iter());
    }))?;
    Ok(bad)
}
impl Fail {
    fn labelled(&self, label: &str) -> bool {
        get(&self.reply, b"errorLabels").is_some_and(|l| iter(l.v).any(|e| e.as_str() == Some(label)))
    }
}
#[cfg(test)]
mod tests;
