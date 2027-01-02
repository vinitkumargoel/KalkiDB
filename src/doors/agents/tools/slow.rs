//! The tools that show slow operations, and which indexes would help them.
use super::shape::command_shape;
use super::{Call, json, json_list, quoted, quoted_data};
use crate::base::err::*;
use crate::commands::recent;
use crate::types::bson::*;

/// Fields in their order, each with 1 or -1.
type Index = Vec<(String, i32)>;

/// The index that would find what a slow operation looked for: fields with one value, then the order, then ranges.
fn index_for(d: &[u8]) -> Option<Index> {
    let int = |k: &str| opt_int(d, k, 0);
    let read = int("docsExamined");
    let slow = opt_str(d, "planSummary").is_some_and(|p| p.starts_with("COLLSCAN")) || opt_bool(d, "hasSortStage", false);
    if !matches!(opt_str(d, "op"), Some("query" | "command" | "update" | "remove")) || !slow || read <= 1000 {
        return None;
    }
    let c = opt_doc(d, "command");
    let sub = |k: &str| get(c, k.as_bytes()).filter(|e| e.t == DOC).map(|e| e.v);
    let stages: Vec<El> = get(c, b"pipeline").filter(|p| p.t == ARRAY).iter().flat_map(|p| p.items()).filter_map(|s| iter(s.v).next()).collect();
    let at = |i: usize, k: &[u8]| stages.get(i).filter(|s| s.key == k && s.t == DOC).map(|s| s.v);
    let first = at(0, b"$match");
    let filter = sub("filter").or(sub("q")).or(sub("query")).or(first).unwrap_or(EMPTY);
    let sort = sub("sort").or(at(first.is_some() as usize, b"$sort")).unwrap_or(EMPTY);
    let (mut key, mut range): (Vec<(String, i32)>, Vec<String>) = (vec![], vec![]);
    for e in iter(filter) {
        let name = String::from_utf8_lossy(e.key).into_owned();
        if name.starts_with('$') {
            return None;
        }
        let ops: Vec<&[u8]> = if e.t == DOC { iter(e.v).map(|x| x.key).filter(|k| k.starts_with(b"$")).collect() } else { vec![] };
        if ops.iter().any(|o| !matches!(*o, b"$eq" | b"$in" | b"$gt" | b"$gte" | b"$lt" | b"$lte")) {
            continue;
        }
        if ops.is_empty() || ops.contains(&&b"$eq"[..]) { key.push((name, 1)) } else { range.push(name) }
    }
    for e in iter(sort).filter(|e| e.is_num()) {
        let name = String::from_utf8_lossy(e.key).into_owned();
        if !key.iter().any(|k| k.0 == name) {
            key.push((name, if e.as_f64() < 0.0 { -1 } else { 1 }));
        }
    }
    for name in range {
        if !key.iter().any(|k| k.0 == name) {
            key.push((name, 1));
        }
    }
    let back = ["nreturned", "nMatched", "ndeleted"].iter().find_map(|k| get(d, k.as_bytes())).and_then(|e| e.as_i64()).unwrap_or(0);
    let groups = stages.iter().any(|s| matches!(s.key, b"$group" | b"$count"));
    // finding half of a collection is no faster through an index
    let useless = !groups && is_empty(sort) && back * 5 > read;
    (!key.is_empty() && key.len() <= 32 && !key.iter().any(|k| k.0 == "_id") && !useless).then_some(key)
}
/// The same, unless there is such an index by now.
fn missing(c: &Call, d: &[u8]) -> Option<Index> {
    let key = index_for(d)?;
    let coll = c.srv.db.any(opt_str(d, "ns")?).ok()?.filter(|c| !c.is_view())?;
    let same = |def: &[u8]| {
        let mut have = iter(def);
        key.iter().all(|(k, dir)| have.next().is_some_and(|e| e.key == k.as_bytes() && e.as_i64() == Some(*dir as i64)))
    };
    let made = coll.look().ok()?.idx.iter().any(|i| same(&i.def.key_doc));
    (!made).then_some(key)
}
fn index_doc(key: &[(String, i32)]) -> Vec<u8> {
    doc(|o| key.iter().for_each(|(k, d)| o.i32(k, *d)))
}
/// The slow operations, the newest first.
fn slow(c: &mut Call) -> Res<(i64, Vec<Vec<u8>>)> {
    // the role is asked with a command that shows as much
    c.documents("admin", None, &[doc(|o| o.doc("$currentOp", &doc(|o| o.bool("allUsers", true)))), doc(|o| o.i32("$limit", 1))], 2)?;
    let all = doc(recent::put_slow);
    let list = get(&all, b"list").iter().flat_map(|l| l.items()).map(|d| d.v.to_vec()).collect();
    Ok((opt_int(&all, "ms", 0), list))
}
pub(super) fn slow_queries(c: &mut Call) -> Res<String> {
    let (db, coll) = (c.text("database")?.map(str::to_string), c.text("collection")?.map(str::to_string));
    let (least, most) = (c.whole("min_ms")?.unwrap_or(0), c.whole("limit")?.unwrap_or(20).clamp(1, 200) as usize);
    let (ms, all) = slow(c)?;
    let fits = |d: &&Vec<u8>| {
        let (a, b) = opt_str(d, "ns").unwrap_or("").split_once('.').unwrap_or(("", ""));
        db.as_ref().is_none_or(|x| x == a) && coll.as_ref().is_none_or(|x| x == b) && opt_int(d, "millis", 0) >= least
    };
    let mut o = vec![];
    for d in all.iter().filter(fits).take(most) {
        o.push(doc(|o| {
            for e in iter(d) {
                match e.key {
                    b"command" => o.doc("command", &command_shape(e.v, c.agent.values)),
                    b"op" | b"ns" | b"millis" | b"ts" | b"planSummary" | b"docsExamined" | b"keysExamined" | b"nreturned" | b"nMatched" | b"nModified" | b"ndeleted" | b"ninserted" | b"hasSortStage" | b"usedDisk"
                    | b"waits" | b"appName" | b"user" | b"errCode" => o.el(&e),
                    _ => {}
                }
            }
            if let Some(k) = missing(c, d) {
                o.doc("indexThatWouldHelp", &index_doc(&k));
            }
        }));
    }
    let (n, mut cut) = (o.len(), o.len());
    let mut list = json_list(&o)?;
    while list.len() > c.agent.bytes() && cut > 1 {
        cut = cut / 2;
        list = json_list(&o[..cut])?;
    }
    c.docs = cut;
    let hint = if c.agent.values { "" } else { " Values are left out; <string> stands for one." };
    let more = if cut < n { " There are more: this is what fits in an answer." } else { "" };
    Ok(quoted_data(&format!("{cut} operations that took {ms} ms or longer, the newest first.{more}{hint}"), &list, ""))
}
pub(super) fn suggest_indexes(c: &mut Call) -> Res<String> {
    struct Found {
        ns: String,
        key: Index,
        runs: i64,
        millis: i64,
        read: i64,
    }
    let (_, all) = slow(c)?;
    let mut found: Vec<Found> = vec![];
    for d in &all {
        let Some(key) = missing(c, d) else { continue };
        let (ns, millis, read) = (opt_str(d, "ns").unwrap_or("").to_string(), opt_int(d, "millis", 0), opt_int(d, "docsExamined", 0));
        match found.iter_mut().find(|f| f.ns == ns && f.key == key) {
            Some(f) => (f.runs, f.millis, f.read) = (f.runs + 1, f.millis + millis, f.read + read),
            None => found.push(Found { ns, key, runs: 1, millis, read }),
        }
    }
    found.sort_by_key(|f| -f.millis);
    let mut o = vec![];
    for f in &found {
        let (db, coll) = f.ns.split_once('.').unwrap_or(("", ""));
        let key = String::from_utf8_lossy(&json(&index_doc(&f.key))?).into_owned();
        o.push(doc(|o| {
            o.str("collection", &f.ns);
            o.doc("index", &index_doc(&f.key));
            o.int("slowOperations", f.runs);
            o.int("millisInAll", f.millis);
            o.int("documentsReadInAll", f.read);
            o.str("command", &format!("db.getSiblingDB({}).getCollection({}).createIndex({key})", quoted(db), quoted(coll)));
        }));
    }
    c.docs = o.len();
    if o.is_empty() {
        return Ok("None of the latest slow operations would be faster with an index that is missing.".into());
    }
    Ok(quoted_data("Indexes that the latest slow operations miss, the most useful first. Every index makes writes a little slower, so check with explain before you recommend one.", &json_list(&o)?, ""))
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
    fn indexes_for_slow_operations() {
        let of = |command: &str, back: i64| {
            let o = d(&format!(r#"{{"op":"query","ns":"a.b","planSummary":"COLLSCAN","docsExamined":5000,"nreturned":{back},"command":{command}}}"#));
            index_for(&o).map(|k| text(&index_doc(&k)))
        };
        assert_eq!(of(r#"{"find":"b","filter":{"t":{"$gt":1},"a":1},"sort":{"n":-1}}"#, 5).as_deref(), Some(r#"{"a":1,"n":-1,"t":1}"#));
        assert_eq!(of(r#"{"aggregate":"b","pipeline":[{"$match":{"a":1}},{"$sort":{"z":1}}]}"#, 5).as_deref(), Some(r#"{"a":1,"z":1}"#));
        assert_eq!(of(r#"{"find":"b","filter":{"a":1}}"#, 2500), None);
        assert_eq!(of(r#"{"find":"b","filter":{"_id":{"$gt":1}}}"#, 5), None);
        assert_eq!(of(r#"{"find":"b","filter":{"$or":[{"a":1}]}}"#, 5), None);
    }
}
