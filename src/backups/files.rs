//! Which files of a data directory make up the database. Whoever copies one, by links or from an archive, goes by this. Saved
//! indexes are not among them: they can be built again.
use std::io;
use std::path::{Path, PathBuf};

/// Without this one no server takes a directory for a database.
pub(super) const CATALOG: &str = "catalog";
/// What a member of a replica set knows about it.
pub(super) const MEMBER: &str = "replset";
/// The names of the log's segments.
const SEGMENTS: &str = "list";

pub(super) fn is_segment(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "seg")
}
pub(super) fn is_named(p: &Path, name: &str) -> bool {
    p.file_name().is_some_and(|n| n == name)
}
pub(super) fn belongs(p: &Path) -> bool {
    is_segment(p) || [SEGMENTS, CATALOG, MEMBER].iter().any(|n| is_named(p, n))
}
/// Those of a directory, in the order of their names.
pub(super) fn of(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut v = vec![];
    for f in std::fs::read_dir(dir)? {
        v.push(f?.path());
    }
    v.retain(|p| belongs(p));
    v.sort();
    Ok(v)
}
