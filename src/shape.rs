//! What the fields of the read and write commands may hold. MongoDB refuses a wrong type before it looks at anything else, and so
//! must we: an option passed over could change more documents than were meant.
use crate::bson::*;
use crate::err::*;

/// What a field takes. Null stands for a field that is not there, unless said otherwise.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    Any,
    Bool,
    /// true or false, and no null.
    Strict,
    /// true, false or a number.
    Flag,
    /// A number from 0.
    Count,
    Text,
    Doc,
    /// The same, and no null.
    Object,
    List,
    Docs,
    /// A name or a key pattern, and no null.
    Hint,
    Int,
    Bytes,
    /// {batchSize: n}
    Batch,
}
use Is::*;

fn wants(name: &str, key: &[u8]) -> Is {
    match (name, key) {
        (_, b"ordered") => Bool,
        ("update.updates", b"multi" | b"upsert") => Bool,
        ("listCollections", b"nameOnly" | b"authorizedCollections") => Bool,
        ("bulkWrite", b"errorsOnly") | ("bulkWrite.ops", b"multi" | b"upsert") => Bool,
        ("bulkWrite.ops", b"filter" | b"document" | b"constants" | b"sort") | ("bulkWrite", b"let") => Doc,
        ("bulkWrite.ops", b"arrayFilters") => Docs,
        ("bulkWrite.ops", b"hint") => Hint,
        ("bulkWrite", b"ops" | b"nsInfo") => List,
        ("bulkWrite", b"cursor") => Batch,
        ("insert" | "update" | "delete" | "findAndModify" | "bulkWrite", b"bypassEmptyTsReplacement") => Strict,
        ("find", b"singleBatch" | b"allowDiskUse" | b"noCursorTimeout" | b"tailable" | b"awaitData" | b"allowPartialResults" | b"returnKey" | b"showRecordId" | b"oplogReplay") => Strict,
        ("aggregate", b"allowDiskUse" | b"explain") | ("update.updates", b"upsertSupplied") => Strict,
        ("findAndModify", b"remove" | b"new" | b"upsert") | ("createIndexes", b"ignoreUnknownIndexOptions") => Flag,
        ("insert" | "update" | "delete" | "findAndModify" | "aggregate" | "bulkWrite", b"bypassDocumentValidation") => Flag,
        ("find", b"limit" | b"skip" | b"batchSize") | ("count", b"skip") | ("getMore", b"batchSize") => Count,
        ("distinct", b"key") | ("getMore", b"collection") | ("collMod", b"viewOn") => Text,
        ("find", b"filter" | b"sort" | b"projection" | b"min" | b"max" | b"collation") => Object,
        ("find" | "update" | "delete" | "findAndModify" | "aggregate", b"let") | ("listCollections", b"filter") | ("collMod", b"timeseries") => Doc,
        ("findAndModify", b"query" | b"sort" | b"fields") | ("count" | "distinct", b"query") => Doc,
        ("update.updates", b"q" | b"c" | b"sort") | ("delete.deletes", b"q") => Doc,
        ("planCacheClear" | "planCacheClearFilters" | "planCacheSetFilter", _) => Any,
        (_, b"collation") => Doc,
        ("insert", b"documents") | ("update", b"updates") | ("delete", b"deletes") => List, // looked through by Cx::docs
        ("createIndexes", b"indexes") | ("killCursors", b"cursors") | (_, b"stmtIds") => List,
        ("update.updates" | "findAndModify", b"arrayFilters") | ("collMod", b"pipeline") => Docs,
        ("find" | "count" | "distinct" | "aggregate" | "findAndModify" | "update.updates" | "delete.deletes", b"hint") => Hint,
        ("findAndModify", b"stmtId") => Int,
        (_, b"sampleId") => Bytes,
        ("aggregate" | "listCollections" | "listIndexes", b"cursor") => Batch,
        _ => Any,
    }
}
fn wrong<T>(at: &str, e: &El, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{at}' is the wrong type '{}', expected type{want}", type_name(e.t)))
}
fn count(at: &str, e: &El) -> Res<()> {
    if !e.is_num() {
        return wrong(at, e, "s '[decimal, int, long, double]'");
    }
    if e.whole() < 0 {
        return bad(format!("BSON field '{}' value must be >= 0, actual value '{}'", String::from_utf8_lossy(e.key), e.whole()));
    }
    Ok(())
}
/// Checks one field of a command, or of a statement in one: `name` is then "update.updates" or "delete.deletes".
pub fn field(name: &str, e: &El) -> Res<()> {
    let is = wants(name, e.key);
    if is == Any || e.t == NULL && !matches!(is, Strict | Object | Hint | Batch) {
        return Ok(());
    }
    let key = String::from_utf8_lossy(e.key);
    let at = format!("{name}.{key}");
    let ok = |t: u8, want: &str| if e.t == t { Ok(()) } else { wrong(&at, e, want) };
    match is {
        Bool => ok(BOOL, " 'bool'"),
        Strict if e.t != BOOL => err(TYPE, format!("Field '{key}' should be a boolean value, but found: {}", type_name(e.t))),
        Flag if e.t != BOOL && !e.is_num() => wrong(&at, e, "s '[bool, long, int, decimal, double]'"),
        Count => count(&at, e),
        Text => ok(STR, " 'string'"),
        Object if e.t != DOC => err(TYPE, format!("Expected field {key} to be of type object")),
        Doc => ok(DOC, " 'object'"),
        List => ok(ARRAY, " 'array'"),
        Docs => {
            ok(ARRAY, " 'array'")?;
            e.items().find(|x| x.t != DOC && x.t != NULL).map_or(Ok(()), |x| wrong(&format!("{at}.{}", String::from_utf8_lossy(x.key)), &x, " 'object'"))
        }
        Hint if !matches!(e.t, DOC | STR) => err(PARSE, "Hint must be a string or an object"),
        Int if e.as_i64().is_none() => wrong(&at, e, " 'int'"),
        Bytes => ok(BIN, " 'binData'"),
        Batch if name == "aggregate" && e.t != DOC => err(TYPE, "cursor field must be missing or an object"),
        Batch if e.t == NULL => Ok(()),
        Batch => {
            ok(DOC, " 'object'")?;
            let at = if name == "aggregate" { "cursor" } else { &at };
            for x in iter(e.v) {
                let k = format!("{at}.{}", String::from_utf8_lossy(x.key));
                match x.key {
                    b"batchSize" if x.t == NULL => {}
                    b"batchSize" => count(&k, &x)?,
                    _ => return err(40415, format!("BSON field '{k}' is an unknown field.")),
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
/// What an update does to a document: operators, a replacement or a pipeline.
fn change(e: &El) -> Res<()> {
    match e.t {
        DOC => Ok(()),
        ARRAY if e.items().any(|x| x.t != DOC) => err(TYPE, "Each element of the 'pipeline' array must be an object"),
        ARRAY => Ok(()),
        _ => err(PARSE, "Update argument must be either an object or an array"),
    }
}
/// Checks an operation of bulkWrite, and returns the number of its collection.
pub fn operation(s: &[u8]) -> Res<i64> {
    const OF: &str = "bulkWrite.ops";
    let first = iter(s).next().unwrap();
    let needed: &[&str] = match first.key {
        b"insert" => &["document"],
        b"update" => &["filter", "updateMods"],
        _ => &["filter"],
    };
    let extra: &[&[u8]] = match first.key {
        b"insert" => &[],
        b"update" => &[b"multi", b"upsert", b"arrayFilters", b"hint", b"collation", b"constants", b"sort", b"upsertSupplied"],
        _ => &[b"multi", b"hint", b"collation"],
    };
    let missing = |k: &str| err(40414, format!("BSON field '{OF}.{k}' is missing but a required field"));
    if first.t == NULL {
        return missing(&String::from_utf8_lossy(first.key));
    }
    if !first.is_num() {
        return wrong(&format!("{OF}.{}", String::from_utf8_lossy(first.key)), &first, "s '[int, decimal, long, double]'");
    }
    for e in iter(s).skip(1) {
        if e.key == b"updateMods" && needed.len() == 2 {
            change(&e)?;
        } else if needed.iter().any(|k| k.as_bytes() == e.key) || extra.contains(&e.key) {
            field(OF, &e)?;
        } else {
            return err(40415, format!("BSON field '{OF}.{}' is an unknown field.", String::from_utf8_lossy(e.key)));
        }
    }
    if let Some(k) = needed.iter().find(|k| get(s, k.as_bytes()).is_none_or(|e| e.t == NULL)) {
        return missing(k);
    }
    let at = first.whole();
    if at < 0 {
        return bad(format!("BSON field '{}' value must be >= 0, actual value '{at}'", String::from_utf8_lossy(first.key)));
    }
    Ok(at)
}
