//! Operations that read documents.
use crate::terminal::cli::output::{Shown, copy, drain, filter, hint, json, parse, show, source, target, tell};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::{Asked, Done, Fail, usage};
use crate::types::bson::*;
use std::time::{Duration, Instant};

fn find_body(a: &Asked, coll: &str, most: i64) -> Done<Vec<u8>> {
    let f = filter(a, 1)?;
    let (projection, sort, collation) = (a.json("--projection", &[DOC])?, a.json("--sort", &[DOC])?, a.json("--collation", &[DOC])?);
    let skip = a.number::<i64>("--skip")?;
    let mut o = vec![];
    let d = o.begin();
    o.str("find", coll);
    o.doc("filter", &f);
    copy(&mut o, "projection", &projection);
    copy(&mut o, "sort", &sort);
    copy(&mut o, "collation", &collation);
    skip.into_iter().for_each(|n| o.i64("skip", n));
    if most > 0 {
        o.i64("limit", most);
    }
    hint(a, &mut o)?;
    o.end(d);
    Ok(o)
}
pub(super) fn find(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let mut s = Shown::new(a)?;
    // one more than is shown tells whether there are more
    let body = find_body(a, &coll, if s.limit > 0 { s.limit.saturating_add(1) } else { 0 })?;
    drain(w, &db, &body, &mut s)?;
    s.end(EMPTY).map(|_| None)
}
pub(super) fn count(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let mut o = vec![];
    let d = o.begin();
    o.str("count", &coll);
    o.doc("query", &filter(a, 1)?);
    copy(&mut o, "collation", &a.json("--collation", &[DOC])?);
    hint(a, &mut o)?;
    o.end(d);
    let d = w.call(&db, &o)?;
    tell(|o| get(&d, b"n").into_iter().for_each(|e| o.raw(e.t, b"count", e.v)))
}
pub(super) fn distinct(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let key = a.need(1, "a field")?;
    let (f, c) = (filter(a, 2)?, a.json("--collation", &[DOC])?);
    let d = w.call(
        &db,
        &doc(|o| {
            o.str("distinct", &coll);
            o.str("key", key);
            o.doc("query", &f);
            copy(o, "collation", &c);
        }),
    )?;
    tell(|o| get(&d, b"values").into_iter().for_each(|e| o.el(&e)))
}
fn aggregate_body(a: &Asked, coll: Option<&str>, pipeline: &V) -> Done<Vec<u8>> {
    let mut o = vec![];
    let d = o.begin();
    match coll {
        Some(c) => o.str("aggregate", c),
        None => o.i32("aggregate", 1),
    }
    o.raw(ARRAY, b"pipeline", &pipeline.b);
    copy(&mut o, "collation", &a.json("--collation", &[DOC])?);
    hint(a, &mut o)?;
    o.doc("cursor", EMPTY);
    o.end(d);
    Ok(o)
}
pub(super) fn aggregate(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let p = json("the pipeline", a.need(1, "a pipeline")?, &[ARRAY])?;
    let mut s = Shown::new(a)?;
    drain(w, &db, &aggregate_body(a, Some(&coll), &p)?, &mut s)?;
    s.end(EMPTY).map(|_| None)
}
pub(super) fn explain(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    // a filter is an object, and a pipeline an array
    let v = a.word(1).map(source).transpose()?;
    let body = match &v {
        Some(s) if s.trim_start().starts_with('[') => {
            if let Some(k) = ["--sort", "--projection", "--skip", "--limit"].into_iter().find(|k| a.has(k)) {
                return usage(format!("{k} goes with a filter; in a pipeline it is a stage"));
            }
            aggregate_body(a, Some(&coll), &parse("the pipeline", s, &[ARRAY])?)?
        }
        _ => {
            let f = v.map_or(Ok(V::new(DOC, EMPTY)), |s| parse("the filter", &s, &[DOC]))?;
            let most = a.number::<i64>("--limit")?.unwrap_or(0);
            let b = find_body(&Asked { verb: a.verb, words: a.words[..1].to_vec(), options: a.options.clone(), read_only: a.read_only }, &coll, most)?;
            doc(|o| iter(&b).for_each(|e| if e.key == b"filter" { o.doc("filter", &f.b) } else { o.el(&e) }))
        }
    };
    let how = a.options.get("--verbosity").map_or("executionStats", |s| s);
    let d = w.call(
        &db,
        &doc(|o| {
            o.doc("explain", &body);
            o.str("verbosity", how);
        }),
    )?;
    show(&d).map(|_| None)
}
/// Waits for changes. An agent can't read a stream without an end, so this one has one, and says how to go on after it.
pub(super) fn watch(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = match a.word(0) {
        None => (w.db().unwrap_or("admin").to_string(), None),
        Some(s) if w.db().is_none() && !s.contains('.') => (s.to_string(), None),
        _ => target(a, w, 0).map(|(d, c)| (d, Some(c)))?,
    };
    let whole = a.word(0).is_none() && w.db().is_none();
    let stages = a.word(1).map(|s| json("the pipeline", s, &[ARRAY])).transpose()?;
    let after = a.json("--after", &[DOC])?;
    let end = Instant::now() + Duration::from_secs(a.number::<u64>("--seconds")?.unwrap_or(10).min(86_400));
    let mut s = Shown::new(a)?;
    let p = {
        let mut o = vec![];
        let l = o.begin();
        o.doc(
            "0",
            &doc(|o| {
                o.doc(
                    "$changeStream",
                    &doc(|o| {
                        if whole {
                            o.bool("allChangesForCluster", true);
                        }
                        if a.has("--fullDocument") {
                            o.str("fullDocument", "updateLookup");
                        }
                        copy(o, "resumeAfter", &after);
                    }),
                )
            }),
        );
        stages.iter().flat_map(|v| iter(&v.b)).enumerate().for_each(|(i, e)| o.raw(e.t, &idx(i + 1), e.v));
        o.end(l);
        V::own(ARRAY, o)
    };
    let mut d = w.call(&db, &aggregate_body(a, coll.as_deref(), &p)?)?;
    let mut token = None;
    loop {
        let c = get(&d, b"cursor").map_or(EMPTY, |c| c.v);
        let (id, ns) = (get(c, b"id").map_or(0, |e| e.whole()), opt_str(c, "ns").unwrap_or("").to_string());
        let mut enough = false;
        for x in get(c, b"firstBatch").or_else(|| get(c, b"nextBatch")).into_iter().flat_map(|l| iter(l.v)) {
            if !s.take(x.v)? {
                enough = true;
                break;
            }
            // whoever goes on after this one misses none of those that were not shown
            token = get(x.v, b"_id").map(|e| V::of(e).owned());
        }
        if !enough {
            token = get(c, b"postBatchResumeToken").map(|e| V::of(e).owned()).or(token);
        }
        if s.lines {
            s.flush();
        }
        let left = end.saturating_duration_since(Instant::now()).as_millis() as i64;
        let coll = ns.split_once('.').map_or("", |n| n.1);
        if enough || s.full() || left == 0 || id == 0 {
            if id != 0 {
                let _ = w.call(
                    &db,
                    &doc(|o| {
                        o.str("killCursors", coll);
                        o.raw(ARRAY, b"cursors", &V::array([V::i64(id)]).b);
                    }),
                );
            }
            break;
        }
        d = w.call(
            &db,
            &doc(|o| {
                o.i64("getMore", id);
                o.str("collection", coll);
                o.i64("maxTimeMS", left.clamp(1, 1000));
            }),
        )?;
    }
    s.end(&doc(|o| copy(o, "resumeToken", &token))).map(|_| None)
}
