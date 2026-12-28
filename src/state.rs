//! What an administrator sets for the whole server: index filters, query settings, cluster parameters, the usual read and
//! write concern and the block on writes.
//! All but the index filters are kept in the config database.
use crate::lock::Mutex;
use crate::bson::*;
use crate::cmd::{Cx, Need, Spec, sort};
use crate::collation;
use crate::err::*;
use crate::exec::{self, Query, Run, now_ms};
use crate::expr::{Ex, json};
use crate::query::{M, P};
use crate::own::own;
use crate::rights::On;
use crate::waits;
use crate::session::{self, CUSTOM, Concern, IMPLICIT, W};
use crate::store::{Coll, Db};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU8, Ordering::*};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "planCacheClear" => Spec(clear_plans, Ns("planCacheWrite"), false),
        "planCacheSetFilter" => Spec(set_filter, Ns("planCacheIndexFilter"), false),
        "planCacheListFilters" => Spec(list_filters, Ns("planCacheIndexFilter"), false),
        "planCacheClearFilters" => Spec(clear_filters, Ns("planCacheIndexFilter"), false),
        "setQuerySettings" => Spec(set_settings, Cluster("querySettings"), true),
        "removeQuerySettings" => Spec(remove_settings, Cluster("querySettings"), true),
        "getClusterParameter" => Spec(get_parameter, Cluster("getClusterParameter"), false),
        "setClusterParameter" => Spec(set_parameter, Cluster("setClusterParameter"), true),
        "setUserWriteBlockMode" => Spec(block_writes, Cluster("setUserWriteBlockMode"), true),
        "getDefaultRWConcern" => Spec(get_concerns, Cluster("getDefaultRWConcern"), false),
        "setDefaultRWConcern" => Spec(set_concerns, Cluster("setDefaultRWConcern"), true),
        _ => return Option::None,
    })
}
pub fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "planCacheClear" => &["query", "sort", "projection", "collation"],
        "setQuerySettings" => &["settings"],
        "removeQuerySettings" => &[],
        "setUserWriteBlockMode" => &["global", "reason"],
        "getDefaultRWConcern" => &["inMemory"],
        "setDefaultRWConcern" => &["defaultReadConcern", "defaultWriteConcern"],
        _ => return None,
    })
}

/// These settings, for one database.
#[derive(Default)]
pub struct Own {
    /// Which of them are in use. A command that finds none set has nothing more to look at.
    in_use: AtomicU8,
    /// By the ids of the collections.
    filters: RwLock<BTreeMap<u32, Vec<Filter>>>,
    concerns: RwLock<Concerns>,
    settings: RwLock<Settings>,
    cluster: RwLock<BTreeMap<&'static str, Vec<u8>>>,
    blocked: RwLock<String>,
    /// Held while one of the documents in the config database and its copy here change.
    change: Mutex<()>,
}
const FILTERS: u8 = 1;
const SETTINGS: u8 = 2;
const LIMIT: u8 = 4;
const BLOCK: u8 = 8;
/// Writes wait for fsyncUnlock.
const HELD: u8 = 16;
const READ: u8 = 32;
const WRITE: u8 = 64;

fn in_use(what: u8) -> bool {
    own().state.in_use.load(SeqCst) & what != 0
}
fn set_use(what: u8, on: bool) {
    if on { own().state.in_use.fetch_or(what, SeqCst) } else { own().state.in_use.fetch_and(!what, SeqCst) };
}

/// Does an aggregation write what it finds to a collection?
pub fn puts_out(body: &[u8]) -> bool {
    get(body, b"pipeline").is_some_and(|p| p.items().any(|s| iter(s.v).any(|e| matches!(e.key, b"$out" | b"$merge"))))
}
/// While fsync holds the lock.
pub fn hold(on: bool) {
    set_use(HELD, on);
}

/// What there is to do before a command runs.
pub fn start(cx: &mut Cx) -> Res<()> {
    if !in_use(!(FILTERS | READ)) {
        return Ok(());
    }
    if in_use(HELD | WRITE) && session::writes(cx.name) && (cx.name != "aggregate" || puts_out(cx.body)) {
        if in_use(HELD) {
            waits::sleeps(waits::Why::Fsync);
            return Err(cx.later(Duration::from_secs(1 << 30)).unwrap_or(Err { code: TIMEOUT, msg: "operation exceeded time limit".into(), extra: vec![] }));
        }
        let inside = get(cx.body, b"autocommit").is_some() && !matches!(cx.name, "commitTransaction" | "abortTransaction");
        if !inside && cx.concern.as_ref().is_none_or(|c| c.from == IMPLICIT) {
            let usual = own().state.concerns.read().unwrap().write.clone();
            cx.concern = match (usual, cx.concern.take()) {
                (Some(d), Some(c)) if c.j || c.most != 0 => Some(Concern { w: d.w, from: CUSTOM, ..c }),
                (d, c) => d.or(c),
            };
        }
    }
    if in_use(LIMIT) && get(cx.body, b"maxTimeMS").is_none() && matches!(cx.name, "find" | "aggregate" | "count" | "distinct" | "dbHash") && cx.srv.auth && !cx.may(&On::Cluster, "bypassDefaultMaxTimeMS") {
        if !puts_out(cx.body) {
            exec::limit(&mut cx.run, own().state.cluster.read().unwrap().get("defaultMaxTimeMS").map_or(0, |d| opt_int(d, "readOperations", 0)));
        }
    }
    if in_use(BLOCK) && !(cx.srv.auth && cx.may(&On::Cluster, "bypassWriteBlockingMode")) {
        let at = match cx.name {
            "update" | "delete" | "findAndModify" => format!("Plan executor error during {} :: caused by :: ", cx.name),
            "aggregate" => format!("Executor error during aggregate command on namespace: {}.{} :: caused by :: ", cx.db, cx.arg.as_str().unwrap_or("")),
            _ => String::new(),
        };
        cx.run.blocked = Some(format!("{at}User writes blocked, reason: {}", own().state.blocked.read().unwrap()).into());
        structure(cx)?;
    }
    if in_use(SETTINGS) && matches!(cx.name, "find" | "aggregate" | "distinct") {
        cx.run.settings = settings_for(cx.name, cx.body, cx.db);
        if cx.run.settings.as_ref().is_some_and(|s| s.reject) {
            return err(411, "Query rejected by admin query settings");
        }
    }
    Ok(())
}

// Shapes

