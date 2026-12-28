//! What a router does with the collections that $out, $merge and $graphLookup name: it has the shards read and write them,
//! with the commands that a client would send it. A secondary has the primary do the writing in the same way.
use crate::agg::Env;
use crate::bson::*;
use crate::cmd::{Cx, Session};
use crate::err::*;
use crate::oplog::doc;
use crate::options::Series;
use crate::peer::Peer;
use crate::router;
use std::cell::RefCell;
use std::time::Duration;
use crate::bson::random_bytes;

/// The primary that a secondary has the results of a pipeline written by.
struct Primary {
    host: String,
    /// Always the same connection: when it breaks, or that member is not primary any more, the command fails.
    line: Option<Peer>,
    concern: Option<Vec<u8>>,
}
thread_local! {
    static PRIMARY: RefCell<Option<Primary>> = const { RefCell::new(None) };
}
/// As long as this lives, $out and $merge write at the primary.
pub struct Away;
impl Drop for Away {
    fn drop(&mut self) {
        PRIMARY.set(None);
    }
}
impl Away {
    /// None when this server writes by itself, or knows no primary.
    pub fn new(cx: &Cx) -> Option<Away> {
        let r = cx.srv.repl.as_ref().filter(|_| !cx.srv.db.log.can_write())?;
        let host = r.primary_host()?;
        PRIMARY.set(Some(Primary { host, line: None, concern: get(cx.body, b"writeConcern").filter(|w| w.t == DOC).map(|w| w.v.to_vec()) }));
        Some(Away)
    }
}
/// Are the collections written to somewhere else?
pub fn on() -> bool {
    router::on() || PRIMARY.with_borrow(Option::is_some)
}
fn command(db: &str, body: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    if router::on() {
        return router::command(db, body);
    }
    let b = doc(|o| {
        body(o);
        o.str("$db", db);
    });
    PRIMARY.with_borrow_mut(|p| {
        let Some(p) = p else { return err(NOT_PRIMARY, "not primary") };
        let most = crate::work::left().unwrap_or(Duration::from_secs(600));
        if p.line.is_none() {
            p.line = Some(Peer::dial(&p.host, most.min(Duration::from_secs(10)))?);
        }
        p.line.as_mut().unwrap().call_while(&b, most, &|| !crate::stopped())
    })
}
pub fn shard_key(ns: &str) -> Res<Option<Vec<u8>>> {
    if router::on() { router::shard_key(ns) } else { Ok(None) }
}

