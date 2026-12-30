//! What this server remembers of its clients: their sessions, the queries that several indexes could serve, and a sample of all queries.
use crate::types::show;
use crate::base::lock::Mutex;
use crate::base::own::Part;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::base::hash;
use crate::language::query::{M, P};
use crate::storage::store::Coll;
use crate::{commands::explain, language::expr, commands::state, storage::txn};
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

// Sessions

/// When each session was last used, by its id and the number of its user.
#[derive(Default)]
pub struct Sessions {
    users: Vec<Option<(String, String)>>,
    last: HashMap<([u8; 16], u32), i64>,
    /// So many are looked through for old ones.
    full: usize,
}
/// What is remembered for one database.
#[derive(Default)]
struct Own {
    sessions: Mutex<Sessions>,
    /// By the number of their collection.
    choices: RwLock<HashMap<u32, Choices>>,
    /// By their key: the shape of the query, the client, and what else there was.
    kinds: Mutex<HashMap<Vec<u8>, Kind>>,
}
static OWN: Part<Own> = Part::new();
fn own() -> &'static Own {
    OWN.here()
}
/// The running command's database is closed.
#[cfg(feature = "embed")]
pub fn clear() {
    *own().sessions.lock().unwrap() = Sessions::default();
    own().choices.write().unwrap().clear();
    own().kinds.lock().unwrap().clear();
}
/// Sessions end when they weren't used for so long.
pub const KEPT: i64 = 30 * 60_000;
/// More than this are not remembered.
const MOST: usize = 1_000_000;

impl Sessions {
    fn user(&mut self, who: &[(String, String)]) -> u32 {
        let who = who.first();
        let n = self.users.iter().position(|u| u.as_ref() == who);
        n.unwrap_or_else(|| {
            self.users.push(who.cloned());
            self.users.len() - 1
        }) as u32
    }
    fn clean(&mut self) {
        let now = expr::now();
        self.last.retain(|_, t| *t > now - KEPT);
    }
}
/// Takes note that a command came with this session.
#[inline]
pub fn session(cx: &mut Cx, id: &[u8]) {
    let (now, last) = (expr::now(), &cx.sess.last);
    // most commands come with the session of the one before
    if last.0 != id || now - last.1 > 1000 {
        note(cx, id);
    }
}
pub fn note(cx: &mut Cx, id: &[u8]) {
    let Ok(id) = <[u8; 16]>::try_from(id) else { return };
    let now = expr::now();
    let mut s = own().sessions.lock().unwrap();
    let k = (id, s.user(&cx.sess.users));
    if s.last.len() >= s.full.max(1000) {
        s.clean();
        s.full = s.last.len() * 2;
    }
    if s.last.len() < MOST {
        s.last.insert(k, now);
    }
    cx.sess.last = (id, now);
}
/// Has the session been used of late, by anyone? `id`: as cursors remember it, a length and a kind before the 16 bytes.
pub fn alive(id: &[u8]) -> bool {
    let Ok(id) = <[u8; 16]>::try_from(id.get(5..).unwrap_or_default()) else { return false };
    let s = own().sessions.lock().unwrap();
    (0..s.users.len() as u32).any(|u| s.last.get(&(id, u)).is_some_and(|t| *t > expr::now() - KEPT))
}
pub fn end(cx: &mut Cx, id: &[u8]) {
    let Ok(id) = <[u8; 16]>::try_from(id) else { return };
    let mut s = own().sessions.lock().unwrap();
    let k = (id, s.user(&cx.sess.users));
    s.last.remove(&k);
    cx.sess.last = Default::default();
}
pub fn sessions() -> usize {
    let mut s = own().sessions.lock().unwrap();
    s.clean();
    s.last.len()
}
/// Does it ask for anyone's sessions but the asking user's own?
pub fn others(me: &[(String, String)], how: &[u8]) -> bool {
    let own = |u: &El| me.iter().any(|m| opt_str(u.v, "user") == Some(&m.0) && opt_str(u.v, "db") == Some(&m.1));
    opt_bool(how, "allUsers", false) || get(how, b"users").is_some_and(|l| !l.items().all(|u| own(&u)))
}
/// Does a pipeline, or one inside it, ask for the sessions of others?
pub fn asks_others(me: &[(String, String)], p: &El) -> bool {
    p.items().filter(|s| s.t == DOC).filter_map(|s| iter(s.v).next()).any(|e| match e.key {
        b"$listSessions" | b"$listLocalSessions" => e.t == DOC && others(me, e.v),
        b"$facet" if e.t == DOC => iter(e.v).any(|p| p.t == ARRAY && asks_others(me, &p)),
        b"$lookup" | b"$unionWith" if e.t == DOC => get(e.v, b"pipeline").is_some_and(|p| p.t == ARRAY && asks_others(me, &p)),
        _ => false,
    })
}
/// The documents of $listLocalSessions and $listSessions.
pub fn list_sessions(cx: &Cx, how: &[u8]) -> Vec<u8> {
    let all = opt_bool(how, "allUsers", false);
    let named: Vec<(&str, &str)> = get(how, b"users").iter().flat_map(|u| u.items()).filter_map(|u| Some((opt_str(u.v, "user")?, opt_str(u.v, "db")?))).collect();
    let mine = |u: &Option<(String, String)>| match u {
        Some(u) if !named.is_empty() => named.contains(&(&u.0, &u.1)),
        _ => named.is_empty() && u.as_ref() == cx.sess.users.first(),
    };
    let mut s = own().sessions.lock().unwrap();
    s.clean();
    let mut o = vec![];
    for (n, u) in s.users.iter().enumerate().filter(|x| all || mine(x.1)) {
        let uid = binary(0, &txn::user_of(u.as_slice()));
        for ((id, _), t) in s.last.iter().filter(|x| x.0.1 == n as u32) {
            let d = o.begin();
            let i = o.begin_el(DOC, b"_id");
            o.bin("id", 4, id);
            o.raw(BIN, b"uid", &uid);
            o.end(i);
            o.date("lastUse", *t);
            if let Some((u, db)) = u {
                o.str("user", &format!("{u}@{db}"));
            }
            o.end(d);
        }
    }
    o
}

