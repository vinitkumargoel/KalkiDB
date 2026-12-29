//! What a command may say about sessions, read concerns and write concerns, and the commands that end sessions.
use crate::types::show;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::seen;
use crate::storage::txn::{self, Key};

const NUMBERS: &str = "[long, decimal, double, bool, int]";
fn wrong<T>(field: &str, e: &El, want: &str) -> Res<T> {
    let s = if want.starts_with('[') { "s" } else { "" };
    err(TYPE, format!("BSON field '{field}' is the wrong type '{}', expected type{s} '{want}'", type_name(e.t)))
}
fn stray<T>(of: &str, e: &El) -> Res<T> {
    unknown_field(&format!("{of}.{}", String::from_utf8_lossy(e.key)))
}
fn document(name: &str, e: &El) -> Res<()> {
    if e.t != DOC { wrong(&format!("{name}.{}", String::from_utf8_lossy(e.key)), e, "object") } else { Ok(()) }
}
fn provenance(of: &str, e: &El) -> Res<()> {
    match e.as_str() {
        None if e.is_nullish() => Ok(()),
        Some("clientSupplied" | "implicitDefault" | "customDefault" | "getLastErrorDefaults" | "internalWriteDefault") => Ok(()),
        Some(p) => bad(format!("Enumeration value '{p}' for field '{of}.provenance' is not a valid value.")),
        None => wrong(&format!("{of}.provenance"), e, "string"),
    }
}

/// Commands that write, and so take a write concern.
pub fn writes(name: &str) -> bool {
    if crate::base::cluster_part::part() != crate::base::cluster_part::Part::None && (name.starts_with('_') || crate::sharding::cluster::theirs(name)) {
        // the other members get their records with these: if one waited until they had them, none would come
        return !matches!(name, "_pullRecords" | "_commonRecord" | "_copyData" | "_isSelf");
    }
    matches!(
        name,
        "insert" | "update" | "delete" | "findAndModify" | "findandmodify" | "bulkWrite" | "aggregate" | "applyOps" | "appendOplogNote"
            | "create" | "createIndexes" | "drop" | "dropDatabase" | "dropIndexes" | "deleteIndexes" | "collMod" | "renameCollection"
            | "cloneCollectionAsCapped" | "convertToCapped" | "createSearchIndexes" | "updateSearchIndex" | "analyze"
            | "createUser" | "updateUser" | "dropUser" | "dropAllUsersFromDatabase" | "grantRolesToUser" | "revokeRolesFromUser"
            | "createRole" | "updateRole" | "dropRole" | "dropAllRolesFromDatabase" | "grantRolesToRole" | "revokeRolesFromRole"
            | "grantPrivilegesToRole" | "revokePrivilegesFromRole" | "_mergeAuthzCollections" | "commitTransaction" | "abortTransaction"
            | "setDefaultRWConcern" | "setFeatureCompatibilityVersion" | "setClusterParameter" | "setUserWriteBlockMode"
            | "setQuerySettings" | "removeQuerySettings" | "configureQueryAnalyzer" | "setIndexCommitQuorum" | "cleanupOrphaned"
    )
}

