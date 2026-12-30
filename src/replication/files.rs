//! The content of files on the members of a replica set. The log brings the cards to all members, but not what they name: the blobs are
//! fetched from a member that has them.
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::storage::blobs::Id;
use std::sync::Arc;

/// Sees to it that a majority of the members has these blobs on disk, before a card that names them is written.
pub fn spread(_srv: &Arc<Server>, _ids: &[Id]) -> Res<()> {
    // piece 12
    Ok(())
}
/// Gets a blob that this member doesn't have yet from another one. False: nobody has it.
pub fn fetch(_srv: &Arc<Server>, _id: &Id) -> bool {
    // piece 12
    false
}