// Queries that several indexes could serve

/// Every query is planned anew here, so this isn't a cache of plans. It tells which queries there were to choose for.
struct Choice {
    /// The query, sort and projection, as the client sent them.
    query: Vec<u8>,
    collation: Vec<u8>,
    limit: i64,
    shape: String,
    /// The indexes there were.
    indexes: String,
    at: i64,
    /// What the first such query looked at and gave.
    keys: u64,
    docs: u64,
    given: i64,
}
#[derive(Default)]
struct Choices {
    known: HashSet<u64>,
    all: Vec<Choice>,
}
/// A collection's list starts anew when it gets longer.
const CHOICES_KEPT: usize = 200;

/// A number for the kind of a filter. Two that differ only in their values have the same.
fn mark(m: &M, h: &mut u64) {
    let mut add = |x: u64| *h = (*h ^ x).wrapping_mul(0x100_0000_01b3).rotate_left(23);
    match m {
        M::And(v) | M::Or(v) => {
            add(v.len() as u64 | if matches!(m, M::Or(_)) { 1 << 44 } else { 1 << 40 });
            v.iter().for_each(|m| mark(m, h));
        }
        M::Xor(v) => {
            add(v.len() as u64 | 1 << 43);
            v.iter().for_each(|m| mark(m, h));
        }
        M::Not(m) => {
            add(1 << 41);
            mark(m, h);
        }
        M::Path(p, x) => {
            p.s.bytes().for_each(|b| add(b as u64));
            add(match x {
                P::Cmp(c, _) => 300 + *c as u64,
                P::Elem(_) => 400,
                P::In(..) => 401,
                _ => 402,
            });
            if let P::Elem(m) = x {
                mark(m, h);
            }
        }
        _ => add(1 << 42),
    }
}
/// The mark of a query that this collection's indexes had a choice for, if it is the first of its kind.
pub fn is_new(c: &Coll, q: &crate::engine::exec::Query) -> Option<u64> {
    let mut h = q.sort.len() as u64;
    mark(&q.filter, &mut h);
    let known = own().choices.read().unwrap().get(&c.id).is_some_and(|c| c.known.contains(&h));
    (!known).then_some(h)
}
fn indexes(c: &Coll) -> String {
    c.read().idx.iter().map(|i| &i.def.name[..]).collect::<Vec<_>>().join(",")
}
/// Notes a query that just ran, if it was the first of its kind.
pub fn plan(cx: &Cx) {
    let b = cx.body;
    let (mut filter, mut sort, mut proj) = (opt_doc(b, "query"), opt_doc(b, "sort"), EMPTY);
    match cx.name {
        "find" => (filter, proj) = (opt_doc(b, "filter"), opt_doc(b, "projection")),
        "aggregate" => {
            let mut stages = get(b, b"pipeline").into_iter().flat_map(|p| p.items().collect::<Vec<_>>());
            filter = stages.next().and_then(|s| get(s.v, b"$match")).map_or(EMPTY, |m| m.v);
            sort = stages.next().and_then(|s| get(s.v, b"$sort")).map_or(EMPTY, |s| s.v);
        }
        "count" | "distinct" => {}
        _ => return,
    }
    let (Ok(m), Some(Ok(Some(c)))) = (crate::language::query::parse_filter(filter), cx.ns().ok().map(|n| cx.srv.db.coll(&n))) else { return };
    let coll = opt_doc(b, "collation");
    let shape = state::shape_of(&m, sort, proj, coll);
    let mut query = vec![];
    query.doc("query", filter);
    query.doc("sort", sort);
    query.doc("projection", proj);
    if let Some(k) = opt_str(b, "key").filter(|_| cx.name == "distinct") {
        let d = query.begin_el(DOC, b"distinct");
        query.str("key", k);
        query.end(d);
    }
    let x = Choice { query, collation: coll.to_vec(), limit: opt_int(b, "limit", 0), shape, indexes: indexes(&c), at: expr::now(), keys: cx.run.count.keys, docs: cx.run.count.docs, given: cx.tally.nret };
    let mut all = own().choices.write().unwrap();
    let mine = all.entry(c.id).or_default();
    if mine.known.len() >= CHOICES_KEPT {
        *mine = Choices::default();
    }
    mine.known.extend(cx.run.planned.new);
    if x.query.len() > 5000 {
        return; // not worth its memory
    }
    mine.all.retain(|y| y.shape != x.shape && y.indexes == x.indexes);
    mine.all.push(x);
}
/// Forgets the queries of one shape, or all.
pub fn forget(c: &Coll, shape: Option<&str>) {
    let mut all = own().choices.write().unwrap();
    let Some(mine) = all.get_mut(&c.id) else { return };
    mine.all.retain(|x| shape.is_some_and(|s| x.shape != s));
    mine.known.clear();
}
/// The documents of $planCacheStats.
pub fn list_plans(cx: &mut Cx, c: &Coll) -> Res<Vec<u8>> {
    let now = indexes(c);
    let list: Vec<(Vec<u8>, Vec<u8>, i64, [i64; 4])> = {
        let all = own().choices.read().unwrap();
        let mine = all.get(&c.id).into_iter().flat_map(|x| &x.all).filter(|x| x.indexes == now);
        mine.map(|x| (x.query.clone(), x.collation.clone(), x.at, [x.limit, x.given, x.keys as i64, x.docs as i64])).collect()
    };
    let mut o = vec![];
    for (query, coll, at, [limit, given, keys, docs]) in list {
        let mut q = vec![];
        let d = q.begin();
        q.extend_from_slice(&query);
        q.end(d);
        let mut b = vec![];
        let d = b.begin();
        b.str("find", c.name());
        for (k, name) in [("query", "filter"), ("sort", "sort"), ("projection", "projection")] {
            b.doc(name, opt_doc(&q, k));
        }
        b.i64("limit", limit);
        if !is_empty(&coll) {
            b.doc("collation", &coll);
        }
        b.end(d);
        let mut e = vec![];
        let d = e.begin();
        explain::plan_of(cx, &b, &mut e)?;
        e.end(d);
        let p = opt_doc(&e, "queryPlanner");
        let d = o.begin();
        o.str("version", "1");
        for k in ["queryHash", "planCacheShapeHash", "planCacheKey"] {
            o.str(k, opt_str(p, k).unwrap_or(""));
        }
        o.bool("isActive", true);
        o.i64("works", keys.max(docs) + 1);
        o.date("timeOfCreation", at);
        let x = o.begin_el(DOC, b"createdFromQuery");
        o.extend_from_slice(&query);
        if !is_empty(&coll) {
            o.doc("collation", &coll);
        }
        o.end(x);
        let x = o.begin_el(DOC, b"cachedPlan");
        iter(opt_doc(p, "winningPlan")).filter(|e| e.key != b"isCached").for_each(|e| o.el(&e));
        o.end(x);
        let x = o.begin_el(ARRAY, b"creationExecStats");
        let y = o.begin_el(DOC, b"0");
        o.i64("nReturned", given);
        o.i64("totalKeysExamined", keys);
        o.i64("totalDocsExamined", docs);
        o.end(y);
        o.end(x);
        o.bool("indexFilterSet", opt_bool(p, "indexFilterSet", false));
        o.str("host", &cx.srv.host());
        o.end(d);
    }
    Ok(o)
}

