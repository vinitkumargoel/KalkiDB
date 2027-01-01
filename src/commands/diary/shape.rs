//! What of a command and of an error may stand in a log that is sent to others: names of fields and operators, never values.
use crate::types::bson::*;
use std::collections::HashSet;

/// Bytes that a command may take in a line.
const MOST: usize = 4000;

pub fn cut(s: &str, most: usize) -> String {
    if s.len() <= most {
        return s.into();
    }
    let end = (0..=most).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", &s[..end])
}
fn str(o: &mut Vec<u8>, key: &[u8], s: &str) {
    o.raw(STR, key, &V::str(s).b);
}
/// A value is told by its type.
fn hide(e: &El, o: &mut Vec<u8>) {
    match e.t {
        NULL => o.el(e),
        ARRAY => str(o, e.key, &format!("?array of {}", iter(e.v).count())),
        t => str(o, e.key, &format!("?{}", type_name(t))),
    }
}
/// An option as it is, but for texts in it that say nothing known: those may be values in the wrong place.
fn option(e: &El, o: &mut Vec<u8>) {
    const KNOWN: &[&str] = &[
        "textScore", "indexKey", "recordId", "geoNearDistance", "geoNearPoint", "searchScore", "text", "hashed", "2dsphere", "2d", "local", "available", "majority", "linearizable", "snapshot", "upper", "lower", "off",
        "shifted", "non-ignorable", "punct", "space", "simple",
    ];
    match e.t {
        DOC | ARRAY => {
            let d = o.begin_el(e.t, e.key);
            iter(e.v).for_each(|x| option(&x, o));
            o.end(d);
        }
        STR if e.key == b"locale" && e.v.len() < 20 || e.as_str().is_some_and(|s| KNOWN.contains(&s)) => o.el(e),
        TS | NULL => o.el(e),
        _ if scalar(e) => o.el(e),
        _ => hide(e, o),
    }
}
fn scalar(e: &El) -> bool {
    e.is_num() || e.t == BOOL
}
fn full(from: usize, o: &mut Vec<u8>) -> bool {
    o.len() - from > MOST
}
/// Values that stand for themselves, as in a filter, a change or a document: all of them are hidden.
fn values(e: &El, from: usize, o: &mut Vec<u8>) {
    match (e.t, e.key) {
        (_, b"$expr") => expression(e, e.key, &[], from, o),
        (_, b"$exists" | b"$size" | b"$type" | b"$options") if scalar(e) || e.t == STR && e.v.len() < 20 => o.el(e),
        (DOC, _) => {
            let d = o.begin_el(DOC, e.key);
            for x in iter(e.v) {
                if full(from, o) {
                    break;
                }
                values(&x, from, o);
            }
            o.end(d);
        }
        // the branches of $or and the like, and lists of documents
        (ARRAY, _) if iter(e.v).next().is_some_and(|x| x.t == DOC) => {
            let a = o.begin_el(ARRAY, e.key);
            let most = if e.key.starts_with(b"$") { 20 } else { 1 };
            iter(e.v).take(most).filter(|x| x.t == DOC).for_each(|x| {
                if !full(from, o) {
                    values(&x, from, o)
                }
            });
            let n = iter(e.v).count();
            if n > most {
                str(o, &idx(most), &format!("and {} more", n - most));
            }
            o.end(a);
        }
        _ => hide(e, o),
    }
}
/// The path of a field, or a variable.
fn path(s: &str) -> bool {
    s.len() > 1 && s.len() < 200 && s.starts_with('$') && s[1..].chars().all(|c| c.is_alphanumeric() || matches!(c, '$' | '_' | '.' | '-')) && !s[1..].starts_with(|c: char| c.is_ascii_digit())
}
/// The operands of an operator that say what it works on: collections, names of fields, and how much of something. Fields of documents may
/// have the same names, so these count only right below their operator.
fn operands(operator: &[u8]) -> &'static [&'static [u8]] {
    match operator {
        b"$lookup" => &[b"from", b"localField", b"foreignField", b"as"],
        b"$graphLookup" => &[b"from", b"as", b"connectFromField", b"connectToField", b"depthField", b"maxDepth"],
        b"$unionWith" => &[b"coll", b"db"],
        b"$out" => &[b"coll", b"db"],
        b"$merge" => &[b"into", b"coll", b"db", b"on", b"whenMatched", b"whenNotMatched"],
        b"$unwind" => &[b"path", b"includeArrayIndex"],
        b"$geoNear" => &[b"distanceField", b"key"],
        b"$sample" => &[b"size"],
        b"$bucketAuto" => &[b"buckets"],
        b"$dateAdd" | b"$dateSubtract" | b"$dateDiff" | b"$dateTrunc" => &[b"unit"],
        _ => &[],
    }
}
/// The stages of a pipeline, a projection, or an expression, whose names of fields and small numbers say what is done. `of`: the
/// name that the value stands under, which the items of a list have from the list. `known`: operands of the operator around it.
fn expression(e: &El, of: &[u8], known: &[&[u8]], from: usize, o: &mut Vec<u8>) {
    match e.t {
        _ if matches!(of, b"$match" | b"query" | b"restrictSearchWithMatch" | b"filter") && e.t == DOC && !iter(e.v).any(|x| matches!(x.key, b"input" | b"cond")) => {
            let d = o.begin_el(DOC, e.key);
            for x in iter(e.v) {
                if full(from, o) {
                    break;
                }
                values(&x, from, o);
            }
            o.end(d);
        }
        _ if of == b"$literal" => hide(e, o),
        DOC | ARRAY => {
            // (where $merge writes to may be a document)
            let inner = if of == b"into" && known.contains(&of) { known } else { operands(of) };
            let d = o.begin_el(e.t, e.key);
            for x in iter(e.v) {
                if full(from, o) {
                    break;
                }
                if e.t == ARRAY { expression(&x, of, known, from, o) } else { expression(&x, x.key, inner, from, o) }
            }
            o.end(d);
        }
        STR if path(&e.text()) => o.el(e),
        STR if known.contains(&of) || matches!(of, b"$unwind" | b"$count" | b"$out" | b"$unset" | b"$unionWith" | b"$meta") => o.el(e),
        BOOL | NULL => o.el(e),
        _ if e.is_num() && (known.contains(&of) || matches!(of, b"$limit" | b"$skip") || matches!(e.as_f64(), 0.0 | 1.0 | -1.0)) => o.el(e),
        _ => hide(e, o),
    }
}
/// A command, or one statement of a write, without its values.
pub fn command(c: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    for (i, e) in iter(c).enumerate() {
        if full(at, &mut o) {
            str(&mut o, b"tooLong", "the rest is left out");
            break;
        }
        match e.key {
            b"lsid" | b"$clusterTime" | b"$db" | b"txnNumber" | b"$readPreference" | b"$configTime" | b"$topologyTime" => {}
            b"q" | b"u" if e.t == DOC => values(&e, at, &mut o),
            b"u" | b"update" if e.t == ARRAY => expression(&e, b"", &[], at, &mut o),
            // the collection, or the number of a cursor. Of explain it is the command
            _ if i == 0 && (e.t == STR || scalar(&e)) => o.el(&e),
            b"explain" if e.t == DOC => o.doc("explain", &command(e.v)),
            // (the name of an index)
            b"hint" if e.t == STR && e.v.len() < 200 => o.el(&e),
            b"sort" | b"hint" | b"collation" | b"readConcern" | b"writeConcern" | b"cursor" | b"key" if e.v.len() < 1000 => option(&e, &mut o),
            b"collection" => o.el(&e),
            b"pipeline" | b"projection" | b"fields" => expression(&e, b"", &[], at, &mut o),
            b"limit"
            | b"skip"
            | b"batchSize"
            | b"maxTimeMS"
            | b"singleBatch"
            | b"allowDiskUse"
            | b"ordered"
            | b"multi"
            | b"upsert"
            | b"new"
            | b"remove"
            | b"returnKey"
            | b"showRecordId"
            | b"tailable"
            | b"awaitData"
            | b"noCursorTimeout"
            | b"autocommit"
            | b"startTransaction"
            | b"bypassDocumentValidation"
                if scalar(&e) =>
            {
                o.el(&e)
            }
            b"updates" | b"deletes" if e.t == ARRAY => {
                if let Some(x) = iter(e.v).next().filter(|x| x.t == DOC) {
                    o.doc("first", &command(x.v));
                }
                str(&mut o, e.key, &format!("?array of {}", iter(e.v).count()));
            }
            b"documents" | b"ops" => hide(&e, &mut o),
            b"indexes" if e.t == ARRAY => {
                let a = o.begin_el(ARRAY, e.key);
                for x in iter(e.v).filter(|x| x.t == DOC).take(20) {
                    let d = o.begin_el(DOC, x.key);
                    iter(x.v).for_each(|y| if matches!(y.key, b"key" | b"name" | b"unique" | b"sparse" | b"hidden" | b"expireAfterSeconds" | b"v") && y.v.len() < 1000 { o.el(&y) } else { values(&y, at, &mut o) });
                    o.end(d);
                }
                o.end(a);
            }
            _ => values(&e, at, &mut o),
        }
    }
    o.end(at);
    o
}

