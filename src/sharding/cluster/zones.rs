//! Zones, and the check that the config servers and the shards agree.
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::sharding::route::{Key, Route};
use crate::sharding::mesh;
use crate::types::bson::*;
use crate::types::show::json;
use super::chunks::fits;
use super::collections::{Zone, check_ns, filled, indexes, listed, serves};
use super::{Boss, Hold, SHORT, alter, set, unset, with_id};

// ---- zones and the balancer ----

pub(super) fn add_zone(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    zone_of(cx, "$addToSet")
}
pub(super) fn remove_zone(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    zone_of(cx, "$pull")
}
pub(super) fn zone_of(cx: &mut Cx, how: &str) -> Res<()> {
    let (Some(id), Some(zone)) = (cx.arg.as_str(), opt_str(cx.body, "zone")) else { return err(IDL_FAILED_TO_PARSE, format!("BSON field '{}.zone' is missing but a required field", cx.name)) };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, "config.shards")?;
    let d = boss.one("shards", id)?;
    let Some(d) = d else { return err(SHARD_NOT_FOUND, format!("shard {id} does not exist")) };
    if how == "$pull" {
        let used = |d: &[u8]| get(d, b"tags").iter().flat_map(|a| a.items()).any(|t| t.as_str() == Some(zone));
        let others = boss.rows("shards", EMPTY)?.iter().any(|x| opt_str(x, "_id") != Some(id) && !opt_bool(x, "draining", false) && used(x));
        if used(&d) && !others && !boss.rows("tags", &doc(|o| o.str("tag", zone)))?.is_empty() {
            return err(NON_EXISTENT_PATH, "this is the only shard of the zone, which still has ranges");
        }
    }
    let u = doc(|o| {
        let s = o.begin_el(DOC, how.as_bytes());
        o.str("tags", zone);
        o.end(s);
    });
    boss.write(&alter("shards", &with_id(id), &u)).map(|_| ())
}
pub(super) fn zone_range(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    cx.fields(&[("min", "o!"), ("max", "o!")])?;
    let zone = get(cx.body, b"zone");
    let Some(zone) = zone else { return err(NO_SUCH_KEY, "missing expected field \"zone\"") };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, ns)?;
    let r = boss.route(ns)?;
    let (min, max) = (opt_doc(cx.body, "min"), opt_doc(cx.body, "max"));
    let (key, min, max) = match r.sharded() {
        None => (Key::parse(&doc(|o| iter(min).for_each(|e| o.i32(&String::from_utf8_lossy(e.key), 1)))), min.to_vec(), max.to_vec()),
        Some(t) => {
            let (min, max) = (filled(&t.key, min), filled(&t.key, max));
            fits(t, &min).and(fits(t, &max)).map_err(|e| Err { code: SHARD_KEY_NOT_FOUND, ..e })?;
            (t.key.clone(), min, max)
        }
    };
    let (lo, hi) = (key.bound(&min), key.bound(&max));
    if lo >= hi {
        return err(PARSE, "min: has to be less than max");
    }
    let have = boss.rows("tags", &doc(|o| o.str("ns", ns)))?;
    let this = |d: &Vec<u8>| key.bound(opt_doc(d, "min")) == lo && key.bound(opt_doc(d, "max")) == hi;
    let j = |a: &[u8], b: &[u8]| format!("{} -->> {} ", json(&El { t: DOC, key: b"", v: a }), json(&El { t: DOC, key: b"", v: b }));
    let old = have.iter().find(|d| this(d));
    let q = |d: &Vec<u8>| {
        let id = get(d, b"_id").unwrap();
        doc(|o| o.raw(id.t, b"_id", id.v))
    };
    let Some(zone) = zone.as_str() else {
        return match old {
            Some(d) => boss.write(&unset("tags", &q(d))).map(|_| ()),
            None => Ok(()),
        };
    };
    let of_zone = boss.rows("shards", &doc(|o| o.str("tags", zone)))?;
    if of_zone.is_empty() {
        return err(ZONE_NOT_FOUND, format!("zone {zone} does not exist"));
    }
    if of_zone.iter().all(|d| opt_bool(d, "draining", false)) {
        return err(ILLEGAL_OPERATION, format!("each shard of the zone {zone} is being removed from the cluster"));
    }
    if old.is_some_and(|d| opt_str(d, "tag") == Some(zone)) {
        return Ok(());
    }
    if let Some(d) = have.iter().find(|d| key.bound(opt_doc(d, "min")) < hi && key.bound(opt_doc(d, "max")) > lo) {
        return err(RANGE_OVERLAP_CONFLICT, format!("Zone range: {} on  {zone} is overlapping with existing: {} on  {}", j(&min, &max), j(opt_doc(d, "min"), opt_doc(d, "max")), opt_str(d, "tag").unwrap_or("")));
    }
    let id = crate::types::bson::new_oid();
    boss.write(&set(
        "tags",
        &doc(|o| o.raw(OID, b"_id", &id)),
        &zone_doc(&id, ns, &(min, max, zone.to_string())),
    ))
    .map(|_| ())
}
/// The range of a zone as it is written down.
pub(super) fn zone_doc(id: &[u8], ns: &str, (min, max, zone): &Zone) -> Vec<u8> {
    doc(|o| {
        o.raw(OID, b"_id", id);
        o.str("ns", ns);
        o.doc("min", min);
        o.doc("max", max);
        o.str("tag", zone);
    })
}

