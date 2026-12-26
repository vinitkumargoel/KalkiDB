//! Roles and what they allow.
use crate::bson::*;
use crate::err::*;
use crate::store::{Catalog, Role};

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
const ANY: Acts = Acts::at(place("anyAction"));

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
/// What a command wants to work on.
pub enum On<'a> {
    Ns(&'a str, &'a str),
    /// The database as a whole; "" asks for a right that covers every database.
    Db(&'a str),
    Cluster,
    /// Everything there is, which takes a right on any resource
    All,
}
impl Target {
    fn covers(&self, on: &On) -> bool {
        // "every database" leaves the server's own ones out
        let db = |have: &Option<String>, d: &str| have.as_ref().map_or(!matches!(d, "local" | "config"), |x| x == d);
        match (self, on) {
            (Target::Any, _) | (Target::Cluster, On::Cluster) => true,
            (Target::Ns(d, c), On::Db(x)) => c.is_empty() && db(d, x),
            // and "every collection" the system's
            (Target::Ns(d, c), On::Ns(x, y)) if c.is_empty() => db(d, x) && !y.starts_with("system."),
            (Target::Ns(d, c), On::Ns(x, y)) => c == y && d.as_ref().is_none_or(|d| d == x),
            (Target::Buckets(d, c), On::Ns(x, y)) => y.strip_prefix("system.buckets.").is_some_and(|y| c.is_empty() || c == y) && d.as_ref().is_none_or(|d| d == x),
            _ => false,
        }
    }
}
pub fn allows(p: &[Priv], on: &On, act: Acts) -> bool {
    let mut have = Acts::default();
    p.iter().filter(|p| p.on.covers(on)).for_each(|p| have.add(p.acts));
    have.has(act) || have.has(ANY)
}

/// Everything, for the other members of a replica set.
pub fn all() -> Vec<Priv> {
    [Target::Any, Target::Cluster].map(|on| Priv { on, acts: ANY }).into()
}
/// Is there any right at all on this very thing?
pub fn any_on(p: &[Priv], on: &On) -> bool {
    p.iter().any(|p| p.on.covers(on) && !p.acts.is_empty())
}
/// Is there any right on anything in this database?
pub fn any_in(p: &[Priv], db: &str) -> bool {
    p.iter().filter(|p| !p.acts.is_empty()).any(|p| match &p.on {
        Target::Any => true,
        Target::Cluster => false,
        Target::Ns(None, c) => !c.is_empty() || !matches!(db, "local" | "config"),
        Target::Ns(Some(d), _) | Target::Buckets(Some(d), _) => d == db,
        Target::Buckets(None, _) => true,
    })
}

// ---- roles ----

const TABLE: &str = include_str!("rights.txt");

