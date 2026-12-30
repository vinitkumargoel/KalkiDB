//! What people and programs use beside MongoDB's protocol: the dashboard, the HTTP API and the door for agents. Each is a service of the
//! same small web server and runs ordinary commands as the user who has signed in or whose key was shown.
pub mod agents;
pub mod dashboard;
pub mod http;
mod keys;
mod limits;
mod run;
pub mod web_server;

use crate::commands::table::{ADMIN, Command, Need, row};

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[row("manageApiKeys", http::apps::command, Need::Signed).pooled().with(ADMIN)];
