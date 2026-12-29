//! analyzeShardKey: how good would a shard key be? What it says of queries is empty, because this server takes no samples of them.
use crate::commands::table::{AtRouter, Command, Need, OnSecondary, row, WRITES};
use crate::pipeline::agg::Env;
use crate::types::bson::*;
use crate::commands::cmd::{self, Cx};
use crate::base::err::*;
use crate::types::bson::doc;
use crate::{sharding::afar, replication::repl, sharding::router};

pub const COMMANDS: &[Command] = &[
    row("analyzeShardKey", run, Need::Of("analyzeShardKey"))
        .pooled()
        .options(&["key", "keyCharacteristics", "readWriteDistribution", "sampleRate", "sampleSize"])
        .router(AtRouter::Runs),
    row("configureQueryAnalyzer", configure, Need::Of("configureQueryAnalyzer"))
        .pooled()
        .options(&["mode", "samplesPerSecond"])
        .with(WRITES)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::Runs),
];

/// So many documents tell whether the key grows with time.
const LOOKED_AT: i32 = 10_000;
const NOTE: &str = "Due to performance reasons, the analyzeShardKey command does not filter out orphan documents when calculating metrics about the characteristics of the shard key. Therefore, if \"numOrphanDocs\" is large relative to \"numDocsTotal\", you may want to rerun the command at some other time to get more accurate \"numDistinctValues\" and \"mostCommonValues\" metrics.";

