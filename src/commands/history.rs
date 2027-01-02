//! The change log: who changed what, and when. docs/dashboard.md.
//!
//! Noted are the changes that a person makes on the dashboard, and from every program the commands that change users, roles,
//! collections, indexes and settings. Documents that programs write are not: that would double each of their writes.
//!
//! It is a file of its own beside the data, so that no command can change it: BSON documents, one after the other. Each member of a
//! set notes what was done through it.
use crate::base::clock::now_ms;
use crate::commands::cmd::Cx;
use crate::storage::people::MEMBER_ID;
use crate::types::bson::*;
use crate::base::sys::{DirBuilderExt, OpenOptionsExt};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The directory for the file inside the data directory.
pub const DIR: &str = "changes";
/// A file is this large at most. There are two: the one that is written, and the one before it.
const MOST: u64 = 8 << 20;
/// No entry is as long.
const MOST_ENTRY: usize = 16 << 10;
/// Commands that change who may do what, what there is, or how the server runs. They are noted whoever sends them.
/// A new command stands either here or in NEVER: a test asks each.
const ALWAYS: &[&str] = &[
    "createUser", "updateUser", "dropUser", "dropAllUsersFromDatabase", "grantRolesToUser", "revokeRolesFromUser", "twoStep", "createRole", "updateRole", "dropRole", "dropAllRolesFromDatabase",
    "grantPrivilegesToRole", "revokePrivilegesFromRole", "grantRolesToRole", "revokeRolesFromRole", "create", "drop", "dropDatabase", "renameCollection", "createIndexes", "dropIndexes", "createSearchIndexes", "updateSearchIndex", "dropSearchIndex", "collMod",
    "convertToCapped", "compact", "setParameter", "setClusterParameter", "setDefaultRWConcern", "setFeatureCompatibilityVersion", "setUserWriteBlockMode", "replSetInitiate", "replSetReconfig",
    "replSetStepDown", "replSetStepUp", "replSetFreeze", "replSetMaintenance", "killOp", "restoreBackup", "manageAlerts", "manageS3Access", "manageFileEvents", "manageFileTargets", "manageFileFunctions", "manageBucketCopies", "manageFileTiers", "manageFileJobs", "temporaryS3Keys", "addShard", "removeShard", "addShardToZone", "removeShardFromZone", "updateZoneKeyRange",
    "applyOps", "createBackup", "fsync", "fsyncUnlock", "logRotate", "shutdown", "shardCollection", "reshardCollection", "movePrimary", "moveChunk", "split", "balancerStart", "balancerStop", "configureCollectionBalancing",
    "manageApiKeys", "manageS3Keys", "manageFileDrives", "_mergeAuthzCollections", "profile", "rotateCertificates", "setQuerySettings",
    "removeQuerySettings", "planCacheSetFilter", "planCacheClearFilters", "configureQueryAnalyzer", "setIndexCommitQuorum", "reIndex", "validate",
    "cloneCollectionAsCapped", "autoCompact", "dropConnections", "killAllSessions", "killAllSessionsByPattern", "replSetSyncFrom",
    "replSetResizeOplog", "replSetAbortPrimaryCatchUp", "enableSharding", "refineCollectionShardKey", "unshardCollection", "moveCollection",
    "moveRange", "mergeChunks", "mergeAllChunksOnShard", "clearJumboFlag",
];
/// Commands that only look, say who somebody is, or are about what is on its way: documents, cursors, sessions, caches. (Documents are noted
/// where a person changes them on the dashboard.)
#[cfg(test)]
const NEVER: &[&str] = &[
    "find", "insert", "update", "delete", "getMore", "bulkWrite", "aggregate", "mapReduce", "findAndModify", "count", "distinct", "killCursors",
    "commitTransaction", "abortTransaction", "explain", "hello", "isMaster", "ping", "refreshSessions", "startSession", "endSessions", "killSessions",
    "saslStart", "saslContinue", "authenticate", "logout", "whatsmyuri", "connectionStatus", "listDatabases", "listCollections", "listIndexes",
    "listSearchIndexes", "listCommands", "collStats", "dbStats", "dataSize", "validateDBMetadata", "dbCheck", "dbHash", "filemd5", "currentOp",
    "analyzeShardKey", "buildInfo", "features", "hostInfo", "getCmdLineOpts", "serverStatus", "connPoolStats", "top", "lockInfo", "getLog",
    "getParameter", "getClusterParameter", "getDefaultRWConcern", "usersInfo", "rolesInfo", "invalidateUserCache", "planCacheClear",
    "planCacheListFilters", "flushRouterConfig", "getShardVersion", "shardingState", "isdbgrid", "netstat", "configureFailPoint", "testVersion2",
    "restoreStatus", "filesStatus", "replSetGetStatus", "replSetGetConfig", "replSetGetRBID", "replSetHeartbeat", "replSetRequestVotes",
    "replSetUpdatePosition", "appendOplogNote", "listShards", "getShardMap", "checkMetadataConsistency", "balancerStatus", "balancerCollectionStatus",
];
/// Is it settled whether this command is noted?
#[cfg(test)]
pub fn is_settled(name: &str) -> bool {
    // (members of a set or a cluster send each other those with a _, but for this one)
    ALWAYS.contains(&name) != NEVER.contains(&name) || name.starts_with('_') && name != "_mergeAuthzCollections"
}
/// What createIndexes says when it had nothing to do, as when a program that starts sends it again.
const NOTHING_NEW: &[u8] = b"all indexes already exist";