/// Writes a filter down without its values, the same for all filters that differ only there or in the order of their fields.
fn shape(m: &M, types: bool, o: &mut String) {
    let list = |v: &[M]| {
        let mut all: Vec<String> = v.iter().map(|m| filter_shape(m, types)).collect();
        all.sort_unstable();
        all.join(",")
    };
    // how a value counts: not at all, or by its type
    let value = |t: u8| match t {
        _ if !types => 'v',
        I32 | I64 | DOUBLE | DEC => 'n',
        t => t as char,
    };
    let _ = match m {
        M::True | M::And(_) => write!(o, "{}", list(m.conjuncts())),
        M::False => write!(o, "false"),
        M::Or(v) => write!(o, "or({})", list(v)),
        M::Xor(v) => write!(o, "xor({})", list(v)),
        M::Not(m) => write!(o, "not({})", filter_shape(m, types)),
        M::Sample(_) => write!(o, "sample"),
        M::Text(_) | M::Part(_) => write!(o, "text"),
        // only a comparison with a constant can use an index, so only that says more
        M::Expr(e) if !types => match &**e {
            Ex::Compare(rel, x) if matches!(&**x, [Ex::Path(None, _), Ex::Const(_)] | [Ex::Const(_), Ex::Path(None, _)]) => write!(o, "expr {rel:?} {}", without_values(&format!("{x:?}"), false)),
            _ => write!(o, "expr"),
        },
        M::Expr(e) => write!(o, "expr({})", without_values(&format!("{e:?}"), types)),
        M::Where(_) => write!(o, "where"),
        M::Span(p, c, _) => write!(o, "{:?}:in $expr {c:?}", p.s),
        M::Schema(s) => write!(o, "schema({})", without_values(&format!("{s:?}"), types)),
        M::Near(n) => write!(o, "{:?}:near {} {}", n.path.s, n.spherical, n.legacy),
        M::Path(p, x) => {
            let _ = write!(o, "{:?}:", p.s);
            match x {
                P::Cmp(c, v) => write!(o, "{c:?} {}", value(v.t)),
                P::In(v, r) if v.len() == 1 && r.is_empty() => write!(o, "{:?} {}", crate::query::Cmp::Eq, value(v[0].t)),
                P::In(..) => write!(o, "in"),
                P::Exists => write!(o, "exists"),
                P::Type(_) => write!(o, "type"),
                P::Size(_) => write!(o, "size"),
                P::Mod(..) => write!(o, "mod"),
                P::Regex(..) => write!(o, "regex"),
                P::Elem(m) => write!(o, "elem({})", filter_shape(m, types)),
                P::Bits(b) => write!(o, "bits {} {}", b.set, b.all),
                P::Geo(s, within) => write!(o, "geo {within} {}", s.flat()),
            }
        }
    };
}
fn filter_shape(m: &M, types: bool) -> String {
    let mut o = String::new();
    shape(m, types, &mut o);
    o
}
/// Something as Rust shows it, with the bytes of each constant (`V { t: 2, b: [..] }`) cut out.
fn without_values(all: &str, types: bool) -> String {
    let mut parts = all.split("V { t: ");
    let mut o = parts.next().unwrap_or("").to_string();
    for p in parts {
        let (t, rest) = p.split_once(", b: [").unwrap_or(("", p));
        if types {
            o += t;
        }
        o += rest.split_once(']').map_or("", |r| r.1);
    }
    o
}

/// A value in full, where numbers of different types are the same. Unlike in messages nothing is cut off.
fn whole(e: &El) -> String {
    match e.t {
        DOC | ARRAY => iter(e.v).fold(String::from(if e.t == DOC { "{" } else { "[" }), |o, x| o + &format!("{:?}:{},", String::from_utf8_lossy(x.key), whole(&x))) + "}",
        BOOL => format!("{}", e.truthy() as u8),
        I32 | I64 | DOUBLE => format!("{}", e.as_f64()),
        STR => format!("{:?}", String::from_utf8_lossy(e.str_bytes())),
        t => format!("{t} {}", crate::hash::hex(e.v)),
    }
}

// Index filters

/// An index filter: for one shape of query, the indexes that may answer it.
struct Filter {
    shape: String,
    /// The query, sort, projection and collation it was set with, as they are listed.
    about: Vec<u8>,
    indexes: Arc<Vec<V<'static>>>,
}
/// By the number of their collection, so that they end with it.

