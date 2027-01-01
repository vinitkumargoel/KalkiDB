//! Which pipelines may run, and how: what a role can't say. Fields that are hidden from an agent are taken out before anything else sees
//! the documents, and no large collection is read from one end to the other.
use super::plans::{Plan, explained};
use super::shape::shapes;
use super::{Call, not_allowed, stage};
use crate::base::err::*;
use crate::pipeline::parse::HIDE;
use crate::types::bson::*;

/// A collection with more documents than this is not read from one end to the other, unless the agent may do that.
const LARGE: usize = 100_000;
/// Stages that read nothing but the documents they are given.
const PLAIN: &[&str] = &[
    "$match",
    "$project",
    "$set",
    "$addFields",
    "$unset",
    "$group",
    "$sort",
    "$limit",
    "$skip",
    "$count",
    "$sortByCount",
    "$unwind",
    "$bucket",
    "$bucketAuto",
    "$replaceRoot",
    "$replaceWith",
    "$sample",
    "$densify",
    "$fill",
    "$setWindowFields",
    "$redact",
    "$geoNear",
];
/// Checks the stages of a pipeline and of those inside it.
fn check(c: &Call, db: &str, pipeline: &[u8]) -> Res<()> {
    for s in iter(pipeline) {
        let one = iter(s.v).next().filter(|_| s.t == DOC && iter(s.v).count() == 1);
        let Some(e) = one else { return bad("Each stage has to be an object with one field, the name of the stage") };
        let name = e.key.escape_ascii().to_string();
        let other = |key: &str| match get(e.v, key.as_bytes()) {
            Some(f) if f.t == STR => joined(c, db, &f.text()),
            _ => bad(format!("{name} needs \"{key}\", the name of a collection in the same database")),
        };
        let inner = |key: &str| match get(e.v, key.as_bytes()) {
            Some(p) if p.t == ARRAY => check(c, db, p.v),
            Some(_) => bad(format!("The {key} of {name} has to be an array")),
            None => Ok(()),
        };
        match &name[..] {
            n if PLAIN.contains(&n) => {}
            "$facet" if e.t == DOC => {
                for p in iter(e.v) {
                    if p.t != ARRAY {
                        return bad("Each field of $facet has to be an array of stages");
                    }
                    check(c, db, p.v)?;
                }
            }
            "$lookup" if e.t == DOC => {
                other("from")?;
                inner("pipeline")?;
            }
            "$graphLookup" if e.t == DOC => other("from")?,
            "$unionWith" if e.t == STR => joined(c, db, &e.text())?,
            "$unionWith" if e.t == DOC => {
                other("coll")?;
                inner("pipeline")?;
            }
            "$out" | "$merge" => return not_allowed(format!("{name} writes. Pipelines can only read")),
            _ => return not_allowed(format!("You can't use {name}. These stages can be used: {}, $facet, $lookup, $graphLookup, $unionWith", PLAIN.join(", "))),
        }
    }
    Ok(())
}
/// Another collection that a pipeline reads. Its hidden fields could be asked for in too many ways, so it must have none.
fn joined(c: &Call, db: &str, coll: &str) -> Res<()> {
    if c.reads(db, coll)?.is_empty() { Ok(()) } else { not_allowed(format!("{db}.{coll} has fields that are hidden from you, so it can't be joined. Read it by itself with find or aggregate")) }
}
/// Refuses what nobody may use, wherever it stands: JavaScript, and words that show more than the documents.
pub fn words(v: &[u8], hidden: bool) -> Res<()> {
    for e in iter(v) {
        match e.key {
            b"$where" | b"$function" | b"$accumulator" => return not_allowed(format!("{} runs JavaScript, which you can't use", e.text_key())),
            // these tell of an index, or of a field that was searched
            b"$meta" if hidden || !matches!(e.as_str(), Some("textScore" | "geoNearDistance" | "geoNearPoint")) => return not_allowed("You can't use this $meta here"),
            b"$text" | b"$geoNear" if hidden => return not_allowed("This collection has fields that are hidden from you, so it can't be searched by text or distance"),
            _ => {}
        }
        if matches!(e.t, DOC | ARRAY) {
            words(e.v, hidden)?;
        }
    }
    Ok(())
}
/// Does this filter only look at fields that have nothing to do with the hidden ones?
fn apart(filter: &[u8], hide: &[String]) -> bool {
    let first = |p: &str| p.split('.').next().unwrap_or("").to_string();
    iter(filter).all(|e| match e.key {
        b"$and" | b"$or" | b"$nor" => e.t == ARRAY && e.items().all(|x| x.t == DOC && apart(x.v, hide)),
        k if k.starts_with(b"$") => false,
        k => std::str::from_utf8(k).is_ok_and(|k| hide.iter().all(|h| first(h) != first(k))),
    })
}
/// The pipeline as it is run: hidden fields are taken out before anything else can see them. A first stage that has nothing to do with
/// them goes before that, where it can use an index.
pub(super) fn arrange(hide: &[String], mut stages: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    if hide.is_empty() {
        return stages;
    }
    let first = stages.first().and_then(|s| iter(s).next());
    let ahead = first.is_some_and(|e| e.key == b"$sample" || e.key == b"$match" && e.t == DOC && apart(e.v, hide));
    stages.insert(ahead as usize, stage(HIDE, ARRAY, &V::array(hide.iter().map(|h| V::str(h))).b));
    stages
}
/// A pipeline as it is asked for, after all checks. `most`: documents that may come out of it.
pub(super) fn prepared(c: &mut Call, most: i64) -> Res<(String, String, Vec<Vec<u8>>)> {
    let (db, coll, hide) = c.collection()?;
    let stages: Vec<Vec<u8>> = match c.value("pipeline", ARRAY)? {
        Some(p) => {
            if c.arg("filter").or(c.arg("sort")).is_some() {
                return bad("Give either a pipeline, or a filter and sort");
            }
            check(c, &db, &p)?;
            iter(&p).map(|e| e.v.to_vec()).collect()
        }
        None => {
            let mut all = vec![];
            for (key, name) in [("filter", "$match"), ("sort", "$sort")] {
                if let Some(d) = c.value(key, DOC)?.filter(|d| !is_empty(d)) {
                    all.push(stage(name, DOC, &d));
                }
            }
            for (key, name) in [("skip", "$skip"), ("limit", "$limit")] {
                if let Some(n) = c.whole(key)?.filter(|n| *n > 0) {
                    all.push(doc(|o| o.i64(name, n)));
                }
            }
            if let Some(d) = c.value("projection", DOC)?.filter(|d| !is_empty(d)) {
                all.push(stage("$project", DOC, &d));
            }
            all
        }
    };
    c.shape = shapes(&stages);
    stages.iter().try_for_each(|s| words(s, !hide.is_empty()))?;
    let mut stages = arrange(&hide, stages);
    stages.push(doc(|o| o.i64("$limit", most)));
    Ok((db, coll, stages))
}
/// Does it end after so many documents, whatever the filter finds?
pub(super) fn bounded(stages: &[Vec<u8>]) -> bool {
    let before = [HIDE, "$project", "$set", "$addFields", "$unset", "$replaceRoot", "$replaceWith", "$unwind", "$lookup"];
    let small = |e: &El| e.as_i64().is_some_and(|n| n <= LARGE as i64 / 10);
    let next = stages.iter().filter_map(|s| iter(s).next()).find(|e| !(before.iter().any(|b| b.as_bytes() == e.key) || e.key == b"$skip" && small(e)));
    next.is_some_and(|e| e.key == b"$limit" && small(&e) || e.key == b"$sample" && (e.t != DOC || get(e.v, b"size").is_none_or(|n| small(&n))))
}
/// Refuses to read all of a large collection, and says what would help.
pub fn guard(c: &mut Call, db: &str, coll: &str, stages: &[Vec<u8>]) -> Res<()> {
    if c.agent.scans {
        return Ok(());
    }
    joins(c, db, stages)?;
    if bounded(stages) || c.size(db, coll).is_some_and(|n| n <= LARGE) {
        return Ok(());
    }
    if stages.iter().any(|s| iter(s).next().is_some_and(|e| e.key == b"$sample")) && !stages.iter().any(|s| iter(s).next().is_some_and(|e| e.key == b"$match")) {
        return not_allowed(format!("This would read most of {db}.{coll}, and you may not do that. Ask for a smaller sample"));
    }
    let r = explained(c, db, coll, stages, false)?;
    let plan = Plan::of(&r);
    // (a view reads another collection)
    let Some(n) = plan.ns.split_once('.').and_then(|(db, coll)| c.size(db, coll)).filter(|n| plan.scan && *n > LARGE) else { return Ok(()) };
    not_allowed(format!(
        "This would read all {n} documents of {db}.{coll}, because no index fits, and you may not do that. Filter on an indexed field (describe_collection lists the indexes), put a $limit before $sort or $group, or tell the person you work for which index is missing"
    ))
}

