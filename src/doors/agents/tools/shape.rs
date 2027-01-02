//! Commands without their values, for the log and for agents that may not see what others looked for.
use super::json;
use crate::types::bson::*;

/// A value with its kind in its place. `find`: a filter, in which a string is always a value and never a path.
fn put_shape(e: &El, find: bool, o: &mut Vec<u8>) {
    let key = String::from_utf8_lossy(e.key).replace('\0', "");
    match e.t {
        DOC => {
            let at = o.begin_el(DOC, key.as_bytes());
            iter(e.v).for_each(|x| put_shape(&x, find || takes_values(x.key), o));
            o.end(at);
        }
        ARRAY if e.items().next().is_some_and(|x| matches!(x.t, DOC | ARRAY)) || !find && e.items().any(|x| is_path(&x)) => {
            let at = o.begin_el(ARRAY, key.as_bytes());
            e.items().take(20).for_each(|x| put_shape(&x, find, o));
            o.end(at);
        }
        ARRAY => o.str(&key, &format!("<{} values>", e.items().count())),
        STR if !find && is_path(e) => o.str(&key, &e.text()),
        _ => o.str(&key, &format!("<{}>", type_name(e.t))),
    }
}
/// Is a text below this a value even if it begins like a field? So it is in filters, wherever a stage takes one ($geoNear, $graphLookup,
/// $vectorSearch), in what is searched for, and where a constant has to stand.
fn takes_values(key: &[u8]) -> bool {
    matches!(key, b"$match" | b"$literal" | b"$documents" | b"$search" | b"$searchMeta" | b"query" | b"filter" | b"restrictSearchWithMatch" | b"default")
}
/// The name of a field, as expressions have it.
fn is_path(e: &El) -> bool {
    e.t == STR && e.str_bytes().strip_prefix(b"$").is_some_and(|p| !p.is_empty() && p.iter().all(|c| c.is_ascii_alphanumeric() || b"_.$".contains(c)))
}
/// The stages without their values.
pub(super) fn shapes(stages: &[Vec<u8>]) -> String {
    let d = doc(|o| stages.iter().enumerate().for_each(|(i, s)| put_stage(&El { t: DOC, key: &idx(i), v: s }, o)));
    // (an array's text is that of a document, but for the brackets)
    let list: Vec<_> = iter(&d).filter_map(|s| json(s.v).ok()).map(|j| String::from_utf8_lossy(&j).into_owned()).collect();
    list.join(", ")
}
/// A stage: how much it takes and by what it sorts is no secret.
fn put_stage(s: &El, o: &mut Vec<u8>) {
    let at = o.begin_el(DOC, s.key);
    for e in iter(s.v) {
        match e.key {
            b"$limit" | b"$skip" if e.is_num() => o.el(&e),
            b"$sort" if e.t == DOC => put_numbers(&e, o),
            _ => put_shape(&e, takes_values(e.key), o),
        }
    }
    o.end(at);
}
/// A sort or projection: its numbers stay.
fn put_numbers(e: &El, o: &mut Vec<u8>) {
    let at = o.begin_el(DOC, e.key);
    iter(e.v).for_each(|x| if x.is_num() || x.t == BOOL { o.el(&x) } else { put_shape(&x, false, o) });
    o.end(at);
}
/// A command of somebody, as an agent sees it.
pub(super) fn command_shape(d: &[u8], values: bool) -> Vec<u8> {
    if values {
        return d.to_vec();
    }
    doc(|o| {
        for (i, e) in iter(d).enumerate() {
            match e.key {
                _ if i == 0 && (e.t == STR || e.is_num()) => o.el(&e),
                b"filter" | b"q" | b"query" => put_shape(&e, true, o),
                b"pipeline" if e.t == ARRAY => {
                    let at = o.begin_el(ARRAY, e.key);
                    e.items().filter(|s| s.t == DOC).for_each(|s| put_stage(&s, o));
                    o.end(at);
                }
                b"sort" | b"projection" | b"hint" if e.t == DOC => put_numbers(&e, o),
                b"limit" | b"skip" | b"batchSize" | b"maxTimeMS" if e.is_num() => o.el(&e),
                b"key" | b"hint" | b"collection" if e.t == STR => o.el(&e),
                // (only in a pipeline does a text name a field)
                b"u" | b"update" => put_shape(&e, e.t != ARRAY, o),
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ejson;
    fn d(json: &str) -> Vec<u8> {
        ejson::read_document(json.as_bytes()).unwrap()
    }
    fn text(d: &[u8]) -> String {
        String::from_utf8(json(d).unwrap()).unwrap()
    }
    #[test]
    fn values_stay_out() {
        let c = d(r#"{"find":"users","filter":{"mail":"secret","n":{"$in":["secret",2]},"$or":[{"a":"$secret"}]},"sort":{"n":-1},"limit":5,"hint":{"a":1},"comment":"secret","let":{"x":"secret"}}"#);
        let s = text(&command_shape(&c, false));
        assert!(!s.contains("secret"), "{s}");
        assert!(s.contains(r#""mail":"<string>""#) && s.contains(r#""limit":5"#) && s.contains(r#""n":-1"#) && s.contains("<2 values>"), "{s}");
        let c = d(r#"{"aggregate":"users","pipeline":[{"$match":{"a":"$secret"}},{"$group":{"_id":"$city","n":{"$sum":{"$cond":[{"$eq":["$mail","secret"]},1,0]}}}},{"$limit":3}]}"#);
        let s = text(&command_shape(&c, false));
        assert!(!s.contains("secret") && s.contains("$city") && s.contains("$mail") && s.contains(r#"{"$limit":3}"#), "{s}");
        for stage in [
            r#"{"$geoNear":{"near":[1,2],"distanceField":"d","query":{"a":"$secret"}}}"#,
            r#"{"$graphLookup":{"from":"x","startWith":"$a","restrictSearchWithMatch":{"a":"$secret"}}}"#,
            r#"{"$setWindowFields":{"output":{"x":{"$shift":{"output":"$a","by":1,"default":"$secret"}}}}}"#,
            r#"{"$bucket":{"groupBy":"$a","boundaries":[1,2],"default":"$secret"}}"#,
            r#"{"$documents":[{"a":"$secret"}]}"#,
            r#"{"$vectorSearch":{"path":"v","filter":{"a":"$secret"}}}"#,
            r#"{"$search":{"text":{"query":"$secret","path":"a"}}}"#,
            r#"{"$facet":{"f":[{"$match":{"a":"$secret"}}]}}"#,
        ] {
            let s = text(&command_shape(&d(&format!(r#"{{"aggregate":"users","pipeline":[{stage}]}}"#)), false));
            assert!(!s.contains("secret") && s.contains(&stage[..8]), "{s}");
        }
        let c = d(r#"{"update":"users","q":{"_id":7},"u":{"$set":{"mail":"secret"}},"documents":[{"x":"secret"}]}"#);
        let s = text(&command_shape(&c, false));
        assert!(!s.contains("secret") && s.contains(r#"{"$set":{"mail":"<string>"}}"#) && !s.contains('7'), "{s}");
    }
}