/// checkMetadataConsistency: does what the config servers say agree with what the shards have?
pub fn check(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    let one = cx.arg.as_str().map(|c| format!("{}.{c}", cx.db));
    let within = |ns: &str| match &one {
        Some(n) => ns == n,
        None => cx.db == "admin" || ns.split('.').next() == Some(cx.db),
    };
    let mut found: Vec<Vec<u8>> = vec![];
    let mut say = |kind: &str, text: String, ns: &str, shard: &str| {
        found.push(doc(|o| {
            o.str("type", kind);
            o.str("description", &text);
            let d = o.begin_el(DOC, b"details");
            o.str("namespace", ns);
            if !shard.is_empty() {
                o.str("shard", shard);
            }
            o.end(d);
        }));
    };
    let (shards, deep) = (boss.shards()?, opt_bool(cx.body, "checkIndexes", false));
    // sharded collections: their chunks cover everything, and the shards that have some have the collection
    for c in boss.rows("collections", EMPTY)? {
        let ns = opt_str(&c, "_id").unwrap_or("");
        if !within(ns) {
            continue;
        }
        let _one = Hold::new(cx.srv, ns)?;
        let t = match boss.route(ns) {
            Ok(Route { table: Some(t), .. }) => t,
            Ok(_) => continue, // dropped meanwhile
            Err(e) => {
                say("RoutingTableRangeGap", format!("the chunks do not cover the whole shard key: {}", e.msg), ns, "");
                continue;
            }
        };
        let mut first: Option<(&str, Vec<Vec<u8>>)> = None;
        for s in t.owners() {
            if !shards.iter().any(|x| x.0 == *s) {
                say("CorruptedChunkShardKey", "a chunk is on a shard that is not part of the cluster".into(), ns, s);
                continue;
            }
            match listed(&boss, s, ns)? {
                None => say("MissingLocalCollection", "a shard that owns chunks does not have the collection".into(), ns, s),
                Some(d) if get(opt_doc(&d, "info"), b"uuid").is_none_or(|u| u.v != t.uuid) => say("CollectionUUIDMismatch", "the shard's collection of this name has another UUID".into(), ns, s),
                Some(_) => {
                    if t.whole {
                        continue;
                    }
                    let have = indexes(&boss, s, ns)?;
                    if !have.iter().any(|i| serves(i, &t.key.doc)) {
                        say("MissingShardKeyIndex", "the shard has no index that begins with the shard key".into(), ns, s);
                    }
                    if !deep {
                        continue;
                    }
                    let Some((other, known)) = &first else {
                        first = Some((s, have));
                        continue;
                    };
                    let name = |i: &[u8]| opt_str(i, "name").unwrap_or("").to_string();
                    let of = |all: &[Vec<u8>], n: &str| all.iter().find(|i| name(i) == n).map(|i| crate::storage::index::to_copy(i));
                    let mut names: Vec<String> = known.iter().chain(&have).map(|i| name(i)).collect();
                    names.sort();
                    names.dedup();
                    for n in names {
                        let (a, b) = (of(known, &n), of(&have, &n));
                        if a != b {
                            let how = if a.is_none() || b.is_none() { "is only on one of them" } else { "is not the same on both" };
                            say("InconsistentIndex", format!("the shards {other} and {s} do not have the same indexes: {n} {how}"), ns, s);
                        }
                    }
                }
            }
        }
        let mut z: Vec<(Vec<u8>, Vec<u8>)> = boss.rows("tags", &doc(|o| o.str("ns", ns)))?.iter().map(|d| (t.key.bound(opt_doc(d, "min")), t.key.bound(opt_doc(d, "max")))).collect();
        z.sort();
        if z.windows(2).any(|w| w[0].1 > w[1].0) {
            say("ZonesRangeOverlap", "ranges of zones overlap".into(), ns, "");
        }
    }
    // unsharded ones are at the database's primary
    for d in boss.rows("databases", EMPTY)? {
        let name = opt_str(&d, "_id").unwrap_or("");
        if !(cx.db == "admin" || cx.db == name) {
            continue;
        }
        let home = opt_str(&d, "primary").unwrap_or("");
        if !shards.iter().any(|s| s.0 == home) {
            say("MisplacedDatabase", "the database's primary shard is not part of the cluster".into(), name, home);
        }
        for (s, _) in shards.iter().filter(|s| s.0 != home) {
            let l = boss.ask(
                s,
                &doc(|o| {
                    o.i32("listCollections", 1);
                    o.bool("nameOnly", true);
                    o.str("$db", name);
                }),
                SHORT,
            )?;
            for d in mesh::batch(&l) {
                let ns = format!("{name}.{}", opt_str(d, "name").unwrap_or(""));
                // a shard may keep an empty sharded collection; views and internal collections do not count
                if !within(&ns) || opt_str(d, "type") == Some("view") || ns.contains(".system.") || ns.contains(".tmp.agg_out.") {
                    continue;
                }
                let _one = Hold::new(cx.srv, &ns)?;
                // (what a move has left there is noted, and goes when nobody can be reading it any more)
                let noted = || -> Res<bool> {
                    let q = doc(|o| {
                        o.str("find", "rangeDeletions");
                        o.doc("filter", &doc(|o| o.str("nss", &ns)));
                        o.i32("limit", 1);
                        o.str("$db", "config");
                    });
                    Ok(mesh::batch(&boss.ask(s, &q, SHORT)?).next().is_some())
                };
                if boss.route(&ns)?.table.is_none() && listed(&boss, s, &ns)?.is_some() && !noted()? {
                    say("MisplacedCollection", "an unsharded collection is at a shard that is not the database's primary".into(), &ns, s);
                }
            }
        }
    }
    let c = o.begin_el(DOC, b"cursor");
    o.i64("id", 0);
    o.str("ns", &one.unwrap_or_else(|| format!("{}.$cmd.aggregate", cx.db)));
    o.raw(ARRAY, b"firstBatch", &V::array(found.iter().map(|d| V::new(DOC, d))).b);
    o.end(c);
    Ok(())
}