/// The shape of a query without the values in it.
pub fn query_shape(filter: &M, sort: &[(crate::query::Path, bool)], proj: Option<&[u8]>, collation: &[u8]) -> String {
    let text = |d: &[u8]| if is_empty(d) { String::new() } else { whole(&El { t: DOC, key: b"", v: d }) };
    let mut o = filter_shape(filter, false);
    for (p, down) in sort {
        let _ = write!(o, "|{}{:?}", if *down { '-' } else { '+' }, p.s);
    }
    o + "|" + &needed(proj.unwrap_or(EMPTY)) + "|" + &text(collation)
}
/// The fields a projection asks for, in one order. One that leaves fields out needs the whole document, like none at all.
fn needed(proj: &[u8]) -> String {
    let plain = |e: &El| e.is_num() || e.t == BOOL;
    if iter(proj).all(|e| plain(&e) && (!e.truthy() || e.key == b"_id")) && !iter(proj).any(|e| e.key == b"_id" && e.truthy()) {
        return String::new();
    }
    let id = El { t: BOOL, key: b"_id", v: &[1] };
    let id = Some(id).filter(|_| get(proj, b"_id").is_none());
    let mut all: Vec<String> = iter(proj).chain(id).filter(|e| !plain(e) || e.truthy()).map(|e| format!("{:?}{}", String::from_utf8_lossy(e.key), if plain(&e) { String::new() } else { crate::seen::without_constants(&e) })).collect();
    all.sort_unstable();
    all.join(",")
}
/// The same, of its parts as a command gives them.
pub fn shape_of(filter: &M, order: &[u8], proj: &[u8], collation: &[u8]) -> String {
    let order: Vec<_> = iter(order).filter_map(|e| Some((crate::query::Path::new(&String::from_utf8_lossy(e.key)), e.as_f64() < 0.0))).collect();
    query_shape(filter, &order, Some(proj), collation)
}
/// Do the indexes an administrator allows include this one?
pub fn allows(list: &[V], name: &str, key: &[u8]) -> bool {
    list.iter().any(|v| v.el().as_str() == Some(name) || v.t == DOC && v.el().same(&El { t: DOC, key: b"", v: key }))
}
/// Is there a projection to remember, which an index filter's shape has?
pub fn projection(b: &[u8]) -> Option<Vec<u8>> {
    get(b, b"projection").filter(|p| in_use(FILTERS) && p.t == DOC).map(|p| p.v.to_vec())
}
/// The indexes a query may use, when that is restricted, and whether it may go back to all of them if none of these will do.
pub fn allowed(c: &Coll, q: &Query, run: &mut Run) -> Option<(Arc<Vec<V<'static>>>, bool)> {
    if let Some(s) = &run.settings
        && let Some(h) = s.hints.iter().find(|h| h.0 == c.ns)
    {
        return Some((h.1.clone(), true));
    }
    if !in_use(FILTERS) {
        return None;
    }
    let all = own().state.filters.read().unwrap();
    let mine = all.get(&c.id)?;
    let s = query_shape(&q.filter, &q.sort, q.proj.as_deref(), &collation::current().map_or(EMPTY.to_vec(), |r| r.to_doc()));
    let f = mine.iter().find(|f| f.shape == s)?;
    run.filtered = true;
    Some((f.indexes.clone(), false))
}
/// The collection a plan cache command names.
fn coll_of(cx: &Cx) -> Res<Option<Arc<Coll>>> {
    match cx.arg.as_str() {
        None => err(73, format!("Collection name has invalid type {}", type_name(cx.arg.t))),
        Some("") if cx.name != "planCacheClear" => err(73, format!("Invalid namespace specified '{}'", cx.db)),
        Some("") => err(73, format!("Invalid namespace specified: {}", cx.db)),
        Some(_) => cx.srv.db.coll(&cx.ns()?),
    }
}
/// The shape a command describes with query, sort, projection and collation, and those as they are listed.
fn described(cx: &Cx) -> Res<Option<(String, Vec<u8>)>> {
    let given = |k: &str| get(cx.body, k.as_bytes()).filter(|e| cx.name != "planCacheClear" || !e.is_nullish());
    let Some(q) = given("query") else {
        if ["sort", "projection", "collation"].iter().any(|k| given(k).is_some()) {
            return bad("sort, projection, or collation provided without query");
        }
        return Ok(None);
    };
    if !matches!(q.t, DOC | ARRAY) {
        return bad("required field query must be an object");
    }
    let q = El { t: DOC, ..q };
    for k in ["sort", "projection", "collation"] {
        match given(k) {
            // an array is a document too, with its places for names
            Some(e) if !matches!(e.t, DOC | ARRAY) => return bad(format!("optional field {k} must be an object")),
            Some(e) if k == "collation" && is_empty(e.v) => return bad("optional field collation cannot be an empty object"),
            _ => {}
        }
    }
    let (order, proj, coll) = (opt_doc(cx.body, "sort"), opt_doc(cx.body, "projection"), opt_doc(cx.body, "collation"));
    let rule = if is_empty(coll) { coll_of(cx)?.and_then(|c| c.rule) } else { collation::read(coll)? };
    crate::cmd::projection(cx.body, &[])?;
    let s = query_shape(&cx.filter(Some(q))?, &sort(cx.body, "sort")?, Some(proj), &rule.map_or(EMPTY.to_vec(), |r| r.to_doc()));
    let mut o = vec![];
    o.doc("query", q.v);
    o.doc("sort", order);
    o.doc("projection", proj);
    if let Some(r) = rule.filter(|_| !is_empty(coll)) {
        o.doc("collation", &r.to_doc());
    }
    Ok(Some((s, o)))
}
/// There is no cache of plans here (each query is planned anew, which costs little), only a list of what was planned.
fn clear_plans(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let c = coll_of(cx)?;
    cx.fields(&[("query", "o"), ("sort", "o"), ("projection", "o"), ("collation", "o")])?;
    let Some(c) = c else { return Ok(()) };
    let one = described(cx)?;
    crate::seen::forget(&c, one.as_ref().map(|x| &x.0[..]));
    Ok(())
}
fn set_filter(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let c = coll_of(cx)?;
    let Some(c) = c else { return bad("no such collection") };
    let list = match get(cx.body, b"indexes") {
        None => return bad("required field indexes missing"),
        Some(e) if e.t != ARRAY => return bad("required field indexes must be an array"),
        Some(e) if e.items().next().is_none() => return bad("required field indexes must contain at least one index"),
        Some(e) => e,
    };
    let mut indexes = vec![];
    for e in list.items() {
        match e.t {
            DOC if is_empty(e.v) => return bad("index specification cannot be empty"),
            DOC | STR => indexes.push(V::new(e.t, e.v)),
            _ => return bad("each item in indexes must be an object or string"),
        }
    }
    let Some((shape, about)) = described(cx)? else { return bad("required field query missing") };
    // listed as MongoDB does: patterns, then names, each once and in order
    indexes.sort_by(|a, b| a.el().cmp(&b.el()));
    indexes.sort_by_key(|v| v.t == STR);
    indexes.dedup_by(|a, b| a.el().same(&b.el()));
    let live = |id: &u32| cx.srv.db.catalog().is_ok_and(|cat| cat.colls.values().any(|c| c.id == *id));
    let mut all = own().state.filters.write().unwrap();
    all.retain(|id, _| live(id));
    let mine = all.entry(c.id).or_default();
    mine.retain(|f| f.shape != shape);
    mine.push(Filter { shape, about, indexes: Arc::new(indexes) });
    set_use(FILTERS, true);
    Ok(())
}
fn list_filters(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let c = coll_of(cx)?;
    let all = own().state.filters.read().unwrap();
    let a = o.begin_el(ARRAY, b"filters");
    for (i, f) in c.and_then(|c| all.get(&c.id)).into_iter().flatten().enumerate() {
        let d = o.begin_el(DOC, &idx(i));
        o.extend_from_slice(&f.about);
        let x = o.begin_el(ARRAY, b"indexes");
        f.indexes.iter().enumerate().for_each(|(i, v)| o.raw(v.t, &idx(i), &v.b));
        o.end(x);
        o.end(d);
    }
    o.end(a);
    Ok(())
}
fn clear_filters(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(c) = coll_of(cx)? else { return Ok(()) };
    let one = described(cx)?;
    let mut all = own().state.filters.write().unwrap();
    match one {
        None => drop(all.remove(&c.id)),
        Some((shape, _)) => all.entry(c.id).or_default().retain(|f| f.shape != shape),
    }
    all.retain(|_, f| !f.is_empty());
    set_use(FILTERS, !all.is_empty());
    Ok(())
}

// Kept in the config database

const PARAMETERS: &str = "config.clusterParameters";
const SECTIONS: &str = "config.user_writes_critical_sections";

