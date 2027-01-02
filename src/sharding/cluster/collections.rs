//! Collections that get a shard key, or a longer one, and what a key has to go with.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::sharding::route::Key;
use crate::sharding::shard::put_majority;
use crate::sharding::{mesh, moving};
pub use crate::storage::spec::serves;
use crate::storage::store::internal_db;
use crate::types::bson::*;
use crate::types::collation;
use crate::types::show::json;
use super::shards::have_db;
use super::{Boss, Edit, Hold, LONG, SHORT, alter, now_ts, of_uuid, set, unset, with_id};
use std::collections::HashMap;

// ---- collections ----

pub(super) fn listed(boss: &Boss, at: &str, ns: &str) -> Res<Option<Vec<u8>>> {
    mesh::listing(&boss.m.set(at)?, ns, SHORT)
}
/// The UUID in what listCollections says of a collection, as it is stored; empty when there is none.
pub fn listed_uuid(d: &[u8]) -> Vec<u8> {
    get(opt_doc(d, "info"), b"uuid").map_or(vec![], |u| u.v.to_vec())
}
pub(super) fn indexes(boss: &Boss, at: &str, ns: &str) -> Res<Vec<Vec<u8>>> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let d = boss.ask(
        at,
        &doc(|o| {
            o.str("listIndexes", coll);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 1000);
            o.end(c);
            o.str("$db", db);
        }),
        SHORT,
    )?;
    Ok(mesh::batch(&d).map(<[u8]>::to_vec).collect())
}
pub(super) fn check_ns(ns: &str) -> Res<()> {
    if ns.split_once('.').is_none_or(|(d, c)| d.is_empty() || c.is_empty()) { err(INVALID_NAMESPACE, format!("Invalid namespace specified '{ns}'")) } else { Ok(()) }
}
pub fn check_key(k: &[u8]) -> Res<()> {
    let shown = || json(&El { t: DOC, key: b"", v: k });
    if is_empty(k) {
        return bad("Shard key is empty");
    }
    let mut hashed = false;
    for e in iter(k) {
        let name = String::from_utf8_lossy(e.key);
        if name.is_empty() || name.split('.').any(|s| s.is_empty() || s.starts_with('$')) {
            return bad(format!("Shard key {} contains an invalid field name. Failed to parse field {name}", shown()));
        }
        if e.as_str() == Some("hashed") {
            if hashed {
                return bad(format!("Shard key {} can contain at most one 'hashed' field. Failed to parse field {name}", shown()));
            }
            hashed = true;
        } else if !e.is_num() || e.as_f64() != 1.0 {
            return bad(format!("Shard key {} is invalid. Non-hashed fields must be set to a value of 1 (ascending). Failed to parse field {name}", shown()));
        }
    }
    Ok(())
}
pub(super) fn collection(srv: &Server, ns: &str, uuid: &[u8], key: &[u8], unique: bool, whole: bool, collation: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.str("_id", ns);
        o.raw(OID, b"lastmodEpoch", &random_bytes::<12>());
        o.date("lastmod", crate::base::clock::now_ms());
        o.raw(TS, b"timestamp", &now_ts(srv).to_le_bytes());
        o.raw(BIN, b"uuid", uuid);
        o.doc("key", key);
        if !is_empty(collation) {
            o.doc("defaultCollation", collation);
        }
        o.bool("unique", unique);
        if whole {
            o.bool("unsplittable", true);
        }
        o.bool("noBalance", false);
    })
}
pub(super) fn chunk(srv: &Server, uuid: &[u8], min: &[u8], max: &[u8], at: &str, ver: (u64, u64)) -> Vec<u8> {
    let now = now_ts(srv).to_le_bytes();
    doc(|o| {
        o.raw(OID, b"_id", &crate::types::bson::new_oid());
        o.raw(BIN, b"uuid", uuid);
        o.doc("min", min);
        o.doc("max", max);
        o.str("shard", at);
        o.raw(TS, b"lastmod", &(ver.0 << 32 | ver.1).to_le_bytes());
        o.raw(TS, b"onCurrentShardSince", &now);
        let h = o.begin_el(ARRAY, b"history");
        let x = o.begin_el(DOC, b"0");
        o.raw(TS, b"validAfter", &now);
        o.str("shard", at);
        o.end(x);
        o.end(h);
    })
}
pub(super) fn put_chunk(c: &[u8]) -> Edit {
    let id = get(c, b"_id").unwrap();
    set("chunks", &doc(|o| o.raw(id.t, b"_id", id.v)), c)
}
/// Ranges that split the hashes into `n` parts of the same size.
pub(super) fn hashed_parts(key: &Key, n: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    // for one part it does not fit, and is not used either
    let step = ((i64::MAX as u64 / n as u64) as i64).saturating_mul(2);
    let mut at = vec![];
    let mut x = if n % 2 == 0 { step } else { step / 2 };
    if n % 2 == 0 {
        at.push(0);
    }
    for _ in 0..(n - 1) / 2 {
        at.extend([x, -x]);
        x = x.saturating_add(step);
    }
    at.sort();
    // the fields before the hashed one start from the bottom
    let bound = |h: i64| doc(|o| key.fields.iter().for_each(|(p, hashed)| if *hashed { o.i64(&p.s, h) } else { o.raw(MINKEY, p.s.as_bytes(), b"") }));
    let mut out = vec![];
    let mut min = key.end(false);
    for h in at {
        let b = bound(h);
        out.push((std::mem::replace(&mut min, b.clone()), b));
    }
    out.push((min, key.end(true)));
    out
}
/// Refuses a collation other than the simple one, by which shard keys are ordered.
pub(super) fn check_collation(cx: &Cx) -> Res<()> {
    match get(cx.body, b"collation") {
        Some(c) if c.t == DOC && opt_str(c.v, "locale") != Some("simple") && !is_empty(c.v) => bad(format!("The collation for {} must be {{locale: 'simple'}}, but found: {}", cx.name, json(&c))),
        _ => Ok(()),
    }
}
/// A range of a zone, in full, with the name of the zone.
pub(super) type Zone = (Vec<u8>, Vec<u8>, String);
/// The ranges between and in the zones of a collection, each with the place of its zone in `zones`.
pub(super) fn between(key: &Key, zones: &mut [Zone]) -> Vec<(Vec<u8>, Vec<u8>, Option<usize>)> {
    zones.sort_by_key(|z| key.bound(&z.0));
    let (mut at, end) = (key.end(false), key.end(true));
    let mut out = vec![];
    for (i, (min, max, _)) in zones.iter().enumerate() {
        if key.bound(&at) < key.bound(min) {
            out.push((std::mem::take(&mut at), min.clone(), None));
        }
        out.push((min.clone(), max.clone(), Some(i)));
        at = max.clone();
    }
    if key.bound(&at) < key.bound(&end) {
        out.push((at, end, None));
    }
    out
}
/// Gives each range a shard in turn: those of zones one that belongs to the zone, if there is any.
pub(super) fn seated(parts: Vec<(Vec<u8>, Vec<u8>, Option<usize>)>, zones: &[Zone], shards: &[(String, Vec<String>)]) -> Vec<(Vec<u8>, Vec<u8>, String)> {
    let mut turn: HashMap<Option<&str>, usize> = HashMap::new();
    let mut next = |z: Option<usize>| {
        let zone = z.map(|z| &zones[z].2[..]).filter(|z| shards.iter().any(|s| s.1.iter().any(|t| t == z)));
        let all: Vec<&String> = shards.iter().filter(|s| zone.is_none_or(|z| s.1.iter().any(|t| t == z))).map(|s| &s.0).collect();
        let n = turn.entry(zone).or_default();
        *n += 1;
        all[(*n - 1) % all.len()].clone()
    };
    parts.into_iter().map(|(a, b, z)| (a, b, next(z))).collect()
}
/// What a shardCollection asks for.
struct Wish<'a> {
    ns: &'a str,
    db: &'a str,
    coll: &'a str,
    /// The shard key as the client wrote it, and read.
    k: &'a [u8],
    key: Key,
    unique: bool,
}
impl<'a> Wish<'a> {
    fn read(cx: &Cx<'a>) -> Res<Wish<'a>> {
        let b = cx.body;
        let Some(ns) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'shardCollection.shardCollection' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
        check_ns(ns)?;
        cx.fields(&[("key", "o!"), ("unique", "b"), ("numInitialChunks", "n"), ("collation", "o")])?;
        let k = opt_doc(b, "key");
        check_key(k)?;
        check_collation(cx)?;
        let key = Key::parse(k);
        let unique = opt_bool(b, "unique", false);
        if key.hashed() && unique {
            return err(INVALID_OPTIONS, "Hashed shard keys cannot be declared unique. It's possible to ensure uniqueness on the hashed field by declaring an additional (non-hashed) unique index on the field.");
        }
        if get(b, b"timeseries").is_some() {
            return err(NOT_IMPLEMENTED, "time-series collections cannot be sharded by this server");
        }
        let (db, coll) = ns.split_once('.').unwrap();
        if internal_db(db) || coll.starts_with("system.") {
            return err(ILLEGAL_OPERATION, format!("Special collection '{ns}' can't be registered in the sharding catalog"));
        }
        Ok(Wish { ns, db, coll, k, key, unique })
    }
    /// Is the shard key just _id? Its index is always there.
    fn by_id(&self) -> bool {
        iter(self.k).count() == 1 && iter(self.k).next().unwrap().key == b"_id" && !self.key.hashed()
    }
    fn is_empty(&self, boss: &Boss, home: &str) -> Res<bool> {
        let d = boss.ask(
            home,
            &doc(|o| {
                o.str("find", self.coll);
                o.i32("limit", 1);
                o.str("$db", self.db);
            }),
            LONG,
        )?;
        Ok(mesh::batch(&d).next().is_none())
    }
    /// Zones may have been given before there was a key: they have to go with it, and are written down in full.
    fn zones(&self, boss: &Boss) -> Res<(Vec<Edit>, Vec<Zone>)> {
        let (mut zones, mut all) = (vec![], vec![]);
        for d in boss.rows("tags", &doc(|o| o.str("ns", self.ns)))? {
            let (min, max) = (opt_doc(&d, "min"), opt_doc(&d, "max"));
            let full = (filled(&self.key, min), filled(&self.key, max));
            if ![&full.0, &full.1].iter().all(|b| iter(b).map(|e| e.key).eq(iter(self.k).map(|e| e.key))) {
                return err(
                    SHARD_KEY_NOT_FOUND,
                    format!("the zone range {} -->> {} of {} does not go with the shard key {}: its fields have to be the first ones of the key", shown(min), shown(max), self.ns, shown(self.k)),
                );
            }
            if full.0 != min || full.1 != max {
                let id = get(&d, b"_id").unwrap();
                let u = doc(|o| {
                    o.doc("$set", &doc(|o| {
                        o.doc("min", &full.0);
                        o.doc("max", &full.1);
                    }))
                });
                zones.push(alter("tags", &doc(|o| o.raw(id.t, b"_id", id.v)), &u));
            }
            all.push((full.0, full.1, opt_str(&d, "tag").unwrap_or("").to_string()));
        }
        Ok((zones, all))
    }
    /// Can what is there, as listCollections tells of it, have a shard key?
    fn check_kind(&self, there: &[u8], collation: &[u8]) -> Res<()> {
        if opt_str(there, "type") == Some("view") {
            return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {} is a view, not a collection", self.ns));
        }
        let options = opt_doc(there, "options");
        if opt_bool(options, "capped", false) {
            return err(INVALID_OPTIONS, "can't shard a capped collection");
        }
        if opt_str(there, "type") == Some("timeseries") {
            return err(NOT_IMPLEMENTED, "time-series collections cannot be sharded by this server");
        }
        if get(options, b"collation").is_some() && opt_str(collation, "locale") != Some("simple") {
            return bad("The default collation of collection to be sharded must be simple; pass collation: {locale: 'simple'} to say that this is known");
        }
        Ok(())
    }
    /// Sees to it that the collection is there, `have` being what is known of it, with an index that finds a range of the key.
    fn prepare(&self, boss: &Boss, home: &str, have: Option<&[u8]>, empty: bool) -> Res<()> {
        let (ns, k) = (self.ns, self.k);
        let ix = if have.is_some() { indexes(boss, home, ns)? } else { vec![] };
        check_unique(ns, &ix, k)?;
        if let Some(i) = ix.iter().find(|i| serves(i, k)) {
            let same = iter(opt_doc(i, "key")).count() == iter(k).count() && (opt_bool(i, "unique", false) || opt_str(i, "name") == Some("_id_"));
            if self.unique && !same && !ix.iter().any(|i| opt_bool(i, "unique", false) && opt_doc(i, "key") == k) {
                return err(INVALID_OPTIONS, format!("can't shard collection {ns}, index {} is not unique, but the shard key is to be", shown(opt_doc(i, "key"))));
            }
            return Ok(());
        }
        if !empty && !self.by_id() {
            return err(INVALID_OPTIONS, "Please create an index that starts with the proposed shard key before sharding the collection. ");
        }
        if have.is_none() {
            let create = doc(|o| {
                o.str("create", self.coll);
                put_majority(o);
                o.str("$db", self.db);
            });
            boss.ask(home, &create, LONG)?;
        }
        if !self.by_id() {
            let collated = have.is_some_and(|h| get(opt_doc(h, "options"), b"collation").is_some());
            boss.ask(home, &self.index(collated), LONG)?;
        }
        Ok(())
    }
    /// The command that makes the index for the shard key. `collated`: the collection has a collation, which that must not take on.
    fn index(&self, collated: bool) -> Vec<u8> {
        doc(|o| {
            o.str("createIndexes", self.coll);
            let a = o.begin_el(ARRAY, b"indexes");
            let x = o.begin_el(DOC, b"0");
            o.doc("key", self.k);
            o.str("name", &index_name(self.k));
            if self.unique {
                o.bool("unique", true);
            }
            if collated {
                o.doc("collation", &doc(|o| o.str("locale", "simple")));
            }
            o.end(x);
            o.end(a);
            put_majority(o);
            o.str("$db", self.db);
        })
    }
}
fn shown(d: &[u8]) -> String {
    json(&El { t: DOC, key: b"", v: d })
}
pub(super) fn shard_collection(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let wish = Wish::read(cx)?;
    let (ns, key) = (wish.ns, &wish.key);
    let count = opt_int(cx.body, "numInitialChunks", 0);
    let boss = Boss::new(cx.srv)?;
    have_db(&boss, wish.db, None)?;
    let _locks = (Hold::share(cx.srv, ns)?, Hold::new(cx.srv, ns)?);
    let Some(db) = boss.one("databases", wish.db)? else { return err(NS_NOT_FOUND, format!("Database {} was dropped meanwhile", wish.db)) };
    let route = boss.route(ns)?;
    if let Some(t) = route.sharded() {
        if t.key.doc == wish.k && t.unique == wish.unique {
            o.str("collectionsharded", ns);
            return Ok(());
        }
        return err(ALREADY_INITIALIZED, format!("sharding already enabled for collection {ns} with options {}", shown(&t.doc)));
    }
    let (zones, mut ranges) = wish.zones(&boss)?;
    // one that was moved away from the database's primary shard is sharded where it is
    let home = if route.table.is_some() { route.seat().to_string() } else { opt_str(&db, "primary").unwrap_or("").to_string() };
    let have = listed(&boss, &home, ns)?;
    if let Some(h) = &have {
        wish.check_kind(h, opt_doc(cx.body, "collation"))?;
    }
    let empty = have.is_none() || wish.is_empty(&boss, &home)?;
    if opt_bool(cx.body, "presplitHashedZones", false) && !(empty && key.hashed() && !ranges.is_empty()) {
        return err(31387, "'presplitHashedZones' is only supported when the collection is empty, zones are set up and shard key pattern has a hashed field");
    }
    if count > 0 && key.hashed() && !empty {
        return err(INVALID_OPTIONS, "numInitialChunks is not supported when the collection is not empty.");
    }
    if !opt_bool(cx.body, "implicitlyCreateIndex", true) && !wish.by_id() && !(have.is_some() && indexes(&boss, &home, ns)?.iter().any(|i| serves(i, wish.k))) {
        return err(6373200, "Must have an index compatible with the proposed shard key");
    }
    wish.prepare(&boss, &home, have.as_deref(), empty)?;
    let Some(now) = listed(&boss, &home, ns)? else { return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} was dropped meanwhile")) };
    let uuid = listed_uuid(&now);
    let shards = usable(&boss)?;
    let op = boss.begin(ns, vec![home.clone()])?;
    // from here on nobody can drop it or make it anew. Somebody may have until now
    op.stop_writes()?;
    same_still(&boss, &home, ns, &uuid)?;
    if !wish.by_id() {
        let ix = indexes(&boss, &home, ns)?;
        check_unique(ns, &ix, wish.k)?;
        if !ix.iter().any(|i| serves(i, wish.k)) {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the index of {ns} for the shard key was dropped meanwhile"));
        }
    }
    let parts = if empty && !ranges.is_empty() && !shards.is_empty() {
        // each zone has its own from the start
        let parts = between(key, &mut ranges);
        seated(parts, &ranges, &shards)
    } else if key.hashed() && empty && key.fields[0].1 && shards.len() > 1 {
        hashed_parts(key, shards.len().min(8192)).into_iter().zip(&shards).map(|((a, b), s)| (a, b, s.0.clone())).collect()
    } else {
        vec![(key.end(false), key.end(true), home.clone())]
    };
    let mut marks = vec![];
    if parts.iter().any(|p| p.2 != home) {
        // it was empty a moment ago
        if !wish.is_empty(&boss, &home)? {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} is no longer empty"));
        }
        for s in shards.iter().filter(|s| s.0 != home && parts.iter().any(|p| p.2 == s.0)) {
            // should this end before it is through, the shard finds by this what has been made there, and removes it
            let id = op.mark(&s.0, ns, &uuid, &key.end(false), &key.end(true), true, true)?;
            marks.push((s.0.clone(), id.clone()));
            moving::make(&boss.m.set(&home)?, &boss.m.set(&s.0)?, ns, ns, &uuid, None, Some(&id))?;
        }
    }
    let mut w = route.table.as_ref().map_or(vec![], |t| vec![unset("chunks", &of_uuid(&t.uuid))]);
    w.push(set("collections", &with_id(ns), &collection(cx.srv, ns, &uuid, wish.k, wish.unique, false, opt_doc(opt_doc(&now, "options"), "collation"))));
    w.extend(parts.iter().enumerate().map(|(i, (min, max, at))| put_chunk(&chunk(cx.srv, &uuid, min, max, at, (1, i as u64)))));
    w.extend(zones);
    op.commit(&w, None)?;
    // (one that stays goes when the shard sees to it)
    marks.iter().for_each(|(s, id)| _ = boss.m.set(s).and_then(|s| moving::remove(&s, id)));
    o.str("collectionsharded", ns);
    Ok(())
}
/// A bound of a range, which may leave out the last fields of the shard key.
pub(super) fn filled(key: &Key, d: &[u8]) -> Vec<u8> {
    doc(|o| {
        iter(d).for_each(|e| o.el(&e));
        key.fields.iter().skip(iter(d).count()).for_each(|(p, _)| o.raw(MINKEY, p.s.as_bytes(), b""));
    })
}
/// Refuses to go on if the collection at this shard is not the one of this id any more. Only of use once the shard holds back whoever could change that.
pub(super) fn same_still(boss: &Boss, at: &str, ns: &str, uuid: &[u8]) -> Res<()> {
    if listed(boss, at, ns)?.is_some_and(|d| listed_uuid(&d) == uuid) { Ok(()) } else { err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} was dropped or made anew meanwhile")) }
}
/// What the index that is made for a shard key is called.
pub(super) fn index_name(key: &[u8]) -> String {
    iter(key).map(|e| format!("{}_{}", String::from_utf8_lossy(e.key), if e.t == STR { "hashed" } else { "1" })).collect::<Vec<_>>().join("_")
}
/// Does the index key begin with the fields of the shard key, in any order, so that it can be unique on each shard alone?
fn prefixes(shard_key: &[u8], index: &[u8]) -> bool {
    let n = iter(shard_key).count();
    iter(index).count() == 1 && iter(index).next().unwrap().key == b"_id" || iter(index).count() >= n && iter(shard_key).all(|e| e.t != STR && iter(index).take(n).any(|i| i.key == e.key))
}
/// A unique index goes on holding over several shards only if the shard key is a prefix of it, so that equal keys meet on one shard. With a
/// collation they need not: the places go by the values as they are. `default`: what an index has that names none.
pub fn holds(shard_key: &[u8], index: &[u8], default: collation::Rule) -> bool {
    let key = opt_doc(index, "key");
    let rule = get(index, b"collation").map_or(Ok(default), |c| collation::in_options(c.v));
    prefixes(shard_key, key) && (iter(key).count() == 1 && iter(key).next().unwrap().key == b"_id" || matches!(rule, Ok(None)))
}
pub(super) fn check_unique(ns: &str, ix: &[Vec<u8>], k: &[u8]) -> Res<()> {
    let unique = |i: &[u8]| opt_bool(i, "unique", false) || opt_bool(i, "prepareUnique", false);
    for i in ix.iter().filter(|i| unique(i) && !holds(k, i, None)) {
        return err(
            INVALID_OPTIONS,
            format!(
                "can't shard collection '{ns}' with unique index on {} and proposed shard key {}. Uniqueness can't be maintained unless shard key is a prefix, and the index has the simple collation",
                json(&El { t: DOC, key: b"", v: opt_doc(i, "key") }),
                json(&El { t: DOC, key: b"", v: k })
            ),
        );
    }
    Ok(())
}
/// The shards that something can be put on, with the zones that each is part of.
pub(super) fn usable(boss: &Boss) -> Res<Vec<(String, Vec<String>)>> {
    let zones = |d: &[u8]| get(d, b"tags").iter().flat_map(|a| a.items()).filter_map(|t| t.as_str().map(str::to_string)).collect();
    Ok(boss.rows("shards", EMPTY)?.iter().filter(|d| !opt_bool(d, "draining", false)).filter_map(|d| Some((opt_str(d, "_id")?.to_string(), zones(d)))).collect())
}
pub(super) fn refine(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    cx.fields(&[("key", "o!")])?;
    let k = opt_doc(cx.body, "key");
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, ns)?;
    let t = boss.sharded(ns)?;
    if t.key.doc == k {
        return Ok(());
    }
    check_key(k)?;
    if !k[4..].starts_with(&t.key.doc[4..t.key.doc.len() - 1]) {
        let j = |d: &[u8]| json(&El { t: DOC, key: b"", v: d });
        return err(INVALID_OPTIONS, format!("refineCollectionShardKey shard key {} does not extend the current shard key {}", j(k), j(&t.key.doc)));
    }
    let owners: Vec<String> = t.owners().iter().map(|s| s.to_string()).collect();
    let ix = indexes(&boss, &owners[0], ns)?;
    check_unique(ns, &ix, k)?;
    if !ix.iter().any(|i| serves(i, k)) {
        return err(INVALID_OPTIONS, "Please create an index that starts with the proposed shard key before sharding the collection. ");
    }
    let key = Key::parse(k);
    let wide = |d: &[u8], max: bool| {
        let end = max && iter(d).all(|e| e.t == MAXKEY);
        doc(|o| {
            iter(d).for_each(|e| o.el(&e));
            key.fields.iter().skip(iter(d).count()).for_each(|(p, _)| o.raw(if end { MAXKEY } else { MINKEY }, p.s.as_bytes(), b""));
        })
    };
    let op = boss.begin(ns, owners)?;
    let mut w = vec![alter(
        "collections",
        &with_id(ns),
        &doc(|o| {
            let s = o.begin_el(DOC, b"$set");
            o.doc("key", k);
            o.raw(OID, b"lastmodEpoch", &random_bytes::<12>());
            o.raw(TS, b"timestamp", &now_ts(cx.srv).to_le_bytes());
            o.end(s);
        }),
    )];
    for (coll, q) in [("chunks", of_uuid(&t.uuid)), ("tags", doc(|o| o.str("ns", ns)))] {
        for c in boss.rows(coll, &q)? {
            let id = get(&c, b"_id").unwrap();
            w.push(alter(
                coll,
                &doc(|o| o.raw(id.t, b"_id", id.v)),
                &doc(|o| {
                    let s = o.begin_el(DOC, b"$set");
                    o.doc("min", &wide(opt_doc(&c, "min"), true));
                    o.doc("max", &wide(opt_doc(&c, "max"), true));
                    o.end(s);
                }),
            ));
        }
    }
    op.commit(&w, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_hashes_split_into_any_number_of_parts() {
        let key = Key::parse(&doc(|o| o.str("x", "hashed")));
        for n in [1, 2, 3, 8] {
            let parts = hashed_parts(&key, n);
            assert_eq!(parts.len(), n);
            assert_eq!((&parts[0].0, &parts[n - 1].1), (&key.end(false), &key.end(true)));
            assert!(parts.windows(2).all(|w| w[0].1 == w[1].0 && key.bound(&w[0].0) < key.bound(&w[1].0)));
        }
    }
}
