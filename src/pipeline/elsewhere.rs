//! Collections that other servers have. This says what stages need of them, and does all that takes nothing but commands and pipelines sent
//! there: sharding provides the rest. At a router all collections are elsewhere, a shard has a part of them, and a secondary has the
//! primary do the writing.
use crate::base::err::*;
use crate::pipeline::{agg::Agg, env::Env};
use crate::storage::options::Series;
use crate::types::{bson::*, collation};
use std::sync::Arc;
use std::time::Duration;

pub trait Elsewhere: Send + Sync {
    /// Are the collections read that others have, and not those of this server?
    fn reads(&self) -> bool;
    /// Are they written to there?
    fn writes(&self) -> bool;
    /// Runs a pipeline on a collection there. `vars`: the variables around it. `asks`: what `$meta` behind it wants to know.
    fn open(&self, env: &mut Env, coll: &str, pipe: Vec<Vec<u8>>, vars: &[(String, V<'static>)], asks: u8) -> Res<Agg>;
    /// Sends a command as a client would, but for `$db`. Gives the whole answer.
    fn command(&self, db: &str, body: &[u8]) -> Res<Vec<u8>>;
    /// The write concern that the running command came with.
    fn write_concern(&self) -> Option<Vec<u8>>;
    /// The shard key of a collection and its collation. None: it is not sharded.
    fn sharded(&self, ns: &str) -> Res<Option<(Vec<u8>, collation::Rule)>>;
    /// Refuses a collection that is read here, but of which not all is here.
    fn whole(&self, ns: &str) -> Res<()>;
}
/// A pipeline as it was given, for the servers that have the collection.
#[derive(Clone)]
pub struct Given {
    pub pipe: Vec<Vec<u8>>,
    /// The values of variables around it.
    pub vars: Vec<(String, V<'static>)>,
    /// What `$meta` asks for behind it.
    pub asks: u8,
}
impl Given {
    pub(super) fn open(&self, env: &mut Env, coll: &str) -> Res<Agg> {
        open(env, coll, self.pipe.clone(), &self.vars, self.asks)
    }
}
/// Runs a pipeline on a collection that is read elsewhere.
pub(super) fn open(env: &mut Env, coll: &str, pipe: Vec<Vec<u8>>, vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
    let Some(e) = env.reader() else { return err(INTERNAL_ERROR, "a pipeline for other servers runs at one that has the collections") };
    e.open(env, coll, pipe, vars, asks)
}
/// Every document of a collection whose field has one of these values.
pub(super) fn linked(env: &mut Env, coll: &str, field: &str, links: &[V<'static>]) -> Res<Vec<u8>> {
    let m = doc(|o| o.doc("$match", &doc(|o| o.doc(field, &doc(|o| o.raw(ARRAY, b"$in", &V::array(links.iter().map(|v| V::of(v.el()))).b))))));
    let mut o = vec![];
    open(env, coll, vec![m], &[], 0)?.all(env, &mut o)?;
    Ok(o)
}
/// Refuses a pipeline that reads a collection of which not all is here.
pub(super) fn all_whole(env: &Env, p: &El) -> Res<()> {
    let Some(e) = env.elsewhere else { return Ok(()) };
    let mut all = vec![];
    others(p, &mut all);
    all.iter().filter(|n| !n.is_empty()).try_for_each(|n| e.whole(&format!("{}.{n}", env.dbname)))
}
/// Collections an aggregation reads besides its own.
pub fn others(p: &El, out: &mut Vec<String>) {
    for s in p.items() {
        for e in s.items() {
            match e.key {
                b"$lookup" | b"$unionWith" | b"$graphLookup" => {
                    let n = opt_str(if e.t == DOC { e.v } else { EMPTY }, if e.key == b"$unionWith" { "coll" } else { "from" });
                    out.extend(n.or(e.as_str()).map(str::to_string));
                    if e.t == DOC
                        && let Some(p) = get(e.v, b"pipeline")
                    {
                        others(&p, out);
                    }
                }
                b"$facet" if e.t == DOC => iter(e.v).for_each(|p| others(&p, out)),
                _ => {}
            }
        }
    }
}

// ---- answers of other servers ----

/// The documents of a cursor's answer.
pub fn batch(answer: &[u8]) -> impl Iterator<Item = &[u8]> {
    let c = opt_doc(answer, "cursor");
    get(c, b"nextBatch").or_else(|| get(c, b"firstBatch")).into_iter().flat_map(|a| a.items()).map(|e| e.v)
}
/// An element of writeErrors as an error, with all it says.
pub fn stmt_error(e: &El) -> Err {
    let mut extra = vec![];
    iter(e.v).filter(|x| !matches!(x.key, b"index" | b"code" | b"errmsg")).for_each(|x| extra.el(&x));
    Err { code: opt_int(e.v, "code", 8) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra }
}
/// The first error of a write's statements, as an error.
pub fn no_write_error(d: Vec<u8>) -> Res<()> {
    if let Some(e) = get(&d, b"writeErrors").and_then(|a| a.items().next()) {
        return Err(stmt_error(&e));
    }
    if let Some(e) = get(&d, b"writeConcernError") {
        return err(opt_int(e.v, "code", 64) as i32, opt_str(e.v, "errmsg").unwrap_or("a write did not reach a majority"));
    }
    Ok(())
}

// ---- commands for them ----

/// The collection being filled by $out, which goes when the command fails.
pub struct Temp {
    at: Arc<dyn Elsewhere>,
    db: String,
    name: String,
    /// Its id. One that somebody removed comes back with the next documents, but as another one, without indexes or options.
    uuid: Option<V<'static>>,
    /// How many documents it was given.
    n: i64,
    /// What the one it is to replace was like.
    old: (Vec<u8>, Vec<Vec<u8>>),
}
/// The collection that $out is to replace has other indexes or options than it had, or is gone.
pub fn changed<T>(ns: &str) -> Res<T> {
    err(COMMAND_FAILED, format!("the indexes or options of the target collection {ns} changed during processing"))
}
/// Options and indexes of a collection, if there is one.
fn look(at: &dyn Elsewhere, db: &str, coll: &str) -> Res<(Vec<u8>, Vec<Vec<u8>>)> {
    let c = listed(at, db, coll)?;
    Ok((c.as_ref().map_or(vec![], |c| opt_doc(c, "options").to_vec()), indexes(at, db, coll)?.unwrap_or_default()))
}
impl Drop for Temp {
    fn drop(&mut self) {
        if self.name.is_empty() {
            return;
        }
        let r = crate::base::work::aside(Duration::from_secs(20), || self.at.command(&self.db, &doc(|o| o.str("drop", &self.name))));
        if let Err(e) = r {
            eprintln!("could not drop {}.{}: {}", self.db, self.name, e.msg);
        }
    }
}
pub fn listed(at: &dyn Elsewhere, db: &str, coll: &str) -> Res<Option<Vec<u8>>> {
    let d = at.command(
        db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", coll)));
        }),
    )?;
    let one = batch(&d).next().map(<[u8]>::to_vec);
    Ok(one)
}
/// The indexes of a collection; None when there is no such collection.
pub fn indexes(at: &dyn Elsewhere, db: &str, coll: &str) -> Res<Option<Vec<Vec<u8>>>> {
    match at.command(db, &doc(|o| o.str("listIndexes", coll))) {
        Err(e) if e.code == NS_NOT_FOUND => Ok(None),
        d => Ok(Some(batch(&d?).map(<[u8]>::to_vec).collect())),
    }
}
impl Temp {
    /// Makes a collection with the options and indexes of the one it is to replace.
    pub fn new(at: &Arc<dyn Elsewhere>, db: &str, coll: &str, series: Option<&[u8]>, prefix: &str) -> Res<Temp> {
        let ns = format!("{db}.{coll}");
        if at.sharded(&ns)?.is_some() {
            return err(NAMESPACE_CANNOT_BE_SHARDED, format!("namespace '{ns}' is sharded so it can't be used for $out"));
        }
        let old = listed(&**at, db, coll)?;
        let options = old.as_ref().map_or(EMPTY, |d| opt_doc(d, "options"));
        if opt_bool(options, "capped", false) {
            return err(17152, format!("namespace '{ns}' is capped so it can't be used for $out"));
        }
        let made = match (series, &old) {
            (Some(s), None) => {
                Series::out(s, &ns)?;
                Some(s)
            }
            (Some(_), Some(d)) if opt_str(d, "type") == Some("view") => return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {ns} is a view, not a collection")),
            (Some(s), Some(_)) => {
                let Some(have) = get(options, b"timeseries") else { return err(7268700, "Cannot create a time-series collection from a non time-series collection or view.") };
                Series::parse(have.v, &ns)?.agrees(s, &ns)?;
                None
            }
            (None, _) => None,
        };
        let look = look(&**at, db, coll)?;
        let name = format!("{prefix}{}", crate::base::hash::hex(&random_bytes::<16>()));
        at.command(db, &doc(|o| {
            o.str("create", &name);
            iter(options).filter(|e| e.key != b"uuid").for_each(|e| o.el(&e));
            if let Some(s) = made {
                o.doc("timeseries", s);
            }
        }))?;
        let mut t = Temp { at: at.clone(), db: db.into(), name, uuid: None, n: 0, old: look };
        t.uuid = t.id()?;
        let specs: Vec<V> = t.old.1.iter().filter(|d| opt_str(d, "name") != Some("_id_")).map(|d| V::own(DOC, crate::storage::index::to_copy(d))).collect();
        if old.is_some() && !specs.is_empty() {
            at.command(db, &doc(|o| {
                o.str("createIndexes", &t.name);
                o.raw(ARRAY, b"indexes", &V::array(specs).b);
            }))?;
        }
        Ok(t)
    }
    fn id(&self) -> Res<Option<V<'static>>> {
        Ok(listed(&*self.at, &self.db, &self.name)?.and_then(|d| get(opt_doc(&d, "info"), b"uuid").map(|u| V::own(u.t, u.v.to_vec()))))
    }
    pub fn add<'a>(&mut self, docs: impl Iterator<Item = &'a [u8]>) -> Res<()> {
        let concern = self.at.write_concern();
        let all = V::array(docs.inspect(|_| self.n += 1).map(|d| V::new(DOC, d)));
        self.at.command(&self.db, &doc(|o| {
            o.str("insert", &self.name);
            o.raw(ARRAY, b"documents", &all.b);
            concern.iter().for_each(|w| o.doc("writeConcern", w));
        }))
        .and_then(no_write_error)
    }
    /// Lets it take the place of the other one.
    pub fn done(mut self, coll: &str) -> Res<()> {
        // a new primary drops such collections, and what came after that made a new one
        let d = self.at.command(&self.db, &doc(|o| o.str("count", &self.name)))?;
        let now = self.id()?;
        if opt_int(&d, "n", -1) != self.n || now.as_ref().map(|v| &v.b) != self.uuid.as_ref().map(|v| &v.b) {
            return err(NOT_PRIMARY, "the collection being filled was dropped meanwhile, as a new primary does, or a shard when nothing comes for a day");
        }
        if look(&*self.at, &self.db, coll)? != self.old {
            return changed(&format!("{}.{coll}", self.db));
        }
        self.at.command("admin", &doc(|o| {
            o.str("renameCollection", &format!("{}.{}", self.db, self.name));
            o.str("to", &format!("{}.{coll}", self.db));
            o.bool("dropTarget", true);
        }))?;
        self.name.clear();
        Ok(())
    }
}
/// Sends the statements of a write. Gives how many documents matched or were added, and the first error.
pub fn write(at: &dyn Elsewhere, db: &str, coll: &str, insert: bool, all: Vec<V>, passes: &dyn Fn(&Err) -> bool) -> Res<(i64, Option<Err>)> {
    let concern = at.write_concern();
    let d = at.command(db, &doc(|o| {
        o.str(if insert { "insert" } else { "update" }, coll);
        o.raw(ARRAY, if insert { b"documents" } else { b"updates" }, &V::array(all).b);
        o.bool("ordered", false);
        concern.iter().for_each(|w| o.doc("writeConcern", w));
    }))?;
    let errors: Vec<Err> = get(&d, b"writeErrors").iter().flat_map(|a| a.items()).map(|e| stmt_error(&e)).collect();
    if !errors.is_empty() {
        let passed = errors.iter().filter(|e| passes(e)).count() as i64;
        return Ok((opt_int(&d, "n", 0) + passed, errors.into_iter().find(|e| !passes(e))));
    }
    no_write_error(d.clone())?;
    Ok((opt_int(&d, "n", 0), None))
}