/// Checks the session a command belongs to.
pub fn check_own(cx: &Cx, e: &El) -> Res<()> {
    // what every driver sends: one id, 16 bytes
    const PLAIN: &[u8] = b"\x1e\0\0\0\x05id\0\x10\0\0\0\x04";
    if e.t == DOC && e.v.len() == 30 && e.v.starts_with(PLAIN) || e.is_nullish() {
        return Ok(());
    }
    let name = cx.name;
    document(name, e)?;
    let field = |k: &str| format!("{name}.lsid.{k}");
    let (mut id, mut inner) = (false, false);
    for x in iter(e.v).filter(|x| !x.is_nullish()) {
        let key = String::from_utf8_lossy(x.key);
        match x.key {
            b"id" | b"txnUUID" | b"uid" if x.t != BIN => return wrong(&field(&key), &x, "binData"),
            b"id" | b"txnUUID" => {
                check_uuid(&x, &field(&key))?;
                *(if x.key == b"id" { &mut id } else { &mut inner }) = true;
            }
            b"uid" => check_uid(&x, &field(&key))?,
            b"txnNumber" if x.t != I64 => return wrong(&field("txnNumber"), &x, "long"),
            b"txnNumber" => inner = true,
            _ => return stray(&format!("{name}.lsid"), &x),
        }
    }
    if !id {
        return missing(&field("id"));
    }
    if inner && (cx.srv.repl.is_none() || get(cx.body, b"autocommit").is_none()) {
        return err(INVALID_OPTIONS, "Internal sessions are not supported outside of transactions");
    }
    Ok(())
}
fn subtype(t: u8) -> &'static str {
    match t {
        0 => "general",
        1 => "function",
        2 => "byte(deprecated)",
        3 => "UUID(deprecated)",
        5 => "MD5",
        6 => "encrypt",
        7 => "column",
        8 => "sensitive",
        9 => "vector",
        128.. => "Custom",
        _ => "invalid",
    }
}
/// Checks a required name.
fn named_by(d: &El, k: &str, at: &str) -> Res<()> {
    match get(d.v, k.as_bytes()).filter(|e| !e.is_nullish()) {
        None => crate::base::err::missing(&format!("{at}.{k}")),
        Some(e) if e.t != STR => err(TYPE, format!("BSON field '{at}.{k}' is the wrong type '{}', expected type 'string'", type_name(e.t))),
        _ => Ok(()),
    }
}
/// Checks the digest that stands for a session's user.
fn check_uid(e: &El, at: &str) -> Res<()> {
    if e.t != BIN {
        return err(TYPE, format!("BSON field '{at}' is the wrong type '{}', expected type 'binData'", type_name(e.t)));
    }
    if e.v[4] != 0 {
        return err(TYPE, format!("BSON field '{at}' is the wrong binData type '{}', expected type 'general'", subtype(e.v[4])));
    }
    if e.v.len() != 37 { err(UNSUPPORTED_FORMAT, format!("Unsupported SHA256Block hash length: {}", e.v.len() - 5)) } else { Ok(()) }
}
/// Checks binary data that has to be a UUID.
pub fn check_uuid(e: &El, at: &str) -> Res<()> {
    if e.v[4] != 4 {
        return err(TYPE, format!("BSON field '{at}' is the wrong binData type '{}', expected type 'UUID'", subtype(e.v[4])));
    }
    if e.v.len() != 21 { err(INVALID_UUID, "uuid must be a 16-byte binary field with UUID (4) subtype") } else { Ok(()) }
}

/// Checks the cluster time a client passes along. 
pub fn cluster_time(name: &str, e: &El) -> Res<()> {
    if e.is_nullish() {
        return Ok(());
    }
    document(name, e)?;
    let field = |k: &str| format!("{name}.$clusterTime.{k}");
    match get(e.v, b"clusterTime").filter(|t| !t.is_nullish()) {
        None => return missing(&field("clusterTime")),
        Some(t) if t.t != TS => return wrong(&field("clusterTime"), &t, "timestamp"),
        _ => {}
    }
    match get(e.v, b"signature").filter(|s| !s.is_nullish()) {
        Some(s) if s.t != DOC => wrong(&field("signature"), &s, "object"),
        _ => Ok(()),
    }
}
/// Checks a session's id. `at` is how an error calls it.
pub fn check_id(e: &El, at: &str) -> Res<()> {
    if e.t != DOC {
        return err(TYPE, format!("BSON field '{at}' is the wrong type '{}', expected type 'object'", type_name(e.t)));
    }
    let mut id = None;
    for (i, x) in iter(e.v).enumerate() {
        // whoever looks one up later takes the first
        if iter(e.v).take(i).any(|y| y.key == x.key) {
            return err(IDL_DUPLICATE_FIELD, format!("BSON field '{at}.{}' is a duplicate field", String::from_utf8_lossy(x.key)));
        }
        match x.key {
            b"id" => id = Some(x).filter(|x| x.t != NULL),
            b"uid" if x.t != NULL => check_uid(&x, &format!("{at}.uid"))?,
            b"uid" | b"txnNumber" | b"txnUUID" => {}
            k => return crate::base::err::unknown_field(&format!("{at}.{}", String::from_utf8_lossy(k))),
        }
    }
    let Some(id) = id else { return crate::base::err::missing(&format!("{at}.id")) };
    if id.t != BIN {
        return err(TYPE, format!("BSON field '{at}.id' is the wrong type '{}', expected type 'binData'", type_name(id.t)));
    }
    check_uuid(&id, &format!("{at}.id"))
}

