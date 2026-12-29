//! What a command may say: which options each has, and how those that many share are read (collation, hint, sort, the stable API).
use crate::types::show;
use crate::types::bson::key_str;
use super::*;
/// Does this filter name one document's _id?
pub fn by_id(filter: &[u8]) -> bool {
    iter(filter).any(|e| e.key == b"_id" && !query::is_ops(&e) && e.t != REGEX)
}
/// Options every command takes.
pub fn generic(k: &[u8]) -> bool {
    matches!(
        k,
        b"$db" | b"lsid" | b"$clusterTime" | b"$readPreference" | b"readConcern" | b"writeConcern" | b"maxTimeMS" | b"comment" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" | b"txnNumber" | b"autocommit" | b"startTransaction"
    ) || matches!(k, b"stmtId" | b"$configTime" | b"$topologyTime" | b"$queryOptions" | b"$audit" | b"$client" | b"help" | b"clientOperationKey" | b"mayBypassWriteBlocking" | b"maxTimeMSOpOnly" | b"rawData") || check::internal(k)
}
/// The options of a command, for those whose options MongoDB checks. None: it takes whatever it is given.
pub fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "find" => &["filter", "limit", "singleBatch", "batchSize", "projection", "sort", "skip", "hint", "collation", "let", "max", "min", "returnKey", "showRecordId", "tailable", "awaitData", "noCursorTimeout", "allowPartialResults", "allowDiskUse", "oplogReplay", "includeQueryStatsMetrics", "collectionUUID"],
        "insert" => &["documents", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "collectionUUID"],
        "update" => &["updates", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"],
        "delete" => &["deletes", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"],
        "aggregate" => &["pipeline", "includeQueryStatsMetrics", "cursor", "allowDiskUse", "hint", "collation", "let", "explain", "bypassDocumentValidation", "collectionUUID"],
        "findAndModify" | "findandmodify" => &["query", "update", "remove", "sort", "new", "fields", "upsert", "arrayFilters", "hint", "collation", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement"],
        "count" => &["query", "includeQueryStatsMetrics", "limit", "skip", "hint", "collation", "fields"],
        "mapReduce" | "mapreduce" => &["map", "reduce", "out", "query", "sort", "collation", "limit", "finalize", "scope", "jsMode", "verbose", "bypassDocumentValidation"],
        "distinct" => &["key", "includeQueryStatsMetrics", "query", "collation", "hint"],
        "getMore" => &["collection", "batchSize", "includeQueryStatsMetrics", "term", "lastKnownCommittedOpTime"],
        "bulkWrite" => &["ops", "nsInfo", "ordered", "errorsOnly", "cursor", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds"],
        "killCursors" => &["cursors"],
        "commitTransaction" | "abortTransaction" => &["txnRetryCounter", "recoveryToken"],
        "explain" => &["verbosity"],
        "create" => &[
            "capped",
            "size",
            "max",
            "validator",
            "validationLevel",
            "validationAction",
            "indexOptionDefaults",
            "viewOn",
            "pipeline",
            "collation",
            "timeseries",
            "clusteredIndex",
            "expireAfterSeconds",
            "changeStreamPreAndPostImages",
            "storageEngine",
            "idIndex",
            "encryptedFields",
            "temp",
            "flags",
        ],
        "setIndexCommitQuorum" => &["indexNames", "commitQuorum"],
        "createIndexes" => &["indexes", "commitQuorum", "ignoreUnknownIndexOptions", "collectionUUID"],
        "dropIndexes" | "deleteIndexes" => &["index", "collectionUUID"],
        "collMod" => &["index", "validator", "validationLevel", "validationAction", "viewOn", "pipeline", "timeseries", "expireAfterSeconds", "changeStreamPreAndPostImages", "cappedSize", "cappedMax", "dryRun", "collectionUUID"],
        "renameCollection" => &["to", "dropTarget", "stayTemp", "collectionUUID"],
        "drop" => &["collectionUUID"],
        "listCollections" => &["filter", "nameOnly", "authorizedCollections", "cursor"],
        "listIndexes" => &["cursor", "includeBuildUUIDs", "includeIndexBuildInfo"],
        "listDatabases" => &["filter", "nameOnly", "authorizedDatabases"],
        "compact" => &["force", "freeSpaceTargetMB", "dryRun"],
        "collStats" => &["scale"],
        "dbStats" => &["scale", "freeStorage"],
        "profile" => &["slowms", "sampleRate", "filter"],
        "analyzeShardKey" => &["key", "keyCharacteristics", "readWriteDistribution", "sampleRate", "sampleSize"],
        "configureQueryAnalyzer" => &["mode", "samplesPerSecond"],
        "saslStart" => &["mechanism", "payload", "options", "autoAuthorize"],
        "saslContinue" => &["conversationId", "payload"],
        "authenticate" => &["mechanism", "user"],
        "logout" => &[],
        "rotateCertificates" => &["message"],
        "connectionStatus" => &["showPrivileges"],
        "fsync" => &["lock", "fsyncLockAcquisitionTimeoutMillis", "forBackup"],
        "createBackup" => &["backupDir"],
        "fsyncUnlock" => return None, // it takes anything
        "ping" | "dropDatabase" | "endSessions" | "refreshSessions" | "buildInfo" | "buildinfo" | "hostInfo" => &[],
        _ => return cluster::options(name).or_else(|| shard::options(name)).or_else(|| users::options(name)).or_else(|| server::options(name)).or_else(|| upkeep::options(name)).or_else(|| state::options(name)),
    })
}
pub(super) fn takes(name: &str, k: &[u8]) -> bool {
    generic(k) || options(name).is_none_or(|o| o.iter().any(|x| x.as_bytes() == k))
}
pub(super) fn unknown<T>(name: &str, k: &[u8]) -> Res<T> {
    if k == b"jsonSchema" {
        return err(IDL_UNKNOWN_FIELD_POSSIBLE_MONGOCRYPTD, format!("BSON field '{name}.jsonSchema' is an unknown field. This command may be meant for a mongocryptd process."));
    }
    err(IDL_UNKNOWN_FIELD, format!("BSON field '{name}.{}' is an unknown field.", String::from_utf8_lossy(k)))
}
/// A misspelled option must not be passed over: a find whose filter is ignored finds everything.
pub fn known(name: &str, body: &[u8]) -> Res<()> {
    names(name, body)?;
    iter(body).skip(1).try_for_each(|e| check::option(name, &e, body))
}
/// The same, but looks only at the names.
pub(super) fn names(name: &str, body: &[u8]) -> Res<()> {
    let Some(o) = options(name) else { return Ok(()) };
    match iter(body).skip(1).find(|e| !generic(e.key) && !o.iter().any(|x| x.as_bytes() == e.key)) {
        Some(e) => unknown(name, e.key),
        None => Ok(()),
    }
}
/// The collation a command or statement asks for. None: it leaves that to the collection.
pub fn collation(name: &str, d: &[u8]) -> Res<Option<Rule>> {
    match get(d, b"collation") {
        None => Ok(None),
        Some(e) if e.t == NULL || e.t == DOC && is_empty(e.v) => Ok(None),
        Some(e) if e.t == DOC => collation::read(e.v).map(Some),
        Some(e) => err(TYPE, format!("BSON field '{name}.collation' is the wrong type '{}', expected type 'object'", type_name(e.t))),
    }
}
/// Makes comparisons follow the collation that `d` asks for, or else the collection's own.
pub fn collate(name: &str, d: &[u8], c: Option<&Coll>) -> Res<()> {
    collation::set(match collation(name, d)? {
        Some(r) if c.is_some_and(|c| c.is_view() && !collation::same(r, c.rule)) => return err(OPTION_NOT_SUPPORTED_ON_VIEW, "Cannot override a view's default collation"),
        Some(r) => r,
        None => c.and_then(|c| c.rule),
    });
    Ok(())
}
/// The commands of MongoDB's stable API that exist here.
pub(super) const STABLE: &[&str] = &[
    "abortTransaction", "aggregate", "bulkWrite", "collMod", "commitTransaction", "count", "create", "createIndexes", "delete", "drop", "dropDatabase", "dropIndexes", "endSessions", "explain", "find", "findAndModify", "getMore", "hello", "insert",
    "killCursors", "listCollections", "listDatabases", "listIndexes", "ping", "refreshSessions", "renameCollection", "saslContinue", "saslStart", "update",
];
/// Refuses fields of a command that are not in the stable API.
pub(super) fn stable(name: &str, e: &El) -> Res<()> {
    let k = key_str(e.key)?;
    let not = match (name, k) {
        ("aggregate" | "count" | "delete" | "find" | "insert" | "update", "collectionUUID") => true,
        ("aggregate", "explain" | "isMapReduceCommand" | "resumeToken" | "startAt" | "requestResumeToken") => true,
        ("find", "awaitData" | "max" | "min" | "noCursorTimeout" | "oplogReplay" | "readOnce" | "returnKey" | "showRecordId" | "tailable" | "term" | "$_requestResumeToken" | "$_resumeAfter" | "$_startAt") => true,
        ("getMore", "term" | "lastKnownCommittedOpTime") => true,
        ("count", "fields") => true,
        ("listIndexes", "includeBuildUUIDs" | "includeIndexBuildInfo") => true,
        ("create", "changeStreamPreAndPostImages" | "encryptedFields" | "flags" | "indexOptionDefaults" | "max" | "size" | "storageEngine") => true,
        ("collMod", "changeStreamPreAndPostImages" | "dryRun" | "cappedSize" | "cappedMax" | "recordPreImages") => true,
        ("update", "updates") if e.t == ARRAY => return if e.items().any(|u| u.t == DOC && get(u.v, b"sort").is_some()) { unstable("sort") } else { Ok(()) },
        _ => false,
    };
    if not { unstable(k) } else { Ok(()) }
}
fn unstable(k: &str) -> Res<()> {
    err(API_STRICT_ERROR, format!("BSON field '{k}' is not allowed with apiStrict:true."))
}
pub fn hint(d: &[u8]) -> Res<Option<Vec<u8>>> {
    let Some(h) = get(d, b"hint").filter(|h| !(h.t == DOC && is_empty(h.v))) else { return Ok(None) };
    if h.t == DOC
        && let Some(n) = get(h.v, b"$natural")
        && !(iter(h.v).count() == 1 && n.is_num() && n.as_f64().abs() == 1.0)
    {
        return bad("$natural hint cannot be set to a value other than -1 or 1.");
    }
    let mut o = Vec::new();
    let a = o.begin();
    o.raw(h.t, b"", h.v);
    o.end(a);
    Ok(Some(o))
}
/// A sort by $natural leaves no choice for a hint.
pub fn natural(sort: &expr::SortSpec, d: &[u8]) -> Res<()> {
    let Some((_, back)) = sort.first().filter(|s| s.0.s == "$natural") else { return Ok(()) };
    let Some(h) = get(d, b"hint").filter(|h| !(h.t == DOC && is_empty(h.v))) else { return Ok(()) };
    match get(h.v, b"$natural").filter(|_| h.t == DOC) {
        None => bad("index hint not allowed with $natural sort order"),
        Some(n) if (n.as_f64() < 0.0) != *back => bad("$natural hint must be in the same direction as $natural sort order"),
        _ => Ok(()),
    }
}
pub fn sort(d: &[u8], key: &str) -> Res<expr::SortSpec> {
    match get(d, key.as_bytes()) {
        Some(s) if s.t == DOC && iter(s.v).any(|e| e.key == b"$natural") => {
            let mut it = iter(s.v);
            let back = match (it.next().unwrap(), it.next()) {
                (e, None) if e.is_num() && e.as_f64().abs() == 1.0 => e.as_f64() < 0.0,
                _ => return bad("$natural sort cannot be set to a value other than -1 or 1."),
            };
            Ok(vec![(query::Path::new("$natural"), back)])
        }
        Some(s) if s.t == DOC => {
            iter(s.v).try_for_each(|e| field_path(&String::from_utf8_lossy(e.key)))?;
            if iter(s.v).count() > 32 {
                return err(13103, "too many compound keys");
            }
            let one = |e: &El| match (e.is_num().then(|| e.whole()), e.t) {
                (Some(1), _) => Ok((query::Path::new(key_str(e.key)?), false)),
                (Some(-1), _) => Ok((query::Path::new(key_str(e.key)?), true)),
                _ if e.is_num() => err(15975, "$sort key ordering must be 1 (for ascending) or -1 (for descending)"),
                (_, DOC) => match get(e.v, b"$meta") {
                    Some(m) if iter(e.v).count() == 1 => meta::sort_path(&m).map(|p| (p, true)),
                    Some(_) => err(PARSE, "Cannot have additional keys in a $meta sort specification"),
                    _ => err(17312, "$meta is the only expression supported by $sort right now"),
                },
                _ => err(15974, format!("Illegal key in $sort specification: {}: {}", String::from_utf8_lossy(e.key), show::json(e))),
            };
            let mut v = vec![];
            for e in iter(s.v) {
                v.push(one(&e)?);
                crate::language::args::once(&v)?;
            }
            Ok(v)
        }
        None => Ok(vec![]),
        Some(s) if s.t == NULL => Ok(vec![]),
        Some(s) => err(TYPE, format!("BSON field 'sort' is the wrong type '{}', expected type 'object'", type_name(s.t))),
    }
}
