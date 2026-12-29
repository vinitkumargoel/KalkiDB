//! The servers of a sharded cluster as each of them sees the others: replica sets, which member of one is primary, and
//! connections that are kept for the next command.
use crate::base::cluster_part::{Part, be};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::sharding::route::Route;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

mod answer;
mod choice;
mod clock;
mod set;
pub use answer::{batch, deposed, good, listing, lost, no_write_error, stmt_error};
pub use choice::{Choice, Want};
pub use clock::{clock, hear, listen, now, put_clock, put_times};
pub use set::{OWN, PATIENCE, Sent, Set, put_left};


static SRV: OnceLock<Arc<Server>> = OnceLock::new();
/// This server, for those who are not given it. Only a server of a sharded cluster is known here.
pub fn srv() -> Option<&'static Server> {
    SRV.get().map(|s| &**s)
}
pub fn meet(s: &Arc<Server>) {
    let _ = SRV.set(s.clone());
}

/// What a member of a sharded cluster knows about it.
pub struct Mesh {
    pub part: Part,
    /// Where the config servers are, once that is known: a shard learns it when it is added.
    config: RwLock<Option<Arc<Set>>>,
    sets: RwLock<HashMap<String, Arc<Set>>>,
    /// A router's knowledge of namespaces.
    pub routes: RwLock<HashMap<String, Arc<Route>>>,
    pub shard: crate::sharding::shard::Shard,
    pub txns: crate::sharding::across::Txns,
}
impl Mesh {
    pub fn new(part: Part, config: Option<Set>) -> Mesh {
        be(part);
        Mesh { part, config: RwLock::new(config.map(Arc::new)), sets: RwLock::default(), routes: RwLock::default(), shard: Default::default(), txns: Default::default() }
    }
    pub fn config(&self) -> Res<Arc<Set>> {
        self.config.read().unwrap().clone().map_or_else(|| err(NOT_YET_INITIALIZED, "this server has not been added to a sharded cluster yet"), Ok)
    }
    pub fn set_config(&self, at: &str) -> Res<()> {
        let mut c = self.config.write().unwrap();
        match &*c {
            Some(c) => c.merge(at),
            None => *c = Some(Arc::new(Set::new("config", at)?)),
        }
        Ok(())
    }
    /// Takes note of the shards there are.
    pub fn learn(&self, shards: &[(String, String)]) -> Res<()> {
        {
            let s = self.sets.read().unwrap();
            if s.len() == shards.len() && shards.iter().all(|(id, at)| s.get(id).is_some_and(|x| at.starts_with(&format!("{}/", x.name)))) {
                return Ok(());
            }
        }
        let mut s = self.sets.write().unwrap();
        s.retain(|k, _| shards.iter().any(|x| x.0 == *k));
        for (id, at) in shards {
            if !s.get(id).is_some_and(|x| at.starts_with(&format!("{}/", x.name))) {
                s.insert(id.clone(), Arc::new(Set::new(id, at)?));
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
