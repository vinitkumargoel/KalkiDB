//! Commands about the data as a whole and those who use it: which there are and who may send them. Each file of admin/ is one task.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::commands::table::{AtRouter, Command, Need, OnSecondary, row, ENDS_WITH_CLIENT, IN_TXN, NO_DISK, NO_SESSION, QUIET, RAW, BUCKETS, SECRET, STABLE, UNPROFILED, URGENT, UUID, UUID_FIRST, WRITES};
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::rights::On;
use crate::commands::seen;
use crate::commands::state;
use crate::commands::users;
use crate::commands::session;
use crate::storage::store::Coll;
use std::sync::Arc;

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
pub mod guesses;
pub mod refused;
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
use listing::{cluster_catalog, may_list_all, list_collections, list_databases, list_indexes};
use operations::{current_op, idle_docs, kill_op, running};
use signin::{authenticate, connection_status, logout, rotate_certificates, sasl_continue, sasl_start};
use sizes::{coll_stats, db_stats};
use profile::set_profile;

pub const COMMANDS: &[Command] = &[
    row("hello", hello, Need::None).with(NO_SESSION | QUIET | NO_DISK | STABLE | SECRET | UNPROFILED).router(AtRouter::Runs),
    row("isMaster", hello, Need::None).alias(&["ismaster"]).with(NO_SESSION | QUIET | NO_DISK | SECRET | UNPROFILED).router(AtRouter::Runs),
    row("ping", ping, Need::None).options(&[]).with(NO_SESSION | QUIET | NO_DISK | STABLE | UNPROFILED).router(AtRouter::Runs),
    row("refreshSessions", session::refresh, Need::User).options(&[]).with(STABLE).router(AtRouter::Runs),
    row("startSession", start_session, Need::User).router(AtRouter::Runs),
    row("endSessions", session::end, Need::User).options(&[]).with(NO_DISK | STABLE | UNPROFILED).router(AtRouter::Runs),
    row("killSessions", session::end, Need::User).with(URGENT).router(AtRouter::Runs),
    row("killAllSessions", session::end_all, Need::Cluster("killAnySession")).with(URGENT).router(AtRouter::Runs),
    row("killAllSessionsByPattern", session::end_all, Need::Cluster("killAnySession")).with(URGENT).router(AtRouter::Runs),
    row("saslStart", sasl_start, Need::None).options(&["mechanism", "payload", "options", "autoAuthorize"]).with(STABLE | SECRET).router(AtRouter::Runs),
    row("saslContinue", sasl_continue, Need::None).options(&["conversationId", "payload"]).with(STABLE | SECRET).router(AtRouter::Runs),
    row("authenticate", authenticate, Need::None).options(&["mechanism", "user"]).router(AtRouter::Runs),
    row("rotateCertificates", rotate_certificates, Need::Cluster("rotateCertificates")).pooled().options(&["message"]).router(AtRouter::Runs),
    row("logout", logout, Need::Signed).options(&[]).router(AtRouter::Runs),
    row("whatsmyuri", whatsmyuri, Need::Signed).with(UNPROFILED).router(AtRouter::Runs),
    row("connectionStatus", connection_status, Need::None).options(&["showPrivileges"]).with(NO_SESSION).router(AtRouter::Runs),
    row("listDatabases", list_databases, Need::Signed)
        .pooled()
        .options(&["filter", "nameOnly", "authorizedDatabases"])
        .with(STABLE | UNPROFILED)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards),
    row("listCollections", list_collections, Need::Signed)
        .options(&["filter", "nameOnly", "authorizedCollections", "cursor"])
        .with(RAW | BUCKETS | STABLE | UNPROFILED)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards),
    row("listIndexes", list_indexes, Need::Ns("listIndexes"))
        .options(&["cursor", "includeBuildUUIDs", "includeIndexBuildInfo"])
        .with(RAW | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .usage(8),
    row("collStats", coll_stats, Need::Ns("collStats"))
        .alias(&["collstats"])
        .pooled()
        .options(&["scale"])
        .with(RAW | BUCKETS)
        .router(AtRouter::AsksShards)
        .usage(8),
    row("dbStats", db_stats, Need::Db("dbStats"))
        .alias(&["dbstats"])
        .pooled()
        .options(&["scale", "freeStorage"])
        .router(AtRouter::AsksShards),
    row("create", create, Need::Signed)
        .pooled()
        .options(&[
            "capped", "size", "max", "validator", "validationLevel", "validationAction", "indexOptionDefaults", "viewOn", "pipeline",
            "collation", "timeseries", "clusteredIndex", "expireAfterSeconds", "changeStreamPreAndPostImages", "storageEngine", "idIndex",
            "encryptedFields", "temp", "flags",
        ])
        .with(WRITES | IN_TXN | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .usage(7),
    row("drop", drop_coll, Need::Ns("dropCollection"))
        .pooled()
        .options(&["collectionUUID"])
        .with(WRITES | UUID | UUID_FIRST | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards),
    row("dropDatabase", drop_database, Need::Db("dropDatabase")).pooled().options(&[]).with(WRITES | STABLE).secondary(OnSecondary::Refuses).router(AtRouter::AsksShards),
    row("createIndexes", create_indexes, Need::Ns("createIndex"))
        .pooled()
        .options(&["indexes", "commitQuorum", "ignoreUnknownIndexOptions", "collectionUUID"])
        .with(WRITES | IN_TXN | UUID | UUID_FIRST | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .usage(9),
    row("dropIndexes", drop_indexes, Need::Ns("dropIndex"))
        .alias(&["deleteIndexes"])
        .pooled()
        .options(&["index", "collectionUUID"])
        .with(WRITES | UUID | UUID_FIRST | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .usage(9),
    row("collMod", coll_mod, Need::Ns("collMod"))
        .pooled()
        .options(&[
            "index", "validator", "validationLevel", "validationAction", "viewOn", "pipeline", "timeseries", "expireAfterSeconds",
            "changeStreamPreAndPostImages", "timeseriesBucketsMayHaveMixedSchemaData", "cappedSize", "cappedMax", "dryRun", "collectionUUID",
        ])
        .with(WRITES | UUID | UUID_FIRST | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .usage(7),
    row("renameCollection", rename, Need::Signed)
        .pooled()
        .options(&["to", "dropTarget", "stayTemp", "collectionUUID"])
        .with(WRITES | UUID | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards),
    row("validate", crate::commands::upkeep::validate_coll, Need::Ns("validate"))
        .pooled()
        .with(ENDS_WITH_CLIENT)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards),
    row("setIndexCommitQuorum", set_quorum, Need::Ns("createIndex")).pooled().options(&["indexNames", "commitQuorum"]).with(WRITES).secondary(OnSecondary::Refuses),
    row("compact", compact, Need::Ns("compact")).pooled().options(&["force", "freeSpaceTargetMB", "dryRun"]).usage(7),
    row("fsync", fsync, Need::Cluster("fsync")).pooled().options(&["lock", "fsyncLockAcquisitionTimeoutMillis", "forBackup"]),
    row("fsyncUnlock", fsync_unlock, Need::Cluster("unlock")),
    row("profile", set_profile, Need::Signed).pooled().options(&["slowms", "sampleRate", "filter"]).with(UNPROFILED),
    row("currentOp", current_op, Need::Signed).pooled().with(URGENT | UNPROFILED).router(AtRouter::Runs),
    row("killOp", kill_op, Need::Signed).with(URGENT | UNPROFILED).router(AtRouter::Runs),
];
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
        "$listLocalSessions" | "$listSessions" => {
            if cx.srv.auth && cx.sess.users.is_empty() {
                return err(UNAUTHORIZED, "There is no user authenticated");
            }
            o = seen::list_sessions(cx, e.v);
        }
        "$queryStats" => o = seen::list_queries(e.v),
        "$shardedDataDistribution" => {
            cx.need(On::Cluster, "shardedDataDistribution")?;
            o = super::cluster::cluster()?.spread(cx)?;
        }
        "$listClusterCatalog" if cluster_part::part() == Part::Router => {
            may_list_all(cx)?;
            o = super::cluster::cluster()?.catalog(cx, e.v)?;
        }
        "$listClusterCatalog" => cluster_catalog(cx, e.v, &mut o)?,
        "$listCatalog" => {
            // not with the catalog in hand: a rename holds its collection while it waits for the catalog
            let all: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().cloned().collect();
            all.iter().for_each(|c| catalog_doc(c, None, &mut o));
        }
        _ => {}
    }
    Ok(o)
}
