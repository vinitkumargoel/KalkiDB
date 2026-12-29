//! What a client says about its change stream, and which pipelines may follow it.
use crate::types::bson::*;
use crate::base::err::*;
use crate::base::cluster_part::Part;
use super::{BAD_TOKEN, Full};
use crate::pipeline::token::Token;

/// What a client says about its change stream.
pub struct Asked {
    pub(super) all: bool,
    pub(super) full: Full,
    pub(super) same: bool,
    pub(super) before: Full,
    pub(super) expanded: bool,
    pub(super) system: bool,
    pub(super) raw: bool,
    pub from: Option<Token>,
    /// Asked for by a router: this shard's number in its tokens.
    pub(super) at: u32,
}
impl Asked {
    /// Must updates be given with the document as it is now?
    pub fn looks(&self) -> bool {
        self.full == Full::Lookup
    }
    pub fn read(dbname: &str, coll: Option<&str>, spec: &El) -> Res<Asked> {
        if spec.t != DOC {
            return err(6188500, "$changeStream must take a nested object but found a value of another type");
        }
        let s = spec.v;
        let mut all = false;
        let (mut full, mut before, mut expanded) = (Full::Default, Full::Default, false);
        let mut from: Vec<(&str, Token)> = vec![];
        let (mut system, mut raw, mut same) = (false, false, false);
        let mut at = 0;
        let given = |k: &str| get(s, k.as_bytes()).is_some_and(|e| !e.is_nullish());
        if given("resumeAfter") && given("startAfter") {
            return err(50865, "Do not specify both 'resumeAfter' and 'startAfter' in a $changeStream stage");
        }
        for e in iter(s) {
            let key = String::from_utf8_lossy(e.key).into_owned();
            let wrong = |want: &str| err::<()>(TYPE, format!("BSON field '$changeStream.{key}' is the wrong type '{}', expected type '{want}'", type_name(e.t)));
            match e.key {
                b"resumeAfter" | b"startAfter" | b"startAtOperationTime" | b"fullDocument" | b"fullDocumentBeforeChange" | b"version" | b"supportedEvents" if e.is_nullish() => {}
                b"allChangesForCluster"
                | b"showExpandedEvents"
                | b"showMigrationEvents"
                | b"allowToRunOnConfigDB"
                | b"allowToRunOnSystemNS"
                | b"showSystemEvents"
                | b"showRawUpdateDescription"
                | b"showCommitTimestamp"
                | b"ignoreRemovedShards"
                | b"matchCollectionUUIDForUpdateLookup" => {
                    if e.t != BOOL {
                        return err(TYPE, format!("Field '{key}' should be a boolean value, but found: {}", type_name(e.t)));
                    }
                    if crate::base::work::strict() && matches!(e.key, b"showExpandedEvents" | b"showSystemEvents" | b"showRawUpdateDescription") {
                        return err(API_STRICT_ERROR, format!("The '{key}' parameter to $changeStream is not supported in API Version 1"));
                    }
                    match e.key {
                        b"allChangesForCluster" => all = e.truthy(),
                        b"showExpandedEvents" => expanded = e.truthy(),
                        b"showSystemEvents" => system = e.truthy(),
                        b"showRawUpdateDescription" => raw = e.truthy(),
                        b"matchCollectionUUIDForUpdateLookup" => same = e.truthy(),
                        b"showMigrationEvents" | b"showCommitTimestamp" | b"ignoreRemovedShards" => {} // there are none to tell of
                        _ if e.truthy() => return err(COMMAND_NOT_SUPPORTED, format!("the $changeStream option '{key}' is not supported")),
                        _ => {}
                    }
                }
                b"fullDocument" | b"fullDocumentBeforeChange" => {
                    let Some(v) = e.as_str() else { return wrong("string").map(|_| unreachable!()) };
                    let f = match v {
                        "default" | "off" if (v == "off") == (e.key != b"fullDocument") => Full::Default,
                        "updateLookup" if e.key == b"fullDocument" => Full::Lookup,
                        "whenAvailable" => Full::Available,
                        "required" => Full::Required,
                        _ => return bad(format!("Enumeration value '{v}' for field '$changeStream.{key}' is not a valid value.")),
                    };
                    if e.key == b"fullDocument" { full = f } else { before = f }
                }
                b"startAtOperationTime" => {
                    if e.t != TS {
                        wrong("timestamp")?;
                    }
                    from.push(("startAtOperationTime", Token::before(rd64(e.v))));
                }
                b"resumeAfter" | b"startAfter" => {
                    if e.t != DOC {
                        wrong("object")?;
                    }
                    let token = || iter(e.v).map(|e| format!("{}: {}", String::from_utf8_lossy(e.key), crate::types::show::json(&e))).collect::<Vec<_>>().join(", ");
                    let Some(d) = get(e.v, b"_data") else { return err(40647, format!("Bad resume token: _data of missing or of wrong type. Expected string, got {{{}}}", token())) };
                    let Some(d) = d.as_str() else { return err(40647, format!("Bad resume token: _data of missing or of wrong type. Expected string, got {{{}}}", token())) };
                    if get(e.v, b"_typeBits").is_some_and(|b| b.t != BIN) {
                        return err(40648, format!("Bad resume token: _typeBits of wrong type {{{}}}", token()));
                    }
                    if d.is_empty() {
                        return err(40649, "invalid empty resume token");
                    }
                    if d.len() % 2 != 0 || !d.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return err(PARSE, "resume token string was not a valid hex string");
                    }
                    let t = Token::given(d)?;
                    if t.end && e.key == b"resumeAfter" {
                        return err(BAD_TOKEN, "Attempting to resume a change stream using 'resumeAfter' is not allowed from an invalidate notification");
                    }
                    from.push((if e.key == b"startAfter" { "startAfter" } else { "resumeAfter" }, t));
                }
                b"version" => {
                    let Some(v) = e.as_str() else { return wrong("string").map(|_| unreachable!()) };
                    if !matches!(v, "v1" | "v2") {
                        return bad(format!("Enumeration value '{v}' for field '$changeStream.{key}' is not a valid value."));
                    }
                }
                b"supportedEvents" => {
                    if e.t != ARRAY {
                        wrong("array")?;
                    }
                }
                b"_at" if !matches!(crate::base::cluster_part::part(), Part::None | Part::Router) => at = e.as_i64().unwrap_or(0) as u32,
                b"_from" if !matches!(crate::base::cluster_part::part(), Part::None | Part::Router) => from.extend(e.as_str().and_then(Token::read).map(|t| ("_from", t))),
                _ => return err(IDL_UNKNOWN_FIELD, format!("BSON field '$changeStream.{key}' is an unknown field.")),
            }
        }
        if from.len() > 1 {
            return err(40674, "Only one type of resume option is allowed, but multiple were found.");
        }
        if same && full != Full::Lookup {
            return err(12888201, "matchCollectionUUIDForUpdateLookup may only be specified when fullDocument is 'updateLookup'");
        }
        if all && (dbname != "admin" || coll.is_some()) {
            return err(INVALID_OPTIONS, format!("A $changeStream with 'allChangesForCluster:true' may only be opened on the 'admin' database, and with no collection name; found {}", coll.map_or_else(|| format!("{dbname}.$cmd.aggregate"), |c| format!("{dbname}.{c}"))));
        }
        if crate::storage::store::internal_db(dbname) && !all && at == 0 {
            return err(INVALID_NAMESPACE, format!("$changeStream may not be opened on the internal {dbname} database"));
        }
        if let Some(c) = coll.filter(|c| c.starts_with("system.")) {
            return err(INVALID_NAMESPACE, format!("$changeStream may not be opened on the internal {dbname}.{c} collection"));
        }
        Ok(Asked { all, full, same, before, expanded, system, raw, from: from.first().map(|f| f.1), at })
    }
}

/// Stages that a change stream may be followed by.
const AFTER: [&str; 9] = ["$match", "$project", "$addFields", "$replaceRoot", "$replaceWith", "$redact", "$set", "$unset", "$changeStreamSplitLargeEvent"];
/// Refuses a pipeline behind $changeStream that MongoDB refuses.
pub fn check_stages(pipeline: &El) -> Res<()> {
    let names: Vec<&[u8]> = pipeline.items().skip(1).filter_map(|s| s.items().next().map(|e| e.key)).collect();
    for (i, n) in names.iter().enumerate() {
        let n = String::from_utf8_lossy(n);
        if n == "$count" {
            return err(ILLEGAL_OPERATION, "$group is not permitted in a $changeStream pipeline"); // which it stands for
        }
        if !AFTER.contains(&&n[..]) {
            return err(ILLEGAL_OPERATION, format!("{n} is not permitted in a $changeStream pipeline"));
        }
        if n == "$changeStreamSplitLargeEvent" && i + 1 < names.len() {
            return err(7182802, "$changeStreamSplitLargeEvent must be the last stage in the pipeline");
        }
    }
    Ok(())
}