// A sample of all queries

/// Sum, most, least and the sum of squares.
#[derive(Clone, Copy, Default)]
struct Sum(i64, i64, i64, u128);
impl Sum {
    fn add(&mut self, v: i64, first: bool) {
        let least = if first { v } else { self.2.min(v) };
        *self = Sum(self.0 + v, self.1.max(v), least, self.3 + (v as u128).pow(2));
    }
    fn put(&self, key: &str, o: &mut Vec<u8>) {
        let d = o.begin_el(DOC, key.as_bytes());
        o.i64("sum", self.0);
        o.i64("max", self.1);
        o.i64("min", self.2);
        let squares = V::dec(crate::types::dec::Dec::Num { neg: false, coef: self.3, exp: 0 });
        o.raw(squares.t, b"sumOfSquares", &squares.b);
        o.end(d);
    }
}
struct Kind {
    count: i64,
    last: i64,
    /// Microseconds, documents given, keys and documents looked at.
    sums: [Sum; 4],
    sorted: i64,
    first: i64,
    latest: i64,
}
/// One query of so many is counted, as in MongoDB.
pub const ONE_IN: u64 = 100;
const KINDS_KEPT: usize = 1000;

/// The type of a value, in place of the value.
fn masked(e: &El) -> String {
    match e.t {
        I32 | I64 | DOUBLE | DEC => "?number".into(),
        ARRAY => {
            let mut all = e.items();
            let Some(a) = all.next() else { return "[]".into() };
            let a = if a.t == ARRAY { "?array".into() } else { masked(&a) };
            format!("?array<{}>", if all.all(|x| if x.t == ARRAY { a == "?array" } else { masked(&x) == a }) { &a } else { "" })
        }
        t => format!("?{}", type_name(t)),
    }
}
/// The conditions of a filter, each without its values.
fn conditions(f: &[u8]) -> Vec<Vec<u8>> {
    let one = |put: &dyn Fn(&mut Vec<u8>)| {
        let mut o = vec![];
        let d = o.begin();
        put(&mut o);
        o.end(d);
        o
    };
    let mut all = vec![];
    for e in iter(f) {
        let key = String::from_utf8_lossy(e.key).into_owned();
        match e.key {
            b"$and" | b"$or" | b"$nor" if e.t == ARRAY => all.push(one(&|o| {
                let a = o.begin_el(ARRAY, e.key);
                e.items().enumerate().for_each(|(i, x)| o.doc(&String::from_utf8_lossy(&idx(i)), &filter_shape(x.v)));
                o.end(a);
            })),
            b"$expr" => all.push(one(&|o| expression(&e, o))),
            b"$comment" => {}
            b"$jsonSchema" => all.push(one(&|o| stage(&e, o))),
            k if k.starts_with(b"$") => all.push(one(&|o| o.str(&key, &masked(&e)))),
            _ if e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$")) => {
                for x in iter(e.v).filter(|x| x.key != b"$options") {
                    if x.key == b"$all" && x.t == ARRAY {
                        // one condition for each value
                        all.extend(x.items().map(|v| if v.t == DOC && get(v.v, b"$elemMatch").is_some() { one(&|o| o.doc(&key, &operator(&iter(v.v).next().unwrap()))) } else { one(&|o| o.doc(&key, &one(&|o| o.str("$eq", &masked(&v))))) }));
                    } else {
                        all.push(one(&|o| o.doc(&key, &operator(&x))));
                    }
                }
            }
            _ => all.push(one(&|o| o.doc(&key, &one(&|o| o.str("$eq", &masked(&e)))))),
        }
    }
    all
}
fn operator(x: &El) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    match x.key {
        b"$ne" | b"$nin" | b"$exists" if x.key != b"$exists" || !x.truthy() => {
            let n = o.begin_el(DOC, b"$not");
            o.str(if x.key == b"$ne" { "$eq" } else if x.key == b"$nin" { "$in" } else { "$exists" }, &masked(x));
            o.end(n);
        }
        b"$not" | b"$elemMatch" if x.t == DOC => {
            let inner = if iter(x.v).next().is_some_and(|y| y.key.starts_with(b"$") && !matches!(y.key, b"$and" | b"$or" | b"$nor")) {
                let mut i = vec![];
                let d = i.begin();
                iter(x.v).for_each(|y| i.extend_from_slice(fields(&operator(&y))));
                i.end(d);
                i
            } else {
                filter_shape(x.v)
            };
            o.raw(DOC, x.key, &inner);
        }
        b"$type" if x.t == ARRAY => o.el(x),
        b"$type" => {
            let a = o.begin_el(ARRAY, b"$type");
            o.raw(x.t, b"0", x.v);
            o.end(a);
        }
        _ => o.str(&String::from_utf8_lossy(x.key), &masked(x)),
    }
    o.end(d);
    o
}
/// The elements of a document, without its length and end.
fn fields(d: &[u8]) -> &[u8] {
    &d[4..d.len() - 1]
}
fn filter_shape(f: &[u8]) -> Vec<u8> {
    let mut all = conditions(f);
    if all.len() == 1 {
        return all.remove(0);
    }
    let mut o = vec![];
    let d = o.begin();
    if !all.is_empty() {
        let a = o.begin_el(ARRAY, b"$and");
        all.iter().enumerate().for_each(|(i, x)| o.raw(DOC, &idx(i), x));
        o.end(a);
    }
    o.end(d);
    o
}
/// An expression or the argument of a stage: fields and operators stay, constants do not.
fn expression(e: &El, o: &mut Vec<u8>) {
    match e.t {
        DOC | ARRAY => {
            let d = o.begin_el(e.t, e.key);
            iter(e.v).for_each(|x| expression(&x, o));
            o.end(d);
        }
        STR if e.str_bytes().starts_with(b"$") => o.el(e),
        _ => o.str(&String::from_utf8_lossy(e.key), &masked(e)),
    }
}
/// An expression without its constants, as text.
pub fn without_constants(e: &El) -> String {
    let mut o = vec![];
    let d = o.begin();
    expression(e, &mut o);
    o.end(d);
    show::json(&El { t: DOC, key: b"", v: &o })
}
/// What tells this query's kind from others.
fn kind_of(cx: &Cx) -> Vec<u8> {
    let mut o = vec![];
    let all = o.begin();
    o.doc("queryShape", &query_shape(cx.name, cx.db, cx.arg.as_str().unwrap_or("$cmd.aggregate"), cx.body));
    if let Some(a) = cx.sess.who.about.get() {
        o.doc("client", a);
    }
    if let Some(r) = get(cx.body, b"readConcern").filter(|r| r.t == DOC) {
        o.el(&r);
    }
    o.end(all);
    o
}
pub fn hash_shape(s: &[u8]) -> String {
    hash::hex(&hash::sha256(s)).to_uppercase()
}
pub fn shape_hash(cx: &Cx) -> String {
    hash_shape(&query_shape(cx.name, cx.db, cx.arg.as_str().unwrap_or("$cmd.aggregate"), cx.body))
}
/// The same for a command that is listed, if it is one that reads.
pub fn hash_of(command: &[u8], ns: &str) -> Option<String> {
    let name = iter(command).next().and_then(|e| std::str::from_utf8(e.key).ok()).filter(|n| matches!(*n, "find" | "aggregate" | "count" | "distinct"))?;
    let (db, coll) = ns.split_once('.')?;
    let coll = if coll.is_empty() { "$cmd.aggregate" } else { coll };
    Some(hash_shape(&query_shape(name, db, coll, command)))
}
/// The shape of a kept query, which names its database.
pub fn shape_of(command: &[u8]) -> Vec<u8> {
    let name = iter(command).next().map(|e| String::from_utf8_lossy(e.key).into_owned()).unwrap_or_default();
    query_shape(&name, opt_str(command, "$db").unwrap_or(""), opt_str(command, &name).unwrap_or("$cmd.aggregate"), command)
}
/// A query without its values.
pub fn query_shape(name: &str, db: &str, coll: &str, b: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let q = o.begin();
    let n = o.begin_el(DOC, b"cmdNs");
    o.str("db", db);
    o.str("coll", coll);
    o.end(n);
    o.str("command", name);
    if name == "find" && get(b, b"filter").is_none() {
        o.doc("filter", EMPTY);
    }
    for e in iter(b) {
        match e.key {
            // a distinct of everything is the same with and without its empty query
            b"query" if e.t == DOC && is_empty(e.v) => {}
            b"filter" | b"query" if e.t == DOC => o.raw(DOC, e.key, &filter_shape(e.v)),
            b"key" => o.el(&e),
            b"projection" if e.t == DOC && !is_empty(e.v) => {
                let d = o.begin_el(DOC, e.key);
                iter(e.v).for_each(|x| if x.is_num() { o.bool(&String::from_utf8_lossy(x.key), x.truthy()) } else { expression(&x, &mut o) });
                o.end(d);
            }
            b"sort" | b"collation" | b"let" | b"min" | b"max" if e.t == DOC && !is_empty(e.v) => {
                if matches!(e.key, b"sort" | b"collation") {
                    o.el(&e);
                } else {
                    expression(&e, &mut o);
                }
            }
            b"skip" | b"limit" => o.str(&String::from_utf8_lossy(e.key), "?number"),
            b"singleBatch" | b"returnKey" | b"showRecordId" | b"tailable" if e.t == BOOL => o.el(&e),
            b"pipeline" => {
                let p = o.begin_el(ARRAY, b"pipeline");
                for s in e.items() {
                    let d = o.begin_el(DOC, s.key);
                    for x in s.items() {
                        match x.key {
                            b"$match" if x.t == DOC => o.raw(DOC, x.key, &filter_shape(x.v)),
                            b"$sort" => o.el(&x),
                            // these name collections and fields without a $
                            b"$lookup" | b"$unionWith" | b"$graphLookup" | b"$out" | b"$merge" => stage(&x, &mut o),
                            _ => expression(&x, &mut o),
                        }
                    }
                    o.end(d);
                }
                o.end(p);
            }
            _ => {}
        }
    }
    o.end(q);
    o
}
/// A stage whose texts say what it does.
fn stage(e: &El, o: &mut Vec<u8>) {
    match (e.t, e.key) {
        (DOC | ARRAY, _) => {
            let d = o.begin_el(e.t, e.key);
            for x in iter(e.v) {
                if matches!(x.key, b"let" | b"startWith" | b"pipeline" | b"restrictSearchWithMatch") { expression(&x, o) } else { stage(&x, o) }
            }
            o.end(d);
        }
        (STR, _) => o.el(e),
        _ => expression(e, o),
    }
}
/// Counts a query that just ran. What getMore gives later isn't counted.
pub fn query(cx: &Cx, micros: i64) {
    if !matches!(cx.name, "find" | "aggregate" | "count" | "distinct") || crate::storage::store::internal_db(cx.db) || cx.body.len() > 16_000 {
        return;
    }
    let k = kind_of(cx);
    let now = expr::now();
    let mut all = own().kinds.lock().unwrap();
    if all.len() >= KINDS_KEPT && !all.contains_key(&k) {
        // the one that wasn't seen for longest
        if let Some(old) = all.iter().min_by_key(|x| x.1.latest).map(|x| x.0.clone()) {
            all.remove(&old);
        }
    }
    let x = all.entry(k).or_insert(Kind { count: 0, last: 0, sums: Default::default(), sorted: 0, first: now, latest: now });
    for (s, v) in x.sums.iter_mut().zip([micros, cx.tally.nret, cx.run.count.keys as i64, cx.run.count.docs as i64]) {
        s.add(v, x.count == 0);
    }
    x.count += 1;
    x.sorted += (cx.run.count.sorts > 0) as i64;
    (x.last, x.latest) = (micros, now);
}
/// The names in a shape in a form that only the holder of the key can check.
fn hidden(k: &aws_lc_rs::hmac::Key, d: &[u8], top: bool, o: &mut Vec<u8>) {
    let name = |s: &str| {
        let one = |s: &str| if s.is_empty() || s.starts_with('$') { s.to_string() } else { crate::base::base64::base64(aws_lc_rs::hmac::sign(k, s.as_bytes()).as_ref()) };
        s.split('.').map(one).collect::<Vec<_>>().join(".")
    };
    for e in iter(d) {
        let known = String::from_utf8_lossy(e.key);
        let key = if top || known.parse::<u32>().is_ok() { known.into_owned() } else { name(&known) };
        match e.t {
            DOC | ARRAY => {
                let x = o.begin_el(e.t, key.as_bytes());
                hidden(k, e.v, top && e.key == b"cmdNs", o);
                o.end(x);
            }
            STR if key == "command" && top || e.str_bytes().starts_with(b"?") => o.raw(STR, key.as_bytes(), e.v),
            STR => {
                let s = String::from_utf8_lossy(e.str_bytes());
                o.str(&key, &s.strip_prefix('$').map_or_else(|| name(&s), |f| format!("${}", name(f))));
            }
            _ => o.raw(e.t, key.as_bytes(), e.v),
        }
    }
}
/// The documents of $queryStats.
pub fn list_queries(how: &[u8]) -> Vec<u8> {
    let secret = get(opt_doc(how, "transformIdentifiers"), b"hmacKey").map(|k| aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &k.v[5..]));
    let mut o = vec![];
    for (key, x) in own().kinds.lock().unwrap().iter() {
        let d = o.begin();
        let shape = opt_doc(key, "queryShape");
        let k = o.begin_el(DOC, b"key");
        for e in iter(key) {
            match &secret {
                Some(s) if e.key == b"queryShape" => {
                    let q = o.begin_el(DOC, b"queryShape");
                    hidden(s, e.v, true, &mut o);
                    o.end(q);
                }
                _ => o.el(&e),
            }
        }
        o.end(k);
        o.str("keyHash", &crate::base::base64::base64(&hash::sha256(key)));
        o.str("queryShapeHash", &hash_shape(shape));
        let m = o.begin_el(DOC, b"metrics");
        o.i64("lastExecutionMicros", x.last);
        o.i64("execCount", x.count);
        x.sums[0].put("totalExecMicros", &mut o);
        let c = o.begin_el(DOC, b"cursor");
        x.sums[0].put("firstResponseExecMicros", &mut o);
        o.end(c);
        let c = o.begin_el(DOC, b"queryExec");
        x.sums[1].put("docsReturned", &mut o);
        x.sums[2].put("keysExamined", &mut o);
        x.sums[3].put("docsExamined", &mut o);
        o.end(c);
        let c = o.begin_el(DOC, b"queryPlanner");
        let s = o.begin_el(DOC, b"hasSortStage");
        o.i64("true", x.sorted);
        o.i64("false", x.count - x.sorted);
        o.end(s);
        o.end(c);
        o.date("firstSeenTimestamp", x.first);
        o.date("latestSeenTimestamp", x.latest);
        o.end(m);
        o.date("asOf", expr::now());
        o.end(d);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_finds_its_session() {
        let id = [7u8; 16];
        // as in a command: {id: UUID}
        let mut kept = vec![16, 0, 0, 0, 4];
        kept.extend(id);
        assert!(!alive(&kept));
        let mut s = own().sessions.lock().unwrap();
        let u = s.user(&[]);
        s.last.insert((id, u), expr::now());
        drop(s);
        assert!(alive(&kept));
        own().sessions.lock().unwrap().last.insert((id, u), expr::now() - KEPT - 1);
        assert!(!alive(&kept));
    }
}
