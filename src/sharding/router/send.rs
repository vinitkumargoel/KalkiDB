//! Finding the shards that a command is for, and sending it there.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{Cx, Server};
use crate::commands::table::Handler;
use crate::sharding::across;
use crate::sharding::mesh::{self, Choice, Mesh, Want};
use crate::sharding::route::Route;
use crate::sharding::shard::{put_majority, shards_in};
use crate::types::bson::*;
use crate::types::collation;
use super::session::{moment, options_of};
use crate::sharding::permit;
use super::{LONG, go};
use std::sync::Arc;
use std::time::{Duration, Instant};

const STALE_DB: i32 = 249;

pub(super) struct R<'a, 'b> {
    pub(super) m: &'a Mesh,
    pub(super) cx: &'b mut Cx<'a>,
}
pub fn again(code: i32) -> bool {
    matches!(code, STALE_CONFIG | STALE_DB)
}
/// The place of a namespace, as this router knows it.
pub(super) fn route(m: &Mesh, ns: &str) -> Res<Arc<Route>> {
    if let Some(r) = m.routes.read().unwrap().get(ns) {
        return Ok(r.clone());
    }
    let d = m.config()?.ask(
        &doc(|o| {
            o.str("_routing", ns);
            if across::begun() {
                o.bool("now", true);
            }
            put_majority(o);
            o.str("$db", "admin");
        }),
        mesh::PATIENCE,
    )?;
    m.learn(&shards_in(&d))?;
    let mut r = Route::read(ns, &d)?;
    if let Some(t) = r.table.as_mut().filter(|t| opt_str(opt_doc(&t.doc, "defaultCollation"), "locale") == Some("simple")) {
        // the config servers once kept what shardCollection was told, not what the collection has
        t.rule = rule_at(m, t.owners()[0], ns)?;
    }
    let r = Arc::new(r);
    if r.home.is_some() {
        m.routes.write().unwrap().insert(ns.into(), r.clone());
    }
    Ok(r)
}
/// Asks a shard for the collation of a collection or view.
pub(super) fn rule_at(m: &Mesh, shard: &str, ns: &str) -> Res<collation::Rule> {
    let one = mesh::listing(&m.set(shard)?, ns, mesh::PATIENCE)?;
    collation::in_options(one.as_ref().map_or(EMPTY, |d| opt_doc(opt_doc(d, "options"), "collation")))
}
/// Where a collection is, or was at the time that the command reads at.
pub(super) fn placed(m: &Mesh, ns: &str) -> Res<Arc<Route>> {
    let r = route(m, ns)?;
    match moment() {
        Some(t) if r.sharded().is_some_and(|x| x.newer(t)) => Ok(Arc::new(r.at_time(t)?)),
        _ => Ok(r),
    }
}
/// Runs `f` again when the router's knowledge was out of date, or, where that does no harm, when a shard got a new primary.
pub(super) fn repeat<T>(m: &Mesh, ns: &[&str], safe: bool, mut f: impl FnMut() -> Res<T>) -> Res<T> {
    let end = Instant::now() + mesh::PATIENCE;
    let mut tries = 0;
    loop {
        match f() {
            // (a shard that it does not know of: one that was removed, or added just now)
            Err(e) if (again(e.code) || e.code == SHARD_NOT_FOUND && tries < 3) && Instant::now() < end => {
                ns.iter().for_each(|n| m.forget(n));
                if let Some(n) = opt_str(&doc(|o| o.extend_from_slice(&e.extra)), "ns") {
                    m.forget(n);
                }
            }
            Err(e) if safe && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => {}
            r => return r,
        }
        work::look()?;
        tries += 1;
        if tries > 1 {
            crate::base::waits::pause(Duration::from_millis(5 * tries.min(20)));
        }
    }
}
/// Copies a command's fields without some of them.
pub(super) fn copy(o: &mut Vec<u8>, body: &[u8], without: &[&str]) {
    for e in iter(body) {
        if !matches!(e.key, b"$db" | b"$clusterTime" | b"shardVersion" | b"databaseVersion" | b"maxTimeMS" | b"readConcern" | b"_for") && !without.iter().any(|w| w.as_bytes() == e.key) {
            o.el(&e);
        }
    }
    if let Some(c) = options_of("readConcern") {
        o.raw(DOC, b"readConcern", &c);
    }
    if !without.contains(&"maxTimeMS") {
        mesh::put_left(o);
    }
}

/// Puts a shard's answer into the router's, without what is about that one server.
pub fn pass_on(d: &[u8], o: &mut Vec<u8>) {
    for e in iter(d) {
        if !matches!(e.key, b"ok" | b"$clusterTime" | b"operationTime" | b"electionId" | b"opTime" | b"lastCommittedOpTime" | b"$configTime" | b"$topologyTime" | b"commitQuorum" | b"recoveryToken") {
            o.el(&e);
        }
    }
}

