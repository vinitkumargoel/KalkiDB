//! What a client may ask for around a command: read and write concern, its session and the cluster's time. A single
//! server keeps every promise they can ask of it or refuses; it never passes over one it doesn't understand.
use crate::bson::*;
use crate::err::*;
use crate::expr;

const NUMBERS: &str = "[long, decimal, double, bool, int]";
/// The largest number of members a replica set can have.
const MEMBERS: f64 = 50.0;

fn wrong<T>(field: &str, e: &El, want: &str) -> Res<T> {
    let s = if want.starts_with('[') { "s" } else { "" };
    err(TYPE, format!("BSON field '{field}' is the wrong type '{}', expected type{s} '{want}'", type_name(e.t)))
}
fn stray<T>(of: &str, e: &El) -> Res<T> {
    err(40415, format!("BSON field '{of}.{}' is an unknown field.", String::from_utf8_lossy(e.key)))
}
fn missing<T>(field: &str) -> Res<T> {
    err(40414, format!("BSON field '{field}' is missing but a required field"))
}
fn document(name: &str, e: &El) -> Res<()> {
    if e.t != DOC { wrong(&format!("{name}.{}", String::from_utf8_lossy(e.key)), e, "object") } else { Ok(()) }
}
fn provenance(of: &str, e: &El) -> Res<()> {
    match e.as_str() {
        Some("clientSupplied" | "implicitDefault" | "customDefault" | "getLastErrorDefaults" | "internalWriteDefault") => Ok(()),
        Some(p) => bad(format!("Enumeration value '{p}' for field '{of}.provenance' is not a valid value.")),
        None => wrong(&format!("{of}.provenance"), e, "string"),
    }
}

/// Commands that write, and so take a write concern.
fn writes(name: &str) -> bool {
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
/// Commands that read, and so take a read concern other than "local".
fn reads(name: &str) -> bool {
    matches!(name, "find" | "count" | "distinct" | "aggregate" | "explain" | "getMore")
}

/// Checks a write concern.
pub fn write(name: &str, e: &El) -> Res<()> {
    if e.is_nullish() {
        return Ok(());
    }
    document(name, e)?;
    let of = "WriteConcernOptions";
    let (mut fsync, mut j, mut many, mut mode) = (false, false, false, None);
    for x in iter(e.v) {
        let yes = x.is_num() || x.t == BOOL || x.is_nullish();
        match x.key {
            b"j" | b"fsync" if !yes => return wrong(&format!("{of}.{}", String::from_utf8_lossy(x.key)), &x, NUMBERS),
            b"j" => j = x.truthy(),
            b"fsync" => fsync = x.truthy(),
            b"w" if x.is_num() => {
                let w = x.as_f64();
                if !(0.0..=MEMBERS).contains(&w) {
                    return err(9, format!("w has to be a non-negative number and not greater than 50; found: {}", w as i64));
                }
                many = w as i64 > 1;
            }
            b"w" if x.is_nullish() => mode = Some(""),
            b"w" if x.t == STR => mode = x.as_str(),
            b"w" if x.t == DOC && is_empty(x.v) => return err(9, "tagged write concern requires tags"),
            b"w" if x.t == DOC => {
                if let Some(t) = iter(x.v).find(|t| !t.is_num()) {
                    return err(9, format!("tags must be a single level document with only number values; found: {}", type_name(t.t)));
                }
            }
            b"w" => return err(9, format!("w has to be a number, string, or object; found: {}", type_name(x.t))),
            b"wtimeout" if x.is_num() && (x.as_f64() > i32::MAX as f64 || x.as_f64() < i32::MIN as f64) => return err(9, "wtimeout must be a 32-bit integer"),
            b"wtimeout" | b"getLastError" | b"wOpTime" | b"wElectionId" => {}
            b"provenance" => provenance(of, &x)?,
            _ => return stray(of, &x),
        }
    }
    if fsync && j {
        return err(9, "fsync and j options cannot be used together");
    }
    if !writes(name) {
        return err(72, "Command does not support writeConcern");
    }
    if many {
        return bad("cannot use 'w' > 1 when a host is not replicated");
    }
    match mode {
        Some(m) if m != "majority" => bad(format!("cannot use non-majority 'w' mode \"{m}\" when a host is not a member of a replica set")),
        _ => Ok(()),
    }
}
/// Whether the client asked not to hear how its write went.
pub fn unheard(body: &[u8]) -> bool {
    let wc = opt_doc(body, "writeConcern");
    get(wc, b"w").is_some_and(|w| w.is_num() && w.as_f64() < 1.0) && !opt_bool(wc, "j", false) && !opt_bool(wc, "fsync", false)
}

/// Checks a read concern.
pub fn read(name: &str, e: &El) -> Res<()> {
    if e.is_nullish() {
        return Ok(());
    }
    document(name, e)?;
    let of = "readConcern";
    let (mut level, mut after, mut at) = ("local", None, None);
    for x in iter(e.v).filter(|x| !x.is_nullish()) {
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
                if rd64(x.v) == 0 {
                    return err(72, format!("{key} cannot be a null timestamp"));
                }
                *(if x.key[1] == b'f' { &mut after } else { &mut at }) = Some(());
            }
            b"afterOpTime" if x.t != DOC => return err(10065, "invalid parameter: expected an object (afterOpTime)"),
            b"afterOpTime" if get(x.v, b"ts").is_none() => return missing("OpTimeBase.ts"),
            b"afterOpTime" => after = Some(()),
            b"provenance" => provenance(of, &x)?,
            _ => return stray(of, &x),
        }
    }
    if at.is_some() && level != "snapshot" {
        return err(72, "atClusterTime field can be set only if level is equal to snapshot");
    }
    let snapshot = level == "snapshot";
    if level != "local" && !reads(name) || snapshot && name == "count" {
        let mut shown = expr::json(&El { t: DOC, key: b"", v: e.v });
        if get(e.v, b"provenance").is_none() {
            shown.truncate(shown.len() - 2);
            shown += ", provenance: \"clientSupplied\" }";
        }
        let what = if reads(name) { "read concern snapshot not supported" } else { "read concern not supported" };
        return err(72, format!("Command {name} does not support {{ readConcern: {shown} }} :: caused by :: {what}"));
    }
    if snapshot {
        return err(123, "node needs to be a replica set member to use readConcern: snapshot");
    }
    if after.is_some() && matches!(name, "ping" | "getMore" | "serverStatus" | "validate") {
        return err(72, "afterClusterTime is not allowed for this command");
    }
    if after.is_some() {
        return err(20, "Cannot specify afterClusterTime readConcern without replication enabled");
    }
    if level == "linearizable" {
        return err(123, "node needs to be a replica set member to use read concern");
    }
    Ok(())
}

