//! What a router does with the collections that the stages of a pipeline name: it has the shards read and write them, with the
//! commands that a client would send it. A secondary has the primary do the writing in the same way.
use crate::pipeline::{agg::Agg, elsewhere::Elsewhere, env::Env};
use crate::base::cluster_part::{self, Part};
use crate::types::collation;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Session};
use crate::base::err::*;
use crate::network::peer::Peer;
use crate::sharding::{router, shard};
use std::cell::RefCell;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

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
fn on() -> bool {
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
        let most = crate::base::work::left().unwrap_or(Duration::from_secs(600));
        if p.line.is_none() {
            p.line = Some(Peer::dial(&p.host, most.min(Duration::from_secs(10)))?);
        }
        p.line.as_mut().unwrap().call_while(&b, most, &|| !crate::base::stop::stopped())
    })
}

/// Sharding as pipelines see it.
struct Others;
static OTHERS: LazyLock<Arc<dyn Elsewhere>> = LazyLock::new(|| Arc::new(Others));
/// What a pipeline asks about collections that are not here. None: they all are.
pub fn elsewhere() -> Option<&'static Arc<dyn Elsewhere>> {
    (cluster_part::part() != Part::None || on()).then(|| &*OTHERS)
}
impl Elsewhere for Others {
    fn reads(&self) -> bool {
        router::on()
    }
    fn writes(&self) -> bool {
        on()
    }
    fn open(&self, env: &mut Env, coll: &str, pipe: Vec<Vec<u8>>, vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
        router::other(env.dbname, coll, pipe, vars, asks)
    }
    fn command(&self, db: &str, body: &[u8]) -> Res<Vec<u8>> {
        command(db, |o| iter(body).for_each(|e| o.el(&e)))
    }
    fn write_concern(&self) -> Option<Vec<u8>> {
        if router::on() { router::options_of("writeConcern") } else { PRIMARY.with_borrow(|p| p.as_ref().and_then(|p| p.concern.clone())) }
    }
    fn sharded(&self, ns: &str) -> Res<Option<(Vec<u8>, collation::Rule)>> {
        if router::on() { router::sharded(ns) } else { Ok(None) }
    }
    fn whole(&self, ns: &str) -> Res<()> {
        shard::all_here(ns)
    }
}

/// A session for commands of the server's own.
pub fn session() -> Session {
    // it speaks for the server: from this machine, and has said hello
    Session::new(std::sync::Arc::new(crate::commands::cmd::Who { addr: String::new(), about: Default::default() }), true, true)
}
