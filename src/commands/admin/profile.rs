//! The profiler: the profile command, and the entries that system.profile and the slow query log are made of.
use crate::types::bson::*;
use crate::base::clock::now_ms;
use crate::commands::cmd::{Cx, op_kind, shown};
use crate::base::err::*;
use crate::storage::options::Options;
use crate::language::query;
use crate::commands::rights::On;
use crate::commands::seen;
use crate::base::waits;
use super::signin::put_users;
use std::collections::HashMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Duration;

/// Profiler settings of one database.
#[derive(Clone)]
pub struct Profile {
    level: i32,
    slow_ms: i64,
    sample: f64,
    filter: Option<(Vec<u8>, query::M)>,
}
impl Profile {
    pub fn records(&self) -> bool {
        self.level > 0
    }
}
/// Those of all databases that have any.
#[derive(Default)]
pub struct Profiles {
    by_db: RwLock<HashMap<String, Profile>>,
    /// Does any of them record? Every command asks.
    on: AtomicBool,
}
impl Profiles {
    #[inline]
    pub fn any(&self) -> bool {
        self.on.load(Relaxed)
    }
    pub fn of(&self, db: &str) -> Option<Profile> {
        self.by_db.read().unwrap().get(db).cloned()
    }
    /// Changes the settings of a database, from `fresh` if it has none, and returns those from before.
    fn change(&self, db: &str, fresh: Profile, how: impl FnOnce(&mut Profile)) -> Profile {
        let mut all = self.by_db.write().unwrap();
        let p = all.entry(db.into()).or_insert(fresh);
        let was = p.clone();
        how(p);
        self.on.store(all.values().any(Profile::records), Relaxed);
        was
    }
    /// The database is gone, and its settings with it.
    pub fn forget(&self, db: &str) {
        let mut all = self.by_db.write().unwrap();
        all.remove(db);
        self.on.store(all.values().any(Profile::records), Relaxed);
    }
}

