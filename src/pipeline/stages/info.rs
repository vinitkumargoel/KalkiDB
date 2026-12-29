//! Stages that tell about the server and its collections, $documents, and what is said about stages that are not for here.
use crate::types::show;
use crate::commands::admin;
use crate::pipeline::{docs::{made, shown}, env::Env, parse::{At, NEEDS_ATLAS}, stage::{Need, Sink, Stage, Step}};
use crate::types::bson::*;
use crate::base::err::*;
use crate::base::clock::now_ms;
use crate::language::expr::Ex;
use crate::types::bson::key_str;
use crate::language::args::{choice, fields, shown_field};
use crate::storage::store::{Coll, USES, Way};
use crate::base::work::Mem;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

const NOT_HERE: &str = "requires additional configuration. Please connect to Atlas or an AtlasCLI local deployment to enable.";
const MORE: &str = "For more information on how to connect, see https://dochub.mongodb.org/core/atlas-cli-deploy-local-reqs.";

pub fn parse(name: &str, e: &El, at: &At) -> Res<Stage> {
    match name {
        "$collStats" => {
            coll_stats(e)?;
            // a null stands for nothing, and what it names may still come
            let mut want = vec![];
            let a = want.begin();
            iter(e.v).filter(|x| !x.is_nullish()).for_each(|x| want.el(&x));
            want.end(a);
            return Ok(of_coll(What::Coll(want)));
        }
        "$indexStats" if e.t != DOC || !is_empty(e.v) => return err(28803, "The $indexStats stage specification must be an empty object"),
        "$indexStats" => return Ok(of_coll(What::Indexes)),
        "$planCacheStats" => {
            plan_cache(e)?;
            return Ok(of_coll(What::Plans));
        }
        "$listCatalog" => {
            if e.t != DOC || !is_empty(e.v) {
                return err(6200600, "The $listCatalog stage specification must be an empty object");
            }
            if at.coll.is_some() {
                return Ok(of_coll(What::Catalog));
            }
            admin_only("Collectionless $listCatalog", at)?;
        }
        "$currentOp" => current_op(e, at)?,
        "$queryStats" => query_stats(e, at)?,
        "$querySettings" => {
            if e.t != DOC {
                return err(7746800, "$querySettings stage expects a document as argument");
            }
            flags(name, e.v, &["showDebugQueryShape"])?;
        }
        "$listClusterCatalog" => {
            if at.coll.is_some() {
                return err(9621301, "The $listClusterCatalog stage must run on a database, not a collection.");
            }
            if e.t != DOC {
                return err(9621302, format!("The $listClusterCatalog stage specification must be an object. Found {}", type_name(e.t)));
            }
            flags(name, e.v, &["shards", "tracked", "balancingConfiguration"])?;
        }
        "$listLocalSessions" | "$listSessions" => {
            session_owners(name, e)?;
            if name == "$listLocalSessions" && at.coll.is_some() {
                return err(INVALID_NAMESPACE, format!("{name} must be run against the database with {{aggregate: 1}}, not a collection"));
            }
            if name == "$listSessions" && (at.db, at.coll) != ("config", Some("system.sessions")) {
                return err(INVALID_NAMESPACE, format!("{name} may only be run against config.system.sessions"));
            }
        }
        "$changeStream" if e.t != DOC => return err(6188500, format!("$changeStream must take a nested object but found: {}", shown_field(e))),
        "$changeStream" if !crate::replication::repl::in_a_set() && !crate::sharding::router::on() => return err(40573, crate::commands::server::no_set("The $changeStream stage is only supported on replica sets or mongos")),
        "$changeStream" => {}
        "$changeStreamSplitLargeEvent" if e.t != DOC || !is_empty(e.v) => return err(7182800, "$changeStreamSplitLargeEvent spec should be an empty object"),
        "$changeStreamSplitLargeEvent" => return Ok(Stage::Split(0)),
        _ => return refused(name, at),
    }
    let mut o = vec![];
    let d = o.begin();
    o.raw(e.t, b"", e.v);
    o.end(d);
    Ok(Stage::Source(name.into(), o))
}
pub fn no_search_indexes() -> String {
    format!("Using Atlas Search Database Commands and the $listSearchIndexes aggregation stage {NOT_HERE} {MORE}")
}
/// What a server on its own says to stages it does not have.
fn refused(name: &str, at: &At) -> Res<Stage> {
    match name {
        "$search" | "$searchMeta" | "$searchBeta" | "$vectorSearch" => err(NEEDS_ATLAS, format!("Using $search and $vectorSearch aggregation stages {NOT_HERE}{MORE}")),
        "$listSearchIndexes" => err(NEEDS_ATLAS, no_search_indexes()),
        "$listSampledQueries" | "$_analyzeShardKeyReadWriteDistribution" => err(ILLEGAL_OPERATION, format!("{name} is not supported on a standalone mongod")),
        "$listMqlEntities" => err(QUERY_FEATURE_NOT_ALLOWED, format!("{name} is not allowed with the current configuration. You may need to enable the corresponding feature flag")),
        "$listExtensions" => {
            admin_only(name, at)?;
            Ok(Stage::Step(Box::new(Given(vec![]))))
        }
        "$shardedDataDistribution" => err(6789101, format!("The {name} stage can only be run on router")),
        "$setMetadata" | "$mergeCursors" | "$queue" | "$setVariableFromSubPipeline" => internal(name),
        n if n.starts_with("$_internal") && n != "$_internalLimit" => internal(n),
        n => err(40324, format!("Unrecognized pipeline stage name: '{n}'")),
    }
}
fn internal<T>(name: &str) -> Res<T> {
    err(5491300, format!("{name}' is not allowed in user requests"))
}
fn admin_only(name: &str, at: &At) -> Res<()> {
    if at.db == "admin" && at.coll.is_none() { Ok(()) } else { err(INVALID_NAMESPACE, format!("{name} must be run against the 'admin' database with {{aggregate: 1}}")) }
}
/// Options that are true or false.
fn flag(e: &El, name: &str) -> Res<()> {
    if e.t == BOOL { Ok(()) } else { err(TYPE, format!("Field '{name}' should be a boolean value, but found: {}", type_name(e.t))) }
}
/// A document that holds nothing else.
fn flags(name: &str, d: &[u8], known: &[&str]) -> Res<()> {
    let want: Vec<(&str, &str)> = known.iter().map(|k| (*k, "t")).collect();
    fields(name, d, &want)?;
    iter(d).try_for_each(|e| flag(&e, key_str(e.key)?))
}
fn all_nodes(name: &str, d: &[u8]) -> Res<()> {
    if opt_bool(d, "targetAllNodes", false) { err(PARSE, format!("{name} supports targetAllNodes parameter only for sharded clusters")) } else { Ok(()) }
}
fn coll_stats(e: &El) -> Res<()> {
    const NAME: &str = "$collStats";
    if e.t != DOC {
        return err(5447000, format!("$collStats must take a nested object but found: {}", shown_field(e)));
    }
    fields(NAME, e.v, &[("latencyStats", "o"), ("storageStats", "o"), ("count", "o"), ("queryExecStats", "o"), ("operationStats", "o"), ("targetAllNodes", "b")])?;
    let latency = opt_doc(e.v, "latencyStats");
    get(latency, b"histograms").map_or(Ok(()), |h| flag(&h, "histograms"))?;
    fields("$collStats.latencyStats", latency, &[("histograms", "b")])?;
    for k in ["count", "queryExecStats", "operationStats"] {
        if !is_empty(opt_doc(e.v, k)) {
            return err(31170, format!("expected an empty object, but got {}", show::json(&El { key: b"", ..get(e.v, k.as_bytes()).unwrap_or(El::MISSING) })));
        }
    }
    // of these MongoDB overlooks fields it doesn't know
    let known = |x: &El| matches!(x.key, b"scale" | b"verbose" | b"waitForLock" | b"numericOnly");
    let storage = &crate::types::bson::doc(|o| iter(opt_doc(e.v, "storageStats")).filter(known).for_each(|x| o.el(&x)))[..];
    fields("$collStats.storageStats", storage, &[("scale", "ndouble, long, decimal, int"), ("verbose", "b"), ("waitForLock", "b"), ("numericOnly", "b")])?;
    if let Some(n) = get(storage, b"scale").filter(|n| n.is_num() && n.whole() < 1) {
        return bad(format!("BSON field 'scale' value must be >= 1, actual value '{}'", n.whole()));
    }
    all_nodes(NAME, e.v)
}
fn plan_cache(e: &El) -> Res<()> {
    if e.t != DOC {
        return err(PARSE, format!("$planCacheStats value must be an object. Found: {}", type_name(e.t)));
    }
    if iter(e.v).count() > 1 {
        return err(PARSE, "$planCacheStats parameters object may contain at most one field.");
    }
    for x in iter(e.v) {
        if x.key != b"allHosts" {
            return err(PARSE, format!("$planCacheStats parameters object may contain only 'allHosts' field. Found: {}", key_str(x.key)?));
        }
        if x.t != BOOL {
            return err(13111, format!("wrong type for field (allHosts) {} != bool", type_name(x.t)));
        }
        if x.truthy() {
            return err(4503200, "$planCacheStats stage supports allHosts parameter only for sharded clusters");
        }
    }
    Ok(())
}
fn current_op(e: &El, at: &At) -> Res<()> {
    const NAME: &str = "$currentOp";
    if e.t != DOC {
        return err(TYPE, format!("$currentOp options must be specified in an object, but found: {}", type_name(e.t)));
    }
    for x in iter(e.v) {
        match key_str(x.key)? {
            "allUsers" if x.t != BOOL => return err(TYPE, format!("The 'allUsers' parameter of the $currentOp stage must be a boolean value, but found: {}", type_name(x.t))),
            "allUsers" => {}
            k @ ("idleConnections" | "idleSessions" | "localOps" | "truncateOps" | "idleCursors" | "targetAllNodes") => flag(&x, k)?,
            k => return crate::base::err::unknown_field(&format!("$currentOp.{k}")),
        }
    }
    admin_only(NAME, at)?;
    all_nodes(NAME, e.v)
}
/// Checks whose sessions are asked for.
fn session_owners(name: &str, e: &El) -> Res<()> {
    if e.t != DOC {
        return err(TYPE, format!("{name} options must be specified in an object, but found: {}", type_name(e.t)));
    }
    fields(name, e.v, &[("allUsers", "b"), ("users", "a")])?;
    let users = get(e.v, b"users").filter(|u| u.t == ARRAY);
    let mut named = false;
    for u in users.iter().flat_map(|u| u.items()).filter(|u| !u.is_nullish()) {
        named = true;
        if u.t != DOC {
            return err(TYPE, format!("BSON field '{name}.users.{}' is the wrong type '{}', expected type 'object'", key_str(u.key)?, type_name(u.t)));
        }
        fields(&format!("{name}.users"), u.v, &[("user", "s!"), ("db", "s!")])?;
    }
    if opt_bool(e.v, "allUsers", false) && named {
        return err(UNSUPPORTED_FORMAT, format!("{name} may not specify {{allUsers:true}} and {{users:[...]}} at the same time"));
    }
    Ok(())
}
fn query_stats(e: &El, at: &At) -> Res<()> {
    const NAME: &str = "$queryStats";
    if e.t != DOC {
        return err(PARSE, format!("$queryStats value must be an object. Found: {}", type_name(e.t)));
    }
    admin_only(NAME, at)?;
    fields(NAME, e.v, &[("transformIdentifiers", "o")])?;
    let Some(t) = get(e.v, b"transformIdentifiers").filter(|t| t.t == DOC) else { return Ok(()) };
    const INSIDE: &str = "$queryStats.transformIdentifiers";
    fields(INSIDE, t.v, &[("algorithm", "s!"), ("hmacKey", "t")])?;
    choice(&format!("{INSIDE}.algorithm"), opt_str(t.v, "algorithm").unwrap_or(""), &["hmac-sha-256"])?;
    match get(t.v, b"hmacKey") {
        None => err(PARSE, "The 'hmacKey' parameter of the $queryStats stage must be specified when applying the hmac-sha-256 algorithm"),
        Some(k) if k.t != BIN => err(TYPE, format!("BSON field '{INSIDE}.hmacKey' is the wrong type '{}', expected type 'binData'", type_name(k.t))),
        Some(k) if k.v.get(4) != Some(&8) => err(TYPE, format!("BSON field '{INSIDE}.hmacKey' is the wrong binData type '{}', expected type 'sensitive'", bin_name(k.v))),
        Some(_) => Ok(()),
    }
}
fn bin_name(v: &[u8]) -> &'static str {
    match v.get(4) {
        Some(0) => "general",
        Some(1) => "function",
        Some(2) => "byte",
        Some(3) => "olduuid",
        Some(4) => "UUID",
        Some(5) => "MD5",
        Some(6) => "encrypt",
        Some(7) => "bsonColumn",
        _ => "Custom",
    }
}

