//! Reading documents: find, count and distinct.
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::{params, state, users};
use crate::commands::cmd::aggregate::open_agg;
use crate::commands::cmd::args::{collate, hint, natural, sort};
use crate::commands::cmd::context::{Cx, list};
use crate::commands::cmd::cursors::{Kind, open_cursor};
use crate::commands::cmd::writes::{fits, has};
use crate::engine::distinct;
use crate::engine::exec::{self, Cursor, Query, find_any};
use crate::language::sort_key;
use crate::language::{expr, meta};
use crate::language::project::{Proj, USE};
use crate::language::query::{self, M};
use crate::pipeline::{agg::Agg, buckets::Buckets, stage::Stage};
use crate::sharding::shard;
use crate::types::show;
use crate::types::bson::*;
use crate::storage::store::Coll;
use std::collections::HashMap;
use std::sync::Arc;
/// Checks what the types of find's options do not say.
fn find_options(b: &[u8]) -> Res<()> {
    if get(b, b"writeConcern").is_some_and(|e| e.t == DOC) {
        return err(INVALID_OPTIONS, "Command does not support writeConcern");
    }
    if opt_bool(b, "awaitData", false) && !opt_bool(b, "tailable", false) {
        return err(PARSE, "Cannot set 'awaitData' without also setting 'tailable'");
    }
    Ok(())
}
/// The name of a field to sort by, as MongoDB takes them.
pub(super) fn field_path(s: &str) -> Res<()> {
    if s.is_empty() {
        return err(40352, "FieldPath cannot be constructed with empty string");
    }
    if s.ends_with('.') {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    if s.len() > 400 && s.split('.').count() > 200 {
        return err(OVERFLOW, "FieldPath is too long");
    }
    for part in s.split('.') {
        if part.is_empty() {
            return err(15998, format!("{USE} be empty strings."));
        }
        if expr::bad_dollar(part) {
            return err(16410, format!("{USE} start with '$', given '{part}'."));
        }
    }
    Ok(())
}
pub fn projection(b: &[u8], vars: &[(String, V<'static>)]) -> Res<Option<Proj>> {
    match get(b, b"projection") {
        Some(p) if p.t == DOC && !is_empty(p.v) => {
            let mut p = expr::folding("", || Proj::parse(p.v, true))?;
            if !vars.is_empty() {
                p.bind(vars);
            }
            Ok(Some(p))
        }
        _ => Ok(None),
    }
}
/// What a router wants to know of each document.
pub(super) fn told(b: &[u8]) -> u8 {
    if cluster_part::part() == Part::Shard { opt_int(b, "_asks", 0) as u8 } else { 0 }
}
pub fn find_query(cx: &Cx, b: &[u8]) -> Res<(Query, Option<Proj>)> {
    find_options(b)?;
    let vars = cx.vars(b)?;
    let filter = cx.filter(get(b, b"filter"))?;
    let known = meta::of_filter(&filter);
    let (sort, by) = meta::knowing(known, || meta::asking(|| sort(b, "sort")))?;
    let sorted = if sort.is_empty() { 0 } else { meta::SORT };
    let (proj, asks) = meta::knowing(known | sorted | meta::FIND, || meta::asking(|| projection(b, &vars)))?;
    fits_positional(&filter, get(b, b"filter"), &proj)?;
    let (skip, limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0));
    natural(&sort, b)?;
    let keys = opt_bool(b, "returnKey", false);
    let fields = proj.as_ref().filter(|_| !keys).and_then(|p| p.covered_fields());
    let bounds = match ["min", "max"].map(|k| opt_doc(b, k)) {
        [a, z] if is_empty(a) && is_empty(z) => None,
        [a, z] => {
            let names = |d| iter(d).map(|e| e.key.to_vec()).collect::<Vec<_>>();
            if !is_empty(a) && !is_empty(z) && names(a) != names(z) {
                return err(51176, "min and max must have the same field names");
            }
            Some(Box::new([a.to_vec(), z.to_vec()]))
        }
    };
    let mut q = Query { filter, sort, skip, limit, hint: hint(b)?, fields, proj: state::projection(b), nulls: true, keys, bounds, asks: asks | by, unordered: false };
    if q.any_order() {
        q.fields = None; // in the order of the documents, not of an index
    }
    Ok((q, if keys { sort_keys(opt_doc(b, "projection"))? } else { proj }))
}
/// A projection of the item that matched needs a filter that can tell which one that is. `raw`: the filter as it was written.
pub(super) fn fits_positional(filter: &M, raw: Option<El>, proj: &Option<Proj>) -> Res<()> {
    if !proj.as_ref().is_some_and(Proj::positional) {
        return Ok(());
    }
    for (op, there) in [("$expr", filter.computes()), ("$jsonSchema", false)] {
        if there || has(raw, op.as_bytes()) {
            return err(QUERY_FEATURE_NOT_ALLOWED, format!("{op} is not allowed in this context"));
        }
    }
    if filter.scripts() { bad("$where is not allowed in this context") } else { Ok(()) }
}
/// What returnKey leaves of a projection: the fields that show the sort key.
fn sort_keys(projection: &[u8]) -> Res<Option<Proj>> {
    let mut o = vec![];
    let d = o.begin();
    iter(projection).filter(|e| e.t == DOC && opt_str(e.v, "$meta") == Some("sortKey")).for_each(|e| o.el(&e));
    o.end(d);
    if is_empty(&o) { Ok(None) } else { meta::knowing(meta::SORT, || Proj::add_fields(&El { t: DOC, key: b"", v: &o }, "$addFields")).map(Some) }
}
/// {_id: value} and nothing else: skips the planner.
fn plain_id(b: &[u8]) -> Option<El<'_>> {
    let mut id = None;
    for e in iter(b) {
        match e.key {
            b"find" | b"limit" | b"singleBatch" | b"batchSize" | b"lsid" | b"$db" | b"projection" | b"$readPreference" | b"maxTimeMS" | b"$clusterTime" | b"readConcern" | b"apiVersion" => {}
            b"filter" => {
                let mut it = iter(e.v);
                let x = it.next().filter(|x| x.key == b"_id" && !matches!(x.t, DOC | ARRAY | REGEX | UNDEF))?;
                if it.next().is_some() {
                    return None;
                }
                id = Some(x);
            }
            _ => return None,
        }
    }
    id
}
pub(super) fn find(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (srv, b) = (cx.srv, cx.body);
    let ns = cx.ns()?;
    let coll = find_any(&srv.db, &cx.run, &ns)?;
    find_options(b)?;
    collate("find", b, coll.as_deref())?;
    let oplog = ns == "local.oplog.rs" && srv.db.log.replicated();
    let series = coll.as_ref().is_some_and(|c| c.series);
    if series && !cx.raw() {
        query::unordered(cx.filter(get(b, b"filter").filter(|f| !f.is_nullish()))?)?;
    }
    if series || coll.as_ref().is_some_and(|c| c.is_view()) || oplog || coll.is_none() && users::system(cx, cx.arg.as_str().unwrap())?.is_some() {
        only_simple(b, oplog)?;
    }
    if !series && (coll.as_ref().is_some_and(|c| c.is_view()) || oplog || coll.is_none() && users::system(cx, cx.arg.as_str().unwrap())?.is_some()) {
        return find_in_view(cx, o);
    }
    if series && cx.raw() {
        only_simple(b, false)?;
        return find_in_view(cx, o);
    }
    if let Some(id) = plain_id(b).filter(|_| !opt_doc(b, "projection").windows(5).any(|w| w == b"$meta")).filter(|_| cx.run.view.is_none() && !shard::narrowed() && !coll.as_ref().is_some_and(|c| c.series)) {
        return find_by_id(cx, &id, coll, &ns, o);
    }
    let (mut q, proj) = find_query(cx, b)?;
    q.asks |= told(b);
    let single = opt_bool(b, "singleBatch", false);
    let tail = opt_bool(b, "tailable", false);
    if coll.as_ref().is_some_and(|c| c.series) {
        query::unordered_too(&q.filter)?;
    }
    if tail && coll.as_ref().is_some_and(|c| c.series) {
        return err(INVALID_PIPELINE_OPERATOR, "Tailable cursors are not supported in aggregation.");
    }
    if tail {
        can_follow(&q, single)?;
        let back = q.hint.as_ref().and_then(|h| get(h, b"")).filter(|h| h.t == DOC).and_then(|h| get(h.v, b"$natural")).is_some_and(|n| n.as_f64() < 0.0);
        q.hint = Some(doc(|o| o.doc("", &doc(|o| o.i32("$natural", if back { -1 } else { 1 })))));
        q.bounds = None; // no index is used
    }
    let batch = opt_int(b, "batchSize", 101);
    fits(&q.filter, coll.as_deref(), &ns, true)?;
    let Some(coll) = coll else {
        cx.run.planned.summary.push_str("EOF");
        return open_cursor(cx, Kind::List(vec![], 0), ns, 0, true, false, o);
    };
    let rids = opt_bool(b, "showRecordId", false) && !q.keys && !get(opt_doc(b, "projection"), b"$recordId").is_some_and(|e| !e.truthy());
    let light = matches!(q.filter, M::True) && q.sort.is_empty() && proj.is_none() && !q.keys && q.asks == 0;
    cx.run.on_disk = opt_bool(b, "allowDiskUse", params::on("allowDiskUseByDefault"));
    let slow = q.filter.is_slow() || proj.as_ref().is_some_and(|p| p.load() >= expr::MUCH);
    if slow && !tail && !rids && !q.keys && q.bounds.is_none() && q.asks == 0 && !proj.as_ref().is_some_and(Proj::positional) {
        let a = slowly(cx, q, proj).map_err(|e| e.sorting("find", &ns))?;
        return open_cursor(cx, Kind::Agg(Box::new(a)), ns, batch.max(0) as usize, single, false, o);
    }
    let mut cu = Cursor::open(&srv.db, coll, q, &mut cx.run).map_err(|e| e.sorting("find", &ns))?;
    cu.rids = rids;
    if tail {
        cu.follow()?;
    }
    open_cursor(cx, Kind::Find(Box::new(cu), proj), ns, batch as usize, single, light, o)
}
/// A find with expressions that can take long for one document. A pipeline works them out on copies, so that nobody who writes waits for them.
fn slowly(cx: &mut Cx, q: Query, proj: Option<Proj>) -> Res<Agg> {
    let mut stages = vec![Stage::Match(q.filter)];
    stages.extend((!q.sort.is_empty()).then_some(Stage::Sort(q.sort)));
    stages.extend((q.skip > 0).then_some(Stage::Skip(q.skip)));
    stages.extend((q.limit != 0).then_some(Stage::Limit(q.limit.abs())));
    stages.extend(proj.map(Stage::Project));
    let mut env = cx.srv.env(&mut cx.run, cx.db);
    Agg::open(&mut env, cx.arg.as_str(), stages, q.hint, &mut |_, _| Ok(vec![]))
}
/// Refuses what no aggregation can do, for a find that becomes one.
fn only_simple(b: &[u8], oplog: bool) -> Res<()> {
    for k in ["min", "max", "returnKey", "showRecordId"] {
        if get(b, k.as_bytes()).is_some_and(|e| if e.t == DOC { !is_empty(e.v) } else { e.truthy() }) {
            return err(INVALID_PIPELINE_OPERATOR, format!("Option {k} not supported in aggregation."));
        }
    }
    if opt_bool(b, "tailable", false) && !oplog {
        return err(INVALID_PIPELINE_OPERATOR, "Tailable cursors are not supported in aggregation.");
    }
    Ok(())
}
/// Finds in a view or a system collection, which is an aggregation of what those read.
fn find_in_view(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let b = cx.body;
    let p = users::stages(b)?;
    let mut all = vec![];
    let d = all.begin();
    all.str("aggregate", cx.arg.as_str().unwrap());
    all.raw(ARRAY, b"pipeline", &p.b);
    for k in ["collation", "hint", "let", "tailable"] {
        if let Some(e) = get(b, k.as_bytes()) {
            all.el(&e);
        }
    }
    if let Some(s) = get(b, b"sort").filter(|s| s.t == DOC && get(s.v, b"$natural").is_some()) {
        all.doc("hint", s.v);
    }
    all.end(d);
    let (a, ns) = open_agg(cx, &all)?;
    open_cursor(cx, Kind::Agg(Box::new(a)), ns, opt_int(b, "batchSize", 101).max(0) as usize, opt_bool(b, "singleBatch", false), false, o)
}
/// The short way to one document.
fn find_by_id(cx: &mut Cx, id: &El, coll: Option<Arc<Coll>>, ns: &str, o: &mut Vec<u8>) -> Res<()> {
    let log = &cx.srv.db.log;
    let proj = match get(cx.body, b"projection") {
        Some(p) if p.t == DOC && !is_empty(p.v) => Some(expr::folding("", || Proj::parse(p.v, true))?),
        _ => None,
    };
    let c = o.begin_el(DOC, b"cursor");
    let a = o.begin_el(ARRAY, b"firstBatch");
    cx.run.planned.summary.push_str("IDHACK");
    if let Some(coll) = coll {
        let mut d = coll.look()?;
        let mut tries = 0;
        while tries < exec::TRIES && d.lacks_id(log, id, &mut cx.run.limits.cold) {
            drop(d);
            cx.run.tick(0)?;
            d = coll.look()?;
            tries += 1;
        }
        if let Some(rid) = d.find_id(log, id) {
            cx.run.count.keys = 1;
            o.raw(DOC, b"0", &[]);
            let mut doc = d.doc(log, rid).unwrap();
            crate::base::spare::room(o, doc.len() + 64);
            let copy;
            if proj.as_ref().is_some_and(|p| p.load() >= expr::MUCH) {
                copy = doc.to_vec();
                drop(d);
                doc = &copy;
            }
            exec::emit(doc, &proj, &M::True, o).map_err(|e| e.during("find", ns))?;
            cx.run.count.docs = 1;
            cx.tally.nret = 1;
        }
    }
    o.end(a);
    o.i64("id", 0);
    o.str("ns", ns);
    o.end(c);
    Ok(())
}
/// Can a tailable cursor wait for more of this?
fn can_follow(q: &Query, single: bool) -> Res<()> {
    if single {
        return bad("cannot use tailable option with the 'singleBatch' option");
    }
    if !q.sort.is_empty() && (q.sort[0].0.s != "$natural" || q.sort[0].1) {
        return bad("cannot use tailable option with a sort other than {$natural: 1}");
    }
    if q.filter.has_text() {
        return bad("text and tailable cursor not allowed in same query");
    }
    if q.filter.near().is_some() {
        return bad("Tailable cursors and geo $near cannot be used together");
    }
    Ok(())
}
/// Gives f the documents of a view, or the buckets of a time series, that match, until it says stop.
pub(super) fn through(cx: &mut Cx, c: &Arc<Coll>, m: M, f: &mut dyn FnMut(&[u8]) -> Res<bool>) -> Res<()> {
    cx.run.heavy()?;
    // one that counts or collects comes last
    super::aggregate::long(cx, Some(c.clone()), 1 + usize::from(!matches!(m, M::True)), 7749501)?;
    let mut env = cx.srv.env(&mut cx.run, cx.db);
    let mut a = match Buckets::of(env.db, c, shard::narrow(M::True), env.run)? {
        Some(b) => Agg::follow(Box::new(b), vec![Stage::Match(m)])?,
        None => Agg::open(&mut env, cx.arg.as_str(), vec![Stage::Match(m)], hint(cx.body)?, &mut |_, _| Ok(vec![]))?,
    };
    while let Some(d) = a.next(&mut env, 100)? {
        if !f(d)? {
            break;
        }
        a.took();
    }
    Ok(())
}
/// count and distinct look up $$NOW and its like only once they run, and have none.
fn no_builtin(e: Err, cmd: &str, ns: &str) -> Err {
    if e.code == 51144 { e.during(cmd, ns) } else { e }
}
pub(super) fn count(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(l) = get(cx.body, b"limit") {
        if !l.is_num() {
            return bad("limit value is not a valid number");
        }
        if l.as_i64().is_none() {
            return err(PARSE, format!("Expected an integer: limit: {}", show::json(&l)));
        }
    }
    let ns = cx.ns()?;
    let coll = find_any(&cx.srv.db, &cx.run, &ns)?;
    collate("count", cx.body, coll.as_deref())?;
    let filter = expr::early(|| cx.filter(get(cx.body, b"query").filter(|q| !q.is_nullish()))).map_err(|e| no_builtin(e, "count", &ns))?;
    let q = Query { filter, skip: opt_int(cx.body, "skip", 0), limit: opt_int(cx.body, "limit", 0).abs(), hint: hint(cx.body)?, unordered: true, ..Default::default() };
    fits(&q.filter, coll.as_deref(), &ns, false)?;
    let n = match coll {
        Some(c) if c.is_view() || c.series && cx.raw() || q.filter.is_slow() => {
            let (mut n, most) = (-q.skip, if q.limit > 0 { q.limit } else { i64::MAX });
            through(cx, &c, q.filter, &mut |_| {
                n += 1;
                Ok(n < most)
            })?;
            n.max(0)
        }
        Some(c) => exec::count(&cx.srv.db, &c, q, &mut cx.run)?,
        None => users::system(cx, cx.arg.as_str().unwrap())?.map_or(0, |d| list(&d).filter(|d| q.filter.matches(d)).count() as i64),
    };
    cx.tally.nret = 1;
    o.int("n", n);
    Ok(())
}
pub(super) fn distinct(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(key) = opt_str(cx.body, "key") else { return err(IDL_FAILED_TO_PARSE, "BSON field 'distinct.key' is missing but a required field") };
    if key.contains('\0') {
        return err(9527900, "illegal embedded NUL byte");
    }
    let ns = cx.ns()?;
    let coll = find_any(&cx.srv.db, &cx.run, &ns)?;
    collate("distinct", cx.body, coll.as_deref())?;
    let mut hint = hint(cx.body)?;
    // of several indexes with the same keys, MongoDB takes the first here
    if let (Some(h), Some(c)) = (hint.as_ref().and_then(|h| get(h, b"")).filter(|h| h.t == DOC), coll.as_ref().filter(|c| !c.is_view())) {
        let c = c.look()?;
        let mut same = c.ready().filter(|i| !i.def.hidden && El { t: DOC, key: b"", v: &i.def.key_doc }.same(&h));
        if let (Some(i), Some(_)) = (same.next(), same.next()) {
            hint = Some(doc(|o| o.str("", &i.def.name)));
        }
    }
    let asked = get(cx.body, b"query").filter(|q| !q.is_nullish());
    let bare = asked.as_ref().is_none_or(|q| is_empty(q.v));
    let filter = expr::early(|| cx.filter(asked)).map_err(|e| no_builtin(e, "distinct", &ns))?;
    let q = Query { filter, hint, fields: distinct::fields(key), unordered: crate::types::collation::current().is_none(), ..Default::default() };
    fits(&q.filter, coll.as_deref(), &ns, false)?;
    if coll.is_some() && !matches!(q.filter, M::True) {
        field_path(key)?;
    }
    let path = query::Path::new(key);
    let mut set: HashMap<u64, Vec<V<'static>>> = HashMap::new();
    let (mut out, size) = (vec![], std::cell::Cell::new(0));
    let mut add = |v: &El| {
        let l = set.entry(v.hash()).or_default();
        if !l.iter().any(|x| x.el().same(v)) {
            l.push(V::new(v.t, v.v));
            out.push(V::new(v.t, v.v));
            size.set(size.get() + v.v.len() + 3);
        }
    };
    let fits = || if size.get() > MAX_DOC { err(17217, "distinct too big, 16mb cap") } else { Ok(true) };
    let mut take = |v: &El, segs: &[Box<[u8]>]| {
        sort_key::values(v, segs, &mut |v| {
            if v.t != MISSING {
                add(v);
            }
        });
        fits()
    };
    let (view, series) = coll.as_ref().map_or((false, false), |c| (c.is_view() || c.series && cx.raw(), c.series));
    if let Some(c) = coll.as_ref().filter(|_| view || q.filter.is_slow()) {
        through(cx, c, q.filter, &mut |d| take(&El { t: DOC, key: b"", v: d }, &path.segs))?;
    } else if let Some(c) = coll {
        let mut cu = Cursor::open(&cx.srv.db, c.clone(), q, &mut cx.run)?;
        match distinct::leap(&cx.srv.db, &c, &cu.plan, (&cu.q.filter, cu.q.hint.is_some()), bare, key, &mut cx.run)? {
            Some((l, _)) => l.walk(&cx.srv.db, &c, &cu.q.filter, &mut cx.run, &mut |v| {
                add(v);
                fits()
            })?,
            None => {
                if !cu.different(&cx.srv.db, &mut cx.run, key, &mut |v| take(v, &[]))? {
                    cu.each(&cx.srv.db, &mut cx.run, &mut |_, d| take(&El { t: DOC, key: b"", v: d }, &path.segs))?
                }
            }
        }
    } else if let Some(all) = users::system(cx, cx.arg.as_str().unwrap())? {
        list(&all).filter(|d| q.filter.matches(d)).try_for_each(|d| take(&El { t: DOC, key: b"", v: d }, &path.segs).map(|_| ()))?;
    }
    out.sort_by(|a, b| a.el().cmp(&b.el()));
    cx.tally.nret = out.len() as i64;
    let v = V::array(out);
    if v.b.len() > MAX_DOC {
        return err(17217, "distinct too big, 16mb cap");
    }
    o.raw(ARRAY, b"values", &v.b);
    if let Some(v) = cx.run.view.as_ref().filter(|v| v.told) {
        o.raw(TS, b"atClusterTime", &v.snap.ts.to_le_bytes());
    }
    if (view || series) && !cx.raw() {
        o.i32("ok", 1);
        cx.reply.ok = true;
    }
    Ok(())
}
