//! What an administrator sets for the whole server: index filters, query settings, cluster parameters, the usual read and
//! write concern and the block on writes.
//! All but the index filters are kept in the config database.
use crate::base::clock::now_ms;
use crate::base::cluster_part::part;
use crate::base::lock::Mutex;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::commands::table::{AtRouter, Command, Need, OnSecondary, row, BUCKETS, PEOPLE, RAW, WRITES};
use crate::base::err::*;
use crate::engine::exec;
use crate::base::own::Part;
use crate::commands::rights::On;
use crate::base::waits;
use crate::commands::session::{CUSTOM, Concern, IMPLICIT, W};
use crate::storage::store::Db;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering::*};
use std::sync::{Arc, RwLock};
use std::time::Duration;
mod concerns;
mod filters;
mod parameters;
mod settings;
mod system;
#[cfg(feature = "embed")]
pub use concerns::no_waiting;
pub use concerns::{concerns, has_read_default, has_write_default, read_default};
pub use filters::{OfServer, projection, query_shape, shape_of};
pub use settings::{Setting, count_settings, list_settings, settings_for};
pub use system::{keep, one, rows};
use concerns::{CONCERNS_ID, Concerns, SETTINGS_OF_ALL, get_concerns, level, put_concerns, set_concerns};
use filters::{Filter, clear_filters, clear_plans, list_filters, set_filter};
use parameters::{CLUSTER_TABLE, cluster_value, get_parameter, put_parameter, set_parameter};
use settings::{Settings, of_a_set, put_settings, remove_settings, set_settings};

pub const COMMANDS: &[Command] = &[
    row("planCacheClear", clear_plans, Need::Ns("planCacheWrite")).options(&["query", "sort", "projection", "collation"]).with(RAW | BUCKETS).secondary(OnSecondary::IfAsked).usage(8),
    row("planCacheSetFilter", set_filter, Need::Ns("planCacheIndexFilter")).secondary(OnSecondary::IfAsked),
    row("planCacheListFilters", list_filters, Need::Ns("planCacheIndexFilter")).secondary(OnSecondary::IfAsked).router(AtRouter::AsksShards),
    row("planCacheClearFilters", clear_filters, Need::Ns("planCacheIndexFilter")).secondary(OnSecondary::IfAsked),
    row("setQuerySettings", set_settings, Need::Cluster("querySettings")).pooled().options(&["settings"]).with(WRITES).secondary(OnSecondary::Refuses),
    row("removeQuerySettings", remove_settings, Need::Cluster("querySettings")).pooled().options(&[]).with(WRITES).secondary(OnSecondary::Refuses),
    row("getClusterParameter", get_parameter, Need::Cluster("getClusterParameter")).router(AtRouter::AsksConfig),
    row("setClusterParameter", set_parameter, Need::Cluster("setClusterParameter")).pooled().with(WRITES).secondary(OnSecondary::Refuses).router(AtRouter::AsksConfig),
    row("setUserWriteBlockMode", block_writes, Need::Cluster("setUserWriteBlockMode")).pooled().options(&["global", "reason"]).with(WRITES).secondary(OnSecondary::Refuses),
    row("getDefaultRWConcern", get_concerns, Need::Cluster("getDefaultRWConcern")).options(&["inMemory"]).router(AtRouter::AsksConfig),
    row("setDefaultRWConcern", set_concerns, Need::Cluster("setDefaultRWConcern"))
        .pooled()
        .options(&["defaultReadConcern", "defaultWriteConcern"])
        .with(WRITES)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksConfig),
];
/// These settings, for one database.
#[derive(Default)]
struct Own {
    /// Which of them are in use. A command that finds none set has nothing more to look at.
    in_use: AtomicU8,
    /// By the ids of the collections.
    filters: RwLock<BTreeMap<u32, Vec<Filter>>>,
    concerns: RwLock<Concerns>,
    settings: RwLock<Settings>,
    cluster: RwLock<BTreeMap<&'static str, Vec<u8>>>,
    /// Why writes are blocked, while they are.
    blocked: RwLock<String>,
    /// Held while one of the documents in the config database and its copy here change.
    change: Mutex<()>,
}
static OWN: Part<Own> = Part::new();
fn own() -> &'static Own {
    OWN.here()
}
const FILTERS: u8 = 1;
const SETTINGS: u8 = 2;
const LIMIT: u8 = 4;
const BLOCK: u8 = 8;
/// Writes wait for fsyncUnlock.
const HELD: u8 = 16;
const READ: u8 = 32;
const WRITE: u8 = 64;