// ---- write concerns ----

#[derive(Clone, PartialEq)]
pub enum W {
    N(i64),
    /// "majority", or one the set's configuration defines.
    Mode(String),
    /// On how many values of each tag.
    Tags(Vec<(String, i64)>),
}
pub const IMPLICIT: &str = "implicitDefault";
pub const CUSTOM: &str = "customDefault";
#[derive(Clone)]
pub struct Concern {
    pub w: W,
    pub j: bool,
    /// Milliseconds to wait; 0: for ever.
    pub most: i64,
    /// Who chose `w`, in MongoDB's words.
    pub from: &'static str,
}
impl Concern {
    pub fn parse(e: &El, cmd: &str) -> Res<Concern> {
        let mut c = Concern { w: W::Mode("majority".into()), j: false, most: 0, from: IMPLICIT };
        if e.is_nullish() {
            return Ok(c);
        }
        document(cmd, e)?;
        let flag = |x: &El| {
            if x.t == BOOL || x.is_num() || x.is_nullish() {
                return Ok(x.truthy());
            }
            wrong(&format!("WriteConcernOptions.{}", String::from_utf8_lossy(x.key)), x, NUMBERS)
        };
        let mut fsync = false;
        for x in iter(e.v) {
            match x.key {
                b"w" => {
                    c.from = "clientSupplied";
                    c.w = match x.t {
                        _ if x.is_num() && x.as_f64().is_nan() => return err(PARSE, "w cannot be NaN"),
                        _ if x.is_num() => match x.whole() {
                            n if (0..=50).contains(&n) => W::N(n),
                            n => return err(PARSE, format!("w has to be a non-negative number and not greater than 50; found: {n}")),
                        },
                        STR => W::Mode(x.as_str().unwrap_or("?").into()),
                        NULL => W::Mode(String::new()),
                        DOC if is_empty(x.v) => return err(PARSE, "tagged write concern requires tags"),
                        DOC => W::Tags(
                            x.items()
                                .map(|t| {
                                    let key = String::from_utf8_lossy(t.key);
                                    if t.is_num() { Ok((key.into(), t.whole())) } else { err(PARSE, format!("tags must be a single level document with only number values; found: {key}: {}", show::json(&t))) }
                                })
                                .collect::<Res<_>>()?,
                        ),
                        t => return err(PARSE, format!("w has to be a number, string, or object; found: {}", type_name(t))),
                    }
                }
                b"j" => c.j = flag(&x)?,
                b"fsync" => fsync = flag(&x)?,
                b"wtimeout" if x.is_num() && x.as_f64() > i32::MAX as f64 => return err(PARSE, "wtimeout must be a 32-bit integer"),
                b"wtimeout" => c.most = if x.is_num() { x.whole().clamp(-1, i32::MAX as i64) } else { 0 },
                b"provenance" => provenance("WriteConcernOptions", &x)?,
                b"getLastError" | b"wOpTime" | b"wElectionId" => {}
                _ => return stray("WriteConcernOptions", &x),
            }
        }
        if fsync && c.j {
            return err(PARSE, "fsync and j options cannot be used together");
        }
        if !writes(cmd) || cmd == "setClusterParameter" {
            return err(INVALID_OPTIONS, "Command does not support writeConcern");
        }
        c.j |= fsync;
        Ok(c)
    }
    pub fn majority(&self) -> bool {
        matches!(&self.w, W::Mode(m) if m == "majority")
    }
    /// For a server that is alone.
    pub fn alone(&self) -> Res<()> {
        match &self.w {
            W::N(n) if *n > 1 => bad("cannot use 'w' > 1 when a host is not replicated"),
            W::Mode(m) if m != "majority" => bad(format!("cannot use non-majority 'w' mode \"{m}\" when a host is not a member of a replica set")),
            _ => Ok(()),
        }
    }
    /// Adds the fields.
    pub fn put(&self, o: &mut Vec<u8>) {
        match &self.w {
            W::N(n) => o.int("w", *n),
            W::Mode(m) => o.str("w", m),
            W::Tags(t) => {
                let x = o.begin_el(DOC, b"w");
                t.iter().for_each(|(k, n)| o.i64(k, *n));
                o.end(x);
            }
        }
        if self.j {
            o.bool("j", true);
        }
        o.int("wtimeout", self.most);
    }
    /// Adds the error that waiting for this concern ended with.
    pub fn put_error(&self, e: &Err, o: &mut Vec<u8>) {
        crate::commands::diary::met(e, 1);
        let d = o.begin_el(DOC, b"writeConcernError");
        o.i32("code", e.code);
        o.str("codeName", code_name(e.code));
        o.str("errmsg", &e.msg);
        let i = o.begin_el(DOC, b"errInfo");
        if e.code == WRITE_CONCERN_TIMEOUT {
            o.bool("wtimeout", true);
        }
        let w = o.begin_el(DOC, b"writeConcern");
        self.put(o);
        o.str("provenance", self.from);
        o.end(w);
        o.end(i);
        o.end(d);
    }
}