/// The documents of a collection of the server's own that come out of a pipeline.
pub fn rows(srv: &crate::cmd::Server, ns: &str, stages: Vec<crate::agg::Stage>) -> Res<Vec<Vec<u8>>> {
    let (dbname, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let (mut run, mut o, mut v) = (Run::default(), vec![], vec![]);
    let mut env = crate::agg::Env::new(srv, &mut run, dbname);
    crate::agg::Agg::open(&mut env, Some(coll), stages, None, &mut |_, _| Ok(vec![]))?.all(&mut env, &mut o)?;
    crate::agg::each_doc(&o, |_, d| v.push(d.to_vec()));
    Ok(v)
}
/// The document with this _id.
pub fn one(db: &Db, ns: &str, id: &str) -> Res<Option<Vec<u8>>> {
    let Some(c) = db.coll(ns)? else { return Ok(None) };
    let d = c.look()?;
    Ok(d.find_id(&db.log, &V::str(id).el()).and_then(|rid| d.doc(&db.log, rid)).map(<[u8]>::to_vec))
}
/// Stores the document with this _id, or takes it away.
pub fn keep(db: &Db, ns: &str, id: &str, doc: Option<&[u8]>) -> Res<()> {
    let c = match db.coll(ns)? {
        Some(c) => c,
        None if doc.is_none() => return Ok(()),
        None => db.create(ns, crate::options::Options::default())?,
    };
    let mut d = c.change()?;
    let old = d.find_id(&db.log, &V::str(id).el());
    match (old, doc) {
        (Some(rid), Some(doc)) => d.replace(&db.log, &c, rid, doc),
        (Some(rid), None) => d.remove(&db.log, &c, rid),
        (None, Some(doc)) => d.insert(&db.log, &c, doc).map(|_| ()),
        (None, None) => Ok(()),
    }
}
/// Reads what an earlier run of the server kept.
pub fn load(db: &Db) -> Res<()> {
    let one = |ns: &str, id: &str| one(db, ns, id);
    for p in CLUSTER_TABLE.lines() {
        let name = p.split(' ').next().unwrap();
        if let Some(d) = one(PARAMETERS, name)?
            && cluster_value(p, Some(&d)).is_ok()
        {
            put_parameter(name, d);
        }
    }
    let all: Vec<Setting> = one(PARAMETERS, "querySettings")?.iter().flat_map(|d| get(d, b"settingsArray")).flat_map(|a| a.items().filter_map(|e| Setting::read(e.v)).collect::<Vec<_>>()).collect();
    put_settings(all.into_iter().map(|s| (s.hash.clone(), Arc::new(s))).collect());
    // the primary may have lifted it since this ran before
    match one(SECTIONS, "")?.filter(|d| opt_bool(d, "blockUserWrites", false)) {
        Some(d) => {
            *own().state.blocked.write().unwrap() = opt_str(&d, "blockUserWritesReason").unwrap_or(REASONS[0]).into();
            set_use(BLOCK, true);
        }
        None => set_use(BLOCK, false),
    }
    // looked at even if nothing is kept: a rollback may have taken it away
    let mut c = Concerns { seen: now_ms(), ..Default::default() };
    if let Some(d) = one(SETTINGS_OF_ALL, CONCERNS_ID)? {
        c.read = opt_str(opt_doc(&d, "defaultReadConcern"), "level").and_then(level);
        c.write = get(&d, b"defaultWriteConcern").and_then(|w| Concern::parse(&w, "setDefaultRWConcern").ok()).map(|w| Concern { from: CUSTOM, ..w });
        c.at = get(&d, b"updateOpTime").filter(|e| e.t == TS).map(|e| rd64(e.v));
        c.wall = get(&d, b"updateWallClockTime").and_then(|e| e.v.try_into().ok()).map_or(0, i64::from_le_bytes);
    }
    put_concerns(c);
    Ok(())
}

// The usual read and write concern

const SETTINGS_OF_ALL: &str = "config.settings";
const CONCERNS_ID: &str = "ReadWriteConcernDefaults";
#[derive(Clone, Default)]
struct Concerns {
    read: Option<&'static str>,
    write: Option<Concern>,
    /// When they were set: the optime, and by the clock. And when this member heard of it.
    at: Option<u64>,
    wall: i64,
    seen: i64,
}

fn level(l: &str) -> Option<&'static str> {
    ["local", "available", "majority"].into_iter().find(|x| *x == l)
}
fn put_concerns(c: Concerns) {
    let (read, write) = (c.read.is_some(), c.write.is_some());
    *own().state.concerns.write().unwrap() = c;
    set_use(READ, read);
    set_use(WRITE, write);
}
/// Inside an application, writes that say nothing about it do not wait for the disk, whether there are transactions or not. A
/// member of a replica set would wait until a majority has them, which here is this disk.
pub fn no_waiting() {
    let mut c = own().state.concerns.read().unwrap().clone();
    c.write.get_or_insert(Concern { w: W::N(1), j: false, most: 0, from: CUSTOM });
    put_concerns(c);
}
pub fn has_read_default() -> bool {
    in_use(READ)
}
/// The level that reads have which name none.
pub fn read_default() -> &'static str {
    own().state.concerns.read().unwrap().read.unwrap_or("")
}
fn no_set(cx: &Cx) -> Res<()> {
    if cx.srv.repl.is_some() { Ok(()) } else { err(51300, format!("'{}' is not supported on standalone nodes.", cx.name)) }
}
fn show_concerns(cx: &Cx, o: &mut Vec<u8>) {
    let c = own().state.concerns.read().unwrap().clone();
    let r = o.begin_el(DOC, b"defaultReadConcern");
    o.str("level", c.read.unwrap_or("local"));
    o.end(r);
    let w = o.begin_el(DOC, b"defaultWriteConcern");
    match (&c.write, &cx.srv.repl) {
        (Some(w), _) => w.put(o),
        (None, Some(r)) => r.usual().put(o),
        (None, None) => Concern { w: W::Mode("majority".into()), j: false, most: 0, from: IMPLICIT }.put(o),
    }
    o.end(w);
    if let Some(at) = c.at {
        o.raw(TS, b"updateOpTime", &at.to_le_bytes());
        o.date("updateWallClockTime", c.wall);
    }
    let source = |set| if set { "global" } else { "implicit" };
    o.str("defaultWriteConcernSource", source(c.write.is_some()));
    o.str("defaultReadConcernSource", source(c.read.is_some()));
}
/// For serverStatus.
pub fn concerns(cx: &Cx) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    show_concerns(cx, &mut o);
    o.date("localUpdateWallClockTime", own().state.concerns.read().unwrap().seen);
    o.end(d);
    o
}
fn get_concerns(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("inMemory", "b")])?;
    no_set(cx)?;
    show_concerns(cx, o);
    if opt_bool(cx.body, "inMemory", false) {
        o.bool("inMemory", true);
    }
    o.date("localUpdateWallClockTime", own().state.concerns.read().unwrap().seen);
    Ok(())
}
fn set_concerns(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("defaultReadConcern", "o"), ("defaultWriteConcern", "o")])?;
    let given = |k: &[u8]| get(cx.body, k).filter(|e| e.t == DOC);
    let (read, write) = (given(b"defaultReadConcern"), given(b"defaultWriteConcern"));
    no_set(cx)?;
    if read.is_none() && write.is_none() {
        return bad("At least one of the \"defaultReadConcern\" or \"defaultWriteConcern\" fields must be present");
    }
    let _one = own().state.change.lock().unwrap();
    let mut c = own().state.concerns.read().unwrap().clone();
    if let Some(e) = write {
        if is_empty(e.v) {
            if c.write.is_some() {
                return err(20, "The global default write concern cannot be unset once it is set.");
            }
        } else {
            let w = Concern::parse(&e, cx.name)?;
            if w.from == IMPLICIT {
                return bad("Default write concern must have 'w' field.");
            }
            if get(e.v, b"provenance").is_some() {
                return bad("'provenance' must be unset in default write concern");
            }
            if w.w == W::N(0) {
                return bad("Unacknowledged write concern is not suitable for the default write concern");
            }
            if let Some(r) = &cx.srv.repl
                && let Err(e) = r.can_meet(&w.w)
                && e.code == 79
            {
                return Err(e);
            }
            c.write = Some(Concern { from: CUSTOM, ..w });
        }
    }
    if let Some(e) = read {
        c.read = match opt_str(e.v, "level") {
            None if is_empty(e.v) => None,
            Some(l @ ("snapshot" | "linearizable")) => return bad(format!("level: '{l}' is not suitable for the default read concern")),
            l => {
                session::read_concern(cx, &e)?;
                if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"level" | b"provenance")) {
                    return bad(format!("'{}' is not suitable for the default read concern", String::from_utf8_lossy(x.key)));
                }
                if l.is_some() && get(e.v, b"provenance").is_some() {
                    return bad("'provenance' must be unset in default read concern");
                }
                l.and_then(level)
            }
        };
    }
    (c.at, c.wall, c.seen) = (Some(cx.srv.db.log.clock().max(cx.srv.db.log.last().ts)), now_ms(), now_ms());
    let mut d = vec![];
    let at = d.begin();
    d.str("_id", CONCERNS_ID);
    if let Some(l) = c.read {
        let r = d.begin_el(DOC, b"defaultReadConcern");
        d.str("level", l);
        d.end(r);
    }
    if let Some(w) = &c.write {
        let x = d.begin_el(DOC, b"defaultWriteConcern");
        w.put(&mut d);
        d.end(x);
    }
    d.raw(TS, b"updateOpTime", &c.at.unwrap().to_le_bytes());
    d.date("updateWallClockTime", c.wall);
    d.end(at);
    keep(&cx.srv.db, SETTINGS_OF_ALL, CONCERNS_ID, Some(&d))?;
    let seen = c.seen;
    put_concerns(c);
    show_concerns(cx, o);
    o.date("localUpdateWallClockTime", seen);
    Ok(())
}

