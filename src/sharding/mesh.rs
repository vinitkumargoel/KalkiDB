//! The servers of a sharded cluster as each of them sees the others: replica sets, which member of one is primary, and
//! connections that are kept for the next command.
use crate::base::cluster_part::{Part, be};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::commands::status::Stats;
use crate::sharding::route::Route;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::time::Instant;
use std::collections::HashMap;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, RwLock, Weak};

mod answer;
mod choice;
mod clock;
mod common;
mod set;
pub use answer::{deposed, good, listing, lost, safe};
pub use crate::pipeline::elsewhere::{batch, no_write_error, stmt_error};
pub use choice::{Choice, Want};
pub use clock::{Clock, listen};
pub use common::{Common, GivenUp};
pub use set::{OWN, PATIENCE, Sent, Set, put_left};

/// Tells what a server knows of its cluster which server that is.
pub fn meet(s: &Arc<Server>) {
    let _ = s.cluster().common.server.set(Arc::downgrade(s));
    // of what was before this moment nothing is remembered
    s.cluster().shard.marked(None, s.db.log.last().ts);
    let srv = Arc::downgrade(s);
    let _ = s.db.marked.set(Box::new(move |ns, ts| {
        if let Some(s) = srv.upgrade() {
            s.cluster().shard.marked(ns, ts);
        }
    }));
}
impl Server {
    /// What it knows about its cluster. Only for what runs nowhere else.
    pub fn cluster(&self) -> &Mesh {
        self.mesh.as_ref().expect("not in a sharded cluster")
    }
}

/// What a member of a sharded cluster knows about it.
pub struct Mesh {
    pub part: Part,
    common: Arc<Common>,
    /// Where the config servers are, once that is known: a shard learns it when it is added.
    config: RwLock<Option<Arc<Set>>>,
    sets: RwLock<HashMap<String, Arc<Set>>>,
    /// A router's knowledge of namespaces.
    pub routes: RwLock<HashMap<String, Arc<Route>>>,
    pub shard: crate::sharding::shard::Shard,
    pub txns: crate::sharding::across::Txns,
    /// What the config servers are changing.
    pub holds: crate::sharding::cluster::Holds,
    pub balancer: crate::sharding::balance::Balancer,
    /// The counters of commands that others lead to: only what a client sends counts.
    pub uncounted: Stats,
    /// Which version of the users and roles this router has. 0: none yet.
    pub rights: AtomicI64,
    /// When it last heard from the config servers that they are still so.
    pub rights_at: RwLock<Instant>,
}
impl Mesh {
    /// `config`: where the config servers are.
    pub fn new(part: Part, config: Option<&str>, db: &Arc<Db>) -> Res<Mesh> {
        be(part);
        let common = Common::new(if part == Part::Router { Clock::Own(Default::default()) } else { Clock::Log(db.clone()) });
        let config = config.map(|at| Set::new("config", at, &common).map(Arc::new)).transpose()?;
        Ok(Mesh { part, common, config: RwLock::new(config), sets: RwLock::default(), routes: RwLock::default(), shard: Default::default(), txns: Default::default(), holds: Default::default(), balancer: Default::default(), rights: Default::default(), rights_at: RwLock::new(Instant::now()), uncounted: Default::default() })
    }
    pub fn clock(&self) -> &Clock {
        &self.common.clock
    }
    /// The cluster time, which must not be long past. A router that has just started asks for it.
    pub fn time(&self) -> Res<u64> {
        if self.clock().now() == 0 {
            self.config()?.ask(
                &doc(|o| {
                    o.i32("ping", 1);
                    o.str("$db", "admin");
                }),
                PATIENCE,
            )?;
        }
        Ok(self.clock().now())
    }
    /// The end of a command that goes to another server.
    pub fn put_common(&self, o: &mut Vec<u8>, db: &str) {
        self.clock().put(o);
        o.str("$db", db);
    }
    /// The server itself, for what it owns in turn.
    pub fn this(&self) -> Weak<Server> {
        self.common.server.get().cloned().unwrap_or_default()
    }
    /// The server itself, for a thread that may outlive the command that starts it.
    pub fn server(&self) -> Option<Arc<Server>> {
        self.common.server.get()?.upgrade()
    }
    /// The cursors that have been given up since the last time.
    pub fn given_up(&self) -> Vec<GivenUp> {
        std::mem::take(&mut self.common.given_up.lock().unwrap())
    }
    /// A set that is not, or not yet, one of the cluster's.
    pub fn another(&self, id: &str, at: &str) -> Res<Arc<Set>> {
        Set::new(id, at, &self.common).map(Arc::new)
    }
    pub fn config(&self) -> Res<Arc<Set>> {
        self.config.read().unwrap().clone().map_or_else(|| err(NOT_YET_INITIALIZED, "this server has not been added to a sharded cluster yet"), Ok)
    }
    pub fn set_config(&self, at: &str) -> Res<()> {
        let mut c = self.config.write().unwrap();
        match &*c {
            Some(c) => c.merge(at),
            None => *c = Some(self.another("config", at)?),
        }
        Ok(())
    }
    /// Takes note of the shards there are.
    pub fn learn(&self, shards: &[(String, String)]) -> Res<()> {
        {
            let s = self.sets.read().unwrap();
            if s.len() == shards.len() && shards.iter().all(|(id, at)| s.get(id).is_some_and(|x| x.told == *at)) {
                return Ok(());
            }
        }
        let mut s = self.sets.write().unwrap();
        s.retain(|k, _| shards.iter().any(|x| x.0 == *k));
        for (id, at) in shards {
            // another address is another shard that was added under the same name
            if !s.get(id).is_some_and(|x| x.told == *at) {
                s.insert(id.clone(), self.another(id, at)?);
            }
        }
        Ok(())
    }
    /// The names of the shards, in order.
    pub fn shards(&self) -> Vec<String> {
        let mut v: Vec<String> = self.sets.read().unwrap().keys().cloned().collect();
        v.sort();
        v
    }
    pub fn set(&self, id: &str) -> Res<Arc<Set>> {
        if id == "config" {
            return self.config();
        }
        self.sets.read().unwrap().get(id).cloned().map_or_else(|| err(SHARD_NOT_FOUND, format!("Shard {id} not found")), Ok)
    }
    pub fn forget(&self, ns: &str) {
        self.routes.write().unwrap().remove(ns);
    }
}