fn in_use(what: u8) -> bool {
    own().in_use.load(SeqCst) & what != 0
}
fn set_use(what: u8, on: bool) {
    if on { own().in_use.fetch_or(what, SeqCst) } else { own().in_use.fetch_and(!what, SeqCst) };
}

/// While fsync holds the lock.
pub fn hold(on: bool) {
    set_use(HELD, on);
}

/// A change of users or roles that names no concern waits for a majority, whatever the set's default is, as in MongoDB: who was told that a user
/// or a key is gone must not see it come back with the next primary. But not for ever, as the members may be away.
fn people_surely(cx: &mut Cx) {
    const LONGEST: i64 = 15_000;
    if !cx.command.has(PEOPLE) || cx.write.concern.as_ref().is_some_and(|c| c.from != IMPLICIT) || !cx.srv.repl.as_ref().is_some_and(|r| r.several()) {
        return;
    }
    let usual = own().concerns.read().unwrap().write.clone().or_else(|| cx.srv.repl.as_ref().map(|r| r.usual()));
    if usual.is_some_and(|u| !u.majority()) {
        cx.write.concern = Some(Concern { w: W::Mode("majority".into()), j: false, most: LONGEST, from: IMPLICIT });
    }
}
/// What there is to do before a command runs.
pub fn start(cx: &mut Cx) -> Res<()> {
    let r = begin(cx);
    people_surely(cx);
    r
}
fn begin(cx: &mut Cx) -> Res<()> {
    if !in_use(!(FILTERS | READ)) {
        return Ok(());
    }
    if in_use(HELD | WRITE) && cx.writes() {
        if in_use(HELD) {
            waits::sleeps(waits::Why::Fsync);
            return Err(cx.later(Duration::from_secs(1 << 30)).unwrap_or(Err { code: TIMEOUT, msg: "operation exceeded time limit".into(), extra: vec![] }));
        }
        let inside = get(cx.body, b"autocommit").is_some() && !cx.command.ends_txn();
        if !inside && cx.write.concern.as_ref().is_none_or(|c| c.from == IMPLICIT) {
            let usual = own().concerns.read().unwrap().write.clone();
            cx.write.concern = match (usual, cx.write.concern.take()) {
                (Some(d), Some(c)) if c.j || c.most != 0 => Some(Concern { w: d.w, from: CUSTOM, ..c }),
                (d, c) => d.or(c),
            };
        }
    }
    if in_use(LIMIT) && get(cx.body, b"maxTimeMS").is_none() && matches!(cx.name, "find" | "aggregate" | "count" | "distinct" | "dbHash") && cx.srv.auth && !cx.may(&On::Cluster, "bypassDefaultMaxTimeMS") {
        if !cx.writes() {
            exec::limit(&mut cx.run, own().cluster.read().unwrap().get("defaultMaxTimeMS").map_or(0, |d| opt_int(d, "readOperations", 0)));
        }
    }
    if in_use(BLOCK) && !(cx.srv.auth && cx.may(&On::Cluster, "bypassWriteBlockingMode")) {
        let at = match cx.name {
            "update" | "delete" | "findAndModify" => format!("Plan executor error during {} :: caused by :: ", cx.name),
            "aggregate" => format!("Executor error during aggregate command on namespace: {}.{} :: caused by :: ", cx.db, cx.arg.as_str().unwrap_or("")),
            _ => String::new(),
        };
        cx.run.writes.blocked = Some(format!("{at}User writes blocked, reason: {}", own().blocked.read().unwrap()).into());
        structure(cx)?;
    }
    if in_use(SETTINGS) && matches!(cx.name, "find" | "aggregate" | "distinct") {
        let set = settings_for(cx.name, cx.body, cx.db);
        if set.as_ref().is_some_and(|s| s.reject) {
            return err(QUERY_REJECTED_BY_SETTINGS, "Query rejected by admin query settings");
        }
        cx.run.settings = set.map(|s| s as _);
    }
    Ok(())
}

// Kept in the config database

const PARAMETERS: &str = "config.clusterParameters";
const SECTIONS: &str = "config.user_writes_critical_sections";

