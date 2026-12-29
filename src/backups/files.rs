//! Which files of a data directory make up the database.
use std::path::Path;

/// The files of a data directory that make up the database. Saved indexes can be built again.
pub(super) fn part_of_it(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "seg") || p.file_name().is_some_and(|n| matches!(n.to_str(), Some("list" | "catalog" | "replset")))
}
