//! Commands about collections, indexes and what is known of them.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{self, Cx, Kind};
use crate::commands::rights;
use crate::sharding::cluster::listed_uuid;
use crate::sharding::permit;
use crate::language::query::M;
use crate::sharding::route::{Route, Table};
use crate::sharding::shard::put_majority;
use crate::sharding::{cluster, mesh};
use crate::types::bson::*;
use crate::types::show;
use super::merge::open;
use super::send::{R, copy, have_db, know_shards, pass_on, placed, repeat, route};
use super::LONG;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// All that the config servers keep in this collection.
fn kept(cx: &mut Cx, coll: &str) -> Res<Vec<Vec<u8>>> {
    let sort = doc(|o| o.doc("$sort", &doc(|o| o.i32("_id", 1))));
    let mut a = super::pipeline::far(cx.srv, "config", coll, vec![sort], EMPTY, &[], 0)?;
    let mut o = vec![];
    a.all(&mut cx.srv.env(&mut cx.run, "config"), &mut o)?;
    Ok(crate::pipeline::docs::docs(&o).map(<[u8]>::to_vec).collect())
}
/// What $shardedDataDistribution gives: how many documents each shard has of each sharded collection.
pub fn spread(cx: &mut Cx) -> Res<Vec<u8>> {
    let mut out = vec![];
    let m = cx.srv.cluster();
    for c in kept(cx, "collections")? {
        let ns = opt_str(&c, "_id").unwrap_or("");
        let Some((db, coll)) = ns.split_once('.') else { continue };
        let all = repeat(m, &[ns], true, || {
            let r = placed(m, ns)?;
            let Some(t) = r.sharded() else { return Ok(vec![]) };
            let body = doc(|o| {
                o.str("collStats", coll);
                r.stamp(o);
                m.put_common(o, db);
            });
            let to: Vec<(&str, Vec<u8>)> = t.owners().into_iter().map(|s| (s, body.clone())).collect();
            super::send::send_all(m, &to, true).into_iter().zip(&to).map(|(d, (s, _))| Ok((s.to_string(), mesh::good(d?)?))).collect()
        })?;
        if all.is_empty() {
            continue;
        }
        let d = out.begin();
        out.str("ns", ns);
        let a = out.begin_el(ARRAY, b"shards");
        for (i, (s, d)) in all.iter().enumerate() {
            let n = |k: &str| opt_int(d, k, 0);
            let (away, each) = (n("numOrphanDocs"), n("avgObjSize"));
            let x = out.begin_el(DOC, &idx(i));
            out.str("shardName", s);
            out.int("numOrphanedDocs", away);
            out.int("numOwnedDocuments", (n("count") - away).max(0));
            out.int("ownedSizeBytes", (n("count") - away).max(0) * each);
            out.int("orphanedSizeBytes", away * each);
            out.end(x);
        }
        out.end(a);
        out.end(d);
    }
    Ok(out)
}
/// What $listClusterCatalog gives: the collections of this database, or of all when it is asked from admin, each as the shard
/// tells of it where it is.
pub fn everywhere(cx: &mut Cx, want: &[u8]) -> Res<Vec<u8>> {
    let m = cx.srv.cluster();
    know_shards(m)?;
    let places = kept(cx, "collections")?;
    let size = kept(cx, "settings")?.iter().find(|d| opt_str(d, "_id") == Some("chunksize")).map_or(128, |d| opt_int(d, "value", 128));
    let ask = doc(|o| {
        o.i32("aggregate", 1);
        o.raw(ARRAY, b"pipeline", &V::array([V::own(DOC, doc(|o| o.doc("$listClusterCatalog", EMPTY)))]).b);
        o.doc("cursor", &doc(|o| o.i32("batchSize", i32::MAX)));
        m.put_common(o, cx.db);
    });
    let mut out = vec![];
    let names = m.shards();
    let sets = names.iter().map(|n| m.set(n).map(|s| (Some(&n[..]), s))).chain([m.config().map(|s| (None, s))]);
    for set in sets {
        let (shard, set) = set?;
        let mut d = set.ask(&ask, LONG)?;
        loop {
            let c = opt_doc(&d, "cursor");
            for e in get(c, b"firstBatch").or(get(c, b"nextBatch")).iter().flat_map(|a| a.items()) {
                let (ns, db) = (opt_str(e.v, "ns").unwrap_or(""), opt_str(e.v, "db").unwrap_or(""));
                // config servers and shards both have collections of these names for themselves
                let own = matches!(db, "config" | "admin");
                let known = places.iter().find(|p| opt_str(p, "_id") == Some(ns));
                if db == "local" || known.is_none() && own != shard.is_none() {
                    continue;
                }
                let r = route(m, ns)?;
                let mut at: Vec<&str> = match &r.table {
                    Some(t) => t.owners(),
                    None if own => vec!["config"],
                    None if r.home.is_some() => vec![r.seat()],
                    None => continue,
                };
                if let Some(h) = r.home.as_ref() {
                    at.sort_by_key(|s| **s != *h.primary);
                }
                if at.first().is_none_or(|a| *a != shard.unwrap_or("config")) {
                    continue;
                }
                let x = out.begin();
                iter(e.v).filter(|e| e.key != b"sharded").for_each(|e| out.el(&e));
                out.bool("sharded", r.sharded().is_some());
                if opt_bool(want, "tracked", false) {
                    out.bool("tracked", r.table.is_some());
                }
                if let Some(t) = r.sharded() {
                    out.doc("shardKey", &t.key.doc);
                }
                if opt_bool(want, "shards", false) {
                    out.raw(ARRAY, b"shards", &V::array(at.iter().map(|s| V::str(s))).b);
                }
                if let Some(c) = known.filter(|_| r.sharded().is_some() && opt_bool(want, "balancingConfiguration", false)) {
                    let (on, may) = (!opt_bool(c, "noBalance", false), opt_bool(c, "permitMigrations", true));
                    out.bool("balancingEnabled", on && may);
                    let y = out.begin_el(DOC, b"balancingEnabledReason");
                    out.bool("enableBalancing", on);
                    out.bool("allowMigrations", may);
                    out.end(y);
                    out.bool("autoMergingEnabled", opt_bool(c, "enableAutoMerge", true));
                    out.int("chunkSize", get(c, b"maxChunkSizeBytes").map_or(size, |_| opt_int(c, "maxChunkSizeBytes", 0) >> 20));
                }
                out.end(x);
            }
            let id = opt_int(c, "id", 0);
            if id == 0 {
                break;
            }
            let more = doc(|o| {
                o.i64("getMore", id);
                o.str("collection", "$cmd.aggregate");
                m.put_common(o, cx.db);
            });
            d = set.ask(&more, LONG)?;
        }
    }
    Ok(out)
}

