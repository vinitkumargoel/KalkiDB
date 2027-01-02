//! aggregate, and the rights that its stages take.
use crate::base::err::*;
use crate::commands::{admin, explain, params, seen, users};
use crate::commands::cmd::args::{collate, collation, hint};
use crate::commands::cmd::context::{Cx, is_change_stream};
use crate::commands::cmd::cursors::{Kind, open_cursor};
use crate::commands::cmd::find::told;
use crate::commands::follow::{self, Stream};
use crate::commands::rights::On;
use crate::engine::exec::find_any;
use crate::language::query::M;
use crate::language::args::fields;
use crate::pipeline::{agg::Agg, buckets::Buckets, parse::{self, At}, stage::{Need, Stage}, stages::told as asked};
use crate::sharding::shard;
use crate::storage::store::{Coll, Db};
use crate::types::collation;
use crate::types::bson::*;
use std::sync::Arc;

/// The collections a pipeline on `from` reads, and the right that takes for each.
pub fn reads(db: &str, from: &str, p: &El) -> Res<Vec<Need>> {
    let mut v = vec![];
    let at = At { db, coll: Some(from) };
    parse::rights(&parse::parse(p, &at)?, &at, &mut v);
    Ok(v)
}
/// {"": {}}: a stage's argument when there is none.
fn empty_element() -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.doc("", EMPTY);
    o.end(d);
    o
}
pub fn may_upsert(cx: &mut Cx) -> Res<()> {
    if cx.srv.auth && cx.docs("updates")?.0.any(|s| opt_bool(s, "upsert", false)) {
        cx.need(On::Ns(cx.db, cx.arg.as_str().unwrap_or("")), "insert")?;
    }
    Ok(())
}
pub fn may_modify(cx: &mut Cx) -> Res<()> {
    let (remove, up) = (opt_bool(cx.body, "remove", false), opt_bool(cx.body, "upsert", false));
    [remove.then_some("remove"), (!remove).then_some("update"), up.then_some("insert")].into_iter().flatten().try_for_each(|a| cx.need(On::Ns(cx.db, cx.arg.as_str().unwrap_or("")), a))
}
/// Checks the rights a pipeline needs, and notes them for the batches to come.
pub fn may_run(cx: &mut Cx, stages: &[Stage], at: &At) -> Res<()> {
    if get(cx.body, b"pipeline").is_some_and(|p| p.t == ARRAY && seen::asks_others(&cx.sess.users, &p)) {
        cx.need(On::Cluster, "listSessions")?;
    }
    match stages.first() {
        Some(Stage::Source(n, _)) if n == "$querySettings" => cx.need(On::Cluster, "querySettings")?,
        // with the names changed beyond recognition it tells less
        Some(Stage::Source(n, e)) if n == "$queryStats" => {
            let hidden = get(e, b"").is_some_and(|e| get(e.v, b"transformIdentifiers").is_some());
            cx.need(On::Cluster, "queryStatsReadTransformed")?;
            if !hidden {
                cx.need(On::Cluster, "queryStatsRead")?;
            }
        }
        // it shows the validators, views and filters of every database
        Some(Stage::Source(n, _)) if n == "$listCatalog" => {
            cx.need(On::Cluster, "listDatabases")?;
            cx.need(On::All, "listCollections")?;
            cx.need(On::All, "listIndexes")?;
        }
        Some(Stage::Source(n, e)) if n == "$changeStream" => {
            let all = get(e, b"").is_some_and(|e| opt_bool(e.v, "allChangesForCluster", false));
            for a in ["changeStream", "find"] {
                match at.coll {
                    Some(c) => cx.need(On::Ns(at.db, c), a)?,
                    None => cx.need(On::Db(if all { "" } else { at.db }), a)?,
                }
                // (a right to a whole database is none to the server's own collections in it)
                if at.coll.is_none() && get(e, b"").is_some_and(|e| opt_bool(e.v, "showSystemEvents", false)) {
                    cx.need(On::Ns(if all { "" } else { at.db }, "system.js"), a)?;
                }
            }
        }
        Some(Stage::Source(n, _)) if let Some(a) = [("$collStats", "collStats"), ("$indexStats", "indexStats"), ("$planCacheStats", "planCacheRead")].iter().find(|x| x.0 == n) => cx.need(On::Ns(at.db, at.coll.unwrap_or("")), a.1)?,
        _ => {}
    }
    let mut needs = vec![];
    parse::rights(stages, at, &mut needs);
    if opt_bool(cx.body, "bypassDocumentValidation", false) {
        // the validator passed over is that of the collection which is written to
        let to = needs.iter().find(|n| matches!(n.2, "insert" | "update" | "remove")).map(|n| (n.0.clone(), n.1.clone(), "bypassDocumentValidation"));
        needs.extend(to);
    }
    needs.iter().try_for_each(|(db, c, act)| cx.need(On::Ns(db, c), act))
}
/// The rights of an aggregate command, before an answer about the id of its collection tells what that one is called.
pub(super) fn may_see(cx: &mut Cx) -> Res<()> {
    let at = At { db: cx.db, coll: cx.arg.as_str() };
    if !cx.srv.auth || cx.may(&On::Ns(at.db, at.coll.unwrap_or("")), "find") {
        return Ok(());
    }
    // what cannot be read is refused later, and for a better reason
    parse::parse(&get(cx.body, b"pipeline").unwrap_or(El::MISSING), &at).map_or(Ok(()), |s| may_run(cx, &s, &at))
}
/// Refuses a view that is on too many others, or reads such a one, before anything runs. The one that the
/// pipeline itself is on, `from`, needs no name in the message.
fn deep(cx: &Cx, from: Option<&str>, db: &str, name: &str, seen: &mut Vec<String>) -> Res<()> {
    let ns = format!("{db}.{name}");
    if seen.contains(&ns) {
        return Ok(());
    }
    seen.push(ns.clone());
    if Some(name) != from || db != cx.db {
        long(cx, find_any(&cx.srv.db, &cx.run, &ns)?, 0, 12788402)?;
    }
    let (mut on, mut depth) = (ns.clone(), 0);
    while let Some(v) = find_any(&cx.srv.db, &cx.run, &on)?.and_then(|c| c.options().view.clone()) {
        depth += 1;
        if depth >= 20 {
            let which = if db == cx.db && Some(name) == from { String::new() } else { format!("Failed to resolve view '{ns} :: caused by :: ") };
            return err(VIEW_DEPTH_LIMIT_EXCEEDED, format!("{which}View depth too deep or view cycle detected; maximum depth is 20"));
        }
        for (db, c, _) in reads(db, &v.on, &El { t: ARRAY, key: b"", v: &v.pipeline })?.iter().filter(|r| r.2 == "find") {
            deep(cx, from, db, c, seen)?;
        }
        on = format!("{db}.{}", v.on);
    }
    Ok(())
}
/// Refuses a view that has too many stages together with those that it is on and `more` that come after them.
pub(super) fn long(cx: &Cx, mut coll: Option<Arc<Coll>>, more: usize, code: i32) -> Res<()> {
    let (mut all, mut depth) = (more, 0);
    while let Some(v) = coll.as_ref().and_then(|c| c.options().view.clone()).filter(|_| depth < 20) {
        all += iter(&v.pipeline).count();
        depth += 1;
        coll = find_any(&cx.srv.db, &cx.run, &format!("{}.{}", cx.db, v.on))?;
    }
    if depth > 0 { parse::few(all, code) } else { Ok(()) }
}
/// Refuses a $lookup or $unionWith whose own stages are too many together with those of the view that it reads.
fn joined(cx: &Cx, p: &El) -> Res<()> {
    for s in p.items().filter_map(|s| s.items().next()) {
        let (what, code) = match s.key {
            b"$lookup" => ("from", 12788402),
            b"$unionWith" => ("coll", 7749501),
            b"$facet" => {
                s.items().try_for_each(|p| joined(cx, &p))?;
                continue;
            }
            _ => continue,
        };
        let Some(own) = get(s.v, b"pipeline").filter(|p| s.t == DOC && p.t == ARRAY) else { continue };
        if let Some(name) = get(s.v, what.as_bytes()).and_then(|e| e.as_str()) {
            long(cx, find_any(&cx.srv.db, &cx.run, &format!("{}.{name}", cx.db))?, own.items().count(), code)?;
        }
        joined(cx, &own)?;
    }
    Ok(())
}
/// Does this view, or one that it is on, do anything to its documents?
fn has_stages(cx: &Cx, mut coll: Option<Arc<Coll>>) -> Res<bool> {
    while let Some(v) = coll.as_ref().and_then(|c| c.options().view.clone()) {
        if !is_empty(&v.pipeline) {
            return Ok(true);
        }
        coll = find_any(&cx.srv.db, &cx.run, &format!("{}.{}", cx.db, v.on))?;
    }
    Ok(false)
}
pub fn open_agg(cx: &mut Cx, body: &[u8]) -> Res<(Agg, String)> {
    let srv = cx.srv;
    let from = get(body, b"aggregate").and_then(|e| e.as_str());
    let p = get(body, b"pipeline").unwrap_or(El::MISSING);
    let coll = from.map_or(Ok(None), |n| find_any(&srv.db, &cx.run, &format!("{}.{n}", cx.db)))?;
    let own = collation("aggregate", body)?;
    let other = coll.as_deref().is_some_and(|v| v.is_view() && own.is_some_and(|r| !collation::same(r, v.rule)));
    // a change stream does not take on the collation of its collection
    let stream = is_change_stream(body);
    collate("aggregate", body, coll.as_deref().filter(|_| !stream && !other))?;
    let rule = collation::current();
    let at = At { db: cx.db, coll: from };
    // MongoDB looks at the names of the stages first
    let vars = cx.vars(body);
    let read = parse::parse(&p, &at);
    if !matches!(&read, Err(e) if matches!(e.code, 40323 | 40324)) {
        vars?;
    }
    let mistaken = || err(OPTION_NOT_SUPPORTED_ON_VIEW, "Cannot override a view's default collation");
    let mut stages = match read {
        Err(e) if other && !matches!(e.code, 40323 | 40324) && cx.may(&On::Ns(cx.db, at.coll.unwrap_or("")), "find") => return mistaken(),
        read => read?,
    };
    // before any answer that tells what is behind a name
    if srv.auth || cx.writes() {
        may_run(cx, &stages, &at)?;
    }
    if other {
        return mistaken();
    }
    asked::place(&mut stages, told(body));
    let ns = at.ns();
    let mut read = vec![];
    if stages.iter().any(|s| matches!(s, Stage::Lookup(_) | Stage::Facet(_) | Stage::Step(_))) && !crate::sharding::router::on() {
        parse::rights(&stages, &at, &mut read);
    }
    for (db, c, _) in read.iter().filter(|r| r.2 == "find" && Some(&r.1[..]) != from) {
        let ns = format!("{db}.{c}");
        if find_any(&srv.db, &cx.run, &ns)?.is_some_and(|v| v.is_view() && !collation::same(rule, v.rule)) {
            return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("Cannot override a view's default collation{ns}"));
        }
    }
    read.iter().filter(|r| r.2 == "find").try_for_each(|r| deep(cx, from, &r.0, &r.1, &mut vec![]))?;
    if !read.is_empty() {
        joined(cx, &p)?;
    }
    if let Some(Stage::Source(n, _)) = stages.first()
        && n == "$changeStream"
        && let Some(n) = from.filter(|n| n.starts_with("system."))
    {
        return err(INVALID_NAMESPACE, format!("$changeStream may not be opened on the internal {}.{n} collection", cx.db));
    }
    long(cx, coll.clone(), p.items().count(), 7749501)?;
    // the stages of a view come in front of what is asked of it
    if let Some(s) = p.items().next().and_then(|s| s.items().next()).filter(|s| matches!(s.key, b"$indexStats" | b"$planCacheStats" | b"$listCatalog"))
        && coll.as_deref().is_some_and(|c| c.is_view())
        && has_stages(cx, coll.clone())?
    {
        return err(40602, format!("{} is only valid as the first stage in a pipeline", String::from_utf8_lossy(s.key)));
    }
    let mut made = None;
    if let Some(Stage::Source(n, e)) = stages.first()
        && n != "$changeStream"
    {
        made = Some(admin::source(cx, n, &get(e, b"").unwrap_or(El::MISSING))?);
    } else if let Some(d) = from.filter(|_| !stages.first().is_some_and(Stage::source)).map_or(Ok(None), |n| users::system(cx, n))? {
        stages.insert(0, Stage::Source("$system".into(), empty_element()));
        made = Some(d);
    } else if let Some(c) = coll.as_deref().filter(|c| !c.is_view() && p.items().next().is_some_and(|s| get(s.v, b"$planCacheStats").is_some())) {
        made = Some(seen::list_plans(cx, c)?);
        stages[0] = Stage::Source("$planCacheStats".into(), empty_element());
    }
    if let Some(Stage::Source(n, e)) = stages.first()
        && n == "$changeStream"
    {
        if coll.as_deref().is_some_and(Coll::is_view) {
            return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {ns} is a view, not a collection"));
        }
        if let Some(l) = opt_str(opt_doc(body, "readConcern"), "level").filter(|l| *l != "majority") {
            return err(INVALID_OPTIONS, format!("Command aggregate does not support {{ readConcern: {{ level: \"{l}\", provenance: \"clientSupplied\" }} }} :: caused by :: Aggregation stage $changeStream cannot run with a readConcern other than 'majority'. Current readConcern: {l}"));
        }
        let news = srv.news.clone();
        let s = Stream::open(&srv.db, Arc::new(move |db: &Db, scope: &str, seen| news.past(db, scope, seen)), cx.db, from, &get(e, b"").unwrap())?;
        follow::check_stages(&p)?;
        stages.remove(0);
        return Ok((Agg::follow(Box::new(s.filtered(stages.first())), stages)?, ns));
    }
    if cx.db == "local" && from == Some("oplog.rs") && srv.db.log.replicated() && !stages.first().is_some_and(Stage::source) {
        let first = p.items().next().and_then(|s| get(s.v, b"$match")).filter(|m| m.t == DOC).map_or(EMPTY, |m| m.v);
        let hint = opt_doc(body, "hint");
        let t = follow::Oplog::open(&srv.db, first, opt_int(hint, "$natural", 1) < 0, opt_bool(body, "tailable", false))?;
        return Ok((Agg::follow(Box::new(t), stages)?, ns));
    }
    shard::reads(cx.srv, cx.db, &p)?;
    let ours = shard::narrow(M::True);
    if made.is_none() && !matches!(ours, M::True) && !stages.first().is_some_and(Stage::source) {
        stages.insert(0, Stage::Match(ours));
    }
    if cx.raw()
        && !stages.first().is_some_and(Stage::source)
        && let Some(c) = &coll
        && let Some(b) = Buckets::of(&srv.db, c, shard::narrow(M::True), &mut cx.run)?
    {
        return Ok((Agg::follow(Box::new(b), stages)?, ns));
    }
    let mut env = srv.env(&mut cx.run, cx.db);
    let a = Agg::open(&mut env, from, stages, hint(body)?, &mut |_, _| Ok(made.take().unwrap_or_default())).map_err(|e| e.sorting("aggregate", &ns))?;
    Ok((a, ns))
}
/// $out and $merge can't go with a linearizable read.
pub fn exact_out(b: &[u8]) -> Res<()> {
    let out = get(b, b"pipeline").and_then(|p| p.items().filter_map(|s| iter(s.v).next()).find(|s| matches!(s.key, b"$out" | b"$merge")).map(|s| String::from_utf8_lossy(s.key).into_owned()));
    match out.filter(|_| opt_str(opt_doc(b, "readConcern"), "level") == Some("linearizable")) {
        Some(s) => err(INVALID_OPTIONS, format!("Command aggregate does not support {{ readConcern: {{ level: \"linearizable\", provenance: \"clientSupplied\" }} }} :: caused by :: {s} cannot be used with a 'linearizable' read concern level")),
        None => Ok(()),
    }
}
pub(super) fn aggregate(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"pipeline").is_none() {
        return err(IDL_FAILED_TO_PARSE, "BSON field 'aggregate.pipeline' is missing but a required field");
    }
    if opt_bool(cx.body, "explain", false) {
        if get(cx.body, b"writeConcern").is_some() {
            return err(PARSE, "Aggregation explain does not support the 'writeConcern' option");
        }
        return explain::explain_of(cx, cx.body, true, o);
    }
    match cx.arg.as_str() {
        Some(_) => _ = cx.ns()?,
        _ if cx.arg.is_num() && (cx.arg.as_f64() == 1.0) => {}
        _ if !cx.arg.is_num() => return err(INVALID_NAMESPACE, format!("Collection name has invalid type {}", type_name(cx.arg.t))),
        _ => return bad("Invalid command format: the 'aggregate' field must specify a collection name or 1"),
    }
    parse::listed(&get(cx.body, b"pipeline").unwrap_or(El::MISSING))?;
    let Some(c) = get(cx.body, b"cursor") else { return err(PARSE, "The 'cursor' option is required, except for aggregate with the explain argument") };
    if c.t != DOC {
        return err(TYPE, "cursor field must be missing or an object");
    }
    fields("cursor", c.v, &[("batchSize", "nint, double, decimal, long")])?;
    exact_out(cx.body)?;
    let batch = opt_int(c.v, "batchSize", 101);
    if batch < 0 {
        return bad(format!("BSON field 'batchSize' value must be >= 0, actual value '{batch}'"));
    }
    let stores = cx.writes();
    let _away = stores.then(|| crate::sharding::afar::Away::new(cx)).flatten();
    cx.write.afar = _away.is_some();
    cx.run.on_disk = opt_bool(cx.body, "allowDiskUse", params::on("allowDiskUseByDefault"));
    let (a, ns) = open_agg(cx, cx.body)?;
    if stores {
        crate::commands::spread::stored(cx.srv, cx.db, cx.arg.as_str(), get(cx.body, b"pipeline").map_or(EMPTY, |p| p.v))?;
    }
    open_cursor(cx, Kind::Agg(Box::new(a)), ns, batch as usize, false, false, o)
}
