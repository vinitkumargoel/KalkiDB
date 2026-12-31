//! Backups. There are two commands that make them, and both begin with the same copy of the database (`snapshot`):
//!
//! - `createBackup` leaves it in a directory (`backup`).
//! - `--backupTo` keeps an archive elsewhere up to date (`keeper`): full backups (`full`), and the changes between them (`changes`),
//!   written by one member of a replica set at a time (`writer`), after the stored files that they name (`volumes`). `archive` says what is there, and `vault` how it is written.
//!
//! `restoreBackup` copies databases out of either into the running server, under new names (`online`).
//!
//! `kalkidb backup` looks at an archive (`tool`, `common`). `kalkidb restore` makes a data directory out of either (`restore`,
//! and `content` for what is in files).
use crate::commands::table::{ADMIN, Command, Need, OnSecondary, row};

mod archive;
mod backup;
mod changes;
mod cluster;
#[cfg(not(feature = "embed"))]
mod common;
mod content;
mod files;
mod forward;
mod from_archive;
mod from_copies;
mod full;
pub mod keeper;
mod moment;
pub mod online;
pub mod restore;
mod snapshot;
#[cfg(not(feature = "embed"))]
pub mod tool;
pub mod vault;
mod volumes;
mod writer;

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[
    row("createBackup", backup::create, Need::Cluster("fsync")).pooled().options(&["backupDir"]).with(ADMIN),
    row("restoreBackup", online::restore, Need::Cluster("applyOps")).pooled().options(&["backupDir", "before", "database", "collection", "suffix"]).with(ADMIN).secondary(OnSecondary::Refuses),
    row("restoreStatus", online::status, Need::Cluster("serverStatus")).pooled().options(&["moments"]).with(ADMIN),
];