// ---- collections, indexes and what is known of them ----

impl<'a> R<'a, '_> {
    pub(super) fn ask_config(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        if let Some(l) = self.cx.command.options.filter(|_| self.cx.command.is_clusters()) {
            if self.cx.db != "admin" && self.cx.name != "checkMetadataConsistency" {
                return err(UNAUTHORIZED, format!("{} may only be run against the admin database.", self.cx.name));
            }
            if let Some(e) = iter(b).skip(1).find(|e| !cmd::generic(e.key) && !l.iter().any(|x| x.as_bytes() == e.key)) {
                return err(IDL_UNKNOWN_FIELD, format!("BSON field '{}.{}' is an unknown field.", self.cx.name, String::from_utf8_lossy(e.key)));
            }
        }
        let body = doc(|o| {
            copy(o, b, &["lsid", "txnNumber", "$readPreference"]);
            permit::put_user(self.cx, o);
            self.m.put_common(o, self.cx.db);
        });
        let set = self.m.config()?;
        let end = Instant::now() + mesh::PATIENCE;
        let d = loop {
            // sent again only if it never left
            match set.leader(end).and_then(|h| set.send(&h, &body, &[])) {
                Ok(s) => break s.answer(LONG).and_then(mesh::good)?,
                Err(e) if mesh::lost(e.code) && Instant::now() < end => crate::base::waits::pause(Duration::from_millis(30)),
                Err(e) => return Err(e),
            }
        };
        if self.cx.srv.auth && !self.cx.command.is_clusters() {
            permit::learn(self.cx.srv)?;
        }
        // the router has seen what it changed
        if let Some(n) = self.cx.arg.as_str() {
            self.m.forget(n);
            let pre = format!("{n}.");
            self.m.routes.write().unwrap().retain(|k, _| !k.starts_with(&pre));
        }
        pass_on(&d, o);
        Ok(())
    }
    /// Has the config servers do something that a client's command comes down to.
    pub(super) fn config(&self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let d = doc(|o| {
            f(o);
            put_majority(o);
            // what this command gives up must not be decided later, when others have gone on
            mesh::put_left(o);
            o.str("$db", "admin");
        });
        let set = self.m.config()?;
        let end = Instant::now() + mesh::PATIENCE;
        set.send(&set.leader(end)?, &d, &[])?.answer(LONG).and_then(|r| mesh::safe(&d, r))
    }
    /// Sends the command to one shard that has the collection.
    pub(super) fn at_seat(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let name = self.cx.name;
        if name == "listIndexes" {
            return self.list_indexes(&ns, o);
        }
        let d = repeat(self.m, &[&ns], name != "convertToCapped", || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("Database {} doesn't exist", self.cx.db));
            }
            if r.sharded().is_some() && name.contains("apped") {
                return err(ILLEGAL_OPERATION, "can't convert a sharded collection to a capped one");
            }
            let at = r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]);
            self.one(at, self.body(&r, &[], |_| ()), true)
        })?;
        if get(&d, b"cursor").is_some_and(|c| c.t == DOC && opt_int(c.v, "id", 0) != 0) {
            // all of it at once is easier than a cursor there
            return err(INTERNAL_ERROR, "the list is too long for one batch");
        }
        pass_on(&d, o);
        Ok(())
    }
    /// All shards that have some of the collection count theirs.
    pub(super) fn data_size(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.arg.as_str().unwrap_or("").to_string();
        if !crate::storage::store::valid_ns(&ns) {
            return err(INVALID_NAMESPACE, format!("Namespace {ns}is not a valid collection name"));
        }
        let all = repeat(self.m, &[&ns], true, || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return Ok(vec![]);
            }
            let to = r.table.as_ref().map_or_else(|| vec![r.seat()], |t| t.owners());
            let body = self.body(&r, &[], |_| ());
            self.all_good(&to.iter().map(|s| (&s[..], body.clone())).collect::<Vec<_>>(), true)
        })?;
        for k in ["size", "numObjects", "millis"] {
            o.i64(k, all.iter().map(|d| opt_int(d, k, 0)).sum());
        }
        for k in ["estimate", "maxReached"] {
            if let Some(e) = all.iter().filter_map(|d| get(d, k.as_bytes())).max_by_key(|e| e.truthy()) {
                o.el(&e);
            }
        }
        Ok(())
    }
    /// The list may come in several batches, so it is a cursor here over one there.
    pub(super) fn list_indexes(&mut self, ns: &str, o: &mut Vec<u8>) -> Res<()> {
        let g = repeat(self.m, &[ns], true, || {
            let r = self.route(ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
            }
            let at = r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]);
            open(self.m, &[(at, self.body(&r, &[], |_| ()))], vec![], 0, 0, false)
        })?;
        let n = get(opt_doc(self.cx.body, "cursor"), b"batchSize").and_then(|e| e.as_i64()).map_or(usize::MAX, |n| n.max(0) as usize);
        cmd::open_cursor(self.cx, Kind::Far(Box::new(g), None, M::True), ns.to_string(), n, false, false, o)
    }
    pub(super) fn create(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let d = repeat(self.m, &[&ns], true, || {
            let r = self.made(&ns)?;
            self.one(r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]), self.body(&r, &[], |_| ()), false)
        })?;
        pass_on(&d, o);
        Ok(())
    }
    pub(super) fn drop(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let d = repeat(self.m, &[&ns], false, || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return Ok(EMPTY.to_vec());
            }
            // which one is meant goes with it, as this may be on its way for so long that the name belongs to another one
            if let Some(t) = &r.table {
                self.config(|o| {
                    o.str("_drop", &ns);
                    o.raw(BIN, b"uuid", &t.uuid);
                })?;
                self.m.forget(&ns);
                return Ok(EMPTY.to_vec());
            }
            let asked = get(self.cx.body, b"collectionUUID").is_some();
            for n in 1.. {
                let there = mesh::listing(&self.m.set(r.seat())?, &ns, mesh::PATIENCE)?;
                let which = |o: &mut Vec<u8>| match &there {
                    _ if asked => {}
                    None => o.str("_only", "none"),
                    Some(d) if opt_str(d, "type") == Some("view") => o.str("_only", "view"),
                    Some(d) => o.raw(BIN, b"collectionUUID", &listed_uuid(d)),
                };
                match self.one(r.seat(), self.body(&r, &[], which), false) {
                    // somebody else has dropped it or made it anew just now
                    Err(e) if !asked && n < 10 && matches!(e.code, COLLECTION_UUID_MISMATCH | CONFLICTING_OPERATION_IN_PROGRESS) => {}
                    r => return r,
                }
            }
            unreachable!()
        })?;
        pass_on(&d, o);
        Ok(())
    }
    pub(super) fn drop_database(&mut self) -> Res<()> {
        self.cx.fields(&[(self.cx.name, "n!")])?;
        if matches!(self.cx.db, "admin" | "config") {
            return err(ILLEGAL_OPERATION, format!("Cannot drop '{}' database", self.cx.db));
        }
        let db = self.cx.db.to_string();
        repeat(self.m, &[&db], false, || {
            let r = self.route(&db)?;
            let Some(h) = &r.home else { return Ok(vec![]) };
            self.config(|o| {
                o.str("_dropDatabase", &db);
                o.raw(BIN, b"uuid", &h.uuid);
            })
        })?;
        let pre = format!("{db}.");
        self.m.routes.write().unwrap().retain(|k, _| *k != db && !k.starts_with(&pre));
        Ok(())
    }
    pub(super) fn rename(&mut self) -> Res<()> {
        self.cx.fields(&[(self.cx.name, "s!"), ("to", "s!")])?;
        let (from, to) = (self.cx.arg.as_str().unwrap_or("").to_string(), opt_str(self.cx.body, "to").unwrap_or("").to_string());
        let replace = opt_bool(self.cx.body, "dropTarget", false);
        if let Some((db, _)) = to.split_once('.')
            && db != from.split('.').next().unwrap()
            && self.route(&from)?.home.is_some()
        {
            have_db(self.m, &to)?;
        }
        self.config(|o| {
            o.str("_rename", &from);
            o.str("to", &to);
            o.bool("dropTarget", replace);
        })?;
        self.m.forget(&from);
        self.m.forget(&to);
        Ok(())
    }
    /// Sends the command to every shard that has the collection. It shows what each of them said; `whole`: and what the first said, at the top. `check`: what a sharded
    /// collection does not allow, looked at again whenever this router learns anew where the collection is.
    pub(super) fn everywhere(&mut self, o: &mut Vec<u8>, whole: bool, check: impl Fn(&Self, &Route, &Table) -> Res<()>) -> Res<()> {
        let ns = self.cx.ns()?;
        let makes = self.cx.name == "createIndexes";
        let d = repeat(self.m, &[&ns], true, || {
            let r = if makes { self.made(&ns)? } else { self.route(&ns)? };
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
            }
            if let Some(t) = r.sharded() {
                check(self, &r, t)?;
            }
            if r.table.is_none() {
                return Ok(vec![(r.seat().to_string(), self.one(r.seat(), self.body(&r, &[], |_| ()), false)?)]);
            }
            // also those that have no chunk of it now, but may get one that is on its way
            let body = self.body(&r, &[], |o| {
                o.bool("_there", true);
                if self.cx.name == "dropIndexes"
                    && let Some(t) = r.sharded()
                {
                    o.doc("_key", &t.key.doc); // an index for it stays
                }
            });
            let shards = self.m.shards();
            let to: Vec<_> = shards.iter().map(|s| (&s[..], body.clone())).collect();
            let (mut all, mut without) = (vec![], vec![]);
            for (s, d) in shards.iter().zip(self.all(&to, false)) {
                match d.and_then(mesh::good) {
                    Err(e) if e.code == NS_NOT_FOUND && !r.table.as_ref().unwrap().owners().contains(&&s[..]) => without.push(&s[..]),
                    d => all.push((s.clone(), d?)),
                }
            }
            // The first chunk may have been on its way to one of those: moving::make() has made the collection there since then, perhaps
            // with the indexes from before this change. Whoever begins to only now finds the change on the others.
            let to: Vec<_> = without.iter().map(|s| (*s, body.clone())).collect();
            for (s, d) in without.iter().zip(self.all(&to, false)) {
                match d.and_then(mesh::good) {
                    Err(e) if matches!(e.code, NS_NOT_FOUND | INDEX_NOT_FOUND) => {} // no such index: the change was there before it
                    d => all.push((s.to_string(), d?)),
                }
            }
            Ok(all)
        })?;
        if d.len() == 1 && self.route(&ns)?.table.is_none() {
            pass_on(&d[0].1, o);
            return Ok(());
        }
        if whole && let Some((_, d)) = d.first() {
            pass_on(d, o);
            if let Some(q) = get(d, b"commitQuorum") {
                o.el(&q);
            }
        }
        let x = o.begin_el(DOC, b"raw");
        for (s, d) in &d {
            let at = self.m.set(s)?.at();
            let y = o.begin_el(DOC, at.as_bytes());
            pass_on(d, o);
            o.f64("ok", 1.0);
            o.end(y);
        }
        o.end(x);
        Ok(())
    }
    pub(super) fn create_indexes(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        have_db(self.m, &ns)?;
        self.everywhere(o, true, |me, _, t| {
            let (docs, _) = me.cx.docs("indexes")?;
            for s in docs {
                let k = opt_doc(s, "key");
                if (opt_bool(s, "unique", false) || opt_bool(s, "prepareUnique", false)) && !cluster::holds(&t.key.doc, s, t.rule.clone()) {
                    return not_unique(k, t);
                }
            }
            Ok(())
        })
    }
    pub(super) fn drop_indexes(&mut self, o: &mut Vec<u8>) -> Res<()> {
        self.everywhere(o, false, |me, r, t| {
            let which = get(me.cx.body, b"index").unwrap_or(El::MISSING);
            let goes = |i: &[u8]| named(i, &which) || which.t == ARRAY && which.items().any(|e| named(i, &e));
            if me.loses(r, t, goes)? { err(CANNOT_DROP_SHARD_KEY_INDEX, "Cannot drop the only compatible index for this collection's shard key") } else { Ok(()) }
        })
    }
    pub(super) fn coll_mod(&mut self, o: &mut Vec<u8>) -> Res<()> {
        self.everywhere(o, false, |me, r, t| {
            let x = opt_doc(me.cx.body, "index");
            let which = get(x, b"name").or_else(|| get(x, b"keyPattern")).unwrap_or(El::MISSING);
            if opt_bool(x, "unique", false) || opt_bool(x, "prepareUnique", false) {
                for list in me.indexes(r, t)? {
                    if let Some(i) = mesh::batch(&list).find(|i| named(i, &which) && !cluster::holds(&t.key.doc, i, None)) {
                        return not_unique(opt_doc(i, "key"), t);
                    }
                }
            }
            if opt_bool(x, "hidden", false) && me.loses(r, t, |i| named(i, &which))? { err(INVALID_OPTIONS, "Can't hide the only compatible index for this collection's shard key") } else { Ok(()) }
        })
    }
    /// What each shard that has the collection says to listIndexes.
    fn indexes(&self, r: &Route, t: &Table) -> Res<Vec<Vec<u8>>> {
        let bare = doc(|o| {
            o.str("listIndexes", self.cx.arg.as_str().unwrap_or(""));
            r.stamp(o);
            self.m.put_common(o, self.cx.db);
        });
        // to take a failure for an empty list would let anything pass
        t.owners().iter().map(|at| self.one(at, bare.clone(), false)).filter(|d| !matches!(d, Err(e) if e.code == NS_NOT_FOUND)).collect()
    }
    /// Would some shard have no index for the shard key without those that go? The shards need not have the same ones: a unique index
    /// may have failed on some.
    fn loses(&self, r: &Route, t: &Table, goes: impl Fn(&[u8]) -> bool) -> Res<bool> {
        for list in self.indexes(r, t)? {
            let mut good = mesh::batch(&list).filter(|i| cluster::serves(i, &t.key.doc) && !opt_bool(i, "hidden", false)).peekable();
            if good.peek().is_some() && good.all(|i| opt_str(i, "name") != Some("_id_") && goes(i)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// The collections of a database that have places of their own: which each one is, and the shards that have a part of it. As the config
    /// servers know it now, since what this router remembers may be old, and a shard that is asked for a list would not notice.
    fn placed(&self, db: &str) -> Res<BTreeMap<String, (Vec<u8>, BTreeSet<String>)>> {
        let config = self.m.config()?;
        let all = |coll: &str, f: &dyn Fn(&mut Vec<u8>)| -> Res<Vec<Vec<u8>>> {
            let d = config.ask(
                &doc(|o| {
                    f(o);
                    o.str("$db", "config");
                }),
                mesh::PATIENCE,
            )?;
            if opt_int(opt_doc(&d, "cursor"), "id", 0) != 0 {
                return err(BSON_OBJECT_TOO_LARGE, format!("there are too many collections of {db} in config.{coll}"));
            }
            Ok(mesh::batch(&d).map(<[u8]>::to_vec).collect())
        };
        let of_db = |o: &mut Vec<u8>, k: &str| {
            o.doc(k, &doc(|o| {
                o.str("$gte", &format!("{db}."));
                o.str("$lt", &format!("{db}/"));
            }));
        };
        let find = |coll: &'static str, filter: Vec<u8>| all(coll, &|o| {
            o.str("find", coll);
            o.doc("filter", &filter);
            o.i32("batchSize", 1_000_000);
        });
        // one that is about to get its name on the shards is there under another until then
        let end = Instant::now() + mesh::PATIENCE;
        let naming = doc(|o| {
            o.str("do", "name");
            of_db(o, "wait");
        });
        while !find("ddl", naming.clone())?.is_empty() {
            if Instant::now() > end {
                return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("a collection of {db} is being renamed or has moved, and a shard could not be reached for that yet"));
            }
            work::look()?;
            crate::base::waits::pause(Duration::from_millis(20));
        }
        let colls = find("collections", doc(|o| of_db(o, "_id")))?;
        if colls.is_empty() {
            return Ok(BTreeMap::new());
        }
        let uuid = |d: &[u8], k: &str| get(d, k.as_bytes()).map_or(vec![], |u| u.v.to_vec());
        let ids = V::array(colls.iter().map(|d| V::new(BIN, &uuid(d, "uuid"))));
        let each = |o: &mut Vec<u8>| {
            o.str("u", "$uuid");
            o.str("s", "$shard");
        };
        let at = all("chunks", &|o| {
            o.str("aggregate", "chunks");
            let only = doc(|o| o.doc("$match", &doc(|o| o.doc("uuid", &doc(|o| o.raw(ARRAY, b"$in", &ids.b))))));
            let once = doc(|o| o.doc("$group", &doc(|o| o.doc("_id", &doc(each)))));
            o.raw(ARRAY, b"pipeline", &V::array([V::new(DOC, &only), V::new(DOC, &once)]).b);
            o.doc("cursor", &doc(|o| o.i32("batchSize", 1_000_000)));
        })?;
        let owners = |u: &[u8]| at.iter().map(|d| opt_doc(d, "_id")).filter(|d| uuid(d, "u") == u).filter_map(|d| opt_str(d, "s").map(str::to_string)).collect();
        Ok(colls.iter().filter_map(|d| Some((opt_str(d, "_id")?.to_string(), (uuid(d, "uuid"), owners(&uuid(d, "uuid")))))).collect())
    }
    pub(super) fn list_collections(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let db = self.cx.db.to_string();
        // before any answer that tells whether there is such a database
        let own = self.cx.srv.auth && crate::commands::admin::sees_own(self.cx)?;
        let mut moves = 0;
        // (it may be dropped between two tries)
        let g = repeat(self.m, &[&db], true, || {
            let placed = self.placed(&db)?;
            let r = self.route(&db)?;
            if r.home.is_none() {
                return Ok(None);
            }
            // nobody at the shards notices that a collection has gone from one to another meanwhile: it would be at neither
            let mut still = |g| {
                moves += 1;
                if moves < 20 && self.placed(&db)? != placed { err(STALE_CONFIG, format!("collections of {db} have moved meanwhile")) } else { Ok(Some(g)) }
            };
            // those that the primary shard has no part of, by a shard that has one: what the primary may still have of them is old
            let mut away: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (ns, (_, at)) in &placed {
                if let Some(s) = at.first().filter(|_| !at.contains(r.seat())) {
                    away.entry(s.clone()).or_default().push(ns[db.len() + 1..].to_string());
                }
            }
            if away.is_empty() {
                return open(self.m, &[(r.seat(), self.body(&r, &[], |_| ()))], vec![], 0, 0, false).and_then(&mut still);
            }
            let want = opt_doc(self.cx.body, "filter");
            let only = |how: &str, names: &[String]| {
                let n = doc(|o| o.doc("name", &doc(|o| o.raw(ARRAY, how.as_bytes(), &V::array(names.iter().map(|n| V::str(n))).b))));
                doc(|o| {
                    copy(o, self.cx.body, &["filter"]);
                    o.doc("filter", &doc(|o| o.raw(ARRAY, b"$and", &V::array([V::new(DOC, want), V::new(DOC, &n)]).b)));
                    if how == "$nin" {
                        r.stamp(o); // (only the primary shard knows where the database is)
                    }
                    self.m.put_common(o, self.cx.db);
                })
            };
            let all: Vec<String> = away.values().flatten().cloned().collect();
            let mut to = vec![(r.seat().to_string(), only("$nin", &all))];
            to.extend(away.iter().map(|(s, names)| (s.clone(), only("$in", names))));
            let to: Vec<(&str, Vec<u8>)> = to.iter().map(|(s, b)| (&s[..], b.clone())).collect();
            open(self.m, &to, vec![], 0, 0, false).and_then(&mut still)
        })?;
        let Some(mut g) = g else { return cmd::open_cursor(self.cx, Kind::List(vec![], 0), format!("{db}.$cmd.listCollections"), 0, true, false, o) };
        let n = get(opt_doc(self.cx.body, "cursor"), b"batchSize").and_then(|e| e.as_i64()).map_or(usize::MAX, |n| n.max(0) as usize);
        let kind = if own {
            let mut v = vec![];
            g.each(usize::MAX, None, &mut |d| {
                if rights::any_on(&self.cx.sess.privs, &rights::On::Ns(&db, opt_str(d, "name").unwrap_or(""))) {
                    v.push(d.to_vec());
                }
                Ok(true)
            })?;
            Kind::List(v, 0)
        } else {
            Kind::Far(Box::new(g), None, M::True)
        };
        cmd::open_cursor(self.cx, kind, format!("{db}.$cmd.listCollections"), n, false, false, o)
    }
    pub(super) fn list_databases(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        let asked = get(b, b"authorizedDatabases").filter(|e| e.t != NULL).map(|e| e.truthy());
        let may = self.cx.may(&rights::On::Cluster, "listDatabases");
        if asked == Some(false) && !may {
            return err(UNAUTHORIZED, "Insufficient permissions to list all databases");
        }
        let everything = !self.cx.srv.auth || may && asked != Some(true);
        // every shard knows some; the filter is for the whole
        let ask = doc(|o| {
            o.i32("listDatabases", 1);
            self.m.put_common(o, "admin");
        });
        self.route("config")?;
        let mut shards = self.m.shards();
        shards.push("config".into());
        let to: Vec<_> = shards.iter().map(|s| (&s[..], ask.clone())).collect();
        let mut all: std::collections::BTreeMap<String, (i64, bool, Vec<u8>)> = Default::default();
        for (s, d) in shards.iter().zip(repeat(self.m, &[], true, || self.all_good(&to, true))?) {
            for e in get(&d, b"databases").iter().flat_map(|a| a.items()) {
                let n = opt_str(e.v, "name").unwrap_or("");
                if n == "local" || matches!(n, "admin" | "config") != (s == "config") {
                    continue;
                }
                let x = all.entry(n.into()).or_insert((0, true, vec![]));
                x.0 += opt_int(e.v, "sizeOnDisk", 0);
                x.1 &= opt_bool(e.v, "empty", false);
                x.2.i64(s, opt_int(e.v, "sizeOnDisk", 0));
            }
        }
        let f = crate::language::query::parse(opt_doc(b, "filter"))?;
        let names = opt_bool(b, "nameOnly", false);
        let mut total = 0;
        let a = o.begin_el(ARRAY, b"databases");
        let mut i = 0;
        for (n, (size, empty, per)) in &all {
            let d = doc(|o| {
                o.str("name", n);
                if !names {
                    o.i64("sizeOnDisk", *size);
                    o.bool("empty", *empty);
                    let s = o.begin_el(DOC, b"shards");
                    o.extend_from_slice(per);
                    o.end(s);
                }
            });
            if f.matches(&d) && (everything || rights::any_in(&self.cx.sess.privs, n)) {
                o.raw(DOC, &idx(i), &d);
                total += size;
                i += 1;
            }
        }
        o.end(a);
        if !names {
            o.i64("totalSize", total);
            o.i64("totalSizeMb", total >> 20);
        }
        Ok(())
    }
    pub(super) fn coll_stats(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let (r, all) = self.of_owners(&ns)?;
        o.bool("sharded", r.sharded().is_some());
        if all.len() == 1 {
            pass_on(&all[0].1, o);
        } else {
            o.str("ns", &ns);
            for k in ["count", "size", "storageSize", "totalIndexSize", "totalSize", "freeStorageSize", "numOrphanDocs"] {
                o.int(k, all.iter().map(|d| opt_int(&d.1, k, 0)).sum());
            }
            let (n, size) = (all.iter().map(|d| opt_int(&d.1, "count", 0)).sum::<i64>(), all.iter().map(|d| opt_int(&d.1, "size", 0)).sum::<i64>());
            o.int("avgObjSize", if n > 0 { size / n } else { 0 });
            o.int("nindexes", all.iter().map(|d| opt_int(&d.1, "nindexes", 0)).max().unwrap_or(0));
        }
        if let Some(t) = r.sharded() {
            o.int("nchunks", t.chunks.len() as i64);
        }
        let s = o.begin_el(DOC, b"shards");
        for (n, d) in &all {
            let x = o.begin_el(DOC, n.as_bytes());
            pass_on(d, o);
            o.end(x);
        }
        o.end(s);
        Ok(())
    }
    /// What each shard that has a part of a collection answers to the command.
    pub(super) fn of_owners(&self, ns: &str) -> Res<(Arc<Route>, Vec<(String, Vec<u8>)>)> {
        repeat(self.m, &[ns], true, || {
            let r = self.route(ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("Database [{}] not found.", self.cx.db));
            }
            let to: Vec<&str> = r.table.as_ref().map_or_else(|| vec![r.seat()], |t| t.owners());
            let body = self.body(&r, &[], |_| ());
            let all = self.all_good(&to.iter().map(|s| (*s, body.clone())).collect::<Vec<_>>(), true)?;
            Ok((r.clone(), to.iter().map(|s| s.to_string()).zip(all).collect()))
        })
    }
    pub(super) fn validate(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let (_, all) = self.of_owners(&ns)?;
        o.bool("valid", all.iter().all(|d| opt_bool(&d.1, "valid", false)));
        let s = o.begin_el(DOC, b"raw");
        for (n, d) in &all {
            let x = o.begin_el(DOC, self.m.set(n)?.at().as_bytes());
            pass_on(d, o);
            o.end(x);
        }
        o.end(s);
        Ok(())
    }
    pub(super) fn db_stats(&mut self, o: &mut Vec<u8>) -> Res<()> {
        self.route(self.cx.db)?;
        let shards = self.m.shards();
        let body = doc(|o| {
            copy(o, self.cx.body, &[]);
            self.m.put_common(o, self.cx.db);
        });
        let all = repeat(self.m, &[], true, || self.all_good(&shards.iter().map(|s| (&s[..], body.clone())).collect::<Vec<_>>(), true))?;
        let r = o.begin_el(DOC, b"raw");
        for (n, d) in shards.iter().zip(&all) {
            let x = o.begin_el(DOC, self.m.set(n)?.at().as_bytes());
            pass_on(d, o);
            o.end(x);
        }
        o.end(r);
        o.str("db", self.cx.db);
        for k in [
            "collections",
            "views",
            "objects",
            "avgObjSize",
            "dataSize",
            "storageSize",
            "totalFreeStorageSize",
            "indexes",
            "indexSize",
            "indexFreeStorageSize",
            "indexTotalSize",
            "totalSize",
            "scaleFactor",
            "fsUsedSize",
            "fsTotalSize",
        ] {
            if all.iter().any(|d| get(d, k.as_bytes()).is_some()) {
                let sum: f64 = all.iter().map(|d| get(d, k.as_bytes()).map_or(0.0, |e| e.as_f64())).sum();
                let n: f64 = all.iter().map(|d| get(d, b"objects").map_or(0.0, |e| e.as_f64())).sum();
                let size: f64 = all.iter().map(|d| get(d, b"dataSize").map_or(0.0, |e| e.as_f64())).sum();
                match k {
                    "avgObjSize" => o.f64(k, if n > 0.0 { size / n } else { 0.0 }),
                    "scaleFactor" => o.int(k, opt_int(&all[0], k, 1)),
                    _ => o.f64(k, sum),
                }
            }
        }
        Ok(())
    }
    pub(super) fn version(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.arg.as_str().unwrap_or("").to_string();
        self.m.forget(&ns);
        let r = self.route(&ns)?;
        let Some(t) = &r.table else { return err(NAMESPACE_NOT_SHARDED, format!("Collection {ns} is not sharded.")) };
        o.raw(TS, b"version", &t.chunks.iter().map(|c| c.at).max().unwrap_or(0).to_le_bytes());
        o.raw(OID, b"versionEpoch", &t.epoch);
        Ok(())
    }
    pub(super) fn explain(&mut self, o: &mut Vec<u8>) -> Res<()> {
        // what the shards explain, and what is left to do here after that
        let (mut b, mut rest) = (self.cx.body.to_vec(), vec![]);
        for _ in 0..20 {
            match self.explain_there(&b, &rest, o) {
                Err(e) if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD => b = self.less_to_explain(&b, e, &mut rest)?,
                r => return r,
            }
        }
        err(VIEW_DEPTH_LIMIT_EXCEEDED, "View depth too deep or view cycle detected; maximum depth is 20")
    }
    /// A shard alone cannot do this command, which reads a view or other collections that are elsewhere too. This is the part that the shards
    /// do when it runs; the stages that are done here go to `rest`.
    fn less_to_explain(&self, b: &[u8], e: Err, rest: &mut Vec<Vec<u8>>) -> Res<Vec<u8>> {
        let whole = self.cx.name == "aggregate";
        let inner = if whole { b } else { opt_doc(b, "explain") };
        let Some(first) = iter(inner).next() else { return Err(e) };
        let of = |a: El| a.items().map(|e| e.v.to_vec()).collect::<Vec<_>>();
        let mut p = match first.key {
            b"aggregate" => get(inner, b"pipeline").map_or(vec![], of),
            b"find" => of(crate::commands::users::stages(inner)?.el()),
            b"count" | b"distinct" => vec![doc(|o| o.doc("$match", opt_doc(inner, "query")))],
            _ => return Err(e),
        };
        let extra = doc(|o| o.extend_from_slice(&e.extra));
        let view = get(&extra, b"resolvedView").filter(|v| v.t == DOC);
        let mut coll = first.as_str().unwrap_or("").to_string();
        let mut rule = get(inner, b"collation").filter(|c| c.t == DOC).map(|c| c.v.to_vec());
        if let Some(v) = view {
            coll = opt_str(v.v, "ns").and_then(|n| n.split_once('.')).map_or("", |x| x.1).into();
            rule = get(v.v, b"collation").filter(|c| c.t == DOC).map(|c| c.v.to_vec()).or(rule);
            p = get(v.v, b"pipeline").map_or(vec![], of).into_iter().chain(p).collect();
        } else {
            let reads = |s: &Vec<u8>| {
                let mut v = vec![];
                crate::pipeline::elsewhere::others(&V::array([V::new(DOC, s)]).el(), &mut v);
                !v.is_empty()
            };
            let Some(i) = p.iter().position(reads) else { return Err(e) };
            let mut after = p.split_off(i);
            after.append(rest);
            *rest = after;
        }
        let kept = |k: &[u8]| if first.key == b"aggregate" { !matches!(k, b"aggregate" | b"pipeline" | b"collation") } else { matches!(k, b"let" | b"hint" | b"comment" | b"maxTimeMS") };
        let put = |o: &mut Vec<u8>| {
            o.str("aggregate", &coll);
            o.raw(ARRAY, b"pipeline", &V::array(p.iter().map(|s| V::new(DOC, s))).b);
            if let Some(c) = &rule {
                o.doc("collation", c);
            }
            if first.key != b"aggregate" {
                o.doc("cursor", EMPTY);
            }
            iter(inner).filter(|e| kept(e.key)).for_each(|e| o.el(&e));
        };
        Ok(if whole {
            doc(put)
        } else {
            doc(|o| {
                o.doc("explain", &doc(put));
                iter(b).filter(|e| e.key != b"explain").for_each(|e| o.el(&e));
            })
        })
    }
    fn explain_there(&self, b: &[u8], rest: &[Vec<u8>], o: &mut Vec<u8>) -> Res<()> {
        let inner = if self.cx.name == "aggregate" { b.to_vec() } else { opt_doc(b, "explain").to_vec() };
        let Some(first) = iter(&inner).next() else { return bad("explain needs a command") };
        let ns = format!("{}.{}", self.cx.db, first.as_str().unwrap_or(""));
        let how = ["updates", "deletes"].iter().find_map(|k| get(&inner, k.as_bytes())).and_then(|a| a.items().next()).map_or(inner.clone(), |s| s.v.to_vec());
        let q = ["filter", "query"].iter().find_map(|k| get(&inner, k.as_bytes())).filter(|e| e.t == DOC).map(|e| e.v.to_vec());
        let q = q.or_else(|| ["updates", "deletes"].iter().find_map(|k| get(&inner, k.as_bytes())).and_then(|a| a.items().next()).map(|s| opt_doc(s.v, "q").to_vec()));
        let q = q.or_else(|| get(&inner, b"pipeline").and_then(|a| a.items().next()).and_then(|s| get(s.v, b"$match")).filter(|e| e.t == DOC).map(|e| e.v.to_vec()));
        let (names, all) = repeat(self.m, &[&ns], true, || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("Database {} does not exist", self.cx.db));
            }
            self.collate(&how, &r)?;
            let m = crate::language::query::parse_filter(q.as_deref().unwrap_or(EMPTY))?;
            let to: Vec<String> = r.sharded().map_or_else(|| vec![r.seat().to_string()], |t| t.aim(&m).iter().map(|s| s.to_string()).collect());
            let body = self.body_of(b, &r, &[], |_| ());
            let all = self.all_good(&to.iter().map(|s| (&s[..], body.clone())).collect::<Vec<_>>(), true)?;
            Ok((to, all))
        })?;
        if first.key == b"aggregate" && (all.len() > 1 || get(&all[0], b"stages").is_some() || !rest.is_empty()) {
            if !rest.is_empty() {
                o.str("mergeType", "mongos");
                let p = o.begin_el(DOC, b"splitPipeline");
                let there = get(&inner, b"pipeline").map_or(V::array([]), |p| V::new(ARRAY, p.v));
                o.raw(ARRAY, b"shardsPart", &there.b);
                o.raw(ARRAY, b"mergerPart", &V::array(rest.iter().map(|s| V::new(DOC, s))).b);
                o.end(p);
            }
            let s = o.begin_el(DOC, b"shards");
            for (n, d) in names.iter().zip(&all) {
                let x = o.begin_el(DOC, n.as_bytes());
                pass_on(d, o);
                o.end(x);
            }
            o.end(s);
            return Ok(());
        }
        let put = |o: &mut Vec<u8>, k: &str, part: &str| {
            let a = o.begin_el(ARRAY, k.as_bytes());
            for (i, (n, d)) in names.iter().zip(&all).enumerate() {
                let x = o.begin_el(DOC, &idx(i));
                o.str("shardName", n);
                iter(opt_doc(d, part)).for_each(|e| o.el(&e));
                o.end(x);
            }
            o.end(a);
        };
        let stage = if all.len() == 1 { "SINGLE_SHARD" } else { "SHARD_MERGE" };
        let p = o.begin_el(DOC, b"queryPlanner");
        o.i32("mongosPlannerVersion", 1);
        let w = o.begin_el(DOC, b"winningPlan");
        o.str("stage", stage);
        put(o, "shards", "queryPlanner");
        o.end(w);
        o.end(p);
        if get(&all[0], b"executionStats").is_some() {
            let e = o.begin_el(DOC, b"executionStats");
            for k in ["nReturned", "executionTimeMillis", "totalKeysExamined", "totalDocsExamined"] {
                let v = all.iter().map(|d| opt_int(opt_doc(d, "executionStats"), k, 0));
                o.int(k, if k == "executionTimeMillis" { v.max().unwrap_or(0) } else { v.sum() });
            }
            let x = o.begin_el(DOC, b"executionStages");
            o.str("stage", stage);
            put(o, "shards", "executionStats");
            o.end(x);
            o.end(e);
        }
        for k in ["serverInfo", "serverParameters", "command"] {
            if let Some(e) = get(&all[0], k.as_bytes()) {
                o.el(&e);
            }
        }
        Ok(())
    }
}
/// Is this index, as listIndexes tells of it, the one with this name or key?
/// Equal keys may be on different shards, and none of them would notice.
fn not_unique<T>(key: &[u8], t: &Table) -> Res<T> {
    let j = |d: &[u8]| show::json(&El { t: DOC, key: b"", v: d });
    err(CANNOT_CREATE_INDEX, format!("cannot create index with 'unique' or 'prepareUnique' option over {} with shard key pattern {}: it has to begin with the shard key and to have the simple collation", j(key), j(&t.key.doc)))
}
fn named(i: &[u8], e: &El) -> bool {
    if e.t == DOC { opt_doc(i, "key") == e.v } else { opt_str(i, "name") == e.as_str() }
}