struct Open {
    file: File,
    len: u64,
}
pub struct History {
    dir: PathBuf,
    open: Mutex<Open>,
}
/// One change. Empty texts and a missing number are left out.
#[derive(Default)]
pub struct Change<'a> {
    pub by: &'a str,
    pub from: &'a str,
    pub via: &'a str,
    pub did: &'a str,
    pub on: &'a str,
    pub what: &'a str,
    pub n: Option<i64>,
}

/// The documents at the beginning of these bytes, and how many bytes they take. What follows them was cut off as it was written.
fn whole(b: &[u8]) -> (Vec<&[u8]>, usize) {
    let (mut all, mut at) = (vec![], 0);
    while let Some(len) = b.get(at..at + 4).map(|l| rd32(l) as usize) {
        let Some(d) = b.get(at..at.saturating_add(len)).filter(|d| len >= 5 && validate_sent(d).is_ok_and(|v| v.len() == len)) else { break };
        all.push(d);
        at += len;
    }
    (all, at)
}
/// Is this the beginning of an entry, which was being written when the server ended? Then there is nothing behind it.
fn is_torn(b: &[u8]) -> bool {
    b.len() < 4 || b.len() < MOST_ENTRY && rd32(b) as usize > b.len() && rd32(b) as usize <= MOST_ENTRY && readable(b).is_empty()
}
/// Has the file from there on nothing to read, and a place where its length reached the disk before what belongs there? Entries are not flushed
/// one by one, so a power cut may leave that, which reads as zeros.
fn never_written(all: &[u8], from: usize) -> bool {
    const SECTOR: usize = 512;
    let mut at = from;
    let mut gap = false;
    while at < all.len() && !gap {
        let end = (at / SECTOR + 1) * SECTOR;
        gap = all[at..end.min(all.len())].iter().all(|b| *b == 0);
        at = end;
    }
    gap && readable(&all[from..]).is_empty()
}
/// All entries, also those behind a damaged part.
fn readable(mut b: &[u8]) -> Vec<&[u8]> {
    let mut all = vec![];
    loop {
        let (some, len) = whole(b);
        all.extend(some);
        b = &b[len..];
        // (each begins with its time, behind its length)
        let Some(next) = (1..b.len().saturating_sub(7)).find(|&i| b[i + 4..].starts_with(b"\x09t\0") && !whole(&b[i..]).0.is_empty()) else { return all };
        b = &b[next..];
    }
}

fn appended(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).mode(0o600).open(path)
}
/// Older versions have left these open to everyone on the machine.
fn close_to_others(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let now = fs::metadata(path)?.permissions().mode();
        if now & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(now & 0o700))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
