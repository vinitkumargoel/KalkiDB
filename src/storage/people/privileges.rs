//! What a role allows: which actions on what, and the document that says so.
use crate::base::err::*;
use crate::types::bson::*;

/// Every action a privilege can name, in the order MongoDB lists them.
pub const ACTIONS: &[&str] = &[
    "addShard",
    "advanceClusterTime",
    "listClusterCatalog",
    "allCollectionStats",
    "analyze",
    "analyzeShardKey",
    "appendOplogNote",
    "applicationMessage",
    "auditConfigure",
    "auditLogRotate",
    "authCheck",
    "authenticate",
    "authSchemaUpgrade",
    "bypassDefaultMaxTimeMS",
    "bypassDocumentValidation",
    "bypassWriteBlockingMode",
    "bypassReplicaSetWritesBlocking",
    "changeCustomData",
    "changePassword",
    "changeOwnPassword",
    "changeOwnCustomData",
    "changeStream",
    "checkFreeMonitoringStatus",
    "checkMetadataConsistency",
    "cleanupOrphaned",
    "clearJumboFlag",
    "cleanupStructuredEncryptionData",
    "closeAllDatabases",
    "collMod",
    "collStats",
    "compact",
    "compactStructuredEncryptionData",
    "configureQueryAnalyzer",
    "connPoolStats",
    "connPoolSync",
    "convertToCapped",
    "cpuProfiler",
    "createCollection",
    "createDatabase",
    "createIndex",
    "createRole",
    "createSearchIndexes",
    "createUser",
    "dbCheck",
    "dbHash",
    "dbStats",
    "dropAllRolesFromDatabase",
    "dropAllUsersFromDatabase",
    "dropCollection",
    "dropConnections",
    "dropDatabase",
    "dropIndex",
    "dropRole",
    "dropSearchIndex",
    "dropUser",
    "emptycapped",
    "enableProfiler",
    "enableSharding",
    "eseRotateActiveKEK",
    "exportCollection",
    "find",
    "flushRouterConfig",
    "forceUUID",
    "fsync",
    "fsyncUnlock",
    "getClusterParameter",
    "getCmdLineOpts",
    "getCompleteCollStats",
    "getCompleteReplSetStatus",
    "getCompleteServerStatus",
    "getDatabaseVersion",
    "getDefaultRWConcern",
    "getESECMKIdentifierListStatus",
    "getESERotateActiveKEKStatus",
    "getLog",
    "getParameter",
    "getShardMap",
    "getShardVersion",
    "getTransitionToDedicatedConfigServerStatus",
    "getUnfilteredMetrics",
    "grantRole",
    "grantPrivilegesToRole",
    "grantRolesToRole",
    "grantRolesToUser",
    "hostInfo",
    "impersonate",
    "importCollection",
    "indexStats",
    "inprog",
    "insert",
    "internal",
    "invalidateUserCache",
    "issueDirectShardOperations",
    "killAnyCursor",
    "killAnySession",
    "killCursors",
    "killop",
    "listCachedAndActiveUsers",
    "listCollections",
    "listCursors",
    "listDatabases",
    "listExtensions",
    "listIndexes",
    "listSampledQueries",
    "listSearchIndexes",
    "listSessions",
    "listShards",
    "logRotate",
    "updateSearchIndex",
    "manageMetricsFiltering",
    "moveChunk",
    "moveCollection",
    "netstat",
    "oidcListKeys",
    "oidcRefreshKeys",
    "oidReset",
    "planCacheIndexFilter",
    "planCacheRead",
    "planCacheWrite",
    "querySettings",
    "queryStatsRead",
    "queryStatsReadTransformed",
    "performRawDataOperations",
    "blockReplicaSetWrites",
    "readBackupFile",
    "refineCollectionShardKey",
    "reIndex",
    "releaseMemoryAnyCursor",
    "remove",
    "removeShard",
    "renameCollection",
    "renameCollectionSameDB",
    "repairDatabase",
    "replSetConfigure",
    "replSetGetConfig",
    "replSetGetStatus",
    "replSetHeartbeat",
    "replSetReconfig",
    "replSetResizeOplog",
    "replSetStateChange",
    "reshardCollection",
    "resync",
    "revokeRole",
    "revokePrivilegesFromRole",
    "revokeRolesFromRole",
    "revokeRolesFromUser",
    "rewriteCollection",
    "rotateCertificates",
    "runAsLessPrivilegedUser",
    "serverStatus",
    "setAuthenticationRestriction",
    "setClusterParameter",
    "setDefaultRWConcern",
    "setFeatureCompatibilityVersion",
    "setFreeMonitoring",
    "setParameter",
    "setUserWriteBlockMode",
    "shardCollection",
    "shardDrainingStatus",
    "shardedDataDistribution",
    "shardingState",
    "shutdown",
    "splitChunk",
    "splitVector",
    "storageDetails",
    "top",
    "touch",
    "trafficRecord",
    "transitionFromDedicatedConfigServer",
    "transitionToDedicatedConfigServer",
    "unlock",
    "unshardCollection",
    "useTenant",
    "useUUID",
    "update",
    "updateESECMKIdentifierList",
    "updateRole",
    "updateUser",
    "validate",
    "viewRole",
    "viewUser",
    "applyOps",
    "containerInsert",
    "containerDelete",
    "containerUpdate",
    "anyAction",
];
/// A set of actions.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Acts([u64; 3]);
const _: () = assert!(ACTIONS.len() <= 64 * 3);
impl Acts {
    const fn at(i: usize) -> Acts {
        let mut a = [0; 3];
        a[i / 64] = 1 << (i % 64);
        Acts(a)
    }
    pub fn add(&mut self, o: Acts) {
        self.0.iter_mut().zip(o.0).for_each(|(a, b)| *a |= b);
    }
    pub fn without(self, o: Acts) -> Acts {
        Acts(std::array::from_fn(|i| self.0[i] & !o.0[i]))
    }
    pub fn has(self, o: Acts) -> bool {
        self.0.iter().zip(o.0).all(|(a, b)| a & b == b)
    }
    pub fn is_empty(self) -> bool {
        self.0 == [0; 3]
    }
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        ACTIONS.iter().enumerate().filter(move |(i, _)| self.has(Acts::at(*i))).map(|(_, a)| *a)
    }
}
const fn place(name: &str) -> usize {
    let (n, mut i) = (name.as_bytes(), 0);
    while i < ACTIONS.len() {
        let (a, mut j) = (ACTIONS[i].as_bytes(), 0);
        while j < n.len() && a.len() == n.len() && a[j] == n[j] {
            j += 1;
        }
        if j == n.len() && a.len() == n.len() {
            return i;
        }
        i += 1;
    }
    panic!("no such action")
}
pub const ANY: Acts = Acts::at(place("anyAction"));

