pub mod across;
pub mod afar;
pub mod analyze;
pub mod balance;
pub mod cluster;
pub mod flow;
pub mod mesh;
pub mod moving;
pub mod permit;
pub mod prepare;
pub mod route;
pub mod router;
pub mod shard;

/// What the start does before anything runs a command.
#[cfg(test)]
pub fn bring_for_tests() {
    crate::commands::table::bring(&[crate::replication::COMMANDS, crate::backups::COMMANDS, analyze::COMMANDS, cluster::COMMANDS, shard::COMMANDS, router::COMMANDS]);
}