impl History {
    pub fn open(dir: &Path) -> io::Result<History> {
        // (it tells who uses the database, and the directory around it may have been made by others)
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        close_to_others(dir)?;
        let path = dir.join("changes.bson");
        let mut file = appended(&path)?;
        for p in [&path, &dir.join("changes.old.bson")].into_iter().filter(|p| p.exists()) {
            close_to_others(p)?;
        }
        let old = fs::read(&path)?;
        let mut len = whole(&old).1;
        if is_torn(&old[len..]) || never_written(&old, len) {
            file.set_len(len as u64)?;
        } else if len < old.len() {
            // all that can be read goes on, and the file stays beside it
            let (left, aside) = (readable(&old).concat(), format!("changes.damaged-{}.bson", now_ms()));
            fs::rename(&path, dir.join(&aside))?;
            file = appended(&path)?;
            file.write_all(&left)?;
            file.sync_all()?;
            eprintln!("The log of changes is damaged at byte {len}. What can be read of it goes on, and the damaged file is kept as {}", dir.join(&aside).display());
            len = left.len();
        }
        Ok(History { dir: dir.into(), open: Mutex::new(Open { file, len: len as u64 }) })
    }
    pub fn add(&self, c: &Change) {
        let d = doc(|o| {
            o.date("t", now_ms());
            for (k, v) in [("by", c.by), ("from", c.from), ("via", c.via), ("did", c.did), ("on", c.on), ("what", c.what)] {
                if !v.is_empty() {
                    let cut = (0..=v.len().min(500)).rev().find(|&i| v.is_char_boundary(i)).unwrap_or(0);
                    o.str(k, &v[..cut]);
                }
            }
            c.n.iter().for_each(|n| o.i64("n", *n));
        });
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if open.len + d.len() as u64 > MOST {
            let (now, before) = (self.dir.join("changes.bson"), self.dir.join("changes.old.bson"));
            // (a disk that refuses this lets the file grow, which is better than losing the changes)
            if fs::rename(&now, before).is_ok()
                && let Ok(file) = appended(&now)
            {
                *open = Open { file, len: 0 };
            }
        }
        match open.file.write_all(&d) {
            Ok(()) => open.len += d.len() as u64,
            // what is half there would hide all that comes after it
            Err(e) => {
                let _ = open.file.set_len(open.len);
                crate::base::report::say('W', "CONTROL", &format!("a change could not be noted: {e}"));
            }
        }
    }
    /// The newest first: at most `most` of those that hold `find`, after the first `skip` of them. And whether there are more.
    pub fn read(&self, find: &str, skip: usize, most: usize) -> (Vec<Vec<u8>>, bool) {
        let find = find.to_lowercase();
        let holds = |d: &[u8]| find.is_empty() || ["by", "from", "via", "did", "on", "what"].iter().any(|k| opt_str(d, k).is_some_and(|v| v.to_lowercase().contains(&find)));
        let (mut found, mut passed) = (vec![], 0);
        for name in ["changes.bson", "changes.old.bson"] {
            let bytes = fs::read(self.dir.join(name)).unwrap_or_default();
            for d in readable(&bytes).into_iter().rev().filter(|d| holds(d)) {
                if passed < skip {
                    passed += 1;
                } else if found.len() < most {
                    found.push(d.to_vec());
                } else {
                    return (found, true);
                }
            }
        }
        (found, false)
    }
}

