//! What this process is in a sharded cluster, for those further down that behave differently there.
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// What this process is in its cluster.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    None,
    Router,
    Shard,
    Config,
}
/// The collection in which a shard keeps who it is and where the config servers are.
pub const IDENTITY: &str = "config.shardIdentity";
/// The process is one of these for all its life: the start sets it, before any database is open.
static PART: AtomicU8 = AtomicU8::new(0);
pub fn part() -> Part {
    [Part::None, Part::Router, Part::Shard, Part::Config][PART.load(Relaxed) as usize]
}
pub fn be(p: Part) {
    PART.store(p as u8, Relaxed);
}
