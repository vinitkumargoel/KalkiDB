//! What explain is asked about: the query in each kind of command, and what it comes to when it is run.
use super::normal::Part;
use super::tree::{Ran, Shape, Tree};
use super::may;
use crate::base::err::*;
use crate::commands::cmd::{self, Cx, find_query, hint, natural, open_agg};
use crate::commands::{admin, mapreduce, state, table, users};
use crate::engine::exec::{Cursor, Limits, Query, Run, find_any};
use crate::engine::plan::{Access, Plan};
use crate::engine::{distinct, search};
use crate::language::expr::is_long;
use crate::language::geo::Near;
use crate::language::meta;
use crate::language::project::Proj;
use crate::language::query::M;
use crate::pipeline::{agg::Agg, parse};
use crate::storage::store::Coll;
use crate::types::bson::*;
use std::sync::Arc;
use std::time::Instant;

/// A command to explain.
pub(super) struct Subject<'a> {
    pub(super) name: &'static str,
    db: &'a str,
    body: &'a [u8],
    /// The collection that its plan reads.
    pub(super) ns: String,
    pub(super) coll: Option<Arc<Coll>>,
    /// It names a view, so it is explained as an aggregation of what that reads.
    view: bool,
    query: Query,
    /// The projection of a find.
    proj: Option<Proj>,
    /// The filter as it was given.
    pub(super) filter: Vec<u8>,
    pub(super) shape: Shape,
    /// The stages of a pipeline that are not part of the plan, and the name of the one that stands for it.
    pub(super) rest: Vec<Vec<u8>>,
    pub(super) input: &'static str,
    /// How many there are, when that is known without a plan.
    counted: Option<i64>,
    /// It counts what the collection holds, which it does without reading it.
    pub(super) quick: bool,
    /// The documents that a run found.
    pub(super) found: i64,
    pub(super) start: Instant,
}
impl<'a> Subject<'a> {
    /// Checks the command and the rights to it, unless `allowed` says that this has been done.
    pub(super) fn of(cx: &mut Cx, db: &'a str, body: &'a [u8], allowed: bool) -> Res<Subject<'a>> {
        let Some(first) = iter(body).next() else { return err(COMMAND_NOT_FOUND, "Explain failed due to unknown command: ") };
        let Some(known) = table::named(key_str(first.key)?) else { return err(COMMAND_NOT_FOUND, format!("Explain failed due to unknown command: {}", key_str(first.key)?)) };
        let name = known.name;
        cmd::known(known, body)?;
        let coll = match first.as_str() {
            Some("") => return err(INVALID_NAMESPACE, format!("Invalid namespace specified: {db}")),
            Some(c) => c,
            None if name == "aggregate" => "",
            None if first.t == BIN && first.v.len() == 21 && first.v[4] == 4 => return err(INVALID_NAMESPACE, "Providing collection UUID for explain is forbidden"),
            None => return err(INVALID_NAMESPACE, format!("Collection name has invalid type {}", type_name(first.t))),
        };
        let ns = format!("{db}.{coll}");
        if !allowed {
            may(cx, db, coll, name, body)?;
        }
        cx.run.settings = state::settings_for(name, body, cx.db).map(|s| s as _);
        cx.run.planned.explains = true;
        let start = Instant::now();
        let coll = cx.srv.db.any(&ns)?;
        cmd::collate(name, body, coll.as_deref())?;
        let view = coll.as_ref().is_some_and(|c| c.is_view());
        let shape = Shape::default();
        Ok(Subject { name, db, body, ns, coll, view, query: Query::default(), proj: None, filter: vec![], shape, rest: vec![], input: "$cursor", counted: None, quick: false, found: 0, start })
    }
    /// Reads the command, and runs what it finds documents with if `run` is set.
    pub(super) fn explore(&mut self, cx: &mut Cx, run: bool) -> Res<()> {
        match if self.view { "aggregate" } else { self.name } {
            "find" => self.read_find(cx)?,
            "count" | "distinct" => self.read_count(cx)?,
            "findAndModify" => self.read_modify(cx)?,
            "update" | "delete" => self.read_statement(cx)?,
            "aggregate" | "mapReduce" => self.explore_pipeline(cx, run)?,
            name => return err(COMMAND_NOT_FOUND, format!("Explain failed due to unknown command: {name}")),
        }
        self.quick = self.counted.is_some() || self.shape.name == "COUNT" && matches!(self.query.filter, M::True) && self.query.hint.is_none();
        if !matches!(self.name, "aggregate" | "mapReduce") && !self.view {
            self.explore_query(cx, run)?;
        }
        Ok(())
    }
    /// A document in the command, or an empty one.
    fn doc(&self, key: &str) -> Vec<u8> {
        get(self.body, key.as_bytes()).filter(|e| e.t == DOC).map_or(EMPTY.to_vec(), |e| e.v.to_vec())
    }
    fn read_find(&mut self, cx: &mut Cx) -> Res<()> {
        (self.query, self.proj) = find_query(cx, self.body)?;
        self.filter = self.doc("filter");
        let given = self.doc("projection");
        if self.proj.is_some() {
            let simple = iter(&given).all(whole);
            self.shape.proj = Some((given.clone(), simple));
        }
        if opt_bool(self.body, "showRecordId", false) && !self.query.keys {
            let with_id = doc(|o| {
                iter(&given).for_each(|e| o.el(&e));
                o.doc("$recordId", &doc_of("$meta", STR, &V::str("recordId").b));
            });
            self.shape.proj = Some((with_id, false));
            self.shape.hinted = true;
        }
        Ok(())
    }
    fn read_count(&mut self, cx: &mut Cx) -> Res<()> {
        let b = self.body;
        self.query.filter = cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))?;
        self.query.hint = hint(b)?;
        self.query.fields = opt_str(b, "key").map_or(Some(vec![]), distinct::fields);
        self.filter = self.doc("query");
        if self.name == "count" {
            self.shape.name = "COUNT";
            (self.query.skip, self.query.limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0).abs());
        }
        Ok(())
    }
    fn read_modify(&mut self, cx: &mut Cx) -> Res<()> {
        let b = self.body;
        self.query.filter = cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))?;
        cmd::modification(cx, b)?;
        if self.coll.is_none() && admin::colls(&cx.srv.db, self.db)?.is_empty() {
            return err(NS_NOT_FOUND, format!("database {} does not exist", self.db));
        }
        self.read_order(b)?;
        natural(&self.query.sort, b)?;
        self.filter = self.doc("query");
        self.shape.gives = true;
        self.shape.name = if opt_bool(b, "remove", false) { "DELETE" } else { "UPDATE" };
        let fields = self.doc("fields");
        self.shape.proj = (!is_empty(&fields)).then_some((fields, false));
        self.query.limit = 1;
        Ok(())
    }
    /// The sort, which may be by what `$meta` gives for the filter, and the hint.
    fn read_order(&mut self, d: &[u8]) -> Res<()> {
        self.query.sort = meta::knowing(meta::of_filter(&self.query.filter), || cmd::sort(d, "sort"))?;
        self.query.hint = hint(d)?;
        Ok(())
    }
    /// The first statement of an update or delete.
    fn read_statement(&mut self, cx: &mut Cx) -> Res<()> {
        let name = self.name;
        let updates = name == "update";
        let k = if updates { "updates" } else { "deletes" };
        let all: Vec<Vec<u8>> = match get(self.body, k.as_bytes()) {
            Some(e) if e.t == ARRAY => {
                if let Some(x) = e.items().find(|x| x.t != DOC) {
                    return err(TYPE, format!("BSON field '{name}.{k}.{}' is the wrong type '{}', expected type 'object'", String::from_utf8_lossy(x.key), type_name(x.t)));
                }
                e.items().map(|e| e.v.to_vec()).collect()
            }
            _ => cx.docs(k)?.0.map(<[u8]>::to_vec).collect(),
        };
        cmd::explained(cx, name, &all)?;
        let one = &all[0];
        cmd::collate(name, one, self.coll.as_deref())?;
        self.query.filter = cx.filter(get(one, b"q"))?;
        self.read_order(one)?;
        self.filter = get(one, b"q").filter(|e| e.t == DOC).map_or(EMPTY.to_vec(), |e| e.v.to_vec());
        let many = if updates { opt_bool(one, "multi", false) } else { opt_int(one, "limit", 0) == 0 };
        self.query.limit = !many as i64;
        self.shape.name = match (updates, many) {
            (true, _) => "UPDATE",
            (_, true) => "BATCHED_DELETE",
            _ => "DELETE",
        };
        Ok(())
    }
    /// A query of a view, as the aggregation that it is.
    fn over_view(&self) -> Res<Vec<u8>> {
        let query = doc(|o| iter(self.body).for_each(|e| o.raw(e.t, if e.key == b"query" { b"filter" } else { e.key }, e.v)));
        let stages = users::stages(&query)?;
        Ok(doc(|o| {
            o.str("aggregate", iter(self.body).next().and_then(|e| e.as_str()).unwrap_or(""));
            o.raw(ARRAY, b"pipeline", &stages.b);
            get(self.body, b"collation").iter().for_each(|e| o.el(e));
        }))
    }
    fn explore_pipeline(&mut self, cx: &mut Cx, run: bool) -> Res<()> {
        let of_view = if self.view && matches!(self.name, "find" | "count" | "distinct") { Some(self.over_view()?) } else { None };
        let body = of_view.as_deref().unwrap_or(self.body);
        let reduces = self.name == "mapReduce";
        let (mut a, mut stages) = if reduces {
            let job = mapreduce::open(cx, body, &iter(body).next().unwrap_or(El::MISSING), true)?;
            (job.agg, job.stages)
        } else {
            (open_agg(cx, body)?.0, get(body, b"pipeline").iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect::<Vec<_>>())
        };
        while let Some(v) = self.coll.as_ref().filter(|c| c.is_view()).and_then(|c| c.options().view.clone()) {
            stages.splice(..0, iter(&v.pipeline).map(|s| s.v.to_vec()));
            self.ns = format!("{}.{}", self.db, v.on);
            self.coll = find_any(&cx.srv.db, &cx.run, &self.ns)?;
        }
        let all: Vec<Part> = stages.iter().map_while(|s| iter(s).next().filter(|e| e.key == b"$match").map(|e| Part::read(e.v))).collect();
        self.shape.filter = Part::list(all, true);
        self.filter = self.shape.filter.doc();
        self.counted = a.counted;
        self.share_out(&a, stages, reduces);
        if run && parse::stores(self.body).is_none() {
            self.run_pipeline(cx, &mut a)?;
        }
        Ok(())
    }
    /// Tells the stages that the plan has taken over from those that stay as they are.
    fn share_out(&mut self, a: &Agg, mut stages: Vec<Vec<u8>>, reduces: bool) {
        let s = &mut self.shape;
        if let Some(cu) = &a.cursor {
            s.leaps = cu.leaps();
            (s.sort, s.limit, s.skip) = (cu.q.sort.clone(), cu.q.limit, cu.q.skip);
            s.hinted = cu.q.hint.is_some();
            s.needs = cu.q.fields.as_ref().filter(|f| !f.is_empty()).map(|f| only(f));
            if a.covered {
                s.proj = Some((only(cu.q.fields.as_deref().unwrap_or_default()), true));
            }
            if let Some((g, n)) = stages.first().and_then(|s| get(s, b"$geoNear")).zip(cu.q.filter.near()) {
                s.filter = near_filter(g.v, n);
                self.filter = s.filter.doc();
                self.rest = stages.split_off(1);
                s.limit = 0;
                self.input = "$geoNearCursor";
            } else if let Some(lead) = stages.iter().position(|s| !planned(s)) {
                self.rest = stages.split_off(lead);
                if reduces {
                    s.proj = Some((iter(&self.rest.remove(0)).next().map_or(vec![], |p| p.v.to_vec()), false));
                } else if stages.iter().all(|s| get(s, b"$match").is_some())
                    && let Some(spec) = projection_of(&self.rest[0])
                {
                    // the first projection is part of the plan when only filters come before it; without other stages it is all one plan
                    self.rest.remove(0);
                    let simple = iter(&spec).all(whole);
                    s.proj = Some((spec, simple));
                }
            }
        }
        if a.moved {
            // the plan has them
            let first = |s: &Vec<u8>| planned(s) && get(s, b"$match").is_none();
            let i = self.rest.iter().take_while(|s| !first(s)).count();
            let n = self.rest[i..].iter().take_while(|s| first(s)).count();
            self.rest.drain(i..i + n);
        }
    }
    fn run_pipeline(&mut self, cx: &mut Cx, a: &mut Agg) -> Res<()> {
        let mut env = cx.srv.env(&mut cx.run, cx.db);
        loop {
            match a.next(&mut env, 1000) {
                Ok(None) => return Ok(()),
                Ok(Some(_)) => {
                    a.took();
                    self.found += 1;
                }
                Err(e) if told(&e) => {
                    self.shape.failed = Some((e, false));
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
    }
    /// Plans the query of a command that is no aggregation.
    fn explore_query(&mut self, cx: &mut Cx, run: bool) -> Res<()> {
        let (s, q) = (&mut self.shape, &self.query);
        s.filter = Part::read(&self.filter);
        (s.sort, s.keys, s.bounded) = (q.sort.clone(), q.keys, q.bounds.is_some());
        s.hinted |= q.hint.is_some();
        if matches!(self.name, "find" | "count") {
            (s.limit, s.skip) = (q.limit, q.skip);
        }
        search::absent(&q.filter, self.coll.as_ref(), &self.ns)?;
        let Some(c) = self.coll.clone() else { return Ok(()) };
        let mut r = Run { limits: Limits { deadline: cx.run.limits.deadline, killed: cx.run.limits.killed.clone(), ..Limits::default() }, settings: cx.run.settings.clone(), apart: cx.run.apart.clone(), ..Default::default() };
        if self.quick {
            self.found = c.look()?.ids.count as i64;
        } else {
            self.run_query(cx, &c, &mut r, run)?;
        }
        (cx.run.count.docs, cx.run.count.keys, cx.run.count.spills, cx.run.planned.detail, cx.run.planned.filtered) = (r.count.docs, r.count.keys, r.count.spills, r.planned.detail, r.planned.filtered);
        Ok(())
    }
    fn run_query(&mut self, cx: &Cx, c: &Arc<Coll>, r: &mut Run, run: bool) -> Res<()> {
        let db = &cx.srv.db;
        let filter = self.query.filter.clone();
        let largest = c.look()?.largest;
        let mut cu = Cursor::open(db, c.clone(), std::mem::take(&mut self.query), r)?;
        if self.proj.as_ref().is_some_and(|p| is_long(p.load(), largest)) {
            cu.used_slowly();
        }
        let leap = if self.name == "distinct" && !cu.is_late() { distinct::leap(db, c, &cu.plan, (&cu.q.filter, cu.q.hint.is_some()), is_empty(&self.filter), opt_str(self.body, "key").unwrap_or(""), r)? } else { None };
        self.shape.leaps = leap.is_some();
        // whether an error came from the projection
        let mut late = false;
        let n = &mut self.found;
        let done = if let Some((l, _)) = leap.filter(|_| run) {
            l.walk(db, c, &cu.q.filter, r, &mut |_| {
                *n += 1;
                Ok(true)
            })
        } else if run && !self.shape.leaps {
            let mut room = vec![];
            cu.each(db, r, &mut |_, doc| {
                if let Some(p) = &self.proj {
                    room.clear();
                    late = true;
                    p.apply(doc, &filter, &mut room)?;
                    late = false;
                }
                *n += 1;
                Ok(true)
            })
        } else {
            Ok(())
        };
        match done {
            Err(e) if told(&e) => self.shape.failed = Some((e, late)),
            r => r?,
        }
        if let (true, "count", Access::Index { covered: true, ranges, .. }) = (run, self.name, &cu.plan.access) {
            r.count.keys += ranges.len() as u64; // the key after each range
        }
        Ok(())
    }
    /// What only the plan tells about the command: the key that a distinct takes from an index, and how a text is searched.
    pub(super) fn learn(&mut self, plan: Option<&Plan>) {
        if self.name == "distinct" && self.shape.proj.is_none() && matches!(plan, Some(Plan { access: Access::Index { covered: true, .. }, .. })) {
            let key = opt_str(self.body, "key").unwrap_or("");
            let spec = doc(|o| {
                if key != "_id" {
                    o.i32("_id", 0);
                }
                o.i32(key, 1);
            });
            self.shape.proj = Some((spec, true));
        }
        if let Some(t) = plan.and_then(|p| text_of(&p.access)) {
            self.shape.filter.fill(t);
        }
    }
    /// The stages of the plan.
    pub(super) fn tree(&self, plan: Option<&Plan>, ran: Ran) -> Vec<u8> {
        let s = &self.shape;
        let Some(c) = self.coll.as_ref().filter(|_| (plan.is_some() || self.quick) && s.filter != Part::never()) else {
            let none = doc(|o| {
                o.str("stage", "EOF");
                o.str("type", if self.coll.is_none() { "nonExistentNamespace" } else { "predicateEvalsToFalse" });
            });
            if s.name.is_empty() || self.coll.is_none() && s.name != "COUNT" {
                return none;
            }
            return doc(|o| {
                o.str("stage", s.name);
                o.doc("inputStage", &none);
            });
        };
        let t = Tree { s, c, ran };
        plan.map_or_else(|| t.counted(self.counted.unwrap_or(self.found), None, "RECORD_STORE_FAST_COUNT"), |p| t.plan(p))
    }
}
/// Does the answer tell of this error? Else the command itself fails, or starts over on another thread.
fn told(e: &Err) -> bool {
    e.code > 0 && !matches!(e.code, INTERRUPTED | NOT_PRIMARY)
}
/// The stages that a plan can take over from the start of a pipeline.
fn planned(s: &[u8]) -> bool {
    iter(s).next().is_some_and(|e| matches!(e.key, b"$match" | b"$sort" | b"$limit" | b"$skip"))
}
/// A stage that only picks fields, as a projection.
fn projection_of(stage: &[u8]) -> Option<Vec<u8>> {
    let p = iter(stage).next()?;
    match (p.key, p.t) {
        (b"$project", DOC) => Some(p.v.to_vec()),
        (b"$unset", STR) => Some(doc(|o| o.i32(p.as_str().unwrap_or(""), 0))),
        (b"$unset" | b"$_hide", ARRAY) => Some(doc(|o| p.items().filter_map(|x| x.as_str()).for_each(|k| o.i32(k, 0)))),
        _ => None,
    }
}
/// The projection that gives these fields, and no _id unless it is one of them.
fn only(fields: &[String]) -> Vec<u8> {
    crate::types::bson::doc(|o| {
        fields.iter().for_each(|f| o.i32(f, 1));
        if !fields.iter().any(|f| f == "_id") {
            o.i32("_id", 0);
        }
    })
}
/// Does a field of a projection name a whole field, to keep or to leave out?
fn whole(e: El) -> bool {
    !e.key.contains(&b'.') && matches!(e.t, BOOL | I32 | I64 | DOUBLE | DEC)
}
fn text_of(a: &Access) -> Option<&crate::language::text::Query> {
    match a {
        Access::Text(t) => t.find.query(),
        Access::Or(v) => v.iter().find_map(text_of),
        _ => None,
    }
}
/// The filter a $geoNear stage stands for.
fn near_filter(g: &[u8], n: &Near) -> Part {
    let mut o = vec![];
    let all = o.begin();
    let d = o.begin_el(DOC, n.path.s.as_bytes());
    if let Some(e) = get(g, b"near") {
        o.raw(e.t, if n.legacy && n.spherical { b"$nearSphere" } else { b"$near" }, e.v);
    }
    for k in ["minDistance", "maxDistance"] {
        if let Some(x) = get(g, k.as_bytes()).and_then(|e| e.is_num().then(|| e.as_f64())) {
            o.f64(&format!("${k}"), x);
        }
    }
    o.end(d);
    o.end(all);
    let query = get(g, b"query").filter(|e| e.t == DOC).map(|e| Part::read(e.v));
    Part::list(query.into_iter().chain([Part::read(&o)]).collect(), true)
}