/// Documents made before the pipeline runs.
#[derive(Clone)]
pub struct Given(pub Vec<u8>);
impl Step for Given {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn source(&self) -> bool {
        true
    }
    fn each(&mut self, _: &[u8], _: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        for d in crate::commands::cmd::list(&std::mem::take(&mut self.0)) {
            if !sink(d, env)? {
                break;
            }
        }
        Ok(())
    }
}

/// $documents: an expression that makes a list.
#[derive(Clone)]
pub struct Documents(pub Ex);
impl Step for Documents {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.0.bind(vars);
    }
    fn source(&self) -> bool {
        true
    }
    fn each(&mut self, _: &[u8], _: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let v = self.0.run(EMPTY)?;
        if v.t != ARRAY {
            return err(5858203, format!("an array is expected in $documents, but the expression evaluated to {}", type_name(v.t)));
        }
        for x in iter(&v.b) {
            if x.t != DOC {
                let shown = shown(&x);
                return err(
                    40228,
                    format!("elements within the array passed to $documents must evaluate to an object, but resulting value was: {shown}. Type of resulting value: '{}'. Input document: {{_tempDocumentsField: {shown}}}", type_name(x.t)),
                );
            }
            made(x.v)?;
            if !sink(x.v, env)? {
                break;
            }
        }
        Ok(())
    }
}