/// The collection being filled by $out, which goes when the command fails.
pub struct Temp {
    db: String,
    name: String,
    /// How many documents it was given.
    n: i64,
}
impl Drop for Temp {
    fn drop(&mut self) {
        if self.name.is_empty() {
            return;
        }
        let r = crate::work::aside(std::time::Duration::from_secs(20), || command(&self.db, |o| o.str("drop", &self.name)));
        if let Err(e) = r {
            eprintln!("could not drop {}.{}: {}", self.db, self.name, e.msg);
        }
    }
}
pub fn listed(db: &str, coll: &str) -> Res<Option<Vec<u8>>> {
    let d = command(db, |o| {
        o.i32("listCollections", 1);
        o.doc("filter", &doc(|o| o.str("name", coll)));
    })?;
    Ok(get(opt_doc(&d, "cursor"), b"firstBatch").and_then(|a| a.items().next()).map(|d| d.v.to_vec()))
}
/// The indexes of a collection; None when there is no such collection.
pub fn indexes(db: &str, coll: &str) -> Res<Option<Vec<Vec<u8>>>> {
    match command(db, |o| o.str("listIndexes", coll)) {
        Err(e) if e.code == NS_NOT_FOUND => Ok(None),
        d => Ok(Some(get(opt_doc(&d?, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).map(|e| e.v.to_vec()).collect())),
    }
}
fn put_concern(o: &mut Vec<u8>) {
    if let Some(w) = if router::on() { router::options_of("writeConcern") } else { PRIMARY.with_borrow(|p| p.as_ref().and_then(|p| p.concern.clone())) } {
        o.doc("writeConcern", &w);
    }
}
impl Temp {
    /// Makes a collection with the options and indexes of the one it is to replace.
    pub fn new(db: &str, coll: &str, series: Option<&[u8]>, prefix: &str) -> Res<Temp> {
        let ns = format!("{db}.{coll}");
        if shard_key(&ns)?.is_some() {
            return err(28769, format!("namespace '{ns}' is sharded so it can't be used for $out"));
        }
        let old = listed(db, coll)?;
        let options = old.as_ref().map_or(EMPTY, |d| opt_doc(d, "options"));
        if opt_bool(options, "capped", false) {
            return err(17152, format!("namespace '{ns}' is capped so it can't be used for $out"));
        }
        let made = match (series, &old) {
            (Some(s), None) => {
                Series::out(s, &ns)?;
                Some(s)
            }
            (Some(_), Some(d)) if opt_str(d, "type") == Some("view") => return err(166, format!("Namespace {ns} is a view, not a collection")),
            (Some(s), Some(_)) => {
                let Some(have) = get(options, b"timeseries") else { return err(7268700, "Cannot create a time-series collection from a non time-series collection or view.") };
                Series::parse(have.v, &ns)?.agrees(s, &ns)?;
                None
            }
            (None, _) => None,
        };
        let name = format!("{prefix}{}", crate::txn::hex(&random_bytes::<16>()));
        command(db, |o| {
            o.str("create", &name);
            iter(options).filter(|e| e.key != b"uuid").for_each(|e| o.el(&e));
            if let Some(s) = made {
                o.doc("timeseries", s);
            }
        })?;
        let t = Temp { db: db.into(), name, n: 0 };
        let specs: Vec<V> = indexes(db, coll)?.unwrap_or_default().iter().filter(|d| opt_str(d, "name") != Some("_id_")).map(|d| V::own(DOC, crate::index::to_copy(d))).collect();
        if old.is_some() && !specs.is_empty() {
            command(db, |o| {
                o.str("createIndexes", &t.name);
                o.raw(ARRAY, b"indexes", &V::array(specs).b);
            })?;
        }
        Ok(t)
    }
    pub fn add<'a>(&mut self, docs: impl Iterator<Item = &'a [u8]>) -> Res<()> {
        let all = V::array(docs.inspect(|_| self.n += 1).map(|d| V::new(DOC, d)));
        command(&self.db, |o| {
            o.str("insert", &self.name);
            o.raw(ARRAY, b"documents", &all.b);
            put_concern(o);
        })
        .and_then(crate::shard::no_write_error)
    }
    /// Lets it take the place of the other one.
    pub fn done(mut self, coll: &str) -> Res<()> {
        // a new primary drops such collections, and what came after that made a new one
        let d = command(&self.db, |o| o.str("count", &self.name))?;
        if opt_int(&d, "n", -1) != self.n {
            return err(NOT_PRIMARY, "the collection being filled was dropped by a new primary");
        }
        command("admin", |o| {
            o.str("renameCollection", &format!("{}.{}", self.db, self.name));
            o.str("to", &format!("{}.{coll}", self.db));
            o.bool("dropTarget", true);
        })?;
        self.name.clear();
        Ok(())
    }
}
/// Sends the statements of a write. Gives how many documents matched or were added, and the first error.
pub fn write(db: &str, coll: &str, insert: bool, all: Vec<V>) -> Res<(i64, Option<Err>)> {
    let d = command(db, |o| {
        o.str(if insert { "insert" } else { "update" }, coll);
        o.raw(ARRAY, if insert { b"documents" } else { b"updates" }, &V::array(all).b);
        o.bool("ordered", false);
        put_concern(o);
    })?;
    if let Some(e) = get(&d, b"writeErrors").and_then(|a| a.items().next()) {
        let mut extra = vec![];
        iter(e.v).filter(|x| !matches!(x.key, b"index" | b"code" | b"errmsg")).for_each(|x| extra.el(&x));
        return Ok((opt_int(&d, "n", 0), Some(Err { code: opt_int(e.v, "code", 8) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra })));
    }
    crate::shard::no_write_error(d.clone())?;
    Ok((opt_int(&d, "n", 0), None))
}
/// Every document of a collection whose field has one of these values.
pub fn linked(env: &mut Env, coll: &str, field: &str, links: &[V<'static>]) -> Res<Vec<u8>> {
    let m = doc(|o| o.doc("$match", &doc(|o| o.doc(field, &doc(|o| o.raw(ARRAY, b"$in", &V::array(links.iter().map(|v| V::of(v.el()))).b))))));
    let mut o = vec![];
    router::other(env.dbname, coll, vec![m], &[], 0)?.all(env, &mut o)?;
    Ok(o)
}
/// A session for commands of the server's own.
pub fn session() -> Session {
    let here = std::net::IpAddr::from([127, 0, 0, 1]);
    Session {
        roles: None,
        packs: vec![],
        id: 0,
        who: std::sync::Arc::new(crate::cmd::Who { addr: String::new(), about: Default::default() }),
        client: here,
        server: here,
        local: true,
        cert: None,
        users: vec![],
        ids: vec![],
        privs: vec![],
        ver: 0,
        acts: false,
        scram: None,
        gone: Default::default(),
        apis: 0,
        met: true,
        exhaust: false,
        next: None,
        holds: None,
        last: Default::default(),
    }
}
