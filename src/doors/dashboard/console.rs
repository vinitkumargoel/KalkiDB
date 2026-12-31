//! The page Console: a line of the shell, run for whoever is signed in. The shell itself comes after the doors in the order of the
//! layers, so it is handed to the dashboard when the server starts: src/terminal/shell/console.rs.
use crate::base::err::Res;
use crate::commands::cmd::Server;
use crate::doors::run::Known;
use crate::doors::web_server::Peer;
use std::sync::Arc;

/// What the page sent, and who sent it.
pub struct Line<'a> {
    pub srv: &'a Arc<Server>,
    pub peer: &'a Peer,
    /// None on a server that asks nobody to sign in.
    pub user: Option<&'a Known>,
    /// A BSON document.
    pub body: &'a [u8],
    /// Nobody waits for the answer any more.
    pub gone: &'a dyn Fn() -> bool,
}
pub trait Console: Send + Sync {
    /// Writes the fields of the answer.
    fn run(&self, line: Line, o: &mut Vec<u8>) -> Res<()>;
}
