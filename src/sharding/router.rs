//! The router of a sharded cluster (--configdb): it keeps no data. Each command goes to the shards that have what it is about,
//! and their answers become one.
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::cmd::{Cx, Run1};
use crate::commands::guard;
use crate::sharding::{across, cluster};
use crate::types::bson::*;
use std::time::Duration;

mod catalog;
mod merge;
mod modify;
mod pipeline;
mod read;
mod rehome;
mod search;
mod send;
mod session;
mod write;
pub use merge::{Merge, chores, let_go};
pub use send::{again, at_first, command, know_shards, pass_on, rule_of, send_all, shard_key};
pub use session::{moment, options, options_of, put_common, resume};
pub use pipeline::other;
pub use write::{Act, write};
use send::R;
use session::keep_options;

const LONG: Duration = Duration::from_secs(24 * 3600);

/// Commands that a router answers by itself.
fn own(name: &str) -> bool {
    matches!(
        name,
        "hello"
            | "isMaster"
            | "ismaster"
            | "ping"
            | "buildInfo"
            | "buildinfo"
            | "getParameter"
            | "setParameter"
            | "connectionStatus"
            | "startSession"
            | "endSessions"
            | "refreshSessions"
            | "killSessions"
            | "killAllSessions"
            | "killAllSessionsByPattern"
            | "whatsmyuri"
            | "getLog"
            | "hostInfo"
            | "getCmdLineOpts"
            | "listCommands"
            | "logout"
            | "saslStart"
            | "saslContinue"
            | "authenticate"
            | "currentOp"
            | "killOp"
            | "serverStatus"
            | "features"
            | "shutdown"
            | "logRotate"
            | "connPoolStats"
            | "killCursors"
            | "getMore"
            | "rotateCertificates"
            | "dropConnections"
            | "bulkWrite"
            | "analyzeShardKey"
            | "configureQueryAnalyzer"
    )
}
pub fn on() -> bool {
    cluster_part::part() == Part::Router
}
/// Runs a command that came to a router.
pub fn run(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"autocommit").is_some() {
        cx.run.heavy()?;
    }
    guard::check(cx)?;
    cx.hears()?;
    across::enter(cx)?;
    let ends = matches!(cx.name, "commitTransaction" | "abortTransaction");
    let r = if ends { across::end(cx, cx.srv.mesh.as_ref().unwrap(), o) } else { go(cx, local, o) };
    if r.is_ok() && get(cx.body, b"autocommit").is_some() {
        across::put_token(o);
    }
    across::leave(cx, matches!(&r, Err(e) if !matches!(e.code, OFFLOAD | LATER)) || cx.failed);
    r
}
fn go(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    if cx.name == "getMore" || cx.name == "bulkWrite" {
        cx.run.heavy()?;
        if cx.name == "bulkWrite" {
            keep_options(cx); // a getMore has its cursor's
        }
        return local(cx, o);
    }
    if own(cx.name) {
        return local(cx, o);
    }
    cx.run.heavy()?;
    keep_options(cx);
    let start = o.len();
    let mut tries = 0;
    loop {
        match far_off(cx, local, o) {
            // the time was chosen here, so any newer one will do as well
            Err(e) if matches!(e.code, crate::base::err::SNAPSHOT_TOO_OLD | SNAPSHOT_UNAVAILABLE) && tries < 20 && moment().is_some() && get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_none() => {
                std::thread::sleep(Duration::from_millis(tries));
                tries += 1;
                o.truncate(start);
                keep_options(cx);
            }
            r => return r,
        }
    }
}
fn far_off(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    let mut r = R { m: cx.srv.mesh.as_ref().unwrap(), cx };
    match r.cx.name {
        "find" => r.find(local, o),
        "count" => r.count(o),
        "distinct" => r.distinct(o),
        "aggregate" => r.aggregate(local, o),
        // the shards give the documents, and the scripts run here
        "mapReduce" | "mapreduce" => local(r.cx, o),
        "insert" | "update" | "delete" => r.write_command(o),
        "findAndModify" | "findandmodify" => r.modify(o),
        "create" => r.create(o),
        "drop" => r.drop(o),
        "dropDatabase" => r.drop_database(),
        "createIndexes" => r.create_indexes(o),
        "dropIndexes" | "deleteIndexes" => r.drop_indexes(o),
        "collMod" => r.everywhere(o, false, |_, _, _| Ok(())),
        "listIndexes" | "dataSize" | "planCacheListFilters" => r.at_seat(o),
        "validate" => r.validate(o),
        "collStats" | "collstats" => r.coll_stats(o),
        "dbStats" | "dbstats" => r.db_stats(o),
        "listCollections" => r.list_collections(o),
        "listDatabases" => r.list_databases(o),
        "convertToCapped" | "cloneCollectionAsCapped" => r.at_seat(o),
        "renameCollection" => r.rename(),
        "explain" => r.explain(o),
        "isdbgrid" => {
            o.i32("isdbgrid", 1);
            o.str("hostname", &crate::commands::admin::host());
            Ok(())
        }
        "flushRouterConfig" => {
            r.m.routes.write().unwrap().clear();
            o.bool("flushed", true);
            Ok(())
        }
        "netstat" => Ok(()),
        "getShardVersion" => r.version(o),
        "replSetGetStatus" => err(0, "replSetGetStatus is not supported through mongos"),
        "replSetGetConfig" | "replSetInitiate" | "replSetReconfig" | "replSetStepDown" | "applyOps" | "top" | "profile" | "fsync" | "fsyncUnlock" | "createBackup" | "compact" | "reIndex" => {
            err(COMMAND_NOT_SUPPORTED, format!("{} is not supported through a router: send it to the shard", r.cx.name))
        }
        n if cluster::theirs(n) || to_config(n) => r.ask_config(o),
        n => err(COMMAND_NOT_FOUND, format!("no such cmd: {n}")),
    }
}
/// Commands about users and settings of the cluster, which the config servers keep.
fn to_config(n: &str) -> bool {
    matches!(
        n,
        "createUser"
            | "updateUser"
            | "dropUser"
            | "dropAllUsersFromDatabase"
            | "grantRolesToUser"
            | "revokeRolesFromUser"
            | "usersInfo"
            | "createRole"
            | "updateRole"
            | "dropRole"
            | "dropAllRolesFromDatabase"
            | "grantRolesToRole"
            | "revokeRolesFromRole"
            | "grantPrivilegesToRole"
            | "revokePrivilegesFromRole"
            | "rolesInfo"
            | "getDefaultRWConcern"
            | "setDefaultRWConcern"
            | "getClusterParameter"
            | "setClusterParameter"
    )
}

/// Commands that only a router knows.
pub fn spec(name: &str) -> Option<crate::commands::cmd::Spec> {
    use crate::commands::cmd::{Need, Spec};
    fn never(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
        err(COMMAND_NOT_FOUND, format!("no such command: '{}'", cx.name))
    }
    if !on() {
        return None;
    }
    let need = match name {
        "isdbgrid" | "netstat" => Need::None,
        "flushRouterConfig" => Need::Cluster("flushRouterConfig"),
        "getShardVersion" => Need::Cluster("getShardVersion"),
        n if cluster::theirs(n) => Need::None, // the config servers check
        _ => return None,
    };
    Some(Spec(never, need, true))
}