/// An `_id` in the few letters that the log has room for.
fn id_text(id: &El) -> String {
    let mut o = vec![];
    let d = doc(|o| o.el(id));
    crate::types::ejson::write_plain(&d, &mut o).map_or_else(|_| String::new(), |()| String::from_utf8_lossy(&o).into_owned())
}
/// The document that an update or delete names by its `_id`, if it is one statement that does so.
fn named(cx: &Cx, list: &str) -> String {
    let mut all = get(cx.body, list.as_bytes()).filter(|l| l.t == ARRAY).iter().flat_map(|l| l.items()).map(|s| s.v).collect::<Vec<_>>();
    if let Some((_, docs)) = cx.seqs.iter().find(|s| s.0 == list) {
        all.extend(whole(docs).0);
    }
    let [one] = &all[..] else { return String::new() };
    of_filter(&opt_doc(one, "q"))
}
fn of_filter(q: &[u8]) -> String {
    let mut fields = iter(q);
    match (fields.next(), fields.next()) {
        (Some(e), None) if e.key == b"_id" && e.t != DOC => id_text(&e),
        _ => String::new(),
    }
}
/// What more there is to say than the command and where it ran. No values of documents or settings: they may be anything.
fn what(cx: &Cx) -> String {
    let arg = cx.arg.as_str().unwrap_or("");
    match cx.name {
        "createUser" | "updateUser" | "dropUser" | "grantRolesToUser" | "revokeRolesFromUser" | "createRole" | "updateRole" | "dropRole" | "grantPrivilegesToRole" | "revokePrivilegesFromRole" | "grantRolesToRole"
        | "revokeRolesFromRole" => {
            let mut s = arg.to_string();
            // which of its parts, never what is in them
            if cx.name == "updateUser" {
                let parts: Vec<&str> = [("pwd", "password"), ("roles", "roles"), ("customData", "custom data"), ("authenticationRestrictions", "restrictions")].iter().filter(|p| get(cx.body, p.0.as_bytes()).is_some()).map(|p| p.1).collect();
                s = format!("{s}: {}", parts.join(", "));
            }
            s
        }
        "twoStep" => format!("{arg}: {}", match get(cx.body, b"set") {
            None if get(cx.body, b"used").is_some() => "used a spare code",
            None => "turned off",
            Some(d) => opt_str(d.v, "told").unwrap_or("changed"),
        }),
        "renameCollection" => format!("to {}", opt_str(cx.body, "to").unwrap_or("")),
        "createIndexes" | "createSearchIndexes" => get(cx.body, b"indexes").iter().flat_map(|l| l.items()).filter_map(|i| opt_str(i.v, "name")).collect::<Vec<_>>().join(", "),
        "updateSearchIndex" | "dropSearchIndex" => opt_str(cx.body, "name").unwrap_or("").into(),
        "dropIndexes" => get(cx.body, b"index").and_then(|e| e.as_str()).unwrap_or("").into(),
        "setParameter" | "setClusterParameter" => iter(cx.body).skip(1).filter(|e| !e.key.starts_with(b"$") && !matches!(e.key, b"lsid" | b"writeConcern" | b"comment")).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect::<Vec<_>>().join(", "),
        "manageFileEvents" => [arg, opt_str(cx.body, "bucket").unwrap_or("")].join(" "),
        "manageFileTargets" | "manageFileFunctions" | "manageFileTiers" => [arg, opt_str(cx.body, "name").or(opt_str(opt_doc(cx.body, "target"), "name")).unwrap_or("")].join(" "),
        "manageApiKeys" | "manageS3Keys" => [arg, opt_str(cx.body, "label").or(opt_str(cx.body, "id")).unwrap_or("")].join(" ").trim_end().into(),
        "manageFileDrives" => [arg, opt_str(cx.body, "place").unwrap_or("")].join(" ").trim_end().into(),
        "profile" => format!("level {}", cx.arg.whole()),
        "cloneCollectionAsCapped" => format!("to {}", opt_str(cx.body, "toCollection").unwrap_or("")),
        "enableSharding" | "refineCollectionShardKey" | "unshardCollection" | "moveCollection" | "moveRange" | "mergeChunks" | "mergeAllChunksOnShard" | "clearJumboFlag" | "configureQueryAnalyzer" | "replSetSyncFrom" => arg.into(),
        "manageAlerts" | "temporaryS3Keys" | "addShard" | "removeShard" | "addShardToZone" | "removeShardFromZone" | "updateZoneKeyRange" | "shardCollection" | "reshardCollection" | "movePrimary" | "moveChunk" | "split"
        | "configureCollectionBalancing" => arg.into(),
        "manageS3Access" => format!("{arg} {}", opt_str(cx.body, "name").or_else(|| opt_str(cx.body, "user")).unwrap_or("")),
        "manageBucketCopies" => format!("{arg}: {}", opt_str(cx.body, "bucket").unwrap_or("")),
        "manageFileJobs" => [arg, opt_str(cx.body, "kind").or(opt_str(cx.body, "id")).unwrap_or(""), opt_str(cx.body, "bucket").unwrap_or("")].join(" ").trim_end().into(),
        "restoreBackup" => {
            let from = opt_str(cx.body, "backupDir").filter(|d| !d.is_empty()).unwrap_or("the continuous backup");
            let what = ["database", "collection"].iter().filter_map(|k| opt_str(cx.body, k)).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(".");
            if what.is_empty() { format!("from {from}") } else { format!("{what} from {from}") }
        }
        "createBackup" => format!("to {}", opt_str(cx.body, "backupDir").unwrap_or("")),
        "applyOps" => format!("{} operations", get(cx.body, b"applyOps").map_or(0, |l| l.items().count())),
        "update" => named(cx, "updates"),
        "delete" => named(cx, "deletes"),
        "findAndModify" => of_filter(&opt_doc(cx.body, "query")),
        _ => String::new(),
    }
}
/// Notes a command that is over, if it is one that the log is for.
pub fn note(cx: &Cx, failed: Option<&crate::base::err::Err>, reply: &[u8]) {
    let Some(history) = cx.srv.history.get() else { return };
    // what the members of a cluster send each other is noted where a client has asked for it
    if failed.is_some() || cx.sess.ids == [MEMBER_ID] {
        return;
    }
    let always = ALWAYS.contains(&cx.name);
    // these only look, or send a message to try
    if matches!(cx.name, "manageAlerts" | "manageFileEvents" | "manageFileTargets" | "manageFileFunctions" | "manageBucketCopies" | "manageFileTiers" | "manageFileJobs" | "temporaryS3Keys" | "manageApiKeys" | "manageS3Keys" | "manageFileDrives")
        && matches!(cx.arg.as_str(), Some("get" | "list" | "test" | "count"))
    {
        return;
    }
    if cx.name == "manageS3Access" && matches!(cx.arg.as_str(), Some("list" | "check")) {
        return;
    }
    if cx.name == "profile" && !(0..=2).contains(&cx.arg.whole()) && !["slowms", "sampleRate", "filter"].iter().any(|k| cx.has(k)) {
        return;
    }
    if cx.name == "validate" && !["repair", "fixMultikey"].iter().any(|k| opt_bool(cx.body, k, false)) {
        return;
    }
    // (every sign-in with a code says so; a spare one is worth a line)
    if cx.name == "twoStep" && get(opt_doc(cx.body, "used"), b"step").is_some() {
        return;
    }
    if !(always || cx.sess.person && cx.writes()) {
        return;
    }
    if cx.name == "createIndexes" && reply.windows(NOTHING_NEW.len()).any(|w| w == NOTHING_NEW) {
        return;
    }
    let did = &cx.tally.did;
    let n = match cx.name {
        "insert" => Some(did[0]),
        "update" => Some(cx.tally.nmod + did[0]),
        "delete" => Some(did[2]),
        _ => None,
    };
    if n == Some(0) {
        return;
    }
    let what = what(cx);
    // the users and roles that the doors make for keys and settings of their own are noted as what was done with those. What comes over a
    // connection, or from a person on the dashboard, is noted whatever its name is.
    if (cx.sess.makes_keys || cx.sess.id == 0 && !cx.sess.person) && ["agent.", "app.", "s3."].iter().any(|k| what.starts_with(k)) {
        return;
    }
    let arg = cx.arg.as_str().unwrap_or("");
    let on = match cx.name {
        "renameCollection" => arg.to_string(),
        "create" | "drop" | "createIndexes" | "dropIndexes" | "createSearchIndexes" | "updateSearchIndex" | "dropSearchIndex" | "collMod" | "insert" | "update" | "delete" | "findAndModify" | "compact" | "convertToCapped" | "reIndex" | "validate"
        | "cloneCollectionAsCapped" | "setIndexCommitQuorum" | "planCacheSetFilter" | "planCacheClearFilters" => format!("{}.{arg}", cx.db),
        _ => cx.db.to_string(),
    };
    let by = cx.sess.users.iter().map(|u| format!("{}@{}", u.0, u.1)).collect::<Vec<_>>().join(", ");
    history.add(&Change { by: &by, from: &cx.sess.client.to_string(), via: cx.sess.who.app(), did: cx.name, on: &on, what: &what, n });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_newest_come_first_and_half_of_one_is_dropped() {
        let dir = std::env::temp_dir().join(format!("kalkidb-changes-{}", crate::base::hash::hex(&random_bytes::<8>())));
        let h = History::open(&dir).unwrap();
        for who in ["anna@admin", "bob@admin", "anna@admin"] {
            h.add(&Change { by: who, did: "drop", on: "shop.x", ..Default::default() });
        }
        let (all, more) = h.read("", 0, 2);
        assert!(all.len() == 2 && more && opt_str(&all[0], "by") == Some("anna@admin") && opt_str(&all[1], "by") == Some("bob@admin"));
        let (found, more) = h.read("ANNA", 1, 5);
        assert!(found.len() == 1 && !more);
        OpenOptions::new().append(true).open(dir.join("changes.bson")).unwrap().write_all(&[200, 0, 0, 0, 3]).unwrap();
        let h = History::open(&dir).unwrap();
        h.add(&Change { by: "eve@admin", did: "drop", ..Default::default() });
        assert_eq!(h.read("", 0, 9).0.len(), 4);
        fs::remove_dir_all(dir).unwrap();
    }
}
