pub mod archive;
pub mod backup;
pub mod restore;
pub mod vault;
use crate::commands::table::{Command, Need, row, ADMIN};

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[
    row("createBackup", backup::create, Need::Cluster("fsync")).pooled().options(&["backupDir"]).with(ADMIN),
];
