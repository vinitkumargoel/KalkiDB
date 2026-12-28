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
    Text,
    Doc,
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

/// Only what check.rs has not answered: it asks here for the fields it knows no kind for, and for those of bulkWrite's operations.
fn wants(name: &str, key: &[u8]) -> Is {
    match (name, key) {
        (_, b"ordered") => Bool,
        ("bulkWrite", b"errorsOnly") | ("bulkWrite.ops", b"multi" | b"upsert") => Bool,
        ("bulkWrite.ops", b"filter" | b"document" | b"constants" | b"sort") => Doc,
        ("bulkWrite.ops", b"arrayFilters") => Docs,
        ("bulkWrite.ops", b"hint") => Hint,
        ("bulkWrite", b"ops" | b"nsInfo") => List,
        ("bulkWrite", b"cursor") => Batch,
        ("delete" | "findAndModify" | "bulkWrite", b"bypassEmptyTsReplacement") => Strict,
        ("createIndexes", b"ignoreUnknownIndexOptions") => Flag,
        ("collMod", b"viewOn") => Text,
        ("listCollections", b"filter") | ("collMod", b"timeseries") => Doc,
        ("findAndModify", b"query" | b"sort") | ("count" | "distinct", b"query") => Doc,
        ("planCacheClear" | "planCacheClearFilters" | "planCacheSetFilter", _) => Any,
        ("bulkWrite.ops", b"collation") => Doc,
        ("createIndexes", b"indexes") | (_, b"stmtIds") => List,
        ("collMod", b"pipeline") => Docs,
        // check.rs takes a number here; this is for `undefined`, which it passes on
        ("findAndModify", b"stmtId") => Int,
        (_, b"sampleId") => Bytes,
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
/// Checks one field of a command, or of an operation of bulkWrite: `name` is then "bulkWrite.ops".
pub fn field(name: &str, e: &El) -> Res<()> {
    let is = wants(name, e.key);
    if is == Any || e.t == NULL && !matches!(is, Strict | Hint | Batch) {
        return Ok(());
    }
    let key = String::from_utf8_lossy(e.key);
    let at = format!("{name}.{key}");
    let ok = |t: u8, want: &str| if e.t == t { Ok(()) } else { wrong(&at, e, want) };
    match is {
        Bool => ok(BOOL, " 'bool'"),
        Strict if e.t != BOOL => err(TYPE, format!("Field '{key}' should be a boolean value, but found: {}", type_name(e.t))),
        Flag if e.t != BOOL && !e.is_num() => wrong(&at, e, "s '[bool, long, int, decimal, double]'"),
        Text => ok(STR, " 'string'"),
        Doc => ok(DOC, " 'object'"),
        List => ok(ARRAY, " 'array'"),
        Docs => {
            ok(ARRAY, " 'array'")?;
            e.items().find(|x| x.t != DOC && x.t != NULL).map_or(Ok(()), |x| wrong(&format!("{at}.{}", String::from_utf8_lossy(x.key)), &x, " 'object'"))
        }
        Hint if !matches!(e.t, DOC | STR) => err(PARSE, "Hint must be a string or an object"),
        Int if e.as_i64().is_none() => wrong(&at, e, " 'int'"),
        Bytes => ok(BIN, " 'binData'"),
        Batch if e.t == NULL => Ok(()),
        Batch => {
            ok(DOC, " 'object'")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// What is left to this file after check.rs: a field it knows no kind for, and those of bulkWrite's operations.
    #[test]
    fn what_check_leaves() {
        let said = |name: &str, key: &str| {
            let d = doc_of(key, I32, &1i32.to_le_bytes());
            field(name, &iter(&d).next().unwrap()).err().map(|e| e.code)
        };
        for (name, key) in [("bulkWrite", "ordered"), ("delete", "bypassEmptyTsReplacement"), ("bulkWrite.ops", "collation"), ("collMod", "viewOn"), ("listCollections", "filter"), ("count", "query"), ("createIndexes", "stmtIds")] {
            assert!(said(name, key).is_some(), "{name}.{key}");
        }
        assert_eq!(said("planCacheClear", "stmtIds"), None);
    }
}
