//! What --readOnly lets through: commands that only read. It keeps a careless agent from a change, not one that wants to make it: for that, give
//! it a user who may only read (docs/cli.md).
use crate::types::bson::*;

/// Those that can't change anything, whatever their fields say, except where `reads` looks closer.
const READS: &[&str] = &[
    "aggregate",
    "buildInfo",
    "buildinfo",
    "collStats",
    "connectionStatus",
    "count",
    "currentOp",
    "dataSize",
    "dbHash",
    "dbStats",
    "dbstats",
    "distinct",
    "explain",
    "features",
    "find",
    "getClusterParameter",
    "getCmdLineOpts",
    "getDefaultRWConcern",
    "getLog",
    "getMore",
    "getParameter",
    "getShardMap",
    "hello",
    "hostInfo",
    "isMaster",
    "ismaster",
    "killCursors",
    "listCollections",
    "listCommands",
    "listDatabases",
    "listIndexes",
    "listShards",
    "ping",
    "replSetGetConfig",
    "replSetGetStatus",
    "rolesInfo",
    "serverStatus",
    "top",
    "usersInfo",
    "whatsmyuri",
];
/// The stages that write what they get into a collection.
const WRITE: [&[u8]; 2] = [b"$out", b"$merge"];

/// Does a command only read? Its name is the first field.
pub fn reads(d: &[u8]) -> bool {
    let Some(first) = iter(d).next() else { return true };
    let name = std::str::from_utf8(first.key).unwrap_or("");
    if name == "explain" {
        return first.t == DOC && reads(first.v);
    }
    // (each of the fields of this name, should there be two)
    READS.contains(&name) && iter(d).filter(|e| e.key == b"pipeline").all(|p| !writes(p.v))
}
/// Is there such a stage anywhere in it, also in the pipelines within stages? No other field has a name like these.
fn writes(d: &[u8]) -> bool {
    iter(d).any(|e| WRITE.contains(&e.key) || matches!(e.t, DOC | ARRAY) && writes(e.v))
}