// Query settings

/// What holds for all queries of one shape.
pub struct Setting {
    hash: String,
    /// The fields of its settings document, each as it was given.
    fields: Vec<(&'static str, V<'static>)>,
    query: Option<Vec<u8>>,
    pub reject: bool,
    /// The indexes allowed for each collection.
    hints: Vec<(String, Arc<Vec<V<'static>>>)>,
}
type Settings = BTreeMap<String, Arc<Setting>>;

impl Setting {
    fn new(hash: String, fields: Vec<(&'static str, V<'static>)>, query: Option<Vec<u8>>) -> Res<Setting> {
        let (mut reject, mut hints) = (false, vec![]);
        for (k, v) in &fields {
            match *k {
                "reject" => reject = v.el().truthy(),
                "indexHints" => {
                    for h in v.el().items() {
                        let ns = opt_doc(h.v, "ns");
                        let list = get(h.v, b"allowedIndexes").iter().flat_map(|a| a.items()).map(|e| V::new(e.t, e.v)).collect();
                        hints.push((format!("{}.{}", opt_str(ns, "db").unwrap_or(""), opt_str(ns, "coll").unwrap_or("")), Arc::new(list)));
                    }
                }
                _ => {}
            }
        }
        Ok(Setting { hash, fields, query, reject, hints })
    }
    fn read(d: &[u8]) -> Option<Setting> {
        let q = get(d, b"representativeQuery").map(|q| q.v.to_vec());
        Setting::new(opt_str(d, "queryShapeHash")?.into(), setting_fields(opt_doc(d, "settings")).ok()?, q).ok()
    }
    /// The settings alone, as a document.
    pub fn doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.fields.iter().for_each(|(k, v)| o.raw(v.t, k.as_bytes(), &v.b));
        o.end(d);
        o
    }
    fn write(&self, query: bool, o: &mut Vec<u8>) {
        o.str("queryShapeHash", &self.hash);
        o.doc("settings", &self.doc());
        if let Some(q) = self.query.as_ref().filter(|_| query) {
            o.doc("representativeQuery", q);
        }
    }
}
fn put_settings(all: Settings) {
    set_use(SETTINGS, !all.is_empty());
    *own().state.settings.write().unwrap() = all;
}
/// Every query setting, for the stage $querySettings.
pub fn list_settings(shapes: bool, o: &mut Vec<u8>) {
    for s in own().state.settings.read().unwrap().values() {
        let d = o.begin();
        s.write(true, o);
        if let Some(q) = s.query.as_ref().filter(|_| shapes) {
            o.doc("debugQueryShape", &crate::seen::shape_of(q));
        }
        o.end(d);
    }
}
/// How many there are, their size in bytes, and how many of them reject.
pub fn count_settings() -> [i64; 3] {
    let all = own().state.settings.read().unwrap();
    [all.len() as i64, all.values().map(|s| s.doc().len() as i64 + s.query.as_ref().map_or(0, |q| q.len() as i64)).sum(), all.values().filter(|s| s.reject).count() as i64]
}
/// Refuses a query that no one could run, whose shape would never come up.
fn check_query(name: &str, b: &[u8]) -> Res<()> {
    match name {
        "find" => crate::query::parse_filter(opt_doc(b, "filter")).map(|_| ()),
        "distinct" => crate::query::parse_filter(opt_doc(b, "query")).map(|_| ()),
        _ => {
            let stages = get(b, b"pipeline");
            let mut matches = stages.iter().flat_map(|p| p.items()).filter_map(|s| get(s.v, b"$match")).filter(|m| m.t == DOC);
            matches.try_for_each(|m| crate::query::parse_match(m.v).map(|_| ()))
        }
    }
}
/// The settings that hold for a query.
pub fn settings_for(name: &str, b: &[u8], db: &str) -> Option<Arc<Setting>> {
    if !in_use(SETTINGS) || matches!(db, "admin" | "config" | "local") {
        return None;
    }
    own().state.settings.read().unwrap().get(&crate::seen::hash_of(b, &format!("{db}.{}", get(b, name.as_bytes())?.as_str().unwrap_or("")))?).cloned()
}
/// The shape a command names by its hash or describes with a query, and that query.
fn named(cx: &Cx) -> Res<(String, Option<Vec<u8>>)> {
    let e = cx.arg;
    match e.t {
        STR => {
            let s = e.as_str().unwrap_or("");
            if s.len() % 2 > 0 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
                return bad("Hash input is not a hex string");
            }
            if s.len() != 64 {
                return err(16, format!("Unsupported SHA256Block hash length: {}", s.len() / 2));
            }
            Ok((s.to_uppercase(), None))
        }
        DOC => {
            let name = iter(e.v).next().map(|e| e.key).unwrap_or(b"");
            let (name, request) = match name {
                b"find" => ("find", "findCommandRequest"),
                b"aggregate" => ("aggregate", "aggregateCommandRequest"),
                b"distinct" => ("distinct", "distinctCommandRequest"),
                _ => return err(7746402, format!("QueryShape can not be computed for command: {}", json(&e))),
            };
            let Some(db) = opt_str(e.v, "$db") else { return err(40414, format!("BSON field '{request}.$db' is missing but a required field")) };
            crate::cmd::known(name, e.v)?;
            if db.is_empty() && let Some(c) = get(e.v, name.as_bytes()).filter(|c| c.t == STR) {
                return err(73, format!("Invalid namespace specified: .{}", c.as_str().unwrap_or("")));
            }
            crate::expr::set_given(iter(opt_doc(e.v, "let")).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect());
            if cx.name == "setQuerySettings" {
                if matches!(db, "admin" | "config" | "local") {
                    return err(8584900, "setQuerySettings command cannot be used on internal databases");
                }
                let mut f = iter(opt_doc(e.v, "filter"));
                if name == "find" && f.next().is_some_and(|x| x.key == b"_id" && !crate::query::is_ops(&x)) && f.next().is_none() {
                    return err(7746606, "setQuerySettings command cannot be used on find queries eligible for IDHACK");
                }
            }
            check_query(name, e.v)?;
            Ok((crate::seen::hash_shape(&crate::seen::shape_of(e.v)), Some(e.v.to_vec())))
        }
        t => err(TYPE, format!("BSON field '{0}.{0}' is the wrong type '{1}', expected types '[string, object]'", cx.name, type_name(t))),
    }
}
/// The fields of a settings document, checked and in the order they are shown.
fn setting_fields(d: &[u8]) -> Res<Vec<(&'static str, V<'static>)>> {
    let mut o = vec![];
    for k in ["indexHints", "queryFramework", "reject", "comment"] {
        let Some(e) = get(d, k.as_bytes()) else { continue };
        let wrong = |want: &str| err(TYPE, format!("BSON field 'QuerySettings.{k}' is the wrong type '{}', expected type '{want}'", type_name(e.t)));
        let v = match k {
            "indexHints" => {
                let list = if e.t == ARRAY { V::new(ARRAY, e.v) } else { V::array([V::of(e)]) };
                for h in list.el().items() {
                    if h.t != DOC {
                        return if e.t == ARRAY {
                            err(10065, format!("invalid parameter: expected an object ({})", String::from_utf8_lossy(h.key)))
                        } else {
                            err(9, "'indexHints' must be an object or an array")
                        };
                    }
                    let part = |k: &str, t: u8| match get(h.v, k.as_bytes()).filter(|e| !e.is_nullish()) {
                        None => err(40414, format!("BSON field 'IndexHintSpec.{k}' is missing but a required field")),
                        Some(e) if e.t != t => err(TYPE, format!("BSON field 'IndexHintSpec.{k}' is the wrong type '{}', expected type '{}'", type_name(e.t), type_name(t))),
                        Some(e) => Ok(e),
                    };
                    let ns = part("ns", DOC)?;
                    if part("allowedIndexes", ARRAY)?.items().any(|i| !matches!(i.t, STR | DOC)) {
                        return err(9, "Hint must be a string or an object");
                    }
                    for (part, code) in [("db", 8727500), ("coll", 8727501)] {
                        match get(ns.v, part.as_bytes()).filter(|e| !e.is_nullish()) {
                            None => return err(code, format!("invalid index hint: 'ns.{part}' field is missing")),
                            Some(e) if e.t != STR => return err(TYPE, format!("BSON field 'IndexHintSpec.ns.{part}' is the wrong type '{}', expected type 'string'", type_name(e.t))),
                            _ => {}
                        }
                    }
                }
                // one that allows no index says nothing
                V::array(list.el().items().filter(|h| get(h.v, b"allowedIndexes").is_some_and(|a| !is_empty(a.v))).map(V::of))
            }
            "queryFramework" => match e.as_str() {
                Some("classic" | "sbe") => V::new(e.t, e.v),
                Some(x) => return bad(format!("Invalid value for 'queryFramework': expected classic or sbe, but got {x}")),
                None => return wrong("string"),
            },
            "reject" if e.t != BOOL => return wrong("bool"),
            _ => V::new(e.t, e.v),
        };
        o.push((k, v));
    }
    Ok(o)
}
fn save_settings(cx: &Cx, all: Settings) -> Res<()> {
    let mut o = vec![];
    let d = o.begin();
    o.str("_id", "querySettings");
    let a = o.begin_el(ARRAY, b"settingsArray");
    for (i, s) in all.values().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        s.write(true, &mut o);
        o.end(x);
    }
    o.end(a);
    o.end(d);
    if o.len() > 16 << 20 {
        return err(10334, "the query settings of all queries together must fit into 16 MB");
    }
    keep(&cx.srv.db, PARAMETERS, "querySettings", Some(&o).filter(|_| !all.is_empty()).map(|o| &o[..]))?;
    put_settings(all);
    Ok(())
}
/// Refuses a command that MongoDB leaves to replica sets.
fn of_a_set(cx: &Cx, why: &str) -> Res<()> {
    if cx.srv.repl.is_some() { Ok(()) } else { err(20, format!("{} {why}", cx.name)) }
}
fn set_settings(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("settings", "o!")])?;
    let (hash, query) = named(cx)?;
    of_a_set(cx, "can only run on replica sets or sharded clusters")?;
    let new = setting_fields(opt_doc(cx.body, "settings"))?;
    if new.is_empty() {
        return err(8727502, "settings field in setQuerySettings command cannot be empty");
    }
    let _one = own().state.change.lock().unwrap();
    let mut all = own().state.settings.read().unwrap().clone();
    let old = all.get(&hash).cloned();
    let mut fields = vec![];
    for k in ["indexHints", "queryFramework", "reject", "comment"] {
        let has = |f: &[(&str, V<'static>)]| f.iter().find(|f| f.0 == k).map(|f| f.1.clone());
        if let Some(v) = has(&new).or_else(|| old.as_ref().and_then(|s| has(&s.fields)))
            && (k != "reject" || v.el().truthy())
            && (k != "indexHints" || !is_empty(v.el().v))
        {
            fields.push((k, v));
        }
    }
    if fields.iter().all(|f| f.0 == "comment") {
        return err(7746604, "the resulting settings cannot be empty or contain only default values");
    }
    let known = old.as_ref().and_then(|s| s.query.clone());
    let fresh = known.is_none();
    let s = Arc::new(Setting::new(hash.clone(), fields, known.or(query))?);
    all.insert(hash, s.clone());
    save_settings(cx, all)?;
    s.write(fresh, o);
    Ok(())
}
fn remove_settings(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (hash, _) = named(cx)?;
    of_a_set(cx, "can only run on replica sets or sharded clusters")?;
    let _one = own().state.change.lock().unwrap();
    let mut all = own().state.settings.read().unwrap().clone();
    if all.remove(&hash).is_some() {
        save_settings(cx, all)?;
    }
    Ok(())
}

// Cluster parameters

/// Each parameter: its name, then its fields with their kind (b true or false, i and l numbers of 32 and 64 bits, d a fraction),
/// what they are at first, and the least they may be. Only defaultMaxTimeMS has an effect here.
const CLUSTER_TABLE: &str = "addOrRemoveShardInProgress inProgress:b:false
changeStreamOptions preAndPostImages:x:off
changeStreams expireAfterSeconds:l:3600:1
configServerReadPreferenceForCatalogQueries mustAlwaysUseNearest:b:false
ddlLockOptimisticRecoveryWaitTimeout timeInMs:i:100:0
defaultMaxTimeMS readOperations:l:0:0
fleAllowTotalTagOverheadToExceedBSONLimit shouldOverride:b:false
fleCompactionOptions maxCompactionSize:i:268435456:1 maxAnchorCompactionSize:i:268435456:1 maxESCEntriesPerCompactionDelete:i:350000:1
fleDisableSubstringPreviewParameterLimits shouldOverride:b:false
internalQueryCutoffForSampleFromRandomCursor sampleCutoff:d:0.05:0
internalSearchOptions oversubscriptionFactor:d:1.064:1 batchSizeGrowthFactor:d:1.5:1
internalVectorSearchStoredSource enabled:b:true
onlyTargetDataOwningShardsForMultiWrites enabled:b:false
pauseMigrationsDuringMultiUpdates enabled:b:false
placementHistoryInitializationInProgress inProgress:b:false
shardedClusterCardinalityForDirectConns hasTwoOrMoreShards:b:false";

/// A parameter's fields as given in `d`, or as they are at first.
/// None: what it is before anyone set it.
fn cluster_value(line: &str, d: Option<&[u8]>) -> Res<Vec<u8>> {
    let (new, d) = (d.is_some(), d.unwrap_or(EMPTY));
    let mut parts = line.split(' ');
    let name = parts.next().unwrap();
    let fields: Vec<Vec<&str>> = parts.map(|f| f.split(':').collect()).collect();
    let inside = |code: i32, m: String| match name {
        "changeStreamOptions" => bad(format!("Failed parsing new changeStreamOptions valueBSON field 'changeStreamOptions.{m}")),
        _ => err(code, format!("Failed parsing ClusterServerParameter '{name}' :: caused by :: BSON field 'ClusterServerParameter.{m}")),
    };
    // what is missing there comes before what is unknown
    let unnamed = name == "changeStreamOptions" && get(d, b"preAndPostImages").is_none();
    if !unnamed && let Some(e) = iter(d).find(|e| !matches!(e.key, b"_id" | b"clusterParameterTime") && !fields.iter().any(|f| f[0].as_bytes() == e.key)) {
        return inside(40415, format!("{}' is an unknown field.", String::from_utf8_lossy(e.key)));
    }
    let mut o = vec![];
    let at = o.begin();
    for f in fields {
        let k = f[0];
        // null stands for the usual value
        let given = get(d, k.as_bytes()).filter(|e| f[1] == "x" || !e.is_nullish());
        let wrong = |e: &El, want: &str| inside(TYPE, format!("{k}' is the wrong type '{}', expected type{want}", type_name(e.t)));
        match f[1] {
            "x" => {
                if !new {
                    let x = o.begin_el(DOC, k.as_bytes());
                    o.str("expireAfterSeconds", f[2]);
                    o.end(x);
                    continue;
                }
                let Some(p) = given else { return inside(0, format!("{k}' is missing but a required field")) };
                if !matches!(p.t, DOC | ARRAY) {
                    return bad(format!("Failed parsing new changeStreamOptions valueinvalid parameter: expected an object ({k})"));
                }
                let Some(e) = get(p.v, b"expireAfterSeconds").map(V::of) else { return inside(0, "expireAfterSeconds' is missing but a required field".into()) };
                let x = o.begin_el(DOC, k.as_bytes());
                match e.el().is_num().then(|| e.el().whole()) {
                    Some(n) if n > 0 => o.i64("expireAfterSeconds", n),
                    Some(_) => return bad("Numeric value of 'expireAfterSeconds' should be positive"),
                    None if e.el().as_str() == Some("off") => o.str("expireAfterSeconds", "off"),
                    None => return bad("Non-numeric value of 'expireAfterSeconds' should be 'off'"),
                }
                o.end(x);
            }
            "b" => match given {
                Some(e) if e.t != BOOL => return wrong(&e, " 'bool'"),
                e => o.bool(k, e.map_or(f[2] == "true", |e| e.truthy())),
            },
            kind => {
                let v = match given {
                    Some(e) if !e.is_num() => return wrong(&e, &format!("s {}", if name == "changeStreams" { "'[long, double, decimal, int]'" } else { "'[decimal, int, long, double]'" })),
                    Some(e) => e.as_f64(),
                    None => f[2].parse().unwrap(),
                };
                if name == "changeStreams" && v < 1.0 {
                    return bad(format!("Expected a positive integer for '{k}' field"));
                }
                if v < f[3].parse().unwrap() {
                    return bad(format!("Failed parsing ClusterServerParameter '{name}' :: caused by :: BSON field '{k}' value must be >= {}, actual value '{v}'", f[3]));
                }
                match kind {
                    "i" => o.i32(k, v as i32),
                    "l" => o.i64(k, v as i64),
                    _ => o.f64(k, v),
                }
            }
        }
    }
    o.end(at);
    Ok(o)
}
fn put_parameter(name: &'static str, v: Vec<u8>) {
    if name == "defaultMaxTimeMS" {
        set_use(LIMIT, opt_int(&v, "readOperations", 0) > 0);
    }
    own().state.cluster.write().unwrap().insert(name, v);
}
/// The table's line for a parameter.
fn parameter(name: &str) -> Res<&'static str> {
    CLUSTER_TABLE.lines().find(|l| l.split(' ').next() == Some(name)).map_or_else(|| err(4, format!("Unknown server parameter: {name}")), Ok)
}
fn get_parameter(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let wrong = |t: u8| err(TYPE, format!("BSON field 'getClusterParameter.getClusterParameter' is the wrong type '{}', expected types '[string]'", type_name(t)));
    let mut lines = vec![];
    match cx.arg.t {
        STR if cx.arg.as_str() == Some("*") => lines.extend(CLUSTER_TABLE.lines()),
        STR => lines.push(parameter(cx.arg.as_str().unwrap_or(""))?),
        ARRAY => {
            for e in cx.arg.items() {
                let Some(n) = e.as_str() else { return wrong(e.t) };
                lines.push(parameter(n)?);
            }
            if lines.is_empty() {
                return bad("Must supply at least one cluster server parameter name to getClusterParameter");
            }
        }
        t => return wrong(t),
    }
    let set = own().state.cluster.read().unwrap();
    let a = o.begin_el(ARRAY, b"clusterParameters");
    for (i, l) in lines.into_iter().enumerate() {
        let name = l.split(' ').next().unwrap();
        let d = o.begin_el(DOC, &idx(i));
        match set.get(name) {
            Some(v) => iter(v).for_each(|e| o.el(&e)),
            None => {
                o.str("_id", name);
                if cx.srv.repl.is_some() {
                    o.raw(TS, b"clusterParameterTime", &[0; 8]);
                }
                iter(&cluster_value(l, None)?).for_each(|e| o.el(&e));
            }
        }
        o.end(d);
    }
    o.end(a);
    Ok(())
}
fn set_parameter(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "o!")])?;
    let mut it = cx.arg.items();
    let Some(e) = it.next() else { return err(4, "No cluster parameter provided") };
    if it.next().is_some() {
        return err(72, "setClusterParameter only supports setting exactly one parameter");
    }
    let line = parameter(crate::query::key_str(e.key)?)?;
    if e.t != DOC {
        return bad("Cluster parameter value must be an object");
    }
    if let Some(k) = e.items().find(|k| k.key.first() == Some(&b'$')) {
        let k = String::from_utf8_lossy(k.key);
        return err(52, format!("The dollar ($) prefixed field '{k}' in '{k}' is not allowed in the context of an update's replacement document. Consider using an aggregation pipeline with $replaceWith."));
    }
    let name = line.split(' ').next().unwrap();
    if get(e.v, b"clusterParameterTime").is_some() {
        return err(40413, format!("Failed parsing ClusterServerParameter '{name}' :: caused by :: BSON field 'ClusterServerParameter.clusterParameterTime' is a duplicate field"));
    }
    if get(e.v, b"_id").is_some() {
        return bad("Can't have multiple _id fields in one document");
    }
    let v = cluster_value(line, Some(e.v))?;
    let mut o = vec![];
    let d = o.begin();
    o.str("_id", name);
    o.raw(TS, b"clusterParameterTime", &crate::expr::stamp());
    iter(&v).for_each(|e| o.el(&e));
    o.end(d);
    let _one = own().state.change.lock().unwrap();
    keep(&cx.srv.db, PARAMETERS, name, Some(&o))?;
    put_parameter(name, o);
    Ok(())
}

