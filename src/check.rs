//! What MongoDB asks of the options that every command takes, and of the words with which a client introduces itself.
//! Read and write concerns, sessions and transactions are checked where they are used.
use crate::bson::*;
use crate::err::*;
use crate::shape;
use crate::work;
use std::collections::HashSet;

fn wrong<T>(at: &str, t: u8, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{at}' is the wrong type '{}', expected type{want}", type_name(t)))
}
fn is(at: &str, e: &El, t: u8) -> Res<()> {
    if e.t == t { Ok(()) } else { wrong(at, e.t, &format!(" '{}'", type_name(t))) }
}
pub fn absent<T>(at: &str) -> Res<T> {
    err(40414, format!("BSON field '{at}' is missing but a required field"))
}
/// Options that clients have no use for, because members of a cluster send them to each other.
pub fn internal(k: &[u8]) -> bool {
    if matches!(k, b"_range" | b"_quiet" | b"_uuid" | b"_there" | b"_moved" | b"_asks" | b"_began" | b"_open") {
        return crate::mesh::part() == crate::mesh::Part::Shard;
    }
    if k == b"$as" {
        return crate::mesh::part() == crate::mesh::Part::Config;
    }
    matches!(k, b"$configServerState" | b"$replData" | b"$oplogQueryData" | b"$traceCtx" | b"tracking_info" | b"coordinator" | b"expectPrefix" | b"databaseVersion" | b"shardVersion" | b"requestGossipRoutingCache" | b"versionContext")
}
/// How MongoDB reads the value of an option.
enum Kind {
    /// true or false, and nothing else
    Strict,
    /// true, false or null
    Bool,
    /// Also numbers. The types that the error lists, in its order.
    Lax(&'static str),
    Number(&'static str),
    /// true, false or null, by the message of other fields
    Yes,
    /// A number from 0
    Count(&'static str),
    Doc,
    List,
    /// A list with values of one type
    Of(u8),
    Hint,
    /// Not to be left empty
    Must(u8),
    /// The size of the first batch, in a document
    Batch,
    /// The oldest options of find
    Old(u8),
}
fn kind(cmd: &str, e: &El) -> Option<Kind> {
    use Kind::*;
    let k = e.key;
    const NUMS: &str = "[long, double, int, decimal, bool]";
    Some(match (cmd, k) {
        (_, b"hint") => Hint,
        ("find" | "aggregate" | "count" | "distinct", b"includeQueryStatsMetrics") => Strict,
        ("find", b"singleBatch" | b"returnKey" | b"showRecordId" | b"tailable" | b"awaitData" | b"noCursorTimeout" | b"allowPartialResults" | b"allowDiskUse") => Strict,
        ("find", b"limit" | b"skip" | b"batchSize") => Count("[decimal, int, long, double]"),
        ("find", b"filter" | b"projection" | b"sort" | b"collation" | b"min" | b"max") => Old(DOC),
        ("find", b"oplogReplay") => Old(BOOL),
        ("planCacheClearFilters" | "planCacheSetFilter", _) => return None,
        (_, b"let" | b"collation") => Doc,
        ("aggregate", b"allowDiskUse") => Strict,
        ("aggregate", b"bypassDocumentValidation") => Lax("[decimal, long, int, bool, double]"),
        ("mapReduce" | "mapreduce", b"jsMode" | b"verbose" | b"bypassDocumentValidation") => Yes,
        ("convertToCapped", b"bypassDocumentValidation") => return None,
        (_, b"bypassDocumentValidation") => Lax(NUMS),
        ("mapReduce" | "mapreduce", b"query" | b"sort") => Doc,
        ("mapReduce" | "mapreduce", b"limit") => Number("[decimal, int, long, double]"),
        ("count", b"skip") => Count("[long, int, decimal, double]"),
        ("distinct", b"key") => Must(STR),
        ("insert" | "update" | "delete", b"ordered") => Bool,
        ("insert" | "update", b"bypassEmptyTsReplacement") => Strict,
        ("insert", b"documents") | ("update", b"updates") | ("delete", b"deletes") => List,
        ("insert" | "update" | "delete", b"stmtIds") => Of(I32),
        ("findAndModify" | "findandmodify", b"remove" | b"new" | b"upsert") => Lax(NUMS),
        ("findAndModify" | "findandmodify", b"fields") => Doc,
        ("findAndModify" | "findandmodify", b"arrayFilters") => Of(DOC),
        ("getMore", b"getMore") => Must(I64),
        ("getMore", b"collection") => Must(STR),
        ("getMore", b"batchSize") => Count("[long, int, decimal, double]"),
        ("killCursors", b"cursors") => Must(ARRAY),
        ("listDatabases", b"nameOnly") => Lax("[int, decimal, long, double, bool]"),
        ("listCollections", b"nameOnly" | b"authorizedCollections") | ("listDatabases", b"authorizedDatabases") => Bool,
        ("listCollections" | "listIndexes", b"cursor") => Batch,
        ("listIndexes", b"includeBuildUUIDs" | b"includeIndexBuildInfo") => Lax(NUMS),
        _ => return None,
    })
}
fn value(at: &str, name: &str, k: Kind, e: &El) -> Res<()> {
    use Kind::*;
    let none = matches!(e.t, NULL | UNDEF);
    match k {
        Strict if e.t != BOOL => err(TYPE, format!("Field '{name}' should be a boolean value, but found: {}", type_name(e.t))),
        Yes => is(at, e, BOOL),
        Old(t) if e.t != t => err(TYPE, format!("Expected field {name} to be of type {}", type_name(t))),
        Hint if !matches!(e.t, STR | DOC) => err(PARSE, "Hint must be a string or an object"),
        Must(_) if none => absent(at),
        _ if none => Ok(()),
        Bool => is(at, e, BOOL),
        Lax(_) if e.t == BOOL || e.is_num() => Ok(()),
        Count(types) | Number(types) if !e.is_num() => wrong(at, e.t, &format!("s '{types}'")),
        Lax(types) if !e.is_num() => wrong(at, e.t, &format!("s '{types}'")),
        Count(_) => match e.whole() {
            n if n < 0 => bad(format!("BSON field '{name}' value must be >= 0, actual value '{n}'")),
            _ => Ok(()),
        },
        Doc => is(at, e, DOC),
        List => is(at, e, ARRAY),
        Of(t) => {
            is(at, e, ARRAY)?;
            e.items().filter(|x| t != DOC || x.t != NULL).try_for_each(|x| is(&format!("{at}.{}", String::from_utf8_lossy(x.key)), &x, t))
        }
        Must(t) => is(at, e, t),
        Batch if e.t != DOC => is(at, e, DOC),
        Batch => e.items().try_for_each(|x| match x.key {
            b"batchSize" => value(&format!("{at}.batchSize"), "batchSize", Count("[int, double, decimal, long]"), &x),
            k => err(40415, format!("BSON field '{at}.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }),
        _ => Ok(()),
    }
}
/// Checks an option that belongs to one command.
fn own(cmd: &str, e: &El, body: &[u8]) -> Res<()> {
    match (cmd, e.key) {
        ("find", b"awaitData") if e.t == BOOL && e.truthy() && !opt_bool(body, "tailable", false) => return err(PARSE, "Cannot set 'awaitData' without also setting 'tailable'"),
        ("getMore", b"collection") if e.as_str() == Some("") => return err(73, "Collection names cannot be empty"),
        _ => {}
    }
    if let Some(k) = kind(cmd, e) {
        let name = std::str::from_utf8(e.key).unwrap_or("");
        // most values are right, and the text for the error is only made for others
        return if fits(&k, e) { Ok(()) } else { value(&format!("{cmd}.{name}"), name, k, e) };
    }
    match (cmd, e.key) {
        ("count", b"limit") if !e.is_num() => bad("limit value is not a valid number"),
        ("count", b"limit") => match whole_ms("", "limit", e)? {
            i64::MIN => bad("limit value for count cannot be min long"),
            _ => Ok(()),
        },
        ("aggregate", b"cursor") if e.t != DOC => err(TYPE, "cursor field must be missing or an object"),
        ("aggregate", b"cursor") => e.items().try_for_each(|x| match x.key {
            b"batchSize" => value("cursor.batchSize", "batchSize", Kind::Count("[int, double, decimal, long]"), &x),
            k => err(40415, format!("BSON field 'cursor.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }),
        ("aggregate", b"explain") if e.t != BOOL => err(TYPE, "explain must be a boolean"),
        _ => shape::field(if cmd == "findandmodify" { "findAndModify" } else { cmd }, e),
    }
}
fn fits(k: &Kind, e: &El) -> bool {
    match k {
        Kind::Strict | Kind::Bool | Kind::Yes | Kind::Lax(_) => e.t == BOOL,
        Kind::Doc => e.t == DOC,
        Kind::List => e.t == ARRAY,
        Kind::Must(t) | Kind::Old(t) => e.t == *t,
        Kind::Hint => matches!(e.t, DOC | STR),
        Kind::Number(_) => e.is_num(),
        Kind::Count(_) => e.t == I32 && e.as_i64().is_some_and(|n| n >= 0),
        Kind::Of(_) | Kind::Batch => false,
    }
}
/// Checks the parts of one statement of an update or delete. A filter of a wrong type must not count as an empty one.
pub fn statement(cmd: &str, s: &[u8]) -> Res<()> {
    let update = cmd == "update";
    let at = |k: &[u8]| format!("{cmd}.{cmd}s.{}", String::from_utf8_lossy(k));
    for e in iter(s) {
        let k = match e.key {
            b"q" if e.t == DOC => continue,
            b"q" => Kind::Must(DOC),
            b"hint" => Kind::Hint,
            b"collation" => Kind::Doc,
            b"c" if update => Kind::Doc,
            b"multi" | b"upsert" if update => Kind::Bool,
            b"upsertSupplied" if update => Kind::Strict,
            b"arrayFilters" if update => Kind::Of(DOC),
            b"u" if update => {
                match e.t {
                    DOC => {}
                    ARRAY => {
                        for x in e.items() {
                            if x.t != DOC {
                                return err(TYPE, "Each element of the 'pipeline' array must be an object");
                            }
                            if x.items().count() != 1 {
                                return err(40323, "A pipeline stage specification object must contain exactly one field.");
                            }
                        }
                    }
                    _ => return err(PARSE, "Update argument must be either an object or an array"),
                }
                continue;
            }
            b"limit" if !update && e.is_num() => {
                let n = e.as_f64();
                if n != 0.0 && n != 1.0 {
                    return err(PARSE, format!("The limit field in delete objects must be 0 or 1. Got {}", crate::show::general(n, 6)));
                }
                continue;
            }
            _ => continue,
        };
        if !fits(&k, &e) {
            value(&at(e.key), std::str::from_utf8(e.key).unwrap_or(""), k, &e)?;
        }
    }
    for k in if update { &["q", "u"] } else { &["limit", "q"] } {
        if get(s, k.as_bytes()).is_none() {
            return absent(&at(k.as_bytes()));
        }
    }
    Ok(())
}
/// A number as C's %g writes it.
pub fn shown(n: f64) -> String {
    if n != 0.0 && n.abs() < 1e-4 {
        let t = format!("{n:.5e}");
        let (m, e) = t.split_once("e-").unwrap_or((&t, "0"));
        return format!("{}e-{e:0>2}", m.trim_end_matches('0').trim_end_matches('.'));
    }
    if n.abs() < 1e6 || !n.is_finite() {
        return n.to_string().to_lowercase();
    }
    let t = format!("{n:.5e}");
    let (m, e) = t.split_once('e').unwrap_or((&t, "0"));
    format!("{}e+{e:0>2}", m.trim_end_matches('0').trim_end_matches('.'))
}
/// Checks one option of a command.
pub fn option(cmd: &str, e: &El, body: &[u8]) -> Res<()> {
    let k = e.key;
    // what nearly every command brings, as it should be
    if matches!((k, e.t), (b"$db", STR) | (b"lsid" | b"$clusterTime" | b"filter", DOC) | (b"documents" | b"updates" | b"deletes", ARRAY)) {
        return Ok(());
    }
    let at = || format!("{cmd}.{}", String::from_utf8_lossy(k));
    let none = matches!(e.t, NULL | UNDEF);
    match k {
        b"$db" if none => absent(&at()),
        b"$db" if e.t != STR => is(&at(), e, STR),
        b"rawData" => match e.t {
            BOOL if !e.truthy() || takes_raw(cmd) => Ok(()),
            BOOL => err(72, "Command does not support the rawData option"),
            t => err(TYPE, format!("Field 'rawData' should be a boolean value, but found: {}", type_name(t))),
        },
        b"shardVersion" => match e.t {
            DOC if get(e.v, b"e").is_none() => absent("ShardVersion.e"),
            DOC => Ok(()),
            _ => err(10065, "invalid parameter: expected an object (shardVersion)"),
        },
        _ if none => own(cmd, e, body),
        b"maxTimeMS" => {
            let n = whole_ms(&at(), "maxTimeMS", e)?;
            let bound = if n < 0 { ">= 0" } else { "<= 2147483647" };
            if (0..=i32::MAX as i64).contains(&n) { Ok(()) } else { bad(format!("BSON field 'maxTimeMS' value must be {bound}, actual value '{n}'")) }
        }
        b"maxTimeMSOpOnly" => match whole_ms(&at(), "maxTimeMSOpOnly", e)? {
            0..=2147483747 => err(72, "Can not specify maxTimeMSOpOnly for non internal clients"),
            n => bad(format!("{n} value for maxTimeMSOpOnly is out of range [0, 2147483747]")),
        },
        b"$readPreference" => is(&at(), e, DOC).and_then(|_| read_preference(e.v)),
        b"$client" => is(&at(), e, DOC).and_then(|_| client(e)),
        b"$audit" => match get(e.v, b"$impersonatedRoles") {
            _ if e.t != DOC => is(&at(), e, DOC),
            None => absent(&format!("{}.$impersonatedRoles", at())),
            Some(r) => is(&format!("{}.$impersonatedRoles", at()), &r, ARRAY),
        },
        b"databaseVersion" if e.t == DOC && get(e.v, b"lastMod").is_none() => absent("DatabaseVersion.lastMod"),
        b"versionContext" if e.t == DOC && get(e.v, b"OFCV").is_none() => absent("VersionContextMetadata.OFCV"),
        b"databaseVersion" | b"versionContext" | b"$configServerState" | b"$traceCtx" | b"tracking_info" | b"$queryOptions" => is(&at(), e, DOC),
        b"$configTime" | b"$topologyTime" => is(&at(), e, TS),
        b"help" | b"mayBypassWriteBlocking" | b"coordinator" | b"expectPrefix" | b"apiStrict" | b"apiDeprecationErrors" => is(&at(), e, BOOL),
        b"apiVersion" => is(&at(), e, STR),
        b"stmtId" => is(&at(), e, I32),
        b"collectionUUID" if takes_uuid(cmd) => is(&at(), e, BIN).and_then(|_| crate::session::check_uuid(e, &at())),
        b"term" if cmd == "getMore" => is(&at(), e, I64),
        b"lastKnownCommittedOpTime" if cmd == "getMore" && e.t != DOC => err(10065, "invalid parameter: expected an object (lastKnownCommittedOpTime)"),
        b"clientOperationKey" => is(&at(), e, BIN),
        b"requestGossipRoutingCache" => is(&at(), e, ARRAY),
        _ => own(cmd, e, body),
    }
}
/// The commands that can be told which collection is meant by its UUID.
pub fn takes_uuid(cmd: &str) -> bool {
    matches!(cmd, "find" | "aggregate" | "insert" | "update" | "delete" | "createIndexes" | "dropIndexes" | "collMod" | "drop" | "renameCollection")
}
/// The commands that read or write the documents of a collection, or say how it is made.
fn takes_raw(cmd: &str) -> bool {
    matches!(cmd, "find" | "aggregate" | "count" | "distinct" | "getMore" | "killCursors" | "explain" | "insert" | "update" | "delete" | "findAndModify" | "findandmodify" | "bulkWrite")
        || matches!(cmd, "create" | "collMod" | "collStats" | "collstats" | "createIndexes" | "dropIndexes" | "deleteIndexes" | "listIndexes" | "listCollections" | "drop" | "renameCollection" | "dataSize" | "planCacheClear")
}
fn whole_ms(at: &str, name: &str, e: &El) -> Res<i64> {
    if !e.is_num() {
        return wrong(at, e.t, "s '[long, int, double, decimal]'");
    }
    if let Some(n) = e.as_i64().filter(|n| e.t != DOUBLE || e.as_f64() == *n as f64) {
        return Ok(n);
    }
    let shown = crate::expr::json(e);
    match e.as_f64() {
        f if f.is_nan() => err(9, format!("Expected an integer, but found NaN in: {name}: nan")),
        f if e.t == DOUBLE && f.abs() < 9.2e18 => err(9, format!("Expected an integer: {name}: {shown}")),
        _ => err(9, format!("Cannot represent as a 64-bit integer: {name}: {shown}")),
    }
}
fn read_preference(d: &[u8]) -> Res<()> {
    const MODES: [&str; 5] = ["primary", "primaryPreferred", "secondary", "secondaryPreferred", "nearest"];
    let there = |k: &str| get(d, k.as_bytes()).filter(|e| !e.is_nullish());
    let Some(m) = there("mode") else { return absent("readPreference.mode") };
    is("readPreference.mode", &m, STR)?;
    let mode = m.as_str().unwrap_or("");
    if !MODES.contains(&mode) {
        return bad(format!("Enumeration value '{mode}' for field 'readPreference.mode' is not a valid value."));
    }
    let primary = mode == "primary";
    if let Some(t) = there("tags") {
        is("readPreference.tags", &t, ARRAY)?;
        if primary && t.items().any(|x| x.t != DOC || !is_empty(x.v)) {
            return bad("Only empty tags are allowed with primary read preference");
        }
    }
    if let Some(s) = there("maxStalenessSeconds") {
        if !s.is_num() {
            return wrong("readPreference.maxStalenessSeconds", s.t, "s '[long, int, decimal, double]'");
        }
        match s.whole() {
            n if n < 0 => return bad("maxStalenessSeconds must be a non-negative integer"),
            1.. if primary => return bad("maxStalenessSeconds can not be set for the primary mode"),
            1..90 => return err(160, "maxStalenessSeconds value cannot be less than 90"),
            _ => {}
        }
    }
    if let Some(h) = there("hedge") {
        is("readPreference.hedge", &h, DOC)?;
        if let Some(x) = iter(h.v).find(|x| x.key != b"enabled") {
            return err(40415, format!("BSON field 'readPreference.hedge.{}' is an unknown field.", String::from_utf8_lossy(x.key)));
        }
        if let Some(on) = get(h.v, b"enabled").filter(|e| !e.is_nullish()) {
            is("readPreference.hedge.enabled", &on, BOOL)?;
            if primary && on.truthy() {
                return err(72, "cannot enable hedging for $readPreference mode \"primaryOnly\"");
            }
        }
    }
    Ok(())
}
/// What a driver says of itself: the program, the driver and the system.
pub fn client(e: &El) -> Res<()> {
    const END: &str = "in the client metadata document";
    if e.t != DOC {
        return err(TYPE, "The client metadata document must be a document");
    }
    if e.v.len() > 512 {
        return err(185, "The client metadata document must be less than or equal to 512 bytes");
    }
    for (part, needs) in [("application", &[][..]), ("driver", &["name", "version"]), ("os", &["type"])] {
        let Some(p) = get(e.v, part.as_bytes()) else {
            if needs.is_empty() {
                continue;
            }
            return err(183, format!("Missing required sub-document '{part}' {END}"));
        };
        if p.t != DOC {
            return err(TYPE, format!("The '{part}' field is required to be a BSON document {END}"));
        }
        for k in if needs.is_empty() { &["name"] } else { needs } {
            match get(p.v, k.as_bytes()) {
                None if needs.is_empty() => {}
                None => return err(183, format!("Missing required field '{part}.{k}' {END}")),
                Some(x) if x.t != STR => return err(TYPE, format!("The '{part}.{k}' field must be a string {END}")),
                Some(x) if needs.is_empty() && x.as_str().is_some_and(|s| s.len() > 128) => return err(184, format!("The '{part}.{k}' field must be less then or equal to 128 bytes {END}")),
                _ => {}
            }
        }
    }
    Ok(())
}
/// The options of hello and its older names.
pub fn hello(cmd: &str, body: &[u8]) -> Res<()> {
    for e in iter(body).skip(1) {
        let at = || format!("{cmd}.{}", String::from_utf8_lossy(e.key));
        match e.key {
            b"client" => client(&e)?,
            _ if matches!(e.t, NULL | UNDEF) => {}
            b"helloOk" if e.t != BOOL && !e.is_num() => return wrong(&at(), e.t, "s '[int, double, decimal, long, bool]'"),
            b"hostInfo" => is(&at(), &e, STR)?,
            b"loadBalanced" => is(&at(), &e, BOOL)?,
            b"compression" => {
                is(&at(), &e, ARRAY)?;
                if let Some(x) = e.items().find(|x| x.t != STR && !x.is_nullish()) {
                    is(&format!("{}.{}", at(), String::from_utf8_lossy(x.key)), &x, STR)?;
                }
            }
            b"internalClient" => {
                is(&at(), &e, DOC)?;
                if get(e.v, b"maxWireVersion").is_none() {
                    return absent(&format!("{}.maxWireVersion", at()));
                }
            }
            b"topologyVersion" => {
                is(&at(), &e, DOC)?;
                if let Some(k) = ["counter", "processId"].iter().find(|k| get(e.v, k.as_bytes()).is_none()) {
                    return absent(&format!("{}.{k}", at()));
                }
                is(&format!("{}.processId", at()), &get(e.v, b"processId").unwrap(), OID)?;
                is(&format!("{}.counter", at()), &get(e.v, b"counter").unwrap(), I64)?;
            }
            b"maxAwaitTimeMS" if !e.is_num() => return wrong(&at(), e.t, "s '[double, decimal, long, int]'"),
            b"maxAwaitTimeMS" if e.as_i64().is_some_and(|n| n < 0) => return bad(format!("BSON field 'maxAwaitTimeMS' value must be >= 0, actual value '{}'", e.as_i64().unwrap_or(0))),
            _ => {}
        }
    }
    Ok(())
}
/// Refuses a command that names an option twice.
pub fn once(cmd: &str, body: &[u8]) -> Res<()> {
    const FEW: usize = 32;
    let mut seen = 0u64;
    let mut many = HashSet::new();
    for (i, e) in iter(body).enumerate() {
        let k = e.key;
        let twice = if i < FEW {
            // only names that share a bit are compared
            let bit = 1 << ((k.len() * 7 + k.last().map_or(0, |b| *b as usize) * 5 + k.first().map_or(0, |b| *b as usize)) % 64);
            let shared = seen & bit != 0;
            seen |= bit;
            shared && i > 0 && iter(body).take(i).skip(1).any(|x| x.key == k)
        } else {
            // no command has so many options, but some take any
            if i == FEW {
                many.extend(iter(body).take(i).skip(1).map(|x| x.key));
            }
            work::spend(8)?;
            !many.insert(k)
        };
        if twice {
            return err(40413, format!("BSON field '{cmd}.{}' is a duplicate field", String::from_utf8_lossy(k)));
        }
    }
    Ok(())
}

/// Is this what a command says that was not understood, and so never ran?
pub fn unread(code: i32, name: &str) -> bool {
    matches!(code, 40413..=40415 | 40324 | 16990 | UNAUTHORIZED) || code == TYPE && name != "applyOps"
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn twice() {
        let doc = |keys: &[&str]| {
            let mut o = vec![];
            let d = o.begin();
            keys.iter().for_each(|k| o.i32(k, 1));
            o.end(d);
            o
        };
        assert!(once("find", &doc(&["find", "filter", "limit", "skip", "sort", "lsid", "$db"])).is_ok());
        assert_eq!(["1", "1.5", "-1", "nan", "1.09951e+12", "1e+20"], [1.0, 1.5, -1.0, f64::NAN, 1099511627776.0, 1e20].map(shown)[..]);
        assert!(once("ping", &doc(&["ping", "ping", "$db"])).is_ok()); // as in MongoDB
        let e = once("find", &doc(&["find", "filter", "limit", "filter", "$db"])).unwrap_err();
        assert_eq!((e.code, &e.msg[..]), (40413, "BSON field 'find.filter' is a duplicate field"));
    }
}
