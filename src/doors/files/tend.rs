//! What files need in the background: blobs that no card names go, and volumes with much that is dead are written anew.
use crate::commands::cmd::Server;
use std::sync::Arc;

/// Begins with it, in a thread of its own. Costs nothing on a server that has no files.
pub fn tend(_srv: &Arc<Server>) {
    // piece 03
}
