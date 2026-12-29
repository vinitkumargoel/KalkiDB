//! Commands about the data as a whole and those who use it: which there are and who may send them. Each file of admin/ is one task.
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Need, Spec};
use crate::base::err::*;
use crate::commands::rights::On;
use crate::commands::seen;
use crate::commands::state;
use crate::commands::users;
use crate::storage::store::Coll;
use std::sync::Arc;
use crate::{replication::member, replication::pull, replication::repl, commands::session};

/// The MongoDB release whose behaviour clients may expect.
pub const VERSION: &str = "9.0.9";
/// Its feature compatibility version, and the number before the point.
pub const FCV: &str = "9.0";
pub const FCV_MAJOR: i32 = 9;

mod collections;
mod collmod;
mod disk;
mod hello;
mod index_rules;
mod indexes;
mod listing;
mod operations;
pub(super) mod profile;
mod signin;
mod sizes;
mod views;
pub use profile::{profile, profile_bulk, profile_part, record};
pub use collections::may_rename;
pub use listing::{catalog_doc, colls, sees_own};
pub use signin::put_users;
pub use sizes::{log_stats, scale, stats_of, view_stats};
use collections::{create, drop_coll, drop_database, rename};
use collmod::coll_mod;
use disk::{compact, fsync, fsync_unlock};
use hello::{hello, ping, start_session, whatsmyuri};
use indexes::{create_indexes, drop_indexes, set_quorum};
use listing::{cluster_catalog, list_collections, list_databases, list_indexes};
use operations::{current_op, idle_docs, kill_op, running};
use signin::{authenticate, connection_status, logout, rotate_certificates, sasl_continue, sasl_start};
use sizes::{coll_stats, db_stats};
use profile::set_profile;

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "hello" | "isMaster" | "ismaster" => Spec(hello, None, false),
        "ping" => Spec(ping, None, false),
        "refreshSessions" => Spec(session::refresh, Signed, false),
        "startSession" => Spec(start_session, Signed, false),
        "endSessions" | "killSessions" => Spec(session::end, Signed, false),
        "killAllSessions" | "killAllSessionsByPattern" => Spec(session::end_all, Cluster("killAnySession"), false),
        "saslStart" => Spec(sasl_start, None, false),
        "saslContinue" => Spec(sasl_continue, None, false),
        "authenticate" => Spec(authenticate, None, false),
        "rotateCertificates" => Spec(rotate_certificates, Cluster("rotateCertificates"), true),
        "logout" => Spec(logout, Signed, false),
        "whatsmyuri" => Spec(whatsmyuri, Signed, false),
        "connectionStatus" => Spec(connection_status, None, false),
        "replSetGetStatus" => Spec(repl::status, Cluster("replSetGetStatus"), false),
        "replSetInitiate" => Spec(repl::initiate, Cluster("replSetConfigure"), true),
        "replSetReconfig" => Spec(repl::reconfig, Cluster("replSetConfigure"), true),
        "replSetGetConfig" => Spec(repl::get_config, Cluster("replSetGetConfig"), false),
        "replSetStepDown" => Spec(repl::stepdown, Cluster("replSetStateChange"), true),
        "replSetStepUp" => Spec(repl::stepup, Cluster("replSetStateChange"), true),
        "replSetFreeze" => Spec(repl::freeze, Cluster("replSetStateChange"), false),
        "replSetMaintenance" => Spec(repl::maintenance, Cluster("replSetStateChange"), false),
        "replSetSyncFrom" => Spec(repl::sync_from, Cluster("replSetStateChange"), false),
        "replSetAbortPrimaryCatchUp" => Spec(repl::abort_catch_up, Cluster("replSetStateChange"), false),
        "replSetResizeOplog" => Spec(repl::resize_oplog, Cluster("replSetResizeOplog"), false),
        "replSetGetRBID" => Spec(repl::rollback_id, Cluster("internal"), false),
        "replSetHeartbeat" => Spec(member::heartbeat, Cluster("internal"), false),
        "replSetRequestVotes" => Spec(member::request_votes, Cluster("internal"), false),
        "replSetUpdatePosition" => Spec(member::update_position, Cluster("internal"), false),
        "_pullRecords" => Spec(pull::pull, Cluster("internal"), false),
        "_commonRecord" => Spec(pull::common, Cluster("internal"), true),
        "_copyData" => Spec(pull::copy, Cluster("internal"), true),
        "appendOplogNote" => Spec(repl::note, Cluster("appendOplogNote"), true),
        "_isSelf" => Spec(repl::is_self, None, false),
        "listDatabases" => Spec(list_databases, Signed, true),
        "listCollections" => Spec(list_collections, Signed, false),
        "listIndexes" => Spec(list_indexes, Ns("listIndexes"), false),
        "collStats" | "collstats" => Spec(coll_stats, Ns("collStats"), true),
        "dbStats" | "dbstats" => Spec(db_stats, Db("dbStats"), true),
        "create" => Spec(create, Signed, true),
        "drop" => Spec(drop_coll, Ns("dropCollection"), true),
        "dropDatabase" => Spec(drop_database, Db("dropDatabase"), true),
        "createIndexes" => Spec(create_indexes, Ns("createIndex"), true),
        "dropIndexes" | "deleteIndexes" => Spec(drop_indexes, Ns("dropIndex"), true),
        "collMod" => Spec(coll_mod, Ns("collMod"), true),
        "renameCollection" => Spec(rename, Signed, true),
        "validate" => Spec(crate::commands::upkeep::validate_coll, Ns("validate"), true),
        "setIndexCommitQuorum" => Spec(set_quorum, Ns("createIndex"), true),
        "compact" => Spec(compact, Ns("compact"), true),
        "fsync" => Spec(fsync, Cluster("fsync"), true),
        "manageApiKeys" => Spec(crate::doors::apps::command, Signed, true),
        "createBackup" => Spec(crate::backups::backup::create, Cluster("fsync"), true),
        "fsyncUnlock" => Spec(fsync_unlock, Cluster("unlock"), false),
        "profile" => Spec(set_profile, Signed, true),
        "currentOp" => Spec(current_op, Signed, true),
        "killOp" => Spec(kill_op, Signed, false),
        _ => return Option::None,
    })
}
/// The documents of $querySettings, $currentOp, $listSessions, $listLocalSessions, $queryStats, $listClusterCatalog and $listCatalog.
pub fn source(cx: &mut Cx, name: &str, e: &El) -> Res<Vec<u8>> {
    let mut o = vec![];
    match name {
        "$querySettings" => state::list_settings(opt_bool(e.v, "showDebugQueryShape", false), &mut o),
        "$currentOp" => {
            let all = opt_bool(e.v, "allUsers", false);
            if all || cx.srv.auth && cx.sess.users.is_empty() && !users::nobody(cx) {
                cx.need(On::Cluster, "inprog")?;
            }
            if crate::base::work::movable() {
                return err(OFFLOAD, ""); // only what runs in the pool is listed, and this is to be
            }
            running(cx, all, opt_bool(e.v, "idleConnections", false)).iter().for_each(|d| o.extend_from_slice(d));
            if opt_bool(e.v, "idleSessions", true) {
                idle_docs(cx, all, &cx.srv.host(), &mut o);
            }
            if opt_bool(e.v, "idleCursors", false) {
                let me = cx.srv.host();
                for (id, c) in cx.srv.cursors.lock().unwrap().iter().filter(|(_, c)| all || !cx.srv.auth || c.owner == cx.sess.users) {
                    o.extend_from_slice(&c.idle(*id, &me));
                }
            }
        }
        "$listLocalSessions" | "$listSessions" => o = seen::list_sessions(cx, e.v),
        "$queryStats" => o = seen::list_queries(e.v),
        "$listClusterCatalog" => cluster_catalog(cx, e.v, &mut o)?,
        "$listCatalog" => {
            // not with the catalog in hand: a rename holds its collection while it waits for the catalog
            let all: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().cloned().collect();
            all.iter().for_each(|c| catalog_doc(c, &mut o));
        }
        _ => {}
    }
    Ok(o)
}
