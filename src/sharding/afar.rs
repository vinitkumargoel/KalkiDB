//! What a router does with the collections that the stages of a pipeline name: it has the shards read and write them, with the
//! commands that a client would send it. A secondary has the primary do the writing in the same way.
use crate::pipeline::{agg::Agg, elsewhere::Elsewhere, env::Env};
use crate::types::collation;
use crate::types::bson::*;
use crate::commands::cluster::{self, Cluster};
use crate::commands::cmd::{Cx, Server, Session};
use crate::base::err::*;
use crate::network::peer::Peer;
use crate::sharding::{across, router, shard};
use crate::storage::txn::Key;
use std::cell::RefCell;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The primary that a secondary has the results of a pipeline written by.
struct Primary {
    host: String,
    /// Always the same connection: when it breaks, or that member is not primary any more, the command fails.
    line: Option<Peer>,
    concern: Option<Vec<u8>>,
}
thread_local! {
    /// Set for as long as an `Away` lives, on the thread that runs the pipeline: its last stage may drop its collection where it
    /// has nothing but this at hand.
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
fn on() -> bool {
    router::on() || PRIMARY.with_borrow(Option::is_some)
}
fn at_primary(db: &str, body: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    let b = doc(|o| {
        body(o);
        o.str("$db", db);
    });
    PRIMARY.with_borrow_mut(|p| {
        let Some(p) = p else { return err(NOT_PRIMARY, "not primary") };
        let most = crate::base::work::left().unwrap_or(Duration::from_secs(600));
        if p.line.is_none() {
            p.line = Some(Peer::dial(&p.host, most.min(Duration::from_secs(10)))?);
        }
        p.line.as_mut().unwrap().call_while(&b, most, &|| !crate::base::stop::stopped())
    })
}

/// Sharding as pipelines see it.
struct Others {
    srv: Weak<Server>,
}
/// Has the pipelines of a server ask here about collections that it may not have: one of a cluster, or a member that may have to
/// leave writing to its primary.
pub fn meet(srv: &Arc<Server>) {
    if srv.mesh.is_some() {
        cluster::set(&Whole);
    }
    if srv.mesh.is_some() || srv.repl.is_some() {
        let _ = srv.elsewhere.set(Arc::new(Others { srv: Arc::downgrade(srv) }));
    }
}
/// What commands ask of the cluster.
struct Whole;
impl Cluster for Whole {
    fn orphans(&self, srv: &Server, ns: &str) -> Res<i64> {
        shard::orphans(srv, ns)
    }
    fn spread(&self, cx: &mut Cx) -> Res<Vec<u8>> {
        router::spread(cx)
    }
    fn catalog(&self, cx: &mut Cx, want: &[u8]) -> Res<Vec<u8>> {
        router::everywhere(cx, want)
    }
    fn end(&self, cx: &mut Cx, which: &dyn Fn(&Key) -> bool, pattern: &[u8]) -> Res<()> {
        across::kill(cx, which, pattern)
    }
}
impl Others {
    fn srv(&self) -> Res<Arc<Server>> {
        self.srv.upgrade().map_or_else(|| err(SHUTDOWN_IN_PROGRESS, "the server is shutting down"), Ok)
    }
}
impl Elsewhere for Others {
    fn reads(&self) -> bool {
        router::on()
    }
    fn writes(&self) -> bool {
        on()
    }
    fn open(&self, env: &mut Env, coll: &str, pipe: Vec<Vec<u8>>, vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
        router::other(&*self.srv()?, env.dbname, coll, pipe, vars, asks)
    }
    fn command(&self, db: &str, body: &[u8]) -> Res<Vec<u8>> {
        let put = |o: &mut Vec<u8>| iter(body).for_each(|e| o.el(&e));
        if router::on() { router::command(&*self.srv()?, db, put) } else { at_primary(db, put) }
    }
    fn write_concern(&self) -> Option<Vec<u8>> {
        if router::on() { router::options_of("writeConcern") } else { PRIMARY.with_borrow(|p| p.as_ref().and_then(|p| p.concern.clone())) }
    }
    fn sharded(&self, ns: &str) -> Res<Option<(Vec<u8>, collation::Rule)>> {
        if router::on() { router::sharded(&*self.srv()?, ns) } else { Ok(None) }
    }
    fn whole(&self, ns: &str) -> Res<()> {
        // asked for each document of a $lookup, and most servers are no shard
        if !shard::on() {
            return Ok(());
        }
        shard::all_here(&*self.srv()?, ns)
    }
}

/// A session for commands of the server's own. What it does for a user has been looked at before.
pub fn session() -> Session {
    // it speaks for the server: from this machine, and has said hello
    let mut s = Session::new(std::sync::Arc::new(crate::commands::cmd::Who { addr: String::new(), ..Default::default() }), true, true);
    s.privs = crate::commands::rights::all();
    s
}