/// The names of the built-in roles of a database.
pub fn builtins(db: &str) -> impl Iterator<Item = &'static str> {
    TABLE.lines().filter_map(|l| l.strip_prefix("role ")?.split_once(' ')).filter(move |r| r.1 == "here" && db != "$external" || db == "admin").map(|r| r.0)
}
fn builtin(role: &str, db: &str) -> Option<Vec<Priv>> {
    let mut lines = TABLE.lines();
    let place = lines.find_map(|l| l.strip_prefix("role ")?.strip_prefix(role)?.strip_prefix(' '))?;
    if place != "here" && db != "admin" {
        return None;
    }
    let mut v = vec![];
    for l in lines.take_while(|l| !l.is_empty()) {
        let mut w = l.split(' ');
        let kind = w.next();
        let mut part = || w.next().filter(|x| *x != "*").map(|x| if x == "@" { db } else { x }.to_string());
        let on = match kind {
            Some("any") => Target::Any,
            Some("cluster") => Target::Cluster,
            Some("ns") => Target::Ns(part(), part().unwrap_or_default()),
            _ => Target::Buckets(part(), part().unwrap_or_default()),
        };
        let mut acts = Acts::default();
        for a in w {
            let set = a.strip_prefix('=').and_then(|s| TABLE.lines().find_map(|l| l.strip_prefix("set ")?.strip_prefix(s)?.strip_prefix(' ')));
            set.unwrap_or(a).split(' ').filter_map(action).for_each(|a| acts.add(a));
        }
        v.push(Priv { on, acts });
    }
    Some(v)
}
pub fn is_builtin(r: &(String, String)) -> bool {
    r.1 != "$external" && builtins(&r.1).any(|b| b == r.0)
}
pub fn role<'c>(cat: &'c Catalog, r: &(String, String)) -> Option<&'c Role> {
    cat.roles.iter().find(|x| x.name == r.0 && x.db == r.1)
}
pub fn role_exists(cat: &Catalog, r: &(String, String)) -> bool {
    is_builtin(r) || role(cat, r).is_some()
}
/// These roles and those inside them, each once.
pub fn closure(cat: &Catalog, roles: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut todo: Vec<_> = roles.iter().rev().cloned().collect();
    while let Some(r) = todo.pop() {
        if out.contains(&r) {
            continue;
        }
        if let Some(x) = role(cat, &r) {
            todo.extend(x.roles.iter().rev().cloned());
        }
        out.push(r);
    }
    out
}
/// What a role allows by itself.
pub fn own(cat: &Catalog, r: &(String, String)) -> Vec<Priv> {
    match builtin(&r.0, &r.1) {
        Some(b) => b,
        None => role(cat, r).iter().flat_map(|x| &x.privileges).filter_map(|p| parse("", p).ok()).collect(),
    }
}
/// Everything these roles allow, roles inside roles included; one entry for each resource.
pub fn privileges(cat: &Catalog, roles: &[(String, String)]) -> Vec<Priv> {
    let mut out: Vec<Priv> = vec![];
    for p in closure(cat, roles).iter().flat_map(|r| own(cat, r)) {
        join(&mut out, p);
    }
    out
}
/// Adds a privilege, to the entry of the same resource when there is one.
pub fn join(list: &mut Vec<Priv>, p: Priv) {
    match list.iter_mut().find(|x| x.on == p.on) {
        Some(x) => x.acts.add(p.acts),
        None => list.push(p),
    }
}

// ---- privilege documents ----

fn wrong<T>(cmd: &str, at: &str, t: u8, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{cmd}.privileges.{at}' is the wrong type '{}', expected type '{want}'", type_name(t)))
}
/// A privilege as the command takes it.
pub fn parse(cmd: &str, p: &[u8]) -> Res<Priv> {
    let missing = |at: &str| err(40414, format!("BSON field '{cmd}.privileges.{at}' is missing but a required field"));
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
pub fn put(o: &mut Vec<u8>, key: &str, p: &[Priv]) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    p.iter().enumerate().for_each(|(i, p)| o.raw(DOC, &idx(i), &p.to_doc()));
    o.end(a);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roles() {
        let c = Catalog::default();
        let may = |role: &str, db: &str, on: On, act: &str| allows(&privileges(&c, &[(role.into(), db.into())]), &on, action(act).unwrap());
        assert!(may("readWrite", "app", On::Ns("app", "x"), "find"));
        assert!(!may("readWrite", "app", On::Ns("other", "x"), "find"));
        assert!(!may("readWrite", "app", On::Ns("app", "system.profile"), "find"));
        assert!(!may("readWrite", "app", On::Cluster, "serverStatus"));
        assert!(may("root", "admin", On::Cluster, "shutdown"));
        assert!(!may("root", "app", On::Cluster, "shutdown"));
        assert!(!may("readAnyDatabase", "admin", On::Ns("local", "x"), "find"));
        assert!(may("root", "admin", On::Ns("local", "x"), "find"));
        assert!(may("root", "admin", On::Db(""), "revokeRole"));
        assert!(!may("userAdmin", "app", On::Db(""), "revokeRole"));
        assert!(may("__system", "admin", On::Ns("admin", "system.users"), "remove"));
    }
    #[test]
    fn table() {
        // every word of the table means something
        for l in TABLE.lines().filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("role ")) {
            let skip = match l.split(' ').next().unwrap() {
                "set" => 2,
                "ns" | "buckets" => 3,
                _ => 1,
            };
            for a in l.split(' ').skip(skip) {
                assert!(action(a).is_some() || a.strip_prefix('=').is_some_and(|s| TABLE.contains(&format!("\nset {s} "))), "{a}");
            }
        }
    }
}