// ---- read concerns ----

/// Commands that read, and so take a read concern other than "local".
pub fn reads(name: &str) -> bool {
    matches!(name, "find" | "count" | "distinct" | "aggregate" | "explain" | "getMore" | "dbHash")
}
/// Checks a readConcern as far as that needs nothing but the command.
pub fn read_concern(cx: &Cx, e: &El) -> Res<()> {
    if e.is_nullish() {
        return Ok(());
    }
    document(cx.name, e)?;
    let of = "readConcern";
    let (mut level, mut after, mut at) = ("local", false, false);
    for x in iter(e.v).filter(|x| !x.is_nullish() || matches!(x.key, b"afterClusterTime" | b"atClusterTime")) {
        match x.key {
            b"level" => match x.as_str() {
                Some(l @ ("local" | "available" | "majority" | "linearizable" | "snapshot")) => level = l,
                Some(l) => return bad(format!("Enumeration value '{l}' for field 'readConcern.level' is not a valid value.")),
                None => return wrong("readConcern.level", &x, "string"),
            },
            b"afterClusterTime" | b"atClusterTime" => {
                let key = String::from_utf8_lossy(x.key);
                if x.t != TS {
                    return err(TYPE, format!("\"{key}\" had the wrong type. Expected 17, found {}", type_name(x.t)));
                }
                let at_time = x.key[1] == b't';
                if rd64(x.v) == 0 || at_time && rd64(x.v) >> 32 == 0 {
                    return err(INVALID_OPTIONS, format!("{key} cannot be a null timestamp"));
                }
                *(if at_time { &mut at } else { &mut after }) = true;
            }
            b"afterOpTime" if x.t != DOC => return err(10065, "invalid parameter: expected an object (afterOpTime)"),
            b"afterOpTime" if get(x.v, b"ts").is_none() => return missing("OpTimeBase.ts"),
            b"afterOpTime" | b"waitLastStableRecoveryTimestamp" => {}
            b"provenance" => provenance(of, &x)?,
            _ => return stray(of, &x),
        }
    }
    if after && matches!(level, "linearizable" | "available") {
        return err(INVALID_OPTIONS, "afterClusterTime field can be set only if level is equal to majority, local, or snapshot");
    }
    let snapshot = level == "snapshot";
    if at && !snapshot {
        return err(INVALID_OPTIONS, "atClusterTime field can be set only if level is equal to snapshot");
    }
    if at && after {
        return err(
            INVALID_OPTIONS,
            "Specifying a timestamp for readConcern snapshot in a causally consistent session is not allowed. See https://docs.mongodb.com/manual/core/read-isolation-consistency-recency/#causal-consistency",
        );
    }
    let (name, set) = (cx.name, cx.srv.repl.is_some() || crate::sharding::router::on());
    // a transaction reads by the concern its first command brings, whichever that is
    let free = get(cx.body, b"autocommit").is_some();
    let shown = || {
        let mut shown = show::json(&El { t: DOC, key: b"", v: e.v });
        if get(e.v, b"provenance").is_none() {
            shown.truncate(shown.len() - 2);
            shown += ", provenance: \"clientSupplied\" }";
        }
        shown
    };
    if !free && name != "setDefaultRWConcern" && (level != "local" && !(name == "mapReduce" && level == "available") && !reads(name) || snapshot && name == "count") {
        let what = if reads(name) { "read concern snapshot not supported" } else { "read concern not supported" };
        return err(INVALID_OPTIONS, format!("Command {name} does not support {{ readConcern: {} }} :: caused by :: {what}", shown()));
    }
    if level != "local"
        && let Some(s) = crate::pipeline::parse::local_only(cx.body).filter(|_| name == "aggregate")
    {
        return err(INVALID_OPTIONS, format!("Command {name} does not support {{ readConcern: {} }} :: caused by :: Aggregation stage {s} cannot run with a readConcern other than 'local'. Current readConcern: {level}", shown()));
    }
    if level == "linearizable"
        && let Some(s) = crate::pipeline::parse::stores(cx.body).filter(|_| name == "aggregate")
    {
        return err(INVALID_OPTIONS, format!("Command {name} does not support {{ readConcern: {} }} :: caused by :: {s} cannot be used with a 'linearizable' read concern level", shown()));
    }
    if set {
        return Ok(());
    }
    if snapshot {
        return err(NOT_A_REPLICA_SET, "node needs to be a replica set member to use readConcern: snapshot");
    }
    if after && matches!(name, "ping" | "getMore" | "serverStatus" | "validate") {
        return err(INVALID_OPTIONS, "afterClusterTime is not allowed for this command");
    }
    if after {
        return err(ILLEGAL_OPERATION, "Cannot specify afterClusterTime readConcern without replication enabled");
    }
    if level == "linearizable" {
        return err(NOT_A_REPLICA_SET, "node needs to be a replica set member to use read concern");
    }
    Ok(())
}

