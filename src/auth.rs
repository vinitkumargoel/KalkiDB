//! Sign-in (SCRAM-SHA-256), roles and what they allow.
use crate::bson::*;
use crate::err::*;
use crate::store::{Catalog, Role, User};

// ---- SHA-256 ----

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
#[derive(Clone)]
pub struct Sha {
    h: [u32; 8],
    buf: [u8; 64],
    n: u64,
}
impl Sha {
    pub fn new() -> Sha {
        Sha { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buf: [0; 64], n: 0 }
    }
    fn block(h: &mut [u32; 8], p: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(p[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let a = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ w[i - 15] >> 3;
            let b = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ w[i - 2] >> 10;
            w[i] = w[i - 16].wrapping_add(a).wrapping_add(w[i - 7]).wrapping_add(b);
        }
        let mut s = *h;
        for i in 0..64 {
            let e = s[4].rotate_right(6) ^ s[4].rotate_right(11) ^ s[4].rotate_right(25);
            let t = s[7].wrapping_add(e).wrapping_add(s[4] & s[5] ^ !s[4] & s[6]).wrapping_add(K[i]).wrapping_add(w[i]);
            let a = s[0].rotate_right(2) ^ s[0].rotate_right(13) ^ s[0].rotate_right(22);
            let u = a.wrapping_add(s[0] & s[1] ^ s[0] & s[2] ^ s[1] & s[2]);
            s = [t.wrapping_add(u), s[0], s[1], s[2], s[3].wrapping_add(t), s[4], s[5], s[6]];
        }
        for (x, y) in h.iter_mut().zip(s) {
            *x = x.wrapping_add(y);
        }
    }
    pub fn add(mut self, p: &[u8]) -> Sha {
        for &b in p {
            self.buf[(self.n % 64) as usize] = b;
            self.n += 1;
            if self.n % 64 == 0 {
                Self::block(&mut self.h, &self.buf);
            }
        }
        self
    }
    pub fn done(self) -> [u8; 32] {
        let bits = self.n * 8;
        let pad = (119 - self.n % 64) % 64 + 1;
        let mut end = vec![0u8; pad as usize];
        end[0] = 0x80;
        end.extend_from_slice(&bits.to_be_bytes());
        let s = self.add(&end);
        let mut o = [0; 32];
        for (c, x) in o.chunks_mut(4).zip(s.h) {
            c.copy_from_slice(&x.to_be_bytes());
        }
        o
    }
}
/// A keyed hash whose key is already taken in.
#[derive(Clone)]
struct Hmac(Sha, Sha);
impl Hmac {
    fn new(key: &[u8]) -> Hmac {
        let mut k = [0u8; 64];
        if key.len() > 64 {
            k[..32].copy_from_slice(&Sha::new().add(key).done());
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        Hmac(Sha::new().add(&k.map(|b| b ^ 0x36)), Sha::new().add(&k.map(|b| b ^ 0x5c)))
    }
    fn of(&self, p: &[u8]) -> [u8; 32] {
        self.1.clone().add(&self.0.clone().add(p).done()).done()
    }
}
pub fn sha256(p: &[u8]) -> [u8; 32] {
    Sha::new().add(p).done()
}
pub fn hmac(key: &[u8], p: &[u8]) -> [u8; 32] {
    Hmac::new(key).of(p)
}
fn pbkdf2(pw: &[u8], salt: &[u8], iter: u32) -> [u8; 32] {
    let h = Hmac::new(pw);
    let mut u = h.of(&[salt, &[0, 0, 0, 1]].concat());
    let mut o = u;
    for _ in 1..iter {
        u = h.of(&u);
        o.iter_mut().zip(u).for_each(|(a, b)| *a ^= b);
    }
    o
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub fn base64(p: &[u8]) -> String {
    let mut o = String::new();
    for c in p.chunks(3) {
        let x = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { B64[(x >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    o
}
fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut o = vec![];
    let (mut x, mut n) = (0u32, 0);
    for b in s.trim_end_matches('=').bytes() {
        x = x << 6 | B64.iter().position(|&c| c == b)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((x >> n) as u8);
        }
    }
    Some(o)
}

// ---- SCRAM ----

pub const ITERATIONS: u32 = 15000;

/// Salt, stored key and server key for a new password.
pub fn secrets(pw: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let salt = random_bytes::<28>().to_vec();
    let p = pbkdf2(pw.as_bytes(), &salt, ITERATIONS);
    let stored = Sha::new().add(&hmac(&p, b"Client Key")).done();
    (salt, stored.to_vec(), hmac(&p, b"Server Key").to_vec())
}
#[derive(Default)]
pub struct Scram {
    db: String,
    user: String,
    nonce: String,
    said: String, // client-first-bare,server-first
    stored: Vec<u8>,
    server: Vec<u8>,
    real: bool,
    /// The proof was right; one empty exchange may follow.
    pub ok: bool,
}
fn auth_failed<T>() -> Res<T> {
    err(18, "Authentication failed.")
}
fn payload(p: &[u8]) -> Vec<u8> {
    [&(p.len() as u32).to_le_bytes()[..], &[0], p].concat()
}
fn attrs(s: &str) -> impl Iterator<Item = (&str, &str)> {
    s.split(',').filter_map(|p| p.split_once('='))
}
fn text(d: &[u8]) -> Res<String> {
    match get(d, b"payload") {
        Some(p) if p.t == BIN && p.v.len() >= 5 => String::from_utf8(p.v[5..].to_vec()).or_else(|_| auth_failed()),
        _ => err(PARSE, "a sign-in message needs a binary payload"),
    }
}
impl Scram {
    pub fn start(cat: &Catalog, db: &str, body: &[u8], o: &mut Vec<u8>) -> Res<Scram> {
        match opt_str(body, "mechanism") {
            Some("SCRAM-SHA-256") => {}
            Some(m) => return err(334, format!("Received authentication for mechanism {m} which is not enabled")),
            None => return err(PARSE, "mechanism is required"),
        }
        let msg = text(body)?;
        // "n,," then n=user,r=nonce
        let Some(bare) = msg.strip_prefix("n,,").or_else(|| msg.strip_prefix("n,").and_then(|r| r.split_once(',')).map(|x| x.1)) else { return auth_failed() };
        let field = |k| attrs(bare).find(|a| a.0 == k).map(|a| a.1);
        let (Some(user), Some(nonce)) = (field("n"), field("r")) else { return auth_failed() };
        let user = user.replace("=2C", ",").replace("=3D", "=");
        let u = cat.users.iter().find(|u| u.db == db && u.name == user);
        // An unknown user gets the same answer with a made-up but steady salt, so names cannot be tried out.
        let fake = hmac(&cat.secret(), format!("{db}.{user}").as_bytes());
        let (salt, iter) = u.map_or((&fake[..28], ITERATIONS), |u| (&u.salt[..], u.iter));
        let nonce = format!("{nonce}{}", base64(&random_bytes::<24>()));
        let first = format!("r={nonce},s={},i={iter}", base64(salt));
        let s =
            Scram { db: db.into(), nonce, said: format!("{bare},{first}"), stored: u.map_or(vec![0; 32], |u| u.stored.clone()), server: u.map_or(vec![0; 32], |u| u.server.clone()), real: u.is_some(), user, ok: false };
        o.i32("conversationId", 1);
        o.bool("done", false);
        o.raw(BIN, b"payload", &payload(first.as_bytes()));
        Ok(s)
    }
    /// Checks the proof. True once the conversation is over.
    pub fn step(&mut self, body: &[u8], o: &mut Vec<u8>) -> Res<bool> {
        let msg = text(body)?;
        o.i32("conversationId", 1);
        if self.ok {
            o.bool("done", true);
            o.raw(BIN, b"payload", &payload(b""));
            return Ok(true);
        }
        let Some((rest, proof)) = msg.rsplit_once(",p=") else { return auth_failed() };
        let nonce = attrs(rest).find(|a| a.0 == "r").map(|a| a.1);
        let proof = unbase64(proof).filter(|p| p.len() == 32);
        let (Some(nonce), Some(proof)) = (nonce, proof) else { return auth_failed() };
        let all = format!("{},{rest}", self.said);
        let sig = hmac(&self.stored, all.as_bytes());
        let key: Vec<u8> = proof.iter().zip(sig).map(|(a, b)| a ^ b).collect();
        let diff = Sha::new().add(&key).done().iter().zip(&self.stored).fold(0, |d, (a, b)| d | (a ^ b));
        if diff != 0 || nonce != self.nonce || !self.real {
            return auth_failed();
        }
        self.ok = true;
        o.bool("done", true);
        o.raw(BIN, b"payload", &payload(format!("v={}", base64(&hmac(&self.server, all.as_bytes()))).as_bytes()));
        Ok(true)
    }
    pub fn who(&self) -> (String, String) {
        (self.user.clone(), self.db.clone())
    }
}

// ---- privileges ----

pub const ACTIONS: &[&str] = &[
    "find",
    "insert",
    "update",
    "remove",
    "createIndex",
    "dropIndex",
    "createCollection",
    "dropCollection",
    "collStats",
    "listIndexes",
    "indexStats",
    "collMod",
    "dbStats",
    "listCollections",
    "enableProfiler",
    "validate",
    "compact",
    "renameCollectionSameDB",
    "dropDatabase",
    "createUser",
    "createRole",
    "dropUser",
    "dropRole",
    "grantRole",
    "revokeRole",
    "viewUser",
    "viewRole",
    "changePassword",
    "changeCustomData",
    "changeOwnPassword",
    "changeOwnCustomData",
    "killCursors",
    "killAnyCursor",
    "listDatabases",
    "serverStatus",
    "replSetGetStatus",
    "inprog",
    "killop",
    "getParameter",
    "setParameter",
    "getCmdLineOpts",
    "getLog",
    "hostInfo",
    "fsync",
    "shutdown",
    "top",
    "connPoolStats",
    "bypassDocumentValidation",
    "changeStream",
    "planCacheRead",
    "planCacheWrite",
    "planCacheIndexFilter",
    "storageDetails",
    "convertToCapped",
    "listSessions",
    "killAnySession",
    "killAnyOperation",
    "impersonate",
    "listShards",
    "replSetGetConfig",
    "replSetHeartbeat",
    "unlock",
    "logRotate",
    "invalidateUserCache",
    "useUUID",
    "reIndex",
    "setUserWriteBlockMode",
    "bypassWriteBlockingMode",
    "forceUUID",
    "internal",
    "anyAction",
    "applyOps",
    "setFeatureCompatibilityVersion",
    "authSchemaUpgrade",
    "netstat",
    "queryStatsRead",
    "getDefaultRWConcern",
    "setDefaultRWConcern",
    "checkFreeMonitoringStatus",
    "setFreeMonitoring",
    "listCachedAndActiveUsers",
    "operationMetrics",
    "analyze",
    "repairDatabase",
    "killCursor",
    "dbHash",
    "dbCheck",
    "splitVector",
    "replSetConfigure",
    "replSetStateChange",
    "resync",
    "appendOplogNote",
];
const _: () = assert!(ACTIONS.len() < 128);
pub fn action(name: &str) -> u128 {
    ACTIONS.iter().position(|a| *a == name).map_or(0, |i| 1 << i)
}
fn acts(names: &str) -> u128 {
    names.split(' ').map(action).fold(0, |a, b| a | b)
}
#[derive(Clone, Debug, PartialEq)]
pub struct Priv {
    /// None: any database but none of the internal collections' rules; "" collection: every one of the database.
    pub db: Option<String>,
    pub coll: String,
    pub cluster: bool,
    pub acts: u128,
}
pub enum On<'a> {
    Ns(&'a str, &'a str),
    /// The database as a whole; "" asks for a right that covers every database.
    Db(&'a str),
    Cluster,
}
pub fn allows(p: &[Priv], on: &On, act: u128) -> bool {
    let mut have = 0;
    for p in p {
        let hit = match on {
            On::Cluster => p.cluster,
            On::Db(d) => !p.cluster && p.db.as_ref().is_none_or(|x| x == d) && p.coll.is_empty(),
            // a rule for the whole database leaves its system collections out
            On::Ns(d, c) => !p.cluster && p.db.as_ref().is_none_or(|x| x == d) && (p.coll == *c || p.coll.is_empty() && !c.starts_with("system.")),
        };
        if hit {
            have |= p.acts;
        }
    }
    act != 0 && have & act == act || have & action("anyAction") != 0
}
const READ: &str = "find collStats dbStats dbHash killCursors listIndexes listCollections planCacheRead changeStream";
const WRITE: &str = "insert update remove createIndex dropIndex createCollection dropCollection renameCollectionSameDB convertToCapped";
const DB_ADMIN: &str = "bypassDocumentValidation collMod collStats compact convertToCapped createCollection createIndex dbStats dropCollection dropDatabase dropIndex enableProfiler listCollections listIndexes planCacheIndexFilter planCacheRead planCacheWrite reIndex renameCollectionSameDB storageDetails validate";
const USER_ADMIN: &str = "changeCustomData changePassword createRole createUser dropRole dropUser grantRole revokeRole viewRole viewUser";
const MONITOR: &str =
    "serverStatus replSetGetStatus replSetGetConfig inprog getCmdLineOpts getLog getParameter hostInfo listDatabases listSessions top connPoolStats listShards queryStatsRead getDefaultRWConcern netstat useUUID";
const HOST: &str = "fsync killAnyCursor killAnySession killop setParameter shutdown logRotate unlock compact resync invalidateUserCache";
const MANAGER: &str = "appendOplogNote getDefaultRWConcern listSessions listShards replSetConfigure replSetGetConfig replSetGetStatus replSetStateChange resync setDefaultRWConcern setFeatureCompatibilityVersion";
const RESTORE: &str = "bypassDocumentValidation collMod convertToCapped createCollection createIndex dropCollection insert";
const BUILTIN: &[&str] = &["read", "readWrite", "dbAdmin", "dbOwner", "userAdmin"];
const BUILTIN_ADMIN: &[&str] =
    &["readAnyDatabase", "readWriteAnyDatabase", "dbAdminAnyDatabase", "userAdminAnyDatabase", "clusterMonitor", "clusterManager", "hostManager", "clusterAdmin", "backup", "restore", "root", "__system"];

fn builtin(role: &str, db: &str) -> Option<Vec<Priv>> {
    if !(BUILTIN.contains(&role) || db == "admin" && BUILTIN_ADMIN.contains(&role)) {
        return None;
    }
    let here = |a: u128| vec![Priv { db: Some(db.into()), coll: String::new(), cluster: false, acts: a }];
    let sys = |d: Option<&str>, c: &str, a: &str| Priv { db: d.map(str::to_string), coll: c.into(), cluster: false, acts: acts(a) };
    let any = |a: u128| Priv { db: None, coll: String::new(), cluster: false, acts: a };
    let cluster = |a: &str| Priv { db: None, coll: String::new(), cluster: true, acts: acts(a) };
    let admin = |v: &mut Vec<Priv>, d: Option<&str>| v.push(sys(d, "system.profile", &format!("{READ} convertToCapped createCollection dropCollection")));
    let mut v;
    match role {
        "read" => v = here(acts(READ)),
        "readWrite" => v = here(acts(READ) | acts(WRITE)),
        "dbAdmin" => {
            v = here(acts(DB_ADMIN));
            admin(&mut v, Some(db));
        }
        "userAdmin" => v = here(acts(USER_ADMIN)),
        "dbOwner" => {
            v = here(acts(READ) | acts(WRITE) | acts(DB_ADMIN) | acts(USER_ADMIN));
            admin(&mut v, Some(db));
        }
        "readAnyDatabase" => v = vec![any(acts(READ)), cluster("listDatabases")],
        "readWriteAnyDatabase" => v = vec![any(acts(READ) | acts(WRITE)), cluster("listDatabases")],
        "dbAdminAnyDatabase" => {
            v = vec![any(acts(DB_ADMIN)), cluster("listDatabases")];
            admin(&mut v, None);
        }
        "userAdminAnyDatabase" => v = vec![any(acts(USER_ADMIN)), cluster("authSchemaUpgrade invalidateUserCache listDatabases viewUser")],
        "clusterMonitor" => v = vec![any(acts("collStats dbStats indexStats")), sys(None, "system.profile", "find"), cluster(MONITOR)],
        "clusterManager" => v = vec![cluster(MANAGER)],
        "hostManager" => v = vec![any(acts("killCursors")), cluster(HOST)],
        "clusterAdmin" => v = vec![any(acts("dropDatabase collStats dbStats indexStats killCursors")), sys(None, "system.profile", "find"), cluster(MONITOR), cluster(HOST), cluster(MANAGER)],
        "backup" => {
            v = vec![
                any(acts("find collStats listCollections listIndexes")),
                sys(None, "system.profile", "find"),
                sys(Some("admin"), "system.users", "find"),
                sys(Some("admin"), "system.roles", "find"),
                sys(Some("admin"), "system.version", "find"),
                cluster("listDatabases serverStatus getParameter appendOplogNote"),
            ]
        }
        "restore" => {
            v = vec![any(acts(RESTORE) | acts(USER_ADMIN) | acts("listCollections")), cluster("applyOps bypassWriteBlockingMode forceUUID getParameter setUserWriteBlockMode useUUID")];
            v.push(sys(Some("admin"), "system.version", &format!("{RESTORE} find")));
        }
        "root" => {
            v = vec![any(acts(READ) | acts(WRITE) | acts(DB_ADMIN) | acts(USER_ADMIN) | acts("validate indexStats"))];
            v.push(Priv { db: None, coll: String::new(), cluster: true, acts: !action("anyAction") });
            admin(&mut v, None);
            v.push(sys(None, "system.profile", "validate"));
            v.extend(["system.users", "system.roles", "system.version"].map(|c| sys(Some("admin"), c, "find")));
        }
        _ => v = vec![any(!0), cluster("anyAction")],
    }
    Some(v)
}
pub fn role_exists(cat: &Catalog, r: &(String, String)) -> bool {
    builtin(&r.0, &r.1).is_some() || cat.roles.iter().any(|x| x.name == r.0 && x.db == r.1)
}
/// A privilege document as createRole takes it.
pub fn parse_priv(p: &[u8]) -> Res<Priv> {
    let r = opt_doc(p, "resource");
    if let Some(e) = iter(p).find(|e| !matches!(e.key, b"resource" | b"actions")).or(iter(r).find(|e| !matches!(e.key, b"db" | b"collection" | b"cluster" | b"anyResource"))) {
        return bad(format!("a privilege's '{}' is not supported", String::from_utf8_lossy(e.key)));
    }
    let mut a = 0;
    let Some(list) = get(p, b"actions").filter(|a| a.t == ARRAY) else { return err(PARSE, "a privilege needs an 'actions' array") };
    for x in iter(list.v) {
        let n = x.as_str().unwrap_or("");
        match action(n) {
            0 => return err(PARSE, format!("Unrecognized action privilege strings: {n}")),
            b => a |= b,
        }
    }
    let any = opt_bool(r, "anyResource", false);
    let cluster = opt_bool(r, "cluster", false);
    if is_empty(r) || !cluster && !any && (opt_str(r, "db").is_none() || opt_str(r, "collection").is_none()) {
        return err(PARSE, "a privilege's resource must name 'db' and 'collection', or be {cluster: true}");
    }
    Ok(Priv { db: opt_str(r, "db").filter(|d| !d.is_empty()).map(str::to_string), coll: opt_str(r, "collection").unwrap_or("").into(), cluster, acts: a })
}
/// The document parse_priv reads, for this resource and these actions.
pub fn priv_doc(resource: &[u8], acts: u128) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.doc("resource", resource);
    put_acts(&mut o, acts);
    o.end(d);
    o
}
fn put_acts(o: &mut Vec<u8>, acts: u128) {
    let x = o.begin_el(ARRAY, b"actions");
    ACTIONS.iter().enumerate().filter(|(i, _)| acts >> i & 1 != 0).enumerate().for_each(|(n, (_, a))| o.str(std::str::from_utf8(&idx(n)).unwrap(), a));
    o.end(x);
}
/// Everything these roles allow, roles inside roles included.
pub fn privileges(cat: &Catalog, roles: &[(String, String)]) -> Vec<Priv> {
    let mut out = vec![];
    let mut seen: Vec<(String, String)> = vec![];
    let mut todo = roles.to_vec();
    while let Some(r) = todo.pop() {
        if seen.contains(&r) {
            continue;
        }
        if let Some(b) = builtin(&r.0, &r.1) {
            out.extend(b);
        } else if let Some(x) = cat.roles.iter().find(|x| x.name == r.0 && x.db == r.1) {
            out.extend(x.privileges.iter().filter_map(|p| parse_priv(p).ok()));
            todo.extend(x.roles.iter().cloned());
        }
        seen.push(r);
    }
    out
}
pub fn put_privs(o: &mut Vec<u8>, key: &str, p: &[Priv]) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    for (i, p) in p.iter().enumerate() {
        let d = o.begin_el(DOC, &idx(i));
        let r = o.begin_el(DOC, b"resource");
        if p.cluster {
            o.bool("cluster", true);
        } else {
            o.str("db", p.db.as_deref().unwrap_or(""));
            o.str("collection", &p.coll);
        }
        o.end(r);
        put_acts(o, p.acts);
        o.end(d);
    }
    o.end(a);
}

// ---- user and role commands ----

/// Roles as commands name them: "read" or {role, db}.
pub fn role_list(cat: Option<&Catalog>, e: Option<El>, db: &str) -> Res<Vec<(String, String)>> {
    let mut v = vec![];
    for r in e.iter().flat_map(|e| e.items()) {
        let x = match r.t {
            STR => (r.as_str().unwrap_or("").to_string(), db.to_string()),
            DOC => (opt_str(r.v, "role").unwrap_or("").to_string(), opt_str(r.v, "db").unwrap_or(db).to_string()),
            _ => return bad("Role names must be either strings or objects"),
        };
        if cat.is_some_and(|c| !role_exists(c, &x)) {
            return err(31, format!("Could not find role: {}@{}", x.0, x.1));
        }
        if !v.contains(&x) {
            v.push(x);
        }
    }
    Ok(v)
}
/// Which of these names a usersInfo or rolesInfo asks for: (name, db); an empty name is every one of the db.
pub fn asked(e: &El, db: &str, field: &str) -> Vec<(String, Option<String>)> {
    match e.t {
        STR => vec![(e.as_str().unwrap_or("").into(), Some(db.into()))],
        DOC if opt_bool(e.v, "forAllDBs", false) => vec![(String::new(), None)],
        DOC => vec![(opt_str(e.v, field).unwrap_or("").into(), Some(opt_str(e.v, "db").unwrap_or(db).into()))],
        ARRAY => iter(e.v).flat_map(|x| asked(&x, db, field)).collect(),
        _ => vec![(String::new(), Some(db.into()))],
    }
}
pub fn users_info(cat: &Catalog, e: &El, db: &str, body: &[u8], o: &mut Vec<u8>) {
    let want = asked(e, db, "user");
    let a = o.begin_el(ARRAY, b"users");
    let hit = |u: &&User| want.iter().any(|(n, d)| (n.is_empty() || *n == u.name) && d.as_ref().is_none_or(|d| *d == u.db));
    for (i, u) in cat.users.iter().filter(hit).enumerate() {
        let d = o.begin_el(DOC, &idx(i));
        o.str("_id", &format!("{}.{}", u.db, u.name));
        let h = hmac(b"id", format!("{}.{}", u.db, u.name).as_bytes());
        o.raw(BIN, b"userId", &[&[16, 0, 0, 0, 4][..], &h[..16]].concat());
        o.str("user", &u.name);
        o.str("db", &u.db);
        if opt_bool(body, "showCredentials", false) {
            let c = o.begin_el(DOC, b"credentials");
            let s = o.begin_el(DOC, b"SCRAM-SHA-256");
            o.i32("iterationCount", u.iter as i32);
            o.str("salt", &base64(&u.salt));
            o.str("storedKey", &base64(&u.stored));
            o.str("serverKey", &base64(&u.server));
            o.end(s);
            o.end(c);
        }
        if !is_empty(&u.custom) {
            o.doc("customData", &u.custom);
        }
        crate::store::put_roles(o, "roles", &u.roles);
        let m = o.begin_el(ARRAY, b"mechanisms");
        o.str("0", "SCRAM-SHA-256");
        o.end(m);
        if opt_bool(body, "showPrivileges", false) {
            put_privs(o, "inheritedPrivileges", &privileges(cat, &u.roles));
        }
        o.end(d);
    }
    o.end(a);
}
pub fn roles_info(cat: &Catalog, e: &El, db: &str, body: &[u8], o: &mut Vec<u8>) {
    let want = asked(e, db, "role");
    let privs = opt_bool(body, "showPrivileges", false) || get(body, b"showPrivileges").and_then(|s| s.as_str()).is_some();
    let builtins = opt_bool(body, "showBuiltinRoles", false);
    let mut list: Vec<(&str, &str, Option<&Role>)> = vec![];
    for (n, d) in &want {
        for r in cat.roles.iter().filter(|r| (n.is_empty() || *n == r.name) && d.as_ref().is_none_or(|d| *d == r.db)) {
            list.push((&r.name, &r.db, Some(r)));
        }
        let d = d.as_deref().unwrap_or("admin");
        for b in BUILTIN.iter().chain(BUILTIN_ADMIN) {
            if (n.is_empty() && builtins || n == b) && builtin(b, d).is_some() {
                list.push((b, d, None));
            }
        }
    }
    let a = o.begin_el(ARRAY, b"roles");
    for (i, (name, rdb, r)) in list.into_iter().enumerate() {
        let d = o.begin_el(DOC, &idx(i));
        if r.is_some() {
            o.str("_id", &format!("{rdb}.{name}"));
        }
        o.str("role", name);
        o.str("db", rdb);
        let sub = r.map_or(&[][..], |r| &r.roles);
        crate::store::put_roles(o, "roles", sub);
        crate::store::put_roles(o, "inheritedRoles", sub);
        o.bool("isBuiltin", r.is_none());
        if privs {
            let own = r.map_or_else(|| builtin(name, rdb).unwrap(), |r| r.privileges.iter().filter_map(|p| parse_priv(p).ok()).collect());
            put_privs(o, "privileges", &own);
            put_privs(o, "inheritedPrivileges", &privileges(cat, &[(name.to_string(), rdb.to_string())]));
        }
        o.end(d);
    }
    o.end(a);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashes() {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(&Sha::new().add(b"abc").done()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(&Sha::new().add(&[b'a'; 119]).done()), "31eba51c313a5c08226adf18d4a359cfdfd8d2e816b13f4af952f7ea6584dcfb");
        assert_eq!(hex(&hmac(b"Jefe", b"what do ya want for nothing?")), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        assert_eq!(hex(&pbkdf2(b"password", b"salt", 4096)), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(unbase64("Zm9vYmE=").unwrap(), b"fooba");
    }
    #[test]
    fn roles() {
        let c = Catalog::default();
        let p = privileges(&c, &[("readWrite".into(), "app".into())]);
        assert!(allows(&p, &On::Ns("app", "x"), action("find")));
        assert!(!allows(&p, &On::Ns("other", "x"), action("find")));
        assert!(!allows(&p, &On::Ns("app", "system.profile"), action("find")));
        assert!(!allows(&p, &On::Cluster, action("serverStatus")));
        assert!(allows(&privileges(&c, &[("root".into(), "admin".into())]), &On::Cluster, action("shutdown")));
    }
}
