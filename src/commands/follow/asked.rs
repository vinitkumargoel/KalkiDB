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
    /// Events of shards that are no longer there may be missing.
    ignore_removed: bool,
}
impl Asked {
    /// Must updates be given with the document as it is now?
    pub fn looks(&self) -> bool {
        self.full == Full::Lookup
    }
    pub fn ignores_removed(&self) -> bool {
        self.ignore_removed
    }
    pub fn read(dbname: &str, coll: Option<&str>, spec: &El) -> Res<Asked> {
        if spec.t != DOC {
            return err(6188500, "$changeStream must take a nested object but found a value of another type");
        }
        let s = spec.v;
        let given = |k: &str| get(s, k.as_bytes()).is_some_and(|e| !e.is_nullish());
        if given("resumeAfter") && given("startAfter") {
            return err(50865, "Do not specify both 'resumeAfter' and 'startAfter' in a $changeStream stage");
        }
        let mut a = Asked { all: false, full: Full::Default, same: false, before: Full::Default, expanded: false, system: false, raw: false, from: None, at: 0, ignore_removed: false };
        let mut from: Vec<Token> = vec![];
        let at_shard = !matches!(crate::base::cluster_part::part(), Part::None | Part::Router);
        for e in iter(s) {
            let key = String::from_utf8_lossy(e.key).into_owned();
            let wrong = |want: &str| err::<()>(TYPE, format!("BSON field '$changeStream.{key}' is the wrong type '{}', expected type '{want}'", type_name(e.t)));
            match e.key {
                b"resumeAfter" | b"startAfter" | b"startAtOperationTime" | b"fullDocument" | b"fullDocumentBeforeChange" | b"version" | b"supportedEvents" if e.is_nullish() => {}
                k if SWITCHES.contains(&&key[..]) => a.switch(k, &key, &e)?,
                b"fullDocument" | b"fullDocumentBeforeChange" => match e.as_str() {
                    None => wrong("string")?,
                    Some(v) if e.key == b"fullDocument" => a.full = image(&key, v, true)?,
                    Some(v) => a.before = image(&key, v, false)?,
                },
                b"startAtOperationTime" if e.t != TS => wrong("timestamp")?,
                b"startAtOperationTime" => from.push(Token::before(rd64(e.v))),
                b"resumeAfter" | b"startAfter" if e.t != DOC => wrong("object")?,
                b"resumeAfter" | b"startAfter" => from.push(resume_token(&e)?),
                b"version" => match e.as_str() {
                    None => wrong("string")?,
                    Some("v1" | "v2") => {}
                    Some(v) => return bad(format!("Enumeration value '{v}' for field '$changeStream.{key}' is not a valid value.")),
                },
                b"supportedEvents" if e.t != ARRAY => wrong("array")?,
                b"supportedEvents" => {}
                b"_at" if at_shard => a.at = e.as_i64().unwrap_or(0) as u32,
                b"_from" if at_shard => from.extend(e.as_str().and_then(Token::read)),
                _ => return err(IDL_UNKNOWN_FIELD, format!("BSON field '$changeStream.{key}' is an unknown field.")),
            }
        }
        if from.len() > 1 {
            return err(40674, "Only one type of resume option is allowed, but multiple were found.");
        }
        a.from = from.pop();
        a.check(dbname, coll)?;
        Ok(a)
    }
    /// Takes one of SWITCHES.
    fn switch(&mut self, k: &[u8], key: &str, e: &El) -> Res<()> {
        if e.t != BOOL {
            return err(TYPE, format!("Field '{key}' should be a boolean value, but found: {}", type_name(e.t)));
        }
        if crate::base::work::strict() && matches!(k, b"showExpandedEvents" | b"showSystemEvents" | b"showRawUpdateDescription") {
            return err(API_STRICT_ERROR, format!("The '{key}' parameter to $changeStream is not supported in API Version 1"));
        }
        let on = e.truthy();
        match k {
            b"allChangesForCluster" => self.all = on,
            b"showExpandedEvents" => self.expanded = on,
            b"showSystemEvents" => self.system = on,
            b"showRawUpdateDescription" => self.raw = on,
            b"matchCollectionUUIDForUpdateLookup" => self.same = on,
            b"ignoreRemovedShards" => self.ignore_removed = on,
            b"showMigrationEvents" | b"showCommitTimestamp" => {} // there are none to tell of
            _ if on => return err(COMMAND_NOT_SUPPORTED, format!("the $changeStream option '{key}' is not supported")),
            _ => {}
        }
        Ok(())
    }
    /// Refuses what does not go together, or not with this database and collection.
    fn check(&self, dbname: &str, coll: Option<&str>) -> Res<()> {
        if self.same && self.full != Full::Lookup {
            return err(12888201, "matchCollectionUUIDForUpdateLookup may only be specified when fullDocument is 'updateLookup'");
        }
        if self.all && (dbname != "admin" || coll.is_some()) {
            return err(INVALID_OPTIONS, format!("A $changeStream with 'allChangesForCluster:true' may only be opened on the 'admin' database, and with no collection name; found {}", coll.map_or_else(|| format!("{dbname}.$cmd.aggregate"), |c| format!("{dbname}.{c}"))));
        }
        if crate::storage::store::internal_db(dbname) && !self.all && self.at == 0 {
            return err(INVALID_NAMESPACE, format!("$changeStream may not be opened on the internal {dbname} database"));
        }
        if let Some(c) = coll.filter(|c| c.starts_with("system.")) {
            return err(INVALID_NAMESPACE, format!("$changeStream may not be opened on the internal {dbname}.{c} collection"));
        }
        Ok(())
    }
}
/// The options that are true or false.
const SWITCHES: [&str; 10] = [
    "allChangesForCluster", "showExpandedEvents", "showMigrationEvents", "allowToRunOnConfigDB", "allowToRunOnSystemNS", "showSystemEvents", "showRawUpdateDescription", "showCommitTimestamp", "ignoreRemovedShards",
    "matchCollectionUUIDForUpdateLookup",
];
/// Which image of the document events come with: that after the change, or that before it.
fn image(key: &str, v: &str, after: bool) -> Res<Full> {
    Ok(match v {
        "default" if after => Full::Default,
        "off" if !after => Full::Default,
        "updateLookup" if after => Full::Lookup,
        "whenAvailable" => Full::Available,
        "required" => Full::Required,
        _ => return bad(format!("Enumeration value '{v}' for field '$changeStream.{key}' is not a valid value.")),
    })
}
/// The token in resumeAfter or startAfter.
fn resume_token(e: &El) -> Res<Token> {
    let shown = || iter(e.v).map(|e| format!("{}: {}", String::from_utf8_lossy(e.key), crate::types::show::json(&e))).collect::<Vec<_>>().join(", ");
    let Some(d) = get(e.v, b"_data").and_then(|d| d.as_str()) else { return err(40647, format!("Bad resume token: _data of missing or of wrong type. Expected string, got {{{}}}", shown())) };
    if get(e.v, b"_typeBits").is_some_and(|b| b.t != BIN) {
        return err(40648, format!("Bad resume token: _typeBits of wrong type {{{}}}", shown()));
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
    Ok(t)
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