/// The names of all fields in a document, and its texts, up to an end of both.
fn gather<'a>(d: &'a [u8], deep: usize, names: &mut HashSet<&'a str>, texts: &mut Vec<&'a str>) {
    for e in iter(d) {
        if names.len() > 2000 || texts.len() > 500 || deep > 40 {
            return;
        }
        if let Ok(k) = std::str::from_utf8(e.key) {
            names.insert(k);
        }
        match e.t {
            DOC | ARRAY => gather(e.v, deep + 1, names, texts),
            _ => texts.extend(e.as_str()),
        }
    }
}
/// An error's text without the values in it. Those that came with the command are known; others stand in quotes or braces, or
/// are numbers.
pub fn message(msg: &str, body: &[u8], seqs: &[(&str, &[u8])]) -> String {
    let (mut names, mut texts) = (HashSet::new(), vec![]);
    let mut places = vec![];
    for (i, e) in iter(body).enumerate() {
        if i == 0 || matches!(e.key, b"$db" | b"collection") {
            places.extend(e.as_str());
        }
        names.extend(std::str::from_utf8(e.key));
        match e.t {
            DOC | ARRAY => gather(e.v, 0, &mut names, &mut texts),
            _ if i > 0 && e.key != b"$db" && e.key != b"collection" => texts.extend(e.as_str()),
            _ => {}
        }
    }
    for (_, docs) in seqs {
        let mut docs = *docs;
        let mut n = 0;
        while docs.len() > 4 && n < 100 {
            let len = (rd32(docs) as usize).clamp(5, docs.len());
            gather(&docs[..len], 0, &mut names, &mut texts);
            docs = &docs[len..];
            n += 1;
        }
    }
    names.extend(places);
    texts.retain(|t| t.len() > 2 && !names.contains(t) && !path(t));
    texts.sort_by_key(|t| std::cmp::Reverse(t.len()));
    scrub(unquoted(msg), &names, &texts, false)
}
/// An error's text up to a value that stands at its end without quotes.
fn unquoted(msg: &str) -> &str {
    const BEFORE: &[&str] = &["unknown time unit value: ", "Unknown type name: ", "argument for $convert: ", "Invalid UUID string: ", "as a day of a week: ", "language override unsupported: "];
    BEFORE.iter().filter_map(|b| msg.find(b).map(|i| i + b.len())).min().map_or(msg, |end| &msg[..end])
}
/// `names` may stay, `texts` may not. `numbers`: these may stay too.
pub fn scrub(msg: &str, names: &HashSet<&str>, texts: &[&str], numbers: bool) -> String {
    let mut m = cut(msg, 2000);
    for t in texts {
        if m.contains(t) {
            m = m.replace(t, "\u{1}");
        }
    }
    let name = |s: &str| {
        let part = |p: &str| names.contains(p) || crate::commands::server::place(p).is_some() || type_code(p).is_some() || p.starts_with('$') && path(p);
        !s.is_empty() && s.len() < 200 && (names.contains(s) || path(s) || s.split('.').all(part) || s.split_once('.').is_some_and(|(a, _)| crate::commands::server::place(a).is_some()))
    };
    let mut o = String::with_capacity(m.len());
    let mut at = 0;
    while let Some(c) = m[at..].chars().next() {
        let rest = &m[at + c.len_utf8()..];
        let word = o.chars().next_back().is_some_and(|c| c.is_alphanumeric());
        let close = match c {
            '\'' if !word => '\'',
            '"' | '`' => c,
            '{' => '}',
            '[' => ']',
            c if c.is_ascii_digit() && !numbers || c.is_alphanumeric() => {
                let end = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '@'))).map_or(m.len(), |n| at + c.len_utf8() + n);
                let w = &m[at..end];
                let plain = names.contains(w) || !(c.is_ascii_digit() || w.contains('@')) || numbers && !w.contains('@');
                o.push_str(if plain { w } else { "#" });
                at = end;
                continue;
            }
            '\u{1}' => {
                o.push('?');
                at += 1;
                continue;
            }
            _ => {
                o.push(c);
                at += c.len_utf8();
                continue;
            }
        };
        // a name ends at the next such sign. Anything else may contain the sign itself, so all up to the last one goes
        let first = rest.find(close);
        o.push(c);
        match first {
            Some(n) if n == 0 || !matches!(c, '{' | '[') && name(&rest[..n]) => {
                o.push_str(&rest[..n]);
                at += c.len_utf8() + n;
            }
            _ => {
                o.push('?');
                let ends = |n: &usize| !rest[n + 1..].starts_with(char::is_alphanumeric); // which that in "Zed's" doesn't
                let last = rest.rmatch_indices(close).map(|(n, _)| n).find(ends).or_else(|| rest.rfind(close));
                at = last.map_or(m.len(), |n| at + c.len_utf8() + n);
            }
        }
        if at < m.len() {
            o.push(close);
            at += close.len_utf8();
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    fn body(s: &str) -> Vec<u8> {
        crate::types::ejson::read_document(s.as_bytes()).unwrap()
    }
    fn shaped(s: &str) -> String {
        let mut o = String::new();
        super::super::value(&El { t: DOC, key: b"", v: &command(&body(s)) }, 0, &mut o);
        o
    }
    #[test]
    fn commands_have_no_values() {
        assert_eq!(
            shaped(r#"{"find":"people","filter":{"name":"Zed","age":{"$gt":41},"tags":{"$in":["a","b"]},"x":null,"y":{"$exists":true}},"sort":{"age":-1},"limit":5,"$db":"shop"}"#),
            r#"{"find":"people","filter":{"name":"?string","age":{"$gt":"?int"},"tags":{"$in":"?array of 2"},"x":null,"y":{"$exists":true}},"sort":{"age":-1},"limit":5}"#
        );
        assert_eq!(
            shaped(
                r#"{"aggregate":"o","pipeline":[{"$match":{"city":"$Zed"}},{"$group":{"_id":"$city","n":{"$sum":1},"v":{"$sum":{"$multiply":["$a",77]}}}},{"$limit":9},{"$set":{"k":"Zed","l":{"$literal":"$Zed"}}},{"$lookup":{"from":"b","localField":"x","foreignField":"y","as":"z"}}],"cursor":{}}"#
            ),
            r#"{"aggregate":"o","pipeline":[{"$match":{"city":"?string"}},{"$group":{"_id":"$city","n":{"$sum":1},"v":{"$sum":{"$multiply":["$a","?int"]}}}},{"$limit":9},{"$set":{"k":"?string","l":{"$literal":"?string"}}},{"$lookup":{"from":"b","localField":"x","foreignField":"y","as":"z"}}],"cursor":{}}"#
        );
        // wherever a value stands, it goes
        for c in [
            r#"{"find":"c","filter":{"$or":[{"a":"Zed"},{"b":{"c":["Zed"]}}]}}"#,
            r#"{"findAndModify":"c","query":{"a":"Zed"},"update":{"$set":{"a":"Zed"}},"fields":{"a":{"$concat":["$a","Zed"]}}}"#,
            r#"{"update":"c","updates":[{"q":{"a":"Zed"},"u":[{"$set":{"a":"Zed"}}]}]}"#,
            r#"{"update":"c","updates":[{"q":{"a":"Zed"},"u":{"$push":{"a":{"$each":["Zed"]}}}}],"let":{"v":"Zed"},"comment":"Zed"}"#,
            r#"{"insert":"c","documents":[{"a":"Zed"}]}"#,
            r#"{"distinct":"c","key":"a","query":{"a":{"$regex":"Zed"}}}"#,
            r#"{"explain":{"find":"c","filter":{"a":"Zed"}}}"#,
            r#"{"createIndexes":"c","indexes":[{"key":{"a":1},"name":"a_1","partialFilterExpression":{"a":"Zed"}}]}"#,
            r#"{"aggregate":"c","pipeline":[{"$geoNear":{"query":{"a":"Zed"}}},{"$project":{"x":{"$filter":{"input":"$l","cond":{"$eq":["$$this","Zed"]}}}}},{"$facet":{"p":[{"$match":{"a":"Zed"}}]}}]}"#,
            r#"{"aggregate":"c","pipeline":[{"$set":{"from":"Zed","as":"Zed","unit":"Zed","into":{"db":"Zed","coll":"Zed"},"path":["Zed"]}},{"$project":{"coll":"Zed"}}]}"#,
            r#"{"find":"c","projection":{"localField":"Zed","a":{"whenMatched":"Zed"}}}"#,
        ] {
            assert!(!shaped(c).contains("Zed"), "{}", shaped(c));
        }
        let long = format!(r#"{{"find":"c","filter":{{{}}}}}"#, (0..5000).map(|i| format!("\"f{i}\":1")).collect::<Vec<_>>().join(","));
        assert!(shaped(&long).len() < 9000);
    }
    #[test]
    fn messages_have_no_values() {
        let b = body(r#"{"insert":"people","filter":{"email":"zed@x.com","note":"it's a 'secret' thing"},"$db":"shop"}"#);
        let m = |s: &str| message(s, &b, &[]);
        assert_eq!(m("E11000 duplicate key error collection: shop.people index: email_1 dup key: { email: \"zed@x.com\" }"), "E11000 duplicate key error collection: shop.people index: email_1 dup key: {?}");
        assert_eq!(m("BSON field 'insert.nope' is the wrong type 'string', expected type 'int'"), "BSON field 'insert.nope' is the wrong type 'string', expected type 'int'");
        assert_eq!(m("can't parse 'Bob's place' here"), "can't parse '?' here");
        assert_eq!(m("cannot use it's a 'secret' thing as 4111111111 or 12ab"), "cannot use ? as # or #");
        assert_eq!(m("unknown operator: $foo in 'email'"), "unknown operator: $foo in 'email'");
        assert_eq!(m("text \"a \\\" b\" and {a: 'x}y'} [1, 2"), "text \"?\" and {?} [?");
        assert_eq!(scrub("byte index 5 is inside 'é' of `Zed's text`", &HashSet::new(), &[], true), "byte index 5 is inside '?' of `?`");
    }
}