/// What a pipeline on the collection gives.
fn ask(cx: &mut Cx, db: &str, coll: &str, stages: Vec<Vec<u8>>, order: bool) -> Res<Vec<Vec<u8>>> {
    let body = doc(|o| {
        o.str("aggregate", coll);
        o.raw(ARRAY, b"pipeline", &V::array(stages.iter().map(|s| V::new(DOC, s))).b);
        o.doc("cursor", &doc(|o| o.i32("batchSize", LOOKED_AT)));
        o.bool("allowDiskUse", true);
        o.str("$db", db);
    });
    if router::on() {
        // the order in which documents came is that of one shard
        let d = if order { router::at_first(&format!("{db}.{coll}"), &body)? } else { router::command(db, |o| iter(&body).filter(|e| e.key != b"$db").for_each(|e| o.el(&e)))? };
        return Ok(crate::sharding::mesh::batch(&d).map(<[u8]>::to_vec).collect());
    }
    let srv = cx.srv;
    cx.within(db, "aggregate", iter(&body).next().unwrap(), &body, |x| {
        let (mut a, _) = cmd::open_agg(x, &body)?;
        let mut all = vec![];
        a.all(&mut Env::new(srv, &mut x.run, db), &mut all)?;
        Ok(crate::pipeline::agg::docs(&all).map(<[u8]>::to_vec).collect())
    })
}
fn stage(name: &str, f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    doc(|o| o.doc(name, &doc(f)))
}
/// How well the order of the values and that of the documents go together, from -1 to 1.
fn correlation(v: &[V]) -> f64 {
    let mut by: Vec<usize> = (0..v.len()).collect();
    by.sort_by(|a, b| v[*a].el().cmp(&v[*b].el()));
    if v.len() < 2 || v[by[0]].el().same(&v[by[v.len() - 1]].el()) {
        return 0.0;
    }
    let mid = (v.len() - 1) as f64 / 2.0;
    let (mut both, mut one) = (0.0, 0.0);
    for (i, p) in by.iter().enumerate() {
        both += (i as f64 - mid) * (*p as f64 - mid);
        one += (i as f64 - mid).powi(2);
    }
    both / one
}
fn listed<T>(field: &str) -> Res<T> {
    bad(format!("The shard key contains an array field '{field}'"))
}
pub fn run(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let b = cx.body;
    let Some(ns) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'analyzeShardKey.analyzeShardKey' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
    let Some((db, coll)) = ns.split_once('.').filter(|n| !n.0.is_empty() && !n.1.is_empty()) else { return err(INVALID_NAMESPACE, "The namespace is invalid") };
    if let Some(k) = get(b, b"key").filter(|k| k.t == DOC) {
        crate::sharding::cluster::check_key(k.v)?;
    }
    cx.fields(&[("key", "o!"), ("keyCharacteristics", "b"), ("readWriteDistribution", "b"), ("sampleRate", "n"), ("sampleSize", "n")])?;
    if !router::on() && !repl::in_a_set() {
        return err(ILLEGAL_OPERATION, "Not supported on a standalone mongod");
    }
    let key = opt_doc(b, "key");
    let hashed = |e: &El| e.as_str() == Some("hashed");
    let (rate, size) = (get(b, b"sampleRate"), get(b, b"sampleSize"));
    if rate.is_some() && size.is_some() {
        return err(INVALID_OPTIONS, "Cannot specify both 'sampleRate' and 'sampleSize'");
    }
    if let Some(r) = rate.filter(|r| !(r.as_f64() > 0.0 && r.as_f64() <= 1.0)) {
        return bad(format!("BSON field 'sampleRate' value must be {}, actual value '{}'", if r.as_f64() > 1.0 { "<= 1" } else { "> 0" }, crate::types::show::json(&r)));
    }
    if let Some(s) = size.filter(|s| s.as_f64() <= 0.0) {
        return bad(format!("BSON field 'sampleSize' value must be > 0, actual value '{}'", crate::types::show::json(&s)));
    }
    let (about, queries) = (opt_bool(b, "keyCharacteristics", true), opt_bool(b, "readWriteDistribution", true));
    if !about && !queries {
        return err(INVALID_OPTIONS, "Cannot skip analyzing all metrics");
    }
    let sharded = router::on() && router::shard_key(ns)?.is_some();
    let indexes = if router::on() {
        afar::indexes(db, coll)?
    } else {
        match cx.srv.db.any(ns)? {
            Some(c) if c.is_view() => return err(COMMAND_NOT_SUPPORTED_ON_VIEW, "The namespace corresponds to a view"),
            c => c.map(|c| std::iter::once(crate::commands::admin::id_spec(c.rule)).chain(c.read_defs()).collect()),
        }
    };
    let Some(indexes) = indexes else { return err(NS_NOT_FOUND, "The namespace does not exist") };
    let stats = ask(cx, db, coll, vec![stage("$collStats", |o| o.doc("storageStats", EMPTY))], false)?;
    let sum = |k: &str| stats.iter().map(|d| opt_int(opt_doc(d, "storageStats"), k, 0)).sum::<i64>();
    let (total, bytes) = (sum("count"), sum("size"));
    // the first index that begins with the key, whatever kind it is
    let find = |same: &dyn Fn(&El, &El) -> bool| {
        indexes.iter().find(|i| {
            let k = opt_doc(i, "key");
            iter(k).count() >= iter(key).count() && iter(key).zip(iter(k)).all(|(a, b)| a.key == b.key && same(&a, &b)) && !opt_bool(i, "sparse", false) && !opt_bool(i, "hidden", false) && get(i, b"partialFilterExpression").is_none() && get(i, b"collation").is_none()
        })
    };
    let fit = find(&|_, b| hashed(b) || b.is_num() && b.as_f64() > 0.0);
    if about && total == 0 {
        return err(ILLEGAL_OPERATION, "Cannot analyze a shard key for an empty collection: CollectionIsEmptyLocally: Cannot analyze the characteristics of a shard key for an empty collection");
    }
    let names: Vec<&str> = iter(key).map(|e| std::str::from_utf8(e.key).unwrap_or("")).collect();
    if about && !queries && fit.is_none() {
        for n in names {
            let any = stage("$match", |o| o.doc(n, &doc(|o| o.str("$type", "array"))));
            if !ask(cx, db, coll, vec![any, doc(|o| o.i32("$limit", 1))], false)?.is_empty() {
                return listed(n);
            }
        }
        return err(ILLEGAL_OPERATION, "Cannot analyze the characteristics of a shard key that does not have a supporting index");
    }
    let sample = match (rate, size) {
        (Some(r), _) => (r.as_f64() * total as f64).ceil() as i64,
        (_, Some(s)) => s.as_i64().unwrap_or(i64::MAX),
        _ => 10_000_000,
    };
    let values = stage("$group", |o| {
        let d = o.begin_el(DOC, b"_id");
        names.iter().enumerate().for_each(|(i, n)| o.str(&format!("k{i}"), &format!("${n}")));
        o.end(d);
        o.doc("n", &doc(|o| o.i32("$sum", 1)));
    });
    let mut from = vec![];
    if sample < total {
        from.push(stage("$sample", |o| o.i64("size", sample.max(1))));
    }
    from.push(values);
    let mut p = from.clone();
    p.push(stage("$group", |o| {
        o.raw(NULL, b"_id", &[]);
        o.doc("d", &doc(|o| o.i32("$sum", 1)));
        o.doc("s", &doc(|o| o.str("$sum", "$n")));
        for i in 0..names.len() {
            o.doc(&format!("a{i}"), &doc(|o| o.doc("$max", &doc(|o| o.raw(ARRAY, b"$isArray", &V::array([V::str(&format!("$_id.k{i}"))]).b)))));
        }
    }));
    let counts = ask(cx, db, coll, p, false)?.pop().unwrap_or_default();
    if let Some((_, n)) = names.iter().enumerate().find(|(i, _)| opt_bool(&counts, &format!("a{i}"), false)) {
        return listed(n);
    }
    let distinct = opt_int(&counts, "d", 0);
    if queries && distinct < 99 {
        return err(4952606, format!("Failed to find split points that partition the data into 100 chunks with roughly equal number of documents using the shard key being analyzed :: caused by :: The shard key provided does not have enough cardinality to make the required number of chunks of 100, it can only make {} chunks", distinct + 1));
    }
    if let Some(ix) = fit.filter(|_| about) {
        let mut p = from;
        p.push(stage("$sort", |o| {
            o.i32("n", -1);
            o.i32("_id", 1);
        }));
        p.push(doc(|o| o.i32("$limit", 5)));
        let most = ask(cx, db, coll, p, false)?;
        let by_hash = iter(opt_doc(ix, "key")).next().is_some_and(|e| hashed(&e));
        let grows = if by_hash {
            // hashes are in no order
            iter(key).next().is_some_and(|e| hashed(&e)).then_some(0.0)
        } else {
            let first = doc(|o| o.i32("$limit", LOOKED_AT));
            let v = ask(cx, db, coll, vec![first, stage("$project", |o| o.str("v", &format!("${}", names[0])))], true)?;
            Some(correlation(&v.iter().map(|d| V::of(get(d, b"v").unwrap_or(El { t: NULL, key: b"", v: &[] }))).collect::<Vec<_>>()))
        };
        let same = iter(opt_doc(ix, "key")).count() == names.len();
        let unique = indexes.iter().any(|i| opt_bool(i, "unique", false) && iter(opt_doc(i, "key")).map(|e| e.key).eq(iter(key).map(|e| e.key))) || names == ["_id"] && same;
        let d = o.begin_el(DOC, b"keyCharacteristics");
        o.i64("numDocsTotal", total);
        if sharded {
            let all = ask(cx, db, coll, vec![doc(|o| o.str("$count", "n"))], false)?;
            o.i64("numOrphanDocs", total - all.first().map_or(0, |d| opt_int(d, "n", 0)));
        }
        o.i64("avgDocSizeBytes", bytes / total);
        o.i64("numDocsSampled", opt_int(&counts, "s", 0));
        o.bool("isUnique", unique);
        o.i64("numDistinctValues", distinct);
        let all = most.iter().map(|m| {
            V::own(
                DOC,
                doc(|o| {
                    let v = o.begin_el(DOC, b"value");
                    for (i, n) in names.iter().enumerate() {
                        let e = get(opt_doc(m, "_id"), format!("k{i}").as_bytes());
                        let e = e.unwrap_or(El { t: NULL, key: b"", v: &[] });
                        o.raw(e.t, n.as_bytes(), e.v);
                    }
                    o.end(v);
                    o.i64("frequency", opt_int(m, "n", 0));
                }),
            )
        });
        o.raw(ARRAY, b"mostCommonValues", &V::array(all).b);
        let m = o.begin_el(DOC, b"monotonicity");
        if let Some(c) = grows {
            o.f64("recordIdCorrelationCoefficient", (c * 1e10).round() / 1e10);
        }
        o.str("type", grows.map_or("unknown", |c| if c.abs() >= 0.7 { "monotonic" } else { "not monotonic" }));
        o.end(m);
        if sharded {
            o.str("note", NOTE);
        }
        o.end(d);
    }
    if queries {
        for (name, kinds) in [("readDistribution", &["find", "aggregate", "count", "distinct"][..]), ("writeDistribution", &["update", "delete", "findAndModify"])] {
            let d = o.begin_el(DOC, name.as_bytes());
            let s = o.begin_el(DOC, b"sampleSize");
            o.i64("total", 0);
            kinds.iter().for_each(|k| o.i64(k, 0));
            o.end(s);
            o.end(d);
        }
    }
    Ok(())
}
pub fn configure(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    err(COMMAND_NOT_SUPPORTED, format!("{} is not supported: this server keeps no samples of queries, so that they cost nothing", cx.name))
}