// The block on writes

const REASONS: [&str; 3] = ["Unspecified", "ClusterToClusterMigrationInProgress", "DiskUseThresholdExceeded"];
/// Why writes are blocked, while they are.

/// Are the writes of users to this collection blocked?
pub fn blocked(ns: &str) -> bool {
    in_use(BLOCK) && !matches!(ns.split('.').next(), Some("admin" | "config" | "local"))
}
/// Refuses commands that would change a collection as a whole. Writes to documents are refused where they happen.
fn structure(cx: &Cx) -> Res<()> {
    let db = &cx.srv.db;
    let name = cx.arg.as_str().unwrap_or("");
    let mut ns = format!("{}.{name}", cx.db);
    let refuse = match cx.name {
        "create" => db.coll(&ns)?.is_none(),
        "createIndexes" => match db.coll(&ns)? {
            None => true,
            Some(c) => {
                let d = c.look()?;
                cx.docs("indexes")?.0.any(|s| opt_str(s, "name").is_some_and(|n| n != "_id_" && !d.ready().any(|i| i.def.name == n)))
            }
        },
        "drop" | "dropIndexes" | "deleteIndexes" | "collMod" | "convertToCapped" | "reIndex" => db.coll(&ns)?.is_some(),
        "cloneCollectionAsCapped" => true,
        "renameCollection" => {
            ns = name.into();
            db.coll(&ns)?.is_some()
        }
        "dropDatabase" => db.catalog()?.colls.keys().any(|k| k.starts_with(&ns)),
        _ => false,
    };
    if refuse { cx.run.free(&ns) } else { Ok(()) }
}
fn block_writes(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("global", "b!"), ("reason", "s")])?;
    let on = opt_bool(cx.body, "global", false);
    let reason = opt_str(cx.body, "reason").unwrap_or(REASONS[0]);
    if !REASONS.contains(&reason) {
        return bad(format!("Enumeration value '{reason}' for field 'setUserWriteBlockMode.reason' is not a valid value."));
    }
    of_a_set(cx, "cannot be run on standalones")?;
    let _one = own().state.change.lock().unwrap();
    let now = in_use(BLOCK).then(|| own().state.blocked.read().unwrap().clone());
    if let Some(now) = now.as_ref().filter(|n| *n != reason) {
        let what = if on { "acquire user writes critical section with different options than" } else { "release user writes critical section with different reason than" };
        return err(20, format!("Cannot {what} the already existing one. reason: {reason}, current: {now}"));
    }
    if on == now.is_some() {
        return Ok(());
    }
    let mut o = vec![];
    let d = o.begin();
    o.str("_id", "");
    o.bool("blockNewUserShardedDDL", false);
    o.bool("blockUserWrites", true);
    o.str("blockUserWritesReason", reason);
    o.end(d);
    keep(&cx.srv.db, SECTIONS, "", on.then_some(&o[..]))?;
    *own().state.blocked.write().unwrap() = reason.into();
    set_use(BLOCK, on);
    Ok(())
}