/// Stages about one collection.
#[derive(Clone)]
enum What {
    Coll(Vec<u8>),
    Indexes,
    Plans,
    Catalog,
}
#[derive(Clone)]
struct OfColl {
    what: What,
    /// The collection, once the stage knows where it runs.
    ns: String,
}
fn of_coll(what: What) -> Stage {
    Stage::Step(Box::new(OfColl { what, ns: String::new() }))
}
impl OfColl {
    /// The collection. Of a view only what needs no documents can be told, and the indexes of what it shows.
    fn coll(&self, e: &Env) -> Res<Option<Arc<Coll>>> {
        let c = e.db.any(&self.ns)?;
        match &self.what {
            _ if !c.as_ref().is_some_and(|c| c.is_view()) => Ok(c),
            What::Coll(want) if ["storageStats", "count", "queryExecStats"].iter().all(|k| get(want, k.as_bytes()).is_none()) => Ok(c),
            What::Plans => Ok(c),
            What::Indexes => {
                let mut c = c;
                while let Some(v) = c.as_ref().and_then(|c| c.options().view.clone()) {
                    c = e.db.any(&format!("{}.{}", e.dbname, v.on))?;
                }
                Ok(c)
            }
            _ => e.db.coll(&self.ns),
        }
    }
}
impl Step for OfColl {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn source(&self) -> bool {
        true
    }
    fn place(&mut self, ns: &str) {
        self.ns = ns.into();
    }
    fn needs(&self, at: &At, out: &mut Vec<Need>) {
        let act = match self.what {
            What::Coll(_) => "collStats",
            What::Indexes => "indexStats",
            What::Plans => "planCacheRead",
            What::Catalog => "listCollections",
        };
        out.push((at.db.into(), at.coll.unwrap_or("").into(), act));
    }
    fn each(&mut self, _: &[u8], _: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let Some(e) = env.as_mut() else { return Ok(()) };
        let (c, host) = (self.coll(e)?, e.srv.host());
        let mut o = vec![];
        match (&self.what, c) {
            (What::Coll(want), None) if self.ns == "local.oplog.rs" && e.db.log.replicated() => log_stats(e.db, &host, want, &mut o),
            (What::Coll(want), c) => stats(e.db, &self.ns, &host, want, c, &mut o)?,
            (What::Indexes, Some(c)) => {
                let start = now_ms() - e.db.started.elapsed().as_millis() as i64;
                indexes(&c, &host, start, &mut o);
            }
            (What::Catalog, Some(c)) => admin::catalog_doc(&c, &mut o),
            (What::Plans, None) => return err(50933, format!("collection '{}' does not exist", self.ns)),
            _ => {} // plans of a collection that is there were listed before
        }
        Given(o).end(&mut Mem::default(), sink, env)
    }
}
fn log_stats(db: &crate::storage::store::Db, host: &str, want: &[u8], o: &mut Vec<u8>) {
    let d = o.begin();
    o.str("ns", "local.oplog.rs");
    o.str("host", host);
    o.date("localTime", now_ms());
    if get(want, b"storageStats").is_some() {
        let x = o.begin_el(DOC, b"storageStats");
        admin::log_stats(db, admin::scale(opt_doc(want, "storageStats")), o);
        o.end(x);
    }
    if get(want, b"count").is_some() {
        o.int("count", db.log.entries());
    }
    o.end(d);
}
fn stats(db: &crate::storage::store::Db, ns: &str, host: &str, want: &[u8], c: Option<Arc<Coll>>, o: &mut Vec<u8>) -> Res<()> {
    let has = |k: &str| get(want, k.as_bytes()).is_some_and(|e| e.t == DOC);
    let listed = ns.ends_with(".system.views") && admin::view_stats(db, ns, 1, &mut vec![])?.is_some();
    if let Some(k) = ["storageStats", "count", "queryExecStats"].iter().find(|k| c.is_none() && !listed && has(k)) {
        return err(NS_NOT_FOUND, format!("Unable to retrieve {k} in $collStats stage :: caused by :: Collection [{ns}] not found."));
    }
    if has("operationStats") {
        return err(PARSE, "BSON field '$collStats.operationStats' is an unknown field.");
    }
    let d = o.begin();
    o.str("ns", ns);
    o.str("host", host);
    o.date("localTime", now_ms());
    if has("latencyStats") {
        let used = c.as_ref().map_or([0; 2 * USES.len() + 1], |c| c.used());
        let x = o.begin_el(DOC, b"latencyStats");
        // the kinds of crate::storage::store::USES
        for (k, kinds, way) in [("commands", &[7, 8, 9][..], Way::Other), ("reads", &[0, 1, 5], Way::Reads), ("writes", &[2, 3, 4, 6], Way::Writes), ("transactions", &[], Way::Other)] {
            let sum = |i: usize| kinds.iter().map(|k| used[2 * k + i]).sum::<u64>() as i64;
            let y = o.begin_el(DOC, k.as_bytes());
            if opt_bool(opt_doc(want, "latencyStats"), "histograms", false) {
                let took = c.as_ref().filter(|_| !kinds.is_empty()).map(|c| c.took(way)).unwrap_or_default();
                let z = o.begin_el(ARRAY, b"histogram");
                for (i, (micros, n)) in took.into_iter().enumerate() {
                    let e = o.begin_el(DOC, &idx(i));
                    o.i64("micros", micros as i64);
                    o.i64("count", n as i64);
                    o.end(e);
                }
                o.end(z);
            }
            o.i64("latency", sum(1));
            o.i64("ops", sum(0));
            o.i64("queryableEncryptionLatencyMicros", 0);
            o.end(y);
        }
        o.end(x);
    }
    if listed {
        let mut all = vec![];
        let a = all.begin();
        let n = admin::view_stats(db, ns, opt_int(opt_doc(want, "storageStats"), "scale", 1), &mut all)?;
        all.end(a);
        if has("storageStats") {
            o.doc("storageStats", &all);
        }
        if has("count") {
            o.int("count", n.unwrap_or(0));
        }
    }
    if let Some(c) = &c {
        if has("storageStats") {
            let mut all = vec![];
            let a = all.begin();
            admin::stats_of(c, admin::scale(opt_doc(want, "storageStats")), &mut all);
            all.end(a);
            let x = o.begin_el(DOC, b"storageStats");
            iter(&all).filter(|e| e.key != b"ns").for_each(|e| o.el(&e));
            o.end(x);
        }
        if has("count") {
            o.int("count", c.look()?.ids.count as i64);
        }
        if has("queryExecStats") {
            let x = o.begin_el(DOC, b"queryExecStats");
            let y = o.begin_el(DOC, b"collectionScans");
            let n = c.used()[2 * USES.len()] as i64;
            o.i64("total", n);
            o.i64("nonTailable", n);
            o.end(y);
            o.end(x);
        }
    }
    o.end(d);
    Ok(())
}
fn indexes(c: &Coll, host: &str, start: i64, o: &mut Vec<u8>) {
    let d = c.read();
    let mut one = |name: &str, key: &[u8], ops: u64, since: i64, spec: &[u8]| {
        let x = o.begin();
        o.str("name", name);
        o.doc("key", key);
        o.str("host", host);
        let a = o.begin_el(DOC, b"accesses");
        o.i64("ops", ops as i64);
        o.date("since", since);
        o.end(a);
        o.doc("spec", spec);
        o.end(x);
    };
    if !c.series {
        one("_id_", &crate::storage::store::id_key(), d.by_id.as_ref().map_or(0, |i| i.uses.load(Relaxed)), start, &admin::id_spec(c.rule));
    }
    for i in d.ready() {
        one(&i.def.name, &i.def.key_doc, i.uses.load(Relaxed), i.since, &i.def.to_doc());
    }
}