/// The same for the collections that stages read besides.
fn joins(c: &mut Call, db: &str, stages: &[Vec<u8>]) -> Res<()> {
    let list = |e: Option<El>| -> Vec<Vec<u8>> { e.filter(|p| p.t == ARRAY).iter().flat_map(|p| p.items()).filter(|s| s.t == DOC).map(|s| s.v.to_vec()).collect() };
    for s in stages {
        let Some(e) = iter(s).next() else { continue };
        let inner = list(if e.t == DOC { get(e.v, b"pipeline") } else { None });
        let (from, by) = match e.key {
            b"$facet" if e.t == DOC => {
                for p in iter(e.v) {
                    joins(c, db, &list(Some(p)))?;
                }
                continue;
            }
            b"$unionWith" => {
                let from = if e.t == DOC { opt_str(e.v, "coll") } else { e.as_str() };
                guard(c, db, from.unwrap_or(""), &inner)?;
                continue;
            }
            b"$lookup" => (opt_str(e.v, "from"), opt_str(e.v, "foreignField")),
            b"$graphLookup" => (opt_str(e.v, "from"), opt_str(e.v, "connectToField")),
            _ => continue,
        };
        joins(c, db, &inner)?;
        let from = from.unwrap_or("");
        let Some(n) = c.size_below(db, from).filter(|n| *n > LARGE) else { continue };
        if !by.is_some_and(|f| c.finds_by(db, from, f)) && !(by.is_none() && bounded(&inner)) {
            return not_allowed(format!("This would read all {n} documents of {db}.{from} again and again, and you may not do that. Join by a field that has an index there (foreignField or connectToField), or tell the person you work for which index is missing"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ejson;
    fn d(json: &str) -> Vec<u8> {
        ejson::read_document(json.as_bytes()).unwrap()
    }
    #[test]
    fn hidden_fields_go_first() {
        let hide = ["card.number".to_string(), "mail".to_string()];
        let first = |stage: &str| {
            let s = arrange(&hide, vec![d(stage)]);
            assert_eq!(s.len(), 2);
            iter(&s[0]).next().unwrap().text_key()
        };
        for ahead in [r#"{"$match":{"n":1}}"#, r#"{"$match":{"$or":[{"n":1},{"cards":2}]}}"#, r#"{"$match":{"a.mail":1}}"#] {
            assert_eq!(first(ahead), "$match", "{ahead}");
        }
        for after in [
            r#"{"$match":{"mail":"x"}}"#,
            r#"{"$match":{"card":{"number":1}}}"#,
            r#"{"$match":{"card.0.number":1}}"#,
            r#"{"$match":{"n":1,"mail.x":1}}"#,
            r#"{"$match":{"$or":[{"n":1},{"card.number":2}]}}"#,
            r#"{"$match":{"$expr":{"$eq":["$mail","x"]}}}"#,
            r#"{"$match":{"$jsonSchema":{}}}"#,
            r#"{"$sort":{"mail":1}}"#,
            r#"{"$project":{"mail":1}}"#,
        ] {
            assert_eq!(first(after), HIDE, "{after}");
        }
    }
    #[test]
    fn what_ends_early() {
        let b = |s: &[&str]| bounded(&s.iter().map(|s| d(s)).collect::<Vec<_>>());
        assert!(b(&[r#"{"$limit":5}"#]) && b(&[r#"{"$unset":"a"}"#, r#"{"$project":{"a":1}}"#, r#"{"$limit":5}"#]) && b(&[r#"{"$sample":{"size":5}}"#]));
        assert!(!b(&[r#"{"$match":{"a":1}}"#, r#"{"$limit":5}"#]) && !b(&[r#"{"$sort":{"a":1}}"#, r#"{"$limit":5}"#]) && !b(&[r#"{"$skip":9999999}"#, r#"{"$limit":5}"#]) && !b(&[]));
    }
}