// ---- commands ----

/// The list of sessions a command names, checked.
fn named<'a>(cx: &Cx<'a>, of: &str) -> Res<Vec<El<'a>>> {
    let first = of.split('.').next().unwrap();
    if cx.arg.is_nullish() {
        return crate::base::err::missing(&format!("{first}.{}", cx.name));
    }
    if cx.arg.t != ARRAY {
        return err(TYPE, format!("BSON field '{first}.{}' is the wrong type '{}', expected type 'array'", cx.name, type_name(cx.arg.t)));
    }
    let all: Vec<El> = cx.arg.items().filter(|x| !x.is_nullish()).collect();
    if let Some(x) = all.iter().find(|x| x.t != DOC) {
        return err(TYPE, format!("BSON field '{of}.{}' is the wrong type '{}', expected type 'object'", String::from_utf8_lossy(x.key), type_name(x.t)));
    }
    Ok(all)
}
/// A session's id as cursors remember it.
fn raw_id<'a>(s: &El<'a>) -> &'a [u8] {
    get(s.v, b"id").filter(|i| i.t == BIN).map_or(&[], |i| i.v)
}
/// The bytes of that id themselves.
fn uuid_of(id: &[u8]) -> &[u8] {
    id.get(5..).unwrap_or_default()
}
/// Stops what sessions are doing: running commands, cursors, transactions.
fn stop(cx: &Cx, cursor: &dyn Fn(&[(String, String)], &[u8]) -> bool, open: &dyn Fn(&Key) -> bool) {
    for op in cx.srv.ops.lock().unwrap().values() {
        if op.conn != cx.sess.id && get(opt_doc(&op.command, "lsid"), b"id").is_some_and(|i| cursor(&op.users, i.v)) {
            op.killed.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    cx.srv.cursors.lock().unwrap().retain(|_, c| !c.session.as_ref().is_some_and(|s| cursor(&c.owner, s)));
    cx.srv.db.sessions.kill(&cx.srv.db, Some(open));
}
/// endSessions and killSessions. Users reach only their own.
pub fn end(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let of = if cx.name == "endSessions" { "endSessions.endSessionsFromClient" } else { "KillSessionsCmd.killSessions" };
    let all = named(cx, of)?;
    let mut keys = vec![];
    for s in &all {
        check_id(s, of)?;
        keys.push(txn::key(cx, s.v)?);
    }
    let me = cx.sess.users.clone();
    if all.is_empty() {
        // killSessions without any means all of the user's own
        if cx.name == "killSessions" {
            let mine = txn::user_of(&me);
            stop(cx, &|who, _| *who == me[..], &|k| k[16..] == mine[..]);
        }
        return Ok(());
    }
    if cx.name == "endSessions" {
        all.iter().for_each(|s| seen::end(cx, uuid_of(raw_id(s))));
        // cursors stay until they have been idle for long
        keys.iter().for_each(|k| cx.srv.db.sessions.forget(k));
        return Ok(());
    }
    stop(cx, &|who, id| *who == me[..] && all.iter().any(|s| raw_id(s) == id), &|k| keys.contains(k));
    Ok(())
}
pub fn refresh(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let of = "refreshSessions.refreshSessionsFromClient";
    let all = named(cx, of)?;
    all.iter().try_for_each(|s| check_id(s, of))?;
    all.iter().for_each(|s| seen::note(cx, uuid_of(raw_id(s))));
    Ok(())
}
/// killAllSessions, for some users or everybody, and killAllSessionsByPattern.
pub fn end_all(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let pattern = cx.name == "killAllSessionsByPattern";
    let of = if pattern { "KillAllSessionsByPatternCmd.killAllSessionsByPattern" } else { "KillAllSessionsCmd.killAllSessions" };
    let all = named(cx, of)?;
    if all.is_empty() && cx.arg.items().next().is_some() {
        return Ok(());
    }
    // whose sessions, and which one of theirs
    let mut who: Vec<(Vec<u8>, Option<Vec<u8>>)> = vec![];
    for s in &all {
        let known: &[&[u8]] = if pattern { &[b"lsid", b"uid", b"users", b"roles"] } else { &[b"user", b"db"] };
        if let Some(x) = iter(s.v).find(|x| !known.contains(&x.key)) {
            return crate::base::err::unknown_field(&format!("{of}.{}", String::from_utf8_lossy(x.key)));
        }
        if !pattern {
            for k in ["user", "db"] {
                named_by(s, k, &of.to_string())?;
            }
            who.push((txn::user(opt_str(s.v, "user").unwrap(), opt_str(s.v, "db").unwrap()), None));
        } else if let Some(l) = get(s.v, b"lsid") {
            check_id(&l, &format!("{of}.lsid"))?;
            let Some(u) = get(l.v, b"uid").filter(|u| u.t == BIN && u.v.len() == 37) else { return crate::base::err::missing(&format!("{of}.lsid.uid")) };
            who.push((u.v[5..].to_vec(), Some(raw_id(&l).to_vec())));
        } else if let Some(u) = get(s.v, b"uid") {
            check_uid(&u, &format!("{of}.uid"))?;
            who.push((u.v[5..].to_vec(), None));
        }
        // the users and roles of a pattern say in whose name to kill, not what
        for (list, name) in [("users", "user"), ("roles", "role")].iter().filter(|_| pattern) {
            let Some(l) = get(s.v, list.as_bytes()) else { continue };
            if l.t != ARRAY {
                return err(TYPE, format!("BSON field '{of}.{list}' is the wrong type '{}', expected type 'array'", type_name(l.t)));
            }
            for x in l.items() {
                if x.t != DOC {
                    return err(TYPE, format!("BSON field '{of}.{list}.{}' is the wrong type '{}', expected type 'object'", String::from_utf8_lossy(x.key), type_name(x.t)));
                }
                named_by(&x, name, &format!("{of}.{list}"))?;
                named_by(&x, "db", &format!("{of}.{list}"))?;
            }
        }
    }
    if who.is_empty() && !(all.is_empty() || pattern) {
        return Ok(());
    }
    let hit = |uid: &[u8], id: &[u8]| who.is_empty() || who.iter().any(|(u, i)| *u == uid && i.as_ref().is_none_or(|i| *uuid_of(i) == *id));
    stop(cx, &|users, id| hit(&txn::user_of(users), uuid_of(id)), &|k| hit(&k[16..], &k[..16]));
    Ok(())
}
