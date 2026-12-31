//! What commands ask of the part of the server that is in a sharded cluster. That part sets this at the start.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::storage::txn::Key;
use std::sync::OnceLock;

pub trait Cluster: Send + Sync {
    /// At a shard: how many documents of a collection wait there to be deleted, because their chunk has moved.
    fn orphans(&self, srv: &Server, ns: &str) -> Res<i64>;
    /// At a router: what $shardedDataDistribution gives.
    fn spread(&self, cx: &mut Cx) -> Res<Vec<u8>>;
    /// At a router: what $listClusterCatalog gives.
    fn catalog(&self, cx: &mut Cx, want: &[u8]) -> Res<Vec<u8>>;
    /// At a router: ends the open transactions of sessions, here and on the shards, which look for them by `pattern`.
    fn end(&self, cx: &mut Cx, which: &dyn Fn(&Key) -> bool, pattern: &[u8]) -> Res<()>;
}
static CLUSTER: OnceLock<&'static dyn Cluster> = OnceLock::new();
pub fn set(c: &'static dyn Cluster) {
    let _ = CLUSTER.set(c);
}
pub(super) fn cluster() -> Res<&'static dyn Cluster> {
    CLUSTER.get().copied().map_or_else(|| err(INTERNAL_ERROR, "this server is in no cluster"), Ok)
}
