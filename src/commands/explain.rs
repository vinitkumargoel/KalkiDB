//! explain: how a command would be carried out, in the words MongoDB uses.
use crate::base::err::*;
use crate::commands::admin::VERSION;
use crate::commands::cmd::Cx;
use crate::commands::rights::On;
use crate::commands::{state, table};
use crate::engine::plan::Plan;
use crate::language::expr::SortSpec;
use crate::language::query::{self, M};
use crate::storage::store::Coll;
use crate::types::bson::*;

mod normal;
mod subject;
mod tree;
use subject::Subject;
pub use normal::normal;
pub use crate::types::bson::doc_of;

pub fn explain(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.arg.is_nullish() {
        return err(IDL_FAILED_TO_PARSE, "BSON field 'explain.explain' is missing but a required field");
    }
    if cx.arg.t != DOC {
        return err(TYPE, format!("BSON field 'explain.explain' is the wrong type '{}', expected type 'object'", type_name(cx.arg.t)));
    }
    let run = match get(cx.body, b"verbosity").filter(|e| !e.is_nullish()) {
        None => true,
        Some(e) => match e.as_str() {
            None => return err(TYPE, format!("BSON field 'explain.verbosity' is the wrong type '{}', expected type 'string'", type_name(e.t))),
            Some("queryPlanner") => false,
            Some("executionStats" | "allPlansExecution") => true,
            Some(v) => return bad(format!("Enumeration value '{v}' for field 'explain.verbosity' is not a valid value.")),
        },
    };
    let b = cx.arg.v;
    let name = iter(b).next().map_or("".into(), |e| String::from_utf8_lossy(e.key));
    let Some(command) = table::find(&name) else { return err(COMMAND_NOT_FOUND, format!("Explain failed due to unknown command: {name}")) };
    let name = command.name;
    if !matches!(name, "find" | "count" | "distinct" | "aggregate" | "update" | "delete" | "findAndModify" | "mapReduce" | "bulkWrite") {
        return err(ILLEGAL_OPERATION, format!("Cannot explain cmd: {name}"));
    }
    if let Some(e) = get(b, b"$db") {
        if name != "bulkWrite" && e.as_str() != Some(cx.db) {
            return err(INVALID_NAMESPACE, format!("Mismatched $db in explain command. Expected {} but got {}", cx.db, e.as_str().unwrap_or("")));
        }
        return err(IDL_DUPLICATE_FIELD, format!("BSON field '{}.$db' is a duplicate field", name));
    }
    if get(b, b"writeConcern").is_some() && name == "aggregate" {
        return err(PARSE, "Aggregation explain does not support the 'writeConcern' option");
    }
    if get(b, b"explain").is_some() && name == "aggregate" {
        return err(PARSE, "The 'explain' option is illegal when an explain verbosity is also provided");
    }
    if name == "bulkWrite" {
        if cx.db != "admin" {
            return err(UNAUTHORIZED, "bulkWrite may only be run against the admin database.");
        }
        crate::commands::cmd::known(command, b)?;
        let (db, one) = crate::commands::bulk::to_explain(b)?;
        return explain_in(cx, &db, &one, b, run, false, o);
    }
    explain_of(cx, b, run, o)
}
/// Explains `b`, running it when `run` is set (writes are never carried out).
pub fn explain_of(cx: &mut Cx, b: &[u8], run: bool, o: &mut Vec<u8>) -> Res<()> {
    let db = cx.db;
    explain_in(cx, db, b, b, run, false, o)
}
/// What marks a query's shape, and that with the indexes there are: explain's and the profiler's queryHash and planCacheKey.
pub fn hashes(filter: &M, sort: &SortSpec, needs: Option<&[u8]>, c: Option<&Coll>) -> (String, String) {
    let hash = |s: &str| format!("{:08X}", crate::base::hash::crc32c(s.as_bytes()));
    let rule = crate::types::collation::current().map_or(EMPTY.to_vec(), |r| r.to_doc());
    let shape = state::query_shape(filter, sort, needs, &rule);
    let indexes = c.map_or(String::new(), |c| c.read().idx.iter().map(|i| &i.def.name[..]).collect::<Vec<_>>().join(","));
    (hash(&shape), hash(&format!("{shape} {indexes}")))
}
/// The plan of a query, for a command that has checked the rights.
pub fn plan_of(cx: &mut Cx, b: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let db = cx.db;
    explain_in(cx, db, b, b, false, true, o)
}
/// The rights to have this command explained.
pub fn may(cx: &mut Cx, db: &str, coll: &str, name: &str, b: &[u8]) -> Res<()> {
    let acts: &[&str] = match name {
        "update" => &["update"],
        "delete" => &["remove"],
        "findAndModify" if opt_bool(b, "remove", false) => &["find", "remove"],
        "findAndModify" => &["find", "update"],
        _ => &["find"],
    };
    let upserts = |b| opt_bool(b, "upsert", false);
    let inserts = match name {
        "update" => get(b, b"updates").is_some_and(|l| l.items().any(|u| u.t == DOC && upserts(u.v))),
        _ => name == "findAndModify" && upserts(b),
    };
    for a in acts.iter().chain(inserts.then_some(&"insert")) {
        cx.need(On::Ns(db, coll), a)?;
    }
    Ok(())
}
/// The same in any database. `command`: what the client asked to have explained.
fn explain_in(cx: &mut Cx, db: &str, b: &[u8], command: &[u8], run: bool, allowed: bool, o: &mut Vec<u8>) -> Res<()> {
    let mut s = Subject::of(cx, db, b, allowed)?;
    // what it names, which for a view is not what the plan reads
    let named = s.ns.clone();
    s.explore(cx, run)?;
    let plan = cx.run.planned.detail.clone();
    s.learn(plan.as_ref());
    o.str("explainVersion", "1");
    let show = |o: &mut Vec<u8>| {
        put_planner(cx, &s, plan.as_ref(), o);
        if run {
            put_stats(cx, &s, plan.as_ref(), o);
        }
    };
    if s.rest.is_empty() && s.input == "$cursor" {
        show(o);
    } else {
        let a = o.begin_el(ARRAY, b"stages");
        let x = o.begin_el(DOC, b"0");
        let y = o.begin_el(DOC, s.input.as_bytes());
        show(o);
        o.end(y);
        o.end(x);
        s.rest.iter().enumerate().for_each(|(i, s)| o.raw(DOC, &idx(i + 1), s));
        o.end(a);
    }
    if named.len() > db.len() + 1 || s.name == "aggregate" {
        crate::commands::seen::hash_of(b, &named).iter().for_each(|h| o.str("queryShapeHash", h));
    }
    put_command(cx, command, o);
    put_server(cx, o);
    Ok(())
}
/// The plan, and what it was made from.
fn put_planner(cx: &Cx, s: &Subject, plan: Option<&Plan>, o: &mut Vec<u8>) {
    let shape = &s.shape;
    let p = o.begin_el(DOC, b"queryPlanner");
    let w = s.tree(plan, None);
    let stage = opt_str(&w, "stage").unwrap_or("");
    o.str("namespace", &s.ns);
    if !s.quick && !matches!(stage, "EXPRESS_UPDATE" | "EXPRESS_DELETE") && !(s.coll.is_none() && !shape.name.is_empty()) {
        o.doc("parsedQuery", &shape.filter.doc());
    }
    // a count that reads no documents is not planned
    if stage != "RECORD_STORE_FAST_COUNT" {
        o.bool("indexFilterSet", cx.run.planned.filtered);
        let needs = shape.needs.as_deref().or(shape.proj.as_ref().map(|p| &p.0[..]));
        let (hash, key) = hashes(&query::parse_filter(&s.filter).unwrap_or(M::True), &shape.sort, needs, s.coll.as_deref());
        o.str("queryHash", &hash);
        o.str("planCacheShapeHash", &hash);
        o.str("planCacheKey", &key);
    }
    o.int("optimizationTimeMillis", 0);
    for k in ["maxIndexedOrSolutionsReached", "maxIndexedAndSolutionsReached", "maxScansToExplodeReached", "prunedSimilarIndexes"] {
        o.bool(k, false);
    }
    if let Some(s) = &cx.run.settings {
        o.doc("querySettings", &s.doc());
    }
    o.doc("winningPlan", &uncached(&w));
    o.raw(ARRAY, b"rejectedPlans", EMPTY);
    o.end(p);
}
/// Plans are made for each query, and never come from a cache.
fn uncached(plan: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.bool("isCached", false);
        iter(plan).for_each(|e| o.el(&e));
    })
}
/// What the run came to.
fn put_stats(cx: &Cx, s: &Subject, plan: Option<&Plan>, o: &mut Vec<u8>) {
    let p = o.begin_el(DOC, b"executionStats");
    let given = if s.shape.name.is_empty() || s.shape.gives { s.found } else { 0 };
    let took = s.start.elapsed();
    o.bool("executionSuccess", s.shape.failed.is_none());
    if let Some((e, _)) = &s.shape.failed {
        o.str("errorMessage", &e.msg);
        o.i32("errorCode", e.code);
    }
    o.int("nReturned", given);
    o.int("executionTimeMillis", took.as_millis() as i64);
    o.int("executionTimeMicros", took.as_micros() as i64);
    o.int("totalKeysExamined", cx.run.count.keys as i64);
    o.int("totalDocsExamined", cx.run.count.docs as i64);
    if s.shape.failed.is_some() {
        o.bool("failed", true);
    }
    o.doc("executionStages", &uncached(&s.tree(plan, Some((s.found, &cx.run)))));
    if opt_str(cx.body, "verbosity").is_none_or(|v| v == "allPlansExecution") {
        o.raw(ARRAY, b"allPlansExecution", EMPTY);
    }
    o.end(p);
}
/// The command as the client sent it.
fn put_command(cx: &Cx, command: &[u8], o: &mut Vec<u8>) {
    if o.len() + command.len() > MAX_DOC {
        o.str("warning", "'command' has been omitted due to BSON size limit");
        return;
    }
    let d = o.begin_el(DOC, b"command");
    iter(command).for_each(|e| o.el(&e));
    if get(command, b"$db").is_none() {
        o.str("$db", cx.db);
    }
    o.end(d);
}
/// Which server this is, and the settings that say how a query runs.
fn put_server(cx: &Cx, o: &mut Vec<u8>) {
    let d = o.begin_el(DOC, b"serverInfo");
    o.str("host", &crate::base::sys::host_name());
    o.i32("port", cx.srv.port as i32);
    o.str("version", VERSION);
    o.str("gitVersion", crate::commands::server::BUILD);
    o.end(d);
    let d = o.begin_el(DOC, b"serverParameters");
    for k in ["internalQueryFacetMaxOutputDocSizeBytes", "internalLookupStageIntermediateDocumentMaxSizeBytes", "internalQueryProhibitBlockingMergeOnMongoS", "internalQueryFrameworkControl", "internalQueryPlannerIgnoreIndexWithCollationForRegex"] {
        crate::commands::params::put(cx, k, o);
    }
    o.end(d);
}