/// Checks the session a command belongs to.
pub fn session(name: &str, e: &El) -> Res<()> {
    // what every driver sends: one id, 16 bytes
    const PLAIN: &[u8] = b"\x1e\0\0\0\x05id\0\x10\0\0\0\x04";
    if e.t == DOC && e.v.len() == 30 && e.v.starts_with(PLAIN) || e.is_nullish() {
        return Ok(());
    }
    document(name, e)?;
    let field = |k: &str| format!("{name}.lsid.{k}");
    let (mut id, mut inner) = (false, false);
    for x in iter(e.v).filter(|x| !x.is_nullish()) {
        let key = String::from_utf8_lossy(x.key);
        match x.key {
            b"id" | b"txnUUID" | b"uid" if x.t != BIN => return wrong(&field(&key), &x, "binData"),
            b"id" | b"txnUUID" => {
                if x.v[4] != 4 {
                    return err(TYPE, format!("BSON field '{}' is the wrong binData type '{}', expected type 'UUID'", field(&key), subtype(x.v[4])));
                }
                if x.v.len() != 21 {
                    return err(207, "uuid must be a 16-byte binary field with UUID (4) subtype");
                }
                *(if x.key == b"id" { &mut id } else { &mut inner }) = true;
            }
            b"uid" if x.v.len() != 37 => return err(12, format!("Unsupported SHA256Block hash length: {}", x.v.len() - 5)),
            b"uid" => {}
            b"txnNumber" if x.t != I64 => return wrong(&field("txnNumber"), &x, "long"),
            b"txnNumber" => inner = true,
            _ => return stray(&format!("{name}.lsid"), &x),
        }
    }
    if !id {
        return missing(&field("id"));
    }
    if inner {
        return err(72, "Internal sessions are not supported outside of transactions");
    }
    Ok(())
}
fn subtype(t: u8) -> &'static str {
    match t {
        0 => "general",
        1 => "function",
        2 => "binary(deprecated)",
        3 => "UUID(deprecated)",
        5 => "MD5",
        6 => "encrypt",
        7 => "column",
        8 => "sensitive",
        9 => "vector",
        _ => "user",
    }
}

/// Checks the cluster time a client passes along. A single server has none of its own to compare it with.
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