pub fn action(name: &str) -> Option<Acts> {
    // these are asked for with every read and write
    const FIND: Acts = Acts::at(place("find"));
    const INSERT: Acts = Acts::at(place("insert"));
    const UPDATE: Acts = Acts::at(place("update"));
    match name {
        "find" => Some(FIND),
        "insert" => Some(INSERT),
        "update" => Some(UPDATE),
        _ => ACTIONS.iter().position(|a| *a == name).map(Acts::at),
    }
}

/// What a privilege is about. No database means any; an empty collection every one of the database.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Any,
    Cluster,
    Ns(Option<String>, String),
    /// The hidden collections behind time series.
    Buckets(Option<String>, String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Priv {
    pub on: Target,
    pub acts: Acts,
}

fn wrong<T>(cmd: &str, at: &str, t: u8, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{cmd}.privileges.{at}' is the wrong type '{}', expected type '{want}'", type_name(t)))
}
/// A privilege as the command takes it.
pub fn parse(cmd: &str, p: &[u8]) -> Res<Priv> {
    let missing = |at: &str| crate::base::err::missing(&format!("{cmd}.privileges.{at}"));
    let part = |k: &str| get(p, k.as_bytes()).filter(|e| e.t != NULL);
    let r = match part("resource") {
        None => return missing("resource"),
        Some(r) if r.t != DOC => return wrong(cmd, "resource", r.t, "object"),
        Some(r) => r.v,
    };
    let name = |k: &str| match get(r, k.as_bytes()) {
        Some(e) if e.t == STR => Ok(Some(e.as_str().unwrap_or("").to_string())),
        Some(e) => wrong(cmd, &format!("resource.{k}"), e.t, "string"),
        None => Ok(None),
    };
    let (db, coll, buckets) = (name("db")?, name("collection")?, name("system_buckets")?);
    let some = |d: Option<String>| d.filter(|d| !d.is_empty());
    let on = match (opt_bool(r, "anyResource", false), opt_bool(r, "cluster", false)) {
        (true, true) => return bad("resource: {anyResource: true} conflicts with resource type 'cluster'"),
        (any, cluster) if any || cluster => {
            if let Some(k) = [("db", &db), ("collection", &coll), ("system_buckets", &buckets)].iter().find(|k| k.1.is_some()) {
                return bad(format!("resource: {{{}: true}} conflicts with resource type '{}'", if any { "anyResource" } else { "cluster" }, k.0));
            }
            if any { Target::Any } else { Target::Cluster }
        }
        _ => match (coll, buckets) {
            (Some(_), Some(_)) => return bad("resource: {collection: '...'} conflicts with resource type 'system_buckets'"),
            (Some(_), None) if db.is_none() => return bad("resource {collection: '...'} must include 'db' field as well"),
            (Some(c), None) => Target::Ns(some(db), c),
            (None, Some(b)) => Target::Buckets(some(db), b),
            (None, None) => return bad("resource pattern must contain 'collection' or 'systemBuckets' specifier"),
        },
    };
    let list = match part("actions") {
        None => return missing("actions"),
        Some(a) if a.t != ARRAY => return wrong(cmd, "actions", a.t, "array"),
        Some(a) if is_empty(a.v) && !cmd.is_empty() => return bad("'actions' field of privilege resource must not be empty"),
        Some(a) => a,
    };
    let mut acts = Acts::default();
    for (i, x) in iter(list.v).enumerate() {
        let Some(n) = x.as_str() else { return wrong(cmd, &format!("actions.{i}"), x.t, "string") };
        let Some(a) = action(n) else { return bad(format!("Unknown action type in privilege set: '{n}'")) };
        acts.add(a);
    }
    Ok(Priv { on, acts })
}
impl Priv {
    /// The document that parse reads.
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        let r = o.begin_el(DOC, b"resource");
        match &self.on {
            Target::Any => o.bool("anyResource", true),
            Target::Cluster => o.bool("cluster", true),
            Target::Ns(d, c) => {
                o.str("db", d.as_deref().unwrap_or(""));
                o.str("collection", c);
            }
            Target::Buckets(d, c) => {
                d.iter().for_each(|d| o.str("db", d));
                o.str("system_buckets", c);
            }
        }
        o.end(r);
        o.raw(ARRAY, b"actions", &V::array(self.acts.names().map(V::str)).b);
        o.end(d);
        o
    }
}