impl<'a> R<'a, '_> {
    pub(super) fn in_txn(&self) -> bool {
        get(self.cx.body, b"autocommit").is_some()
    }
    pub(super) fn route(&self, ns: &str) -> Res<Arc<Route>> {
        placed(self.m, ns)
    }
    /// Where a collection is, or is going to be: its database is made if there is none, or none any more.
    pub(super) fn made(&self, ns: &str) -> Res<Arc<Route>> {
        loop {
            have_db(self.m, ns)?;
            let r = self.route(ns)?;
            // (none: it was dropped just now)
            if r.home.is_some() {
                return Ok(r);
            }
            work::look()?;
        }
    }
    /// The command as it goes to a shard.
    pub(super) fn body(&self, r: &Route, without: &[&str], f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        self.body_of(self.cx.body, r, without, f)
    }
    /// The same of another command that does the work of this one.
    pub(super) fn body_of(&self, b: &[u8], r: &Route, without: &[&str], f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        doc(|o| {
            copy(o, b, without);
            f(o);
            r.stamp(o);
            permit::put_writer(self.cx, &r.ns, o);
            self.m.put_common(o, self.cx.db);
        })
    }
    /// Sends commands to several shards at once and gives their answers, in the same order.
    pub(super) fn all(&self, to: &[(&str, Vec<u8>)], reads: bool) -> Vec<Res<Vec<u8>>> {
        send_all(self.m, to, reads)
    }
    pub(super) fn all_good(&self, to: &[(&str, Vec<u8>)], reads: bool) -> Res<Vec<Vec<u8>>> {
        self.all(to, reads).into_iter().map(|r| r.and_then(mesh::good)).collect()
    }
    pub(super) fn one(&self, to: &str, body: Vec<u8>, reads: bool) -> Res<Vec<u8>> {
        self.all(&[(to, body)], reads).pop().unwrap().and_then(mesh::good)
    }
}
pub fn send_all(m: &Mesh, to: &[(&str, Vec<u8>)], reads: bool) -> Vec<Res<Vec<u8>>> {
    answers(start_all(m, to, reads))
}
/// What was sent to several shards at once. One that is dropped unanswered loses its connection, which ends the work there.
pub(super) type Asked = Vec<Res<mesh::Sent>>;
pub(super) fn answers(sent: Asked) -> Vec<Res<Vec<u8>>> {
    sent.into_iter().map(|s| s.and_then(|s| s.answer(LONG))).collect()
}
/// The members of all these shards are asked at once which of them may be read from.
pub(super) fn start_all(m: &Mesh, to: &[(&str, Vec<u8>)], reads: bool) -> Asked {
    let all: Vec<Res<Choice>> = to.iter().map(|(s, b)| choose(m, s, b, reads)).collect();
    all.into_iter().zip(to).map(|(c, (s, b))| start_at(c?, s, b, &[], to.len() > 1)).collect()
}
fn choose(m: &Mesh, shard: &str, body: &[u8], reads: bool) -> Res<Choice> {
    Ok(m.set(shard)?.choose(if reads && get(body, b"autocommit").is_none() { Want::of(body) } else { Want::PRIMARY }))
}
/// `more`: others get a part of the same command meanwhile.
pub(super) fn start(m: &Mesh, shard: &str, body: &[u8], seqs: &[(&str, &[u8])], reads: bool, more: bool) -> Res<mesh::Sent> {
    start_at(choose(m, shard, body, reads)?, shard, body, seqs, more)
}
fn start_at(c: Choice, shard: &str, body: &[u8], seqs: &[(&str, &[u8])], more: bool) -> Res<mesh::Sent> {
    let set = c.set.clone();
    let host = c.member(Instant::now() + mesh::PATIENCE)?;
    let (body, first) = across::dress(shard, body, more);
    let mut s = set.send(&host, &body, seqs)?;
    s.first = first;
    Ok(s)
}
/// The shard key and the collation of a sharded collection. None: it is not sharded.
pub fn sharded(srv: &Server, ns: &str) -> Res<Option<(Vec<u8>, collation::Rule)>> {
    Ok(route(srv.cluster(), ns)?.sharded().map(|t| (t.key.doc.clone(), t.rule)))
}
/// Runs a command at one of the shards that have a collection, for what need not be exact.
pub fn at_first(srv: &Server, ns: &str, body: &[u8]) -> Res<Vec<u8>> {
    let m = srv.cluster();
    let r = route(m, ns)?;
    if r.home.is_none() {
        return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
    }
    m.set(r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]))?.ask(body, LONG)
}
/// Runs a command as if a client had sent it, for one that takes several. Gives the whole answer.
pub fn command(srv: &Server, db: &str, body: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    let b = doc(|o| {
        body(o);
        o.str("$db", db);
    });
    let never: Handler = |cx, _| err(COMMAND_NOT_FOUND, format!("{} cannot run here", cx.name));
    let rule = collation::current();
    collation::set(None);
    let mut sess = crate::sharding::afar::session();
    let mut out = vec![];
    let at = out.begin();
    let r = Cx::own(srv, &mut sess, &srv.cluster().uncounted, &b, db, |cx| go(cx, never, &mut out));
    collation::set(rule);
    r?;
    out.end(at);
    Ok(out)
}
/// Learns which shards there are.
pub fn know_shards(m: &Mesh) -> Res<()> {
    route(m, "admin").map(|_| ())
}

/// Makes sure that a database has its place before something is written to it.
pub(super) fn have_db(m: &Mesh, ns: &str) -> Res<()> {
    if route(m, ns)?.home.is_some() {
        return Ok(());
    }
    let db = ns.split('.').next().unwrap();
    m.config()?
        .ask(
            &doc(|o| {
                o.str("_createDatabase", db);
                put_majority(o);
                o.str("$db", "admin");
            }),
            mesh::PATIENCE,
        )
        .map(|_| ())
}
