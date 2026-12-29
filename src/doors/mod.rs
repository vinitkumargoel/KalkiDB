pub mod agents;
pub mod apps;
pub mod changes;
pub mod data_api;
pub mod http;
pub mod mcp;
pub mod tools;
pub mod web;
use crate::commands::table::{Command, Need, row, ADMIN};

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[
    row("manageApiKeys", apps::command, Need::Signed).pooled().with(ADMIN),
];