pub(super) fn set_profile(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("profile", "n!"), ("slowms", "n"), ("sampleRate", "n")])?;
    let level = cx.arg.whole();
    let asked = |k: &str| cx.has(k);
    let slow = asked("slowms");
    let steers = slow || asked("sampleRate");
    let fresh = Profile { level: 0, slow_ms: 100, sample: 1.0, filter: None };
    let was;
    if steers || asked("filter") || (0..=2).contains(&level) {
        cx.need(On::Db(cx.db), "enableProfiler")?;
        if steers {
            cx.need(On::Cluster, "enableProfiler")?; // these also steer the server's own slow query log
        }
        let filter = match get(cx.body, b"filter") {
            Some(f) if f.t == DOC => Some(Some((f.v.to_vec(), query::parse(f.v)?))),
            Some(f) if f.as_str() == Some("unset") => Some(None),
            Some(_) => return bad("Expected an object, or the string 'unset'."),
            None => None,
        };
        let sample = get(cx.body, b"sampleRate").filter(|s| s.is_num()).map(|s| s.as_f64());
        if sample.is_some_and(|s| !(0.0..=1.0).contains(&s)) {
            return bad("'sampleRate' must be between 0.0 and 1.0 inclusive");
        }
        // made here, because a command being recorded may run on a thread that must not make it
        let ns = format!("{}.system.profile", cx.db);
        if (1..=2).contains(&level) && cx.srv.db.coll(&ns)?.is_none() {
            cx.srv.db.create(&ns, Options { capped: Some((1 << 20, 0)), ..Default::default() })?;
        }
        was = cx.srv.profiles.change(cx.db, fresh, |p| {
            p.filter = filter.unwrap_or(p.filter.take());
            p.slow_ms = opt_int(cx.body, "slowms", p.slow_ms);
            if slow {
                crate::commands::recent::limit(p.slow_ms.clamp(0, 3_600_000)); // as in MongoDB, this one is for all databases
            }
            p.sample = sample.unwrap_or(p.sample);
            if (0..=2).contains(&level) {
                p.level = level as i32;
            }
        });
    } else {
        if !cx.may(&On::Db(cx.db), "enableProfiler") {
            cx.need(On::Ns(cx.db, "system.profile"), "find")?;
        }
        was = cx.srv.profiles.of(cx.db).unwrap_or(fresh);
    }
    o.i32("was", was.level);
    o.int("slowms", was.slow_ms);
    o.i64("slowinprogms", 5000);
    o.f64("sampleRate", was.sample);
    if let Some((f, _)) = &was.filter {
        o.doc("filter", &crate::commands::explain::normal(f));
    }
    if was.filter.is_some() || get(cx.body, b"filter").is_some_and(|f| f.t == DOC) {
        o.str("note", "When a filter expression is set, slowms and sampleRate are not used for profiling and slow-query log lines.");
    }
    Ok(())
}
/// The plan of a command in MongoDB's words, which has several for finding one document by its _id.
fn summary(cx: &Cx) -> String {
    let b = cx.body;
    let filter = match cx.name {
        "find" => opt_doc(b, "filter"),
        "aggregate" => get(b, b"pipeline").and_then(|p| p.items().next()).and_then(|s| get(s.v, b"$match")).map_or(EMPTY, |m| m.v),
        "update" | "delete" => opt_doc(cx.command.as_deref().unwrap_or(EMPTY), "q"),
        _ => opt_doc(b, "query"),
    };
    if cx.name == "count" && is_empty(filter) && cx.run.plan.is_empty() {
        return "RECORD_STORE_FAST_COUNT".into();
    }
    if cx.run.plan != "IDHACK" {
        return cx.run.plan.clone();
    }
    if iter(filter).any(|e| e.key != b"_id" || e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$"))) {
        return "IXSCAN { _id: 1 }".into();
    }
    let does = match cx.name {
        "update" | "delete" | "findAndModify" | "findandmodify" if cx.did[0] > cx.told.map_or(0, |t| t[2]) => return "IDHACK".into(),
        "delete" => ",EXPRESS_DELETE",
        "findAndModify" | "findandmodify" if opt_bool(b, "remove", false) => ",EXPRESS_DELETE",
        "update" | "findAndModify" | "findandmodify" => ",EXPRESS_UPDATE",
        _ => "",
    };
    format!("EXPRESS_IXSCAN {{ _id: 1 }}{does}")
}
/// One statement of an update or delete as the profiler shows it.
fn stated(cx: &Cx, s: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    let mut some = |names: &[&str]| names.iter().filter_map(|n| get(s, n.as_bytes())).for_each(|e| o.el(&e));
    // a name of an index is told as a document
    let hint = |o: &mut Vec<u8>| match get(s, b"hint") {
        Some(h) if h.t == STR => o.doc("hint", &crate::commands::explain::doc_of("$hint", h.t, h.v)),
        Some(h) => o.el(&h),
        None => {}
    };
    if cx.name == "update" {
        some(&["q", "u", "c", "arrayFilters"]);
        hint(&mut o);
        o.bool("multi", opt_bool(s, "multi", false));
        o.bool("upsert", opt_bool(s, "upsert", false));
        ["collation", "sort"].iter().filter_map(|n| get(s, n.as_bytes())).for_each(|e| o.el(&e));
    } else {
        some(&["q", "limit"]);
        hint(&mut o);
        get(s, b"collation").iter().for_each(|e| o.el(e));
    }
    if let Some(e) = get(cx.body, b"comment") {
        o.el(&e);
    }
    o.end(d);
    o
}
/// The collection that an explained command is about.
fn explained<'a>(cx: &Cx<'a>) -> Option<&'a str> {
    if cx.name == "explain" { iter(cx.arg.v).next().and_then(|e| e.as_str()) } else { None }
}
/// Records one statement of an update or delete command, which has an entry of its own.
pub fn profile_part(cx: &mut Cx, s: &[u8], took: Duration, failed: Option<&Err>) {
    cx.command = Some(stated(cx, s));
    let told = cx.told.unwrap_or_default();
    cx.told = Some(told);
    profile(cx, took, 0, failed);
    cx.told = Some([cx.run.keys as i64, cx.run.docs as i64, cx.did[0], cx.did[1], cx.did[2], cx.nmod]);
    cx.command = None;
}
/// Commands that look for documents. Only these have counts of what they looked at.
const SEEKS: [&str; 11] = ["find", "aggregate", "getMore", "count", "distinct", "findAndModify", "findandmodify", "update", "delete", "mapReduce", "mapreduce"];
/// Commands that MongoDB's profiler passes over, as they use no database.
const PASSED: [&str; 14] = ["profile", "ping", "listCollections", "listDatabases", "hello", "isMaster", "ismaster", "buildInfo", "buildinfo", "serverStatus", "endSessions", "killOp", "currentOp", "whatsmyuri"];
/// Records a finished command when its database's profiler wants it.
pub fn profile(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) {
    let op = if cx.run.stored.is_some() { "insert" } else { op_kind(cx.name) };
    note_entry(cx, op, took, len, failed);
}
/// Records one operation of a bulkWrite, given as it was sent: `s` is the statement of the command it stands for.
pub fn profile_bulk(cx: &mut Cx, ns: &str, name: &str, op: &[u8], s: &[u8], took: Duration, failed: Option<&Err>, did: [i64; 3], nmod: i64, seen: [u64; 2]) {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let coll = V::str(coll);
    let _ = cx.within(db, name, coll.el(), s, |x| {
        (x.did, x.nmod, x.told) = (did, nmod, Some([seen[0] as i64, seen[1] as i64, 0, 0, 0, 0]));
        x.command = Some(op.to_vec());
        note_entry(x, "bulkWrite", took, 0, failed);
        Ok(())
    });
}
fn note_entry(cx: &mut Cx, op: &str, took: Duration, len: usize, failed: Option<&Err>) {
    let part = matches!(cx.name, "update" | "delete");
    // of a change stream it tells the batches alone
    if PASSED.contains(&cx.name) || part && cx.command.is_none() || cx.name == "aggregate" && cx.streams() {
        return;
    }
    let Some(p) = cx.srv.profiles.of(cx.db) else { return };
    let ms = took.as_millis() as i64;
    if p.level == 0 || cx.arg.as_str() == Some("system.profile") || p.level == 1 && p.filter.is_none() && (ms < p.slow_ms || p.sample < 1.0 && crate::base::chance::random() >= p.sample) {
        return;
    }
    let o = entry(cx, op, took, len, failed, true);
    if p.filter.as_ref().is_some_and(|(_, m)| !m.matches(&o)) {
        return;
    }
    let ns = format!("{}.system.profile", cx.db);
    let db = &cx.srv.db;
    // Losing a profile entry must not fail the command it describes.
    crate::base::work::pin(); // the command is over: it cannot move to the pool any more
    let _ = db.coll(&ns).and_then(|c| c.map_or(Ok(0), |c| c.write().insert(&db.log, &c, &o)));
    crate::base::work::keys(); // the entry's own don't count for the next statement
}
/// What the profiler says of a finished command.
pub fn record(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) -> Vec<u8> {
    entry(cx, op_kind(cx.name), took, len, failed, false)
}
/// What a command looked at and changed since the last entry about it.
struct Work {
    keys: i64,
    docs: i64,
    inserted: i64,
    matched: i64,
    deleted: i64,
    modified: i64,
    /// Keys that indexes got and lost.
    index_keys: [i64; 2],
}
impl Work {
    fn of(cx: &Cx) -> Work {
        let index_keys = crate::base::work::keys();
        let was = cx.told.unwrap_or_default();
        Work {
            keys: cx.run.keys as i64 - was[0],
            docs: cx.run.docs as i64 - was[1],
            inserted: cx.did[0] - was[2],
            matched: cx.did[1] - was[3],
            deleted: cx.did[2] - was[4],
            modified: cx.nmod - was[5],
            index_keys,
        }
    }
}
/// `part`: it may be one statement of several, which tells of its own waits only.
fn entry(cx: &mut Cx, op: &str, took: Duration, len: usize, failed: Option<&Err>, part: bool) -> Vec<u8> {
    let work = Work::of(cx);
    let command = with_comment(cx, shown(cx.name, cx.command.as_deref().unwrap_or(cx.body)));
    // what was wrong from the start looked at nothing
    let seeks = SEEKS.contains(&cx.name) && !(failed.is_some() && cx.run.plan.is_empty() && work.docs == 0);
    let mut o = vec![];
    let d = o.begin();
    o.raw(OID, b"_id", &crate::types::bson::new_oid());
    o.str("op", op);
    o.str("ns", &cx.ns.clone().unwrap_or_else(|| about(cx)));
    o.bool("isFromPriorityPortConnection", false);
    o.doc("command", &command);
    if let Some(x) = cx.cursor.1.as_deref() {
        o.doc("originatingCommand", x);
    }
    if cx.cursor.0 != 0 {
        o.i64("cursorid", cx.cursor.0);
    }
    o.int("opid", cx.srv.next_op.load(Relaxed));
    put_work(cx, &work, seeks, &mut o);
    if seeks && !matches!(&cx.run.plan[..], "" | "IDHACK" | "EOF") {
        put_hashes(cx, &command, &mut o);
    }
    if !given(cx.name) {
        o.i32("numYield", 0);
    }
    if matches!(cx.name, "find" | "aggregate" | "count" | "distinct") {
        o.str("queryShapeHash", &seen::shape_hash(cx));
    }
    o.str("planRanker", "none");
    if seeks && matches!(cx.name, "find" | "getMore" | "aggregate" | "distinct" | "mapReduce" | "mapreduce") {
        o.str("queryFramework", "classic");
    }
    if len > 0 {
        o.int("responseLength", len as i64);
        o.str("protocol", "op_msg");
    }
    o.int("millis", took.as_millis() as i64);
    o.int("micros", took.as_micros() as i64);
    waits::put(&mut o, part);
    let plan = summary(cx);
    if !plan.is_empty() {
        o.str("planSummary", &plan);
    }
    if let Some(e) = failed {
        o.f64("ok", 0.0);
        o.str("errMsg", &e.msg);
        o.str("errName", crate::base::err::code_name(e.code));
        o.i32("errCode", e.code);
    }
    o.date("ts", now_ms());
    put_client(cx, &mut o);
    o.end(d);
    o
}
/// The commands that change documents tell of no yields and results between the numbers of their work.
fn given(name: &str) -> bool {
    !matches!(name, "insert" | "delete" | "update")
}
/// What a command is about that has noted no collection.
fn about(cx: &Cx) -> String {
    match (cx.arg.as_str().or(explained(cx)), cx.name) {
        (Some(c), _) => format!("{}.{c}", cx.db),
        (None, "dbStats") => cx.db.to_string(),
        (None, "aggregate") => format!("{}.$cmd.aggregate", cx.db),
        _ => format!("{}.$cmd", cx.db),
    }
}
/// getMore goes by the comment of its cursor, explain by that of the command it explains.
fn with_comment(cx: &Cx, command: Vec<u8>) -> Vec<u8> {
    let from = if explained(cx).is_some() { Some(cx.arg.v) } else { cx.cursor.1.as_deref() };
    let Some(e) = from.and_then(|x| get(x, b"comment")).filter(|_| get(&command, b"comment").is_none()) else { return command };
    doc(|o| {
        iter(&command).for_each(|x| o.el(&x));
        o.el(&e);
    })
}
/// How much was looked at, sorted, returned and changed.
fn put_work(cx: &Cx, work: &Work, seeks: bool, o: &mut Vec<u8>) {
    if seeks {
        o.int("keysExamined", work.keys);
        o.int("docsExamined", work.docs);
    }
    if cx.run.sorts > 0 {
        o.bool("hasSortStage", true);
    }
    if cx.run.spills > 0 {
        o.bool("usedDisk", true);
    }
    if let Some(n) = cx.run.stored {
        o.int("ninserted", n);
    }
    // MongoDB runs these as an aggregate on the collection under the view
    let viewed = matches!(cx.name, "find" | "count" | "distinct") && cx.ns().ok().and_then(|ns| cx.srv.db.any(&ns).ok().flatten()).is_some_and(|c| c.is_view());
    if seeks && matches!(cx.name, "find" | "getMore") && !viewed {
        o.i32("nBatches", 1);
    }
    if seeks && (viewed || matches!(cx.name, "find" | "getMore" | "aggregate")) && !cx.open {
        o.bool("cursorExhausted", true);
    }
    if given(cx.name) {
        o.i32("numYield", 0);
    }
    let modifies = matches!(cx.name, "findAndModify" | "findandmodify");
    let removes = modifies && opt_bool(cx.body, "remove", false);
    match cx.name {
        "insert" => o.int("ninserted", work.inserted),
        _ if cx.name == "delete" || removes => o.int("ndeleted", work.deleted),
        _ if cx.name == "update" || modifies => {
            o.int("nMatched", work.matched);
            o.int("nModified", work.modified);
            o.i32("nUpserted", work.inserted as i32);
        }
        _ => {}
    }
    let new = matches!(cx.name, "insert" | "update") || modifies && !removes;
    if new && work.inserted + work.modified > 0 || cx.run.stored > Some(0) {
        o.int("keysInserted", work.index_keys[0]);
    }
    if new && work.modified > 0 || work.deleted > 0 {
        o.int("keysDeleted", work.index_keys[1]);
    }
    if seeks && given(cx.name) && !matches!(cx.name, "mapReduce" | "mapreduce") {
        o.int("nreturned", cx.nret);
    }
}
/// The hashes that stand for the shape of the query and for its plans. `command`: as the entry shows it.
fn put_hashes(cx: &Cx, command: &[u8], o: &mut Vec<u8>) {
    // getMore goes by the command that opened its cursor
    let origin = cx.cursor.1.as_deref();
    let body = origin.unwrap_or(cx.body);
    let name = if origin.is_some() { iter(body).next().map_or("", |e| std::str::from_utf8(e.key).unwrap_or("")) } else { cx.name };
    let filter = match name {
        "find" => opt_doc(body, "filter"),
        "aggregate" => get(body, b"pipeline").and_then(|p| p.items().next()).and_then(|s| get(s.v, b"$match")).filter(|m| m.t == DOC).map_or(EMPTY, |m| m.v),
        "update" | "delete" => opt_doc(command, "q"),
        _ => opt_doc(body, "query"),
    };
    let sort = get(body, b"sort").filter(|e| e.t == DOC).and_then(|e| crate::language::expr::parse_sort(&e).ok()).unwrap_or_default();
    let coll = iter(body).next().and_then(|e| e.as_str().map(str::to_string)).and_then(|n| cx.srv.db.coll(&format!("{}.{n}", cx.db)).ok().flatten());
    if let Ok(m) = query::parse_filter(filter) {
        let (shape, key) = crate::commands::explain::hashes(&m, &sort, None, coll.as_deref());
        o.str("planCacheShapeHash", &shape);
        o.str("queryHash", &shape);
        o.str("planCacheKey", &key);
    }
}
fn put_client(cx: &Cx, o: &mut Vec<u8>) {
    let (who, users) = (&cx.sess.who, &cx.sess.users);
    o.str("client", who.addr.rsplit_once(':').map_or("", |x| x.0));
    if !who.app().is_empty() {
        o.str("appName", who.app());
    }
    put_users(o, "allUsers", users);
    o.str("user", &users.first().map_or(String::new(), |u| format!("{}@{}", u.0, u.1)));
}
