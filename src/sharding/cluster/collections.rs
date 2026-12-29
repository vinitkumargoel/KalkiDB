//! Collections that get a shard key, or a longer one, and what a key has to go with.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::sharding::route::Key;
use crate::sharding::shard::put_majority;
use crate::sharding::{mesh, moving};
use crate::storage::store::internal_db;
use crate::types::bson::*;
use crate::types::show::json;
use super::shards::have_db;
use super::{Boss, Edit, Hold, LONG, SHORT, alter, now_ts, of_uuid, set, with_id};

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
/// Can this index find the documents of a range of the shard key?
pub fn serves(ix: &[u8], key: &[u8]) -> bool {
    let k = opt_doc(ix, "key");
    iter(key).count() <= iter(k).count()
        && iter(key).zip(iter(k)).all(|(a, b)| a.key == b.key && (a.t == STR && a.v == b.v || a.is_num() && b.is_num() && b.as_f64().abs() == 1.0))
        && get(ix, b"partialFilterExpression").is_none()
        && !opt_bool(ix, "sparse", false)
        && get(ix, b"collation").is_none()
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
    fn zones(&self, boss: &Boss) -> Res<Vec<Edit>> {
        let mut zones = vec![];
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
        }
        Ok(zones)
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
    if route.table.is_some() {
        return err(ILLEGAL_OPERATION, format!("{ns} was moved away from its database's primary shard: use reshardCollection"));
    }
    let zones = wish.zones(&boss)?;
    let home = opt_str(&db, "primary").unwrap_or("").to_string();
    let have = listed(&boss, &home, ns)?;
    if let Some(h) = &have {
        wish.check_kind(h, opt_doc(cx.body, "collation"))?;
    }
    let empty = have.is_none() || wish.is_empty(&boss, &home)?;
    if count > 0 && !(key.hashed() && empty) {
        return err(INVALID_OPTIONS, if key.hashed() { "numInitialChunks is not supported when the collection is not empty." } else { "numInitialChunks is only supported when the shard key is hashed." });
    }
    wish.prepare(&boss, &home, have.as_deref(), empty)?;
    let Some(now) = listed(&boss, &home, ns)? else { return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} was dropped meanwhile")) };
    let uuid = listed_uuid(&now);
    let shards: Vec<String> = usable(&boss)?;
    let op = boss.begin(ns, vec![home.clone()])?;
    let parts = if key.hashed() && empty && key.fields[0].1 { hashed_parts(key, shards.len().clamp(1, 8192)) } else { vec![(key.end(false), key.end(true))] };
    let n = parts.len();
    let at = |i: usize| if n == 1 { home.clone() } else { shards[i * shards.len() / n].clone() };
    if n > 1 {
        op.stop_writes()?;
        // it was empty a moment ago
        if !wish.is_empty(&boss, &home)? {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} is no longer empty"));
        }
        for s in shards.iter().filter(|s| **s != home) {
            moving::make(&boss.m.set(&home)?, &boss.m.set(s)?, ns, ns, &uuid)?;
        }
    }
    let mut w = vec![set("collections", &with_id(ns), &collection(cx.srv, ns, &uuid, wish.k, wish.unique, false, opt_doc(opt_doc(&now, "options"), "collation")))];
    w.extend(parts.iter().enumerate().map(|(i, (min, max))| put_chunk(&chunk(cx.srv, &uuid, min, max, &at(i), (1, i as u64)))));
    w.extend(zones);
    op.commit(&w, None)?;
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
/// What the index that is made for a shard key is called.
pub(super) fn index_name(key: &[u8]) -> String {
    iter(key).map(|e| format!("{}_{}", String::from_utf8_lossy(e.key), if e.t == STR { "hashed" } else { "1" })).collect::<Vec<_>>().join("_")
}
/// Does the index key begin with the fields of the shard key, in any order, so that it can be unique on each shard alone?
pub fn prefixes(shard_key: &[u8], index: &[u8]) -> bool {
    let n = iter(shard_key).count();
    iter(index).count() == 1 && iter(index).next().unwrap().key == b"_id" || iter(index).count() >= n && iter(shard_key).all(|e| e.t != STR && iter(index).take(n).any(|i| i.key == e.key))
}
/// A unique index goes on holding over several shards only if the shard key is a prefix of it, so that equal keys meet on one shard.
pub(super) fn check_unique(ns: &str, ix: &[Vec<u8>], k: &[u8]) -> Res<()> {
    let unique = |i: &[u8]| opt_bool(i, "unique", false) || opt_bool(i, "prepareUnique", false);
    for i in ix.iter().filter(|i| unique(i) && !prefixes(k, opt_doc(i, "key"))) {
        return err(
            INVALID_OPTIONS,
            format!(
                "can't shard collection '{ns}' with unique index on {} and proposed shard key {}. Uniqueness can't be maintained unless shard key is a prefix",
                json(&El { t: DOC, key: b"", v: opt_doc(i, "key") }),
                json(&El { t: DOC, key: b"", v: k })
            ),
        );
    }
    Ok(())
}
pub(super) fn usable(boss: &Boss) -> Res<Vec<String>> {
    Ok(boss.rows("shards", EMPTY)?.iter().filter(|d| !opt_bool(d, "draining", false)).filter_map(|d| opt_str(d, "_id").map(str::to_string)).collect())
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
