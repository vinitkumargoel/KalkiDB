//! find, count, distinct and aggregate.
use crate::base::err::*;
use crate::commands::cmd::{self, Cx, Kind};
use crate::commands::table::Handler;
use crate::language::sort_key;
use crate::language::query::M;
use crate::pipeline::docs;
use crate::pipeline::parse::{self, At};
use crate::pipeline::stage::{self, Stage};
use crate::sharding::route::Route;
use crate::types::bson::*;
use crate::types::collation;
use super::merge::{By, open, put_asks};
use super::pipeline::{far, only};
use super::send::{R, repeat};
use super::session::moment;

impl<'a> R<'a, '_> {
    pub(super) fn find(&mut self, local: Handler, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let r = self.route(&ns)?;
        if r.home.is_none() {
            return local(self.cx, o);
        }
        let batch = opt_int(b, "batchSize", 101).max(0) as usize;
        let single = opt_bool(b, "singleBatch", false);
        let safe = !self.in_txn();
        let (g, proj, met) = repeat(self.m, &[&ns], safe, || {
            let r = self.route(&ns)?;
            self.collate(b, &r)?;
            let (q, proj) = cmd::find_query(self.cx, b)?;
            cmd::known(self.cx.command, b)?;
            let to: Vec<String> = match r.sharded() {
                None => vec![r.seat().into()],
                Some(t) => t.aim(&q.filter).iter().map(|s| s.to_string()).collect(),
            };
            if let [one] = &to[..] {
                let g = open(self.m, &[(one, self.body(&r, &[], |_| ()))], vec![], 0, 0, opt_bool(b, "tailable", false))?;
                return Ok((g, None, M::True));
            }
            // sorting may need fields that the client does not want to see
            let near = q.filter.near().filter(|_| q.sort.is_empty()).cloned();
            let asks = if proj.is_some() || q.sort.iter().any(|s| s.0.s.starts_with('\0')) { q.asks } else { 0 };
            let late = (!q.sort.is_empty() || near.is_some() || asks != 0) && proj.is_some();
            if q.sort.iter().any(|s| s.0.s.starts_with('$')) {
                return err(NOT_IMPLEMENTED, "this sort is not supported over several shards");
            }
            let mut without = vec!["skip", "limit", "singleBatch"];
            if late {
                without.push("projection");
            }
            let body = self.body(&r, &without, |o| {
                if q.limit > 0 {
                    o.i64("limit", q.limit.saturating_add(q.skip));
                }
                put_asks(o, asks);
                if late
                    && q.filter.near().is_none()
                    && asks == 0
                    && let Some(p) = proj.as_ref().and_then(|p| p.all_deps()).and_then(|v| only(v, &q.sort))
                {
                    o.doc("projection", &p);
                }
            });
            let to: Vec<(&str, Vec<u8>)> = to.iter().map(|s| (&s[..], body.clone())).collect();
            // a positional projection goes by what the filter met, also here
            let met = if late && proj.as_ref().is_some_and(|p| p.positional()) { q.filter.clone() } else { M::True };
            let g = open(self.m, &to, By { sort: q.sort.clone(), near, asks }, q.skip, q.limit, false)?;
            Ok((g, if late { proj.clone() } else { None }, met))
        })
        .map_or_else(|e| if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD { Ok((None, None, M::True)) } else { Err(e) }, |(g, p, m)| Ok((Some(g), p, m)))?;
        let Some(g) = g else {
            // a view whose documents are on several shards
            let p = crate::commands::users::stages(b)?;
            let c = self.cx.arg.as_str().unwrap().to_string();
            let rest = doc(|o| {
                for k in ["collation", "let"] {
                    if let Some(e) = get(b, k.as_bytes()) {
                        o.el(&e);
                    }
                }
            });
            let stages: Vec<Vec<u8>> = iter(&p.b).map(|e| e.v.to_vec()).collect();
            let a = far(self.cx.srv, self.cx.db, &c, stages, &rest, &[], 0)?;
            return cmd::open_cursor(self.cx, Kind::Agg(Box::new(a)), ns, batch, single, false, o);
        };
        cmd::open_cursor(self.cx, Kind::Far(Box::new(g), proj, met), ns, batch, single, false, o)
    }
    /// From here on this compares as the command, or else the collection, says.
    pub(super) fn collate(&self, b: &[u8], r: &Route) -> Res<()> {
        collation::set(cmd::collation(self.cx.name, b)?.unwrap_or(r.rule()));
        Ok(())
    }
    /// The command's filter, read by that collation.
    pub(super) fn filter(&self, b: &[u8], r: &Route) -> Res<M> {
        self.collate(b, r)?;
        self.cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))
    }
    pub(super) fn count(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let (skip, limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0).abs());
        let n = repeat(self.m, &[&ns], !self.in_txn(), || {
            let r = self.route(&ns)?;
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(0);
            }
            let to: Vec<&str> = match r.sharded() {
                None => vec![r.seat()],
                Some(t) => t.aim(&m),
            };
            if to.len() == 1 {
                return Ok(opt_int(&self.one(to[0], self.body(&r, &[], |_| ()), true)?, "n", 0));
            }
            let body = self.body(&r, &["skip", "limit"], |o| {
                if limit > 0 {
                    o.i64("limit", limit.saturating_add(skip));
                }
            });
            let to: Vec<_> = to.into_iter().map(|s| (s, body.clone())).collect();
            let n: i64 = self.all_good(&to, true)?.iter().map(|d| opt_int(d, "n", 0)).sum();
            let n = (n - skip).max(0);
            Ok(if limit > 0 { n.min(limit) } else { n })
        });
        let n = match n {
            Err(e) if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD => {
                let mut p = vec![doc(|o| o.doc("$match", opt_doc(b, "query")))];
                if skip > 0 {
                    p.push(doc(|o| o.i64("$skip", skip)));
                }
                if limit > 0 {
                    p.push(doc(|o| o.i64("$limit", limit)));
                }
                p.push(doc(|o| o.str("$count", "n")));
                let c = self.cx.arg.as_str().unwrap().to_string();
                let d = all_of(self.cx, &c, p, b)?;
                d.first().map_or(0, |d| opt_int(d, "n", 0))
            }
            r => r?,
        };
        o.int("n", n);
        Ok(())
    }
    pub(super) fn distinct(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let Some(key) = opt_str(b, "key") else { return err(IDL_FAILED_TO_PARSE, "BSON field 'distinct.key' is missing but a required field") };
        let r = repeat(self.m, &[&ns], !self.in_txn(), || {
            let r = self.route(&ns)?;
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(V::array([]));
            }
            let to: Vec<&str> = match r.sharded() {
                None => vec![r.seat()],
                Some(_) if moment().is_some() => return err(INVALID_OPTIONS, "Cannot run 'distinct' on a sharded collection with readConcern level 'snapshot'"),
                Some(t) => t.aim(&m),
            };
            let body = self.body(&r, &[], |_| ());
            let to: Vec<_> = to.into_iter().map(|s| (s, body.clone())).collect();
            let all = self.all_good(&to, true)?;
            let mut v: Vec<V> = all.iter().filter_map(|d| get(d, b"values")).flat_map(|a| a.items()).map(|e| V::new(e.t, e.v)).collect();
            if all.len() > 1 {
                v.sort_by(|a, b| a.el().cmp(&b.el()));
                v.dedup_by(|a, b| a.el().same(&b.el()));
            }
            Ok(V::array(v))
        });
        let v = match r {
            Err(e) if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD => {
                // (a path that goes on may have places in arrays, which $project knows nothing of)
                let whole = key.split('.').next().unwrap_or_default();
                let p = vec![doc(|o| o.doc("$match", opt_doc(b, "query"))), doc(|o| o.doc("$project", &doc(|o| o.i32(whole, 1))))];
                let c = self.cx.arg.as_str().unwrap().to_string();
                let path = crate::language::query::Path::new(key);
                let mut v: Vec<V> = vec![];
                for d in all_of(self.cx, &c, p, b)? {
                    sort_key::values(&El { t: DOC, key: b"", v: &d }, &path.segs, &mut |x| {
                        if x.t != MISSING && x.t != UNDEF {
                            v.push(V::new(x.t, x.v));
                        }
                    });
                }
                v.sort_by(|a, b| a.el().cmp(&b.el()));
                v.dedup_by(|a, b| a.el().same(&b.el()));
                V::array(v)
            }
            r => r?,
        };
        o.raw(ARRAY, b"values", &v.b);
        if let Some(t) = moment() {
            o.raw(TS, b"atClusterTime", &t.to_le_bytes());
        }
        Ok(())
    }
    fn changes(&mut self, p: &El, e: &El, batch: usize, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        let at = At { db: self.cx.db, coll: self.cx.arg.as_str() };
        // it does not take on the collation of its collection
        collation::set(cmd::collation(self.cx.name, b)?.flatten());
        let mut stages = parse::parse(p, &at)?;
        let vars = self.cx.vars(b)?;
        stage::bind(&mut stages, &vars);
        if let Some(l) = opt_str(opt_doc(b, "readConcern"), "level").filter(|l| *l != "majority") {
            return err(
                INVALID_OPTIONS,
                format!(
                    "Command aggregate does not support {{ readConcern: {{ level: \"{l}\", provenance: \"clientSupplied\" }} }} :: caused by :: Aggregation stage $changeStream cannot run with a readConcern other than 'majority'. Current readConcern: {l}"
                ),
            );
        }
        crate::commands::follow::check_stages(p)?;
        stages.remove(0);
        let options = doc(|o| iter(b).filter(|e| matches!(e.key, b"let" | b"collation" | b"$readPreference" | b"comment")).for_each(|e| o.el(&e)));
        let list: Vec<Vec<u8>> = p.items().skip(1).map(|e| e.v.to_vec()).collect();
        let a = crate::sharding::flow::Flow::open(self.cx.srv, at.db, at.coll, e, &list, stages, &options)?;
        cmd::open_cursor(self.cx, Kind::Agg(Box::new(a)), at.ns(), batch, false, false, o)
    }
    pub(super) fn aggregate(&mut self, local: Handler, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        if opt_bool(b, "explain", false) {
            return self.explain(o);
        }
        let Some(c) = get(b, b"cursor").filter(|c| c.t == DOC) else { return local(self.cx, o) };
        let batch = opt_int(c.v, "batchSize", 101).max(0) as usize;
        cmd::exact_out(b)?;
        if let Some(p) = get(b, b"pipeline").filter(|p| p.t == ARRAY)
            && let Some(e) = p.items().next().and_then(|s| get(s.v, b"$changeStream"))
        {
            return self.changes(&p, &e, batch, o);
        }
        let (Some(coll), Some(p)) = (self.cx.arg.as_str(), get(b, b"pipeline").filter(|p| p.t == ARRAY)) else { return local(self.cx, o) };
        let ns = self.cx.ns()?;
        // what is wrong with it is said here, of the names of the stages first
        let vars = self.cx.vars(b);
        let read = parse::parse(&p, &At { db: self.cx.db, coll: Some(coll) });
        let vars = if matches!(&read, Err(e) if matches!(e.code, 40323 | 40324)) { vec![] } else { vars? };
        let mut stages = read?;
        collation::set(cmd::collation(self.cx.name, b)?.flatten());
        if matches!(stages.first(), Some(Stage::Source(n, _)) if !matches!(&n[..], "$changeStream" | "$collStats" | "$indexStats")) {
            return local(self.cx, o);
        }
        let list: Vec<Vec<u8>> = p.items().map(|e| e.v.to_vec()).collect();
        let rest = doc(|o| {
            for e in iter(b).skip(1) {
                if !matches!(
                    e.key,
                    b"writeConcern"
                        | b"pipeline"
                        | b"cursor"
                        | b"lsid"
                        | b"txnNumber"
                        | b"autocommit"
                        | b"startTransaction"
                        | b"readConcern"
                        | b"$readPreference"
                        | b"$db"
                        | b"$clusterTime"
                        | b"maxTimeMS"
                        | b"comment"
                        | b"explain"
                ) {
                    o.el(&e);
                }
            }
        });
        if let Some(Stage::Step(s)) = stages.last_mut()
            && s.stores()
        {
            s.open(&mut self.cx.srv.env(&mut self.cx.run, self.cx.db))?;
        }
        let a = far(self.cx.srv, self.cx.db, coll, list, &rest, &vars, 0)?;
        cmd::open_cursor(self.cx, Kind::Agg(Box::new(a)), ns, batch, false, false, o)
    }
}
/// All that a pipeline on a collection of this command's database gives.
fn all_of(cx: &mut Cx, coll: &str, p: Vec<Vec<u8>>, body: &[u8]) -> Res<Vec<Vec<u8>>> {
    let rest = doc(|o| {
        for k in ["collation", "let"] {
            if let Some(e) = get(body, k.as_bytes()) {
                o.el(&e);
            }
        }
    });
    let mut a = far(cx.srv, cx.db, coll, p, &rest, &[], 0)?;
    let mut o = vec![];
    a.all(&mut cx.srv.env(&mut cx.run, cx.db), &mut o)?;
    let mut v = vec![];
    docs::each_doc(&o, |_, d| v.push(d.to_vec()));
    Ok(v)
}