/// Reads what an earlier run of the server kept.
pub fn load(db: &Db) -> Res<()> {
    let one = |ns: &str, id: &str| one(db, ns, id);
    for p in CLUSTER_TABLE.lines() {
        let name = p.split(' ').next().unwrap();
        if let Some(d) = one(PARAMETERS, name)?
            && cluster_value(p, Some(&d)).is_ok()
        {
            put_parameter(name, d);
        }
    }
    let all: Vec<Setting> = one(PARAMETERS, "querySettings")?.iter().flat_map(|d| get(d, b"settingsArray")).flat_map(|a| a.items().filter_map(|e| Setting::read(e.v)).collect::<Vec<_>>()).collect();
    put_settings(all.into_iter().map(|s| (s.hash.clone(), Arc::new(s))).collect());
    // the primary may have lifted it since this ran before
    match one(SECTIONS, "")?.filter(|d| opt_bool(d, "blockUserWrites", false)) {
        Some(d) => {
            *own().blocked.write().unwrap() = opt_str(&d, "blockUserWritesReason").unwrap_or(REASONS[0]).into();
            set_use(BLOCK, true);
        }
        None => set_use(BLOCK, false),
    }
    // looked at even if nothing is kept: a rollback may have taken it away
    let mut c = Concerns { seen: now_ms(), ..Default::default() };
    if let Some(d) = one(SETTINGS_OF_ALL, CONCERNS_ID)? {
        c.read = opt_str(opt_doc(&d, "defaultReadConcern"), "level").and_then(level);
        c.write = get(&d, b"defaultWriteConcern").and_then(|w| Concern::parse(&w, "setDefaultRWConcern").ok()).map(|w| Concern { from: CUSTOM, ..w });
        c.at = get(&d, b"updateOpTime").filter(|e| e.t == TS).map(|e| rd64(e.v));
        c.wall = get(&d, b"updateWallClockTime").and_then(|e| e.v.try_into().ok()).map_or(0, i64::from_le_bytes);
    }
    put_concerns(c);
    Ok(())
}

// The block on writes

const REASONS: [&str; 3] = ["Unspecified", "ClusterToClusterMigrationInProgress", "DiskUseThresholdExceeded"];
/// Are the writes of users to this collection blocked?
pub fn blocked(ns: &str) -> bool {
    in_use(BLOCK) && !ns.split('.').next().is_some_and(crate::storage::store::internal_db)
}
/// Refuses commands that would change a collection as a whole. Writes to documents are refused where they happen.
fn structure(cx: &Cx) -> Res<()> {
    let db = &cx.srv.db;
    let name = cx.arg.as_str().unwrap_or("");
    let mut ns = format!("{}.{name}", cx.db);
    let refuse = match cx.name {
        "create" => db.coll(&ns)?.is_none(),
        "createIndexes" => match db.coll(&ns)? {
            None => true,
            Some(c) => {
                let d = c.look()?;
                cx.docs("indexes")?.0.any(|s| opt_str(s, "name").is_some_and(|n| n != "_id_" && !d.ready().any(|i| i.def.name == n)))
            }
        },
        "drop" | "dropIndexes" | "collMod" | "convertToCapped" | "reIndex" => db.coll(&ns)?.is_some(),
        "cloneCollectionAsCapped" => true,
        "renameCollection" => {
            ns = name.into();
            db.coll(&ns)?.is_some()
        }
        "dropDatabase" => db.catalog()?.colls.keys().any(|k| k.starts_with(&ns)),
        _ => false,
    };
    if refuse { cx.run.free(&ns) } else { Ok(()) }
}
fn block_writes(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("global", "b!"), ("reason", "s")])?;
    let on = opt_bool(cx.body, "global", false);
    let reason = opt_str(cx.body, "reason").unwrap_or(REASONS[0]);
    if !REASONS.contains(&reason) {
        return bad(format!("Enumeration value '{reason}' for field 'setUserWriteBlockMode.reason' is not a valid value."));
    }
    of_a_set(cx, "cannot be run on standalones")?;
    if on && part() == crate::base::cluster_part::Part::Shard {
        // writes come from the routers in the name of the cluster, so it would stop nobody
        return err(ILLEGAL_OPERATION, "setUserWriteBlockMode cannot be run on shardsvrs: it would not stop the writes that come through routers");
    }
    let _one = own().change.lock().unwrap();
    let now = in_use(BLOCK).then(|| own().blocked.read().unwrap().clone());
    if let Some(now) = now.as_ref().filter(|n| *n != reason) {
        let what = if on { "acquire user writes critical section with different options than" } else { "release user writes critical section with different reason than" };
        return err(ILLEGAL_OPERATION, format!("Cannot {what} the already existing one. reason: {reason}, current: {now}"));
    }
    if on == now.is_some() {
        return Ok(());
    }
    let mut o = vec![];
    let d = o.begin();
    o.str("_id", "");
    o.bool("blockNewUserShardedDDL", false);
    o.bool("blockUserWrites", true);
    o.str("blockUserWritesReason", reason);
    o.end(d);
    keep(&cx.srv.db, SECTIONS, "", on.then_some(&o[..]))?;
    *own().blocked.write().unwrap() = reason.into();
    set_use(BLOCK, on);
    Ok(())
}
