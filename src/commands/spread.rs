//! Commands that bring documents of one collection into another one say so before they do it. Whoever keeps something from being read in the one,
//! as the door for agents does, sees to it that the other doesn't give it away.
use crate::base::err::*;
use crate::commands::cmd::Server;
use std::sync::OnceLock;

pub struct Keeper {
    /// Documents of these collections are about to come to another one. The last says whether they come as they are, from a single one.
    pub copied: fn(&Server, &[(String, String)], (&str, &str), bool) -> Res<()>,
    /// A pipeline of this database and collection is about to store what it read.
    pub stored: fn(&Server, &str, Option<&str>, &[u8]) -> Res<()>,
}
/// Set once, before the first command.
static KEEPER: OnceLock<Keeper> = OnceLock::new();

pub fn set_keeper(k: Keeper) {
    _ = KEEPER.set(k);
}
pub fn copied(srv: &Server, from: &[(String, String)], to: (&str, &str), same: bool) -> Res<()> {
    KEEPER.get().map_or(Ok(()), |k| (k.copied)(srv, from, to, same))
}
pub fn stored(srv: &Server, db: &str, coll: Option<&str>, pipeline: &[u8]) -> Res<()> {
    KEEPER.get().map_or(Ok(()), |k| (k.stored)(srv, db, coll, pipeline))
}
