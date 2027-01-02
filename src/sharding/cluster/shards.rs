//! Which shards and databases there are.
use crate::base::hash::hex;
use std::collections::BTreeMap;
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{Cx, Server};
use crate::language::args::fields;
use crate::sharding::mesh::{self, Set};
use crate::sharding::shard::put_majority;
use crate::storage::store::internal_db;
use crate::types::bson::*;
use crate::types::show::json;
use super::collections::usable;
use super::{Boss, Hold, LONG, SHORT, alter, arrival, may_take, now_ts, rows, set, shard_doc, unset, with_id};
use std::time::{Duration, Instant};

// ---- shards ----

pub(super) fn add_shard(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(at) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'addShard.addShard' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, "config.shards")?;
    let (name, _) = Set::read(at)?;
    let id = opt_str(cx.body, "name").unwrap_or(&name).to_string();
    if id == "config" {
        return bad("use of shard replica set with name 'config' is not allowed");
    }
    if id.is_empty() || id.starts_with('/') || id.len() > 128 || id.chars().any(|c| c.is_control()) {
        return bad("the name of a shard must have from 1 to 128 bytes, no control characters, and no / at its beginning");
    }
    let set1 = boss.m.another(&id, at)?;
    let hello = doc(|o| {
        o.i32("hello", 1);
        o.str("$db", "admin");
    });
    let most = work::left().unwrap_or(SHORT);
    let h = set1.ask(&hello, most).map_err(|e| Err { code: if e.code == FAILED_TO_SATISFY_READ_PREFERENCE { work::look().err().map_or(133, |e| e.code) } else { e.code }, ..e })?;
    if let Some(h) = get(&h, b"hosts") {
        set1.merge(&format!("{}/{}", set1.name, h.items().filter_map(|e| e.as_str()).collect::<Vec<_>>().join(",")));
    }
    same_set(&boss, &set1, at, most)?;
    let config = cx.srv.repl.as_ref().and_then(|r| r.config().map(|c| format!("{}/{}", r.name, c.members.iter().map(|m| m.host.clone()).collect::<Vec<_>>().join(",")))).unwrap_or_default();
    let be_shard = || {
        let d = doc(|o| {
            o.str("_beShard", &id);
            o.str("config", &config);
            put_majority(o);
            o.str("$db", "admin");
        });
        set1.ask(&d, SHORT).map_err(|e| if e.code == COMMAND_NOT_FOUND { fault(ILLEGAL_OPERATION, format!("{at} was not started with --shardsvr")) } else { e })
    };
    for (have, host) in boss.shards()? {
        if have == id || host.split('/').next() == Some(&set1.name) {
            if have == id && host.split('/').next() == Some(&set1.name) {
                // (another set of the same name would say no) Its members may all be others by now
                be_shard()?;
                moved_to(&boss, &id, &host, &set1.at(), set1.given_id())?;
                if opt_bool(&shard_doc(&boss, &id)?, "draining", false) {
                    // whoever adds it wants it to stay
                    boss.write(&alter("shards", &with_id(&id), &doc(|o| o.doc("$unset", &doc(|o| o.i32("draining", 1))))))?;
                }
                o.str("shardAdded", &id);
                return Ok(());
            }
            return err(ILLEGAL_OPERATION, format!("a shard named {have} with the replica set {} exists already", host.split('/').next().unwrap_or("")));
        }
    }
    let list = set1.ask(
        &doc(|o| {
            o.i32("listDatabases", 1);
            o.bool("nameOnly", true);
            o.str("$db", "admin");
        }),
        SHORT,
    )?;
    let names: Vec<String> = get(&list, b"databases").iter().flat_map(|a| a.items()).filter_map(|e| opt_str(e.v, "name").map(str::to_string)).filter(|n| !internal_db(n)).collect();
    // (names that differ in nothing but capitals could not be together on one shard)
    let mut low: Vec<String> = names.iter().map(|n| any_case(n)).collect();
    low.sort_unstable();
    low.dedup();
    let _names = low.iter().map(|n| Hold::get(cx.srv, n, false)).collect::<Res<Vec<_>>>()?;
    for d in boss.rows("databases", EMPTY)? {
        let have = opt_str(&d, "_id").unwrap_or("");
        if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(have)) {
            return err(ILLEGAL_OPERATION, format!("can't add shard '{at}' because a local database '{n}' exists in another {}{}", opt_str(&d, "primary").unwrap_or(""), if n == have { String::new() } else { format!(", as '{have}'") }));
        }
    }
    be_shard()?;
    // nobody makes a database of one of these names meanwhile, here or, if this is not the primary any more, elsewhere
    let mut w: Vec<_> = names.iter().map(|n| alter("databases", &with_id(n), &doc(|o| o.doc("$set", &with_id(n)))).must(0)).collect();
    w.push(set(
        "shards",
        &with_id(&id),
        &doc(|o| {
            o.str("_id", &id);
            o.str("host", &set1.at());
            o.i32("state", 1);
            o.raw(TS, b"topologyTime", &now_ts(cx.srv).to_le_bytes());
        }),
    ));
    w.extend(names.iter().map(|n| set("databases", &with_id(n), &database(cx.srv, n, &id, 1, &binary(4, &new_uuid())))));
    boss.commit(None, &w)?;
    o.str("shardAdded", &id);
    Ok(())
}
/// Refuses addresses of which some belong to another replica set.
fn same_set(boss: &Boss, set: &Set, at: &str, most: Duration) -> Res<()> {
    let (members, (name, seeds)) = (set.hosts(), Set::read(at)?);
    for s in seeds.iter().filter(|s| !members.contains(s)) {
        // it may be known by another name, or be one that clients are not told of
        let one = boss.m.another("", &format!("{name}/{s}"))?;
        let d = one.hello_of(s, most.min(SHORT)).map_err(|e| Err { code: 133, msg: format!("{s} does not say whether it belongs to the replica set {name}: {}", e.msg), extra: vec![] })?;
        let with = |k: &str| get(&d, k.as_bytes()).iter().flat_map(|a| a.items()).any(|h| h.as_str().is_some_and(|h| members.iter().any(|m| m == h)));
        if opt_str(&d, "setName") != Some(&name) || !with("hosts") && !with("passives") {
            return err(ILLEGAL_OPERATION, format!("{at} names servers of different replica sets: {s} does not belong to the one with {}", members.join(", ")));
        }
    }
    Ok(())
}
/// Notes where a shard is now, if nobody else has changed that meanwhile. `id`: the one that its set has, if that is known.
fn moved_to(boss: &Boss, shard: &str, was: &str, now: &str, id: Option<Vec<u8>>) -> Res<()> {
    let known = shard_doc(boss, shard)?;
    let id = id.filter(|id| get(&known, b"setId").is_none_or(|e| e.v != &id[..]));
    let stays = mesh::same(was, now) || mesh::same(now, "");
    if stays && id.is_none() {
        return Ok(());
    }
    let q = doc(|o| {
        o.str("_id", shard);
        o.str("host", was);
    });
    let new = doc(|o| {
        o.str("host", if stays { was } else { now });
        if let Some(id) = &id {
            o.raw(OID, b"setId", id);
        }
    });
    boss.write(&alter("shards", &q, &doc(|o| o.doc("$set", &new)))).map(|_| ())
}
/// Notes where the shards are, as their members change: whoever starts later knows nothing but that.
pub fn follow_members(srv: &Server) -> Res<()> {
    let boss = Boss::new(srv)?;
    for (id, was) in boss.shards()? {
        if let Ok(s) = boss.m.set(&id)
            && let Ok(now) = s.renewed()
        {
            moved_to(&boss, &id, &was, &now, s.given_id())?;
        }
    }
    Ok(())
}
/// A shard says where its members are. It does so as soon as they change: when all of them have been replaced before anybody asked, nobody would
/// find them by what was known.
pub(super) fn at(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (Some(id), Some(now)) = (cx.arg.as_str(), opt_str(cx.body, "host")) else { return bad("_shardAt needs a shard and where it is") };
    let boss = Boss::new(cx.srv)?;
    let known = shard_doc(&boss, id)?;
    let was = opt_str(&known, "host").unwrap_or("");
    if Set::read(was)?.0 != Set::read(now)?.0 {
        return err(ILLEGAL_OPERATION, format!("the shard {id} is another replica set"));
    }
    if mesh::same(was, now) {
        return Ok(());
    }
    boss.m.moved(&boss.m.set(id)?, was, get(&known, b"setId").map(|e| e.v), cx.body)?;
    moved_to(&boss, id, was, now, None)
}
/// Tells the shards where the config servers are, each time that those change.
pub fn tell_members(srv: &Server) -> Res<()> {
    let boss = Boss::new(srv)?;
    srv.cluster().tell_members(srv, ("_at", "config"), || Ok(boss.shards()?.into_iter().filter_map(|s| boss.m.set(&s.0).ok()).collect()))
}
/// Do other shards still need this one, or this one the others, for transactions that are decided, or about to be? Says what is missing.
/// `lost`: whoever asks says that the shard will never answer again, so what it knows is not waited for.
fn needed(boss: &Boss, id: &str, lost: Lost) -> Res<Option<String>> {
    let any = |at: &str, coll: &str, q: &[u8]| -> Res<bool> {
        let d = doc(|o| {
            o.str("find", coll);
            o.doc("filter", q);
            o.i32("limit", 1);
            o.str("$db", "config");
        });
        boss.ask(at, &d, SHORT / 4).map(|d| crate::sharding::mesh::batch(&d).next().is_some())
    };
    let untold = |o: &mut Vec<u8>| o.doc("told", &doc(|o| o.bool("$exists", false)));
    let all = boss.shards()?;
    let own = any(id, "decidedTransactions", &doc(untold)).and_then(|a| Ok(a || any(id, "promisedTransactions", EMPTY)?));
    let gone = lost != Lost::No && own.is_err();
    if gone && let Some(why) = orphans(boss, id, &all, lost)? {
        return Ok(Some(why));
    }
    for (s, _) in all {
        let r = if s == id { own.clone() } else if gone {
            // (what another shard has decided, the lost one can't hear any more)
            any(&s, "promisedTransactions", &doc(|o| o.str("by", id)))
        } else {
            any(&s, "promisedTransactions", &doc(|o| o.str("by", id))).and_then(|a| Ok(a || any(&s, "decidedTransactions", &doc(|o| {
                untold(o);
                o.str("shards", id);
            }))?))
        };
        match r {
            Ok(false) => {}
            Ok(true) => return Ok(Some(format!("transactions that wrote on several shards have yet to be carried out on all of them, and {s} has part in some"))),
            Err(_) if gone && s == id => {}
            Err(e) if s == id => return Ok(Some(format!("the shard {id} does not say whether it still has part in transactions of several shards: {}. If all its members are gone for good, removeShard with lost: true goes on without it", e.msg))),
            Err(e) => return Ok(Some(format!("the shard {s} does not say whether a transaction there still needs {id}: {}. If that one is gone for good, remove it first", e.msg))),
        }
    }
    Ok(None)
}
/// What whoever removes a shard says of it.
#[derive(Clone, Copy, PartialEq)]
enum Lost {
    No,
    /// It is gone for good.
    Yes,
    /// The same, and what it was to decide is committed, or taken back.
    Commit,
    Abort,
}
impl Lost {
    fn read(b: &[u8]) -> Res<Lost> {
        let Some(e) = get(b, b"lost") else { return Ok(Lost::No) };
        match (e.as_str(), e.t == STR) {
            (Some("commit"), _) => Ok(Lost::Commit),
            (Some("abort"), _) => Ok(Lost::Abort),
            (_, true) => bad("lost has to be true, \"commit\" or \"abort\""),
            _ => Ok(if opt_bool(b, "lost", false) { Lost::Yes } else { Lost::No }),
        }
    }
}
/// Transactions that other shards have promised to commit, and of which only the lost shard knew what became. Carries out what the operator has
/// decided about them, or says which they are.
fn orphans(boss: &Boss, id: &str, all: &[(String, String)], lost: Lost) -> Res<Option<String>> {
    // each with the shards that wait, and the earliest time that suits all of them
    let mut open: BTreeMap<Vec<u8>, (u64, Vec<String>)> = BTreeMap::new();
    for (s, _) in all.iter().filter(|s| s.0 != id) {
        let d = doc(|o| {
            o.str("find", "promisedTransactions");
            o.doc("filter", &doc(|o| o.str("by", id)));
            o.doc("projection", &doc(|o| ["txn", "from"].iter().for_each(|k| o.i32(k, 1))));
            o.i32("batchSize", 10_000);
            o.bool("singleBatch", true);
            o.str("$db", "config");
        });
        let Ok(d) = boss.ask(s, &d, SHORT) else { continue }; // (the caller asks it again, and says so)
        for x in crate::sharding::mesh::batch(&d) {
            let Some(part) = get(x, b"txn").and_then(|e| e.v.get(5..)) else { continue };
            let t = open.entry(part.to_vec()).or_default();
            t.0 = t.0.max(get(x, b"from").filter(|e| e.t == TS).map_or(0, |e| rd64(e.v)));
            if !t.1.contains(s) {
                t.1.push(s.clone());
            }
        }
    }
    if open.is_empty() {
        return Ok(None);
    }
    if lost == Lost::Yes {
        let list: Vec<String> = open.iter().take(10).map(|(p, t)| format!("{} at {}", hex(p), t.1.join(", "))).collect();
        return Ok(Some(format!(
            "{} transactions over several shards wait for {id}, which alone knew whether they were committed: {}. What they changed is locked until somebody decides: removeShard with lost: \"commit\" makes those changes, with lost: \"abort\" it drops them. A client may have been told that they were committed",
            open.len(),
            list.join("; ")
        )));
    }
    for (part, (at, shards)) in &open {
        let d = doc(|o| {
            o.bin("_decide", 0, part);
            if lost == Lost::Commit {
                o.raw(TS, b"at", &at.to_le_bytes());
            }
            put_majority(o);
            o.str("$db", "admin");
        });
        for s in shards {
            boss.ask(s, &d, LONG)?;
            crate::base::report::say('W', "SHARDING", &format!("a transaction that {s} had promised and only the lost shard {id} knew about was {} by removeShard: {}", if lost == Lost::Commit { "committed" } else { "taken back" }, hex(part)));
        }
    }
    Ok(None)
}
pub(super) fn remove_shard(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(id) = cx.arg.as_str() else { return err(TYPE, "removeShard needs the name of a shard") };
    let lost = Lost::read(cx.body)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, "config.shards")?;
    let d = shard_doc(&boss, id);
    if let Err(e) = &d
        && (e.code != SHARD_NOT_FOUND || boss.one("removedShards", id)?.is_none())
    {
        return Err(e.clone());
    }
    let Ok(d) = d else {
        // it has been removed already
        o.str("msg", "removeshard completed successfully");
        o.str("state", "completed");
        o.str("shard", id);
        return Ok(());
    };
    let count = || -> Res<_> { Ok((boss.rows("chunks", &doc(|o| o.str("shard", id)))?.len() as i64, boss.rows("databases", &doc(|o| o.str("primary", id)))?)) };
    let (mut chunks, mut dbs) = count()?;
    let (mut over, mut waits) = (false, None);
    if opt_bool(&d, "draining", false) && chunks == 0 && dbs.is_empty() {
        waits = needed(&boss, id, lost)?;
    }
    if opt_bool(&d, "draining", false) && chunks == 0 && dbs.is_empty() && waits.is_none() {
        // change streams that resume from before this moment would lack what happened there (sharding/flow.rs)
        let gone = doc(|o| {
            o.str("_id", id);
            o.raw(TS, b"at", &now_ts(cx.srv).to_le_bytes());
        });
        // nothing may have come to it since it was looked at, nor come while this is written
        let none = |coll: &'static str, k: &str| {
            let d = doc(|o| o.str(k, id));
            alter(coll, &d, &doc(|o| o.doc("$set", &d))).must(0)
        };
        match boss.commit(None, &[arrival(cx.srv, id), none("chunks", "shard"), none("databases", "primary"), unset("shards", &with_id(id)), set("removedShards", &with_id(id), &gone)]) {
            Ok(()) => over = true,
            Err(e) if e.code == CONFLICTING_OPERATION_IN_PROGRESS => (chunks, dbs) = count()?,
            Err(e) => return Err(e),
        }
    }
    if !opt_bool(&d, "draining", false) {
        // those that are draining already take nothing, so they do not count
        if !usable(&boss)?.iter().any(|s| s.0 != id) {
            return err(ILLEGAL_OPERATION, "Operation not allowed because it would remove the last shard");
        }
        // what belongs to a zone stays where it is when no other shard may have it, so this would never end
        for z in get(&d, b"tags").iter().flat_map(|a| a.items()).filter_map(|t| t.as_str()) {
            if !usable(&boss)?.iter().any(|s| s.0 != id && s.1.iter().any(|t| t == z))
                && let Some(r) = boss.rows("tags", &doc(|o| o.str("tag", z)))?.first()
            {
                return err(ILLEGAL_OPERATION, format!("{id} is the only shard of the zone {z}, which has ranges of {}. Add another shard to the zone first, or remove its ranges", opt_str(r, "ns").unwrap_or("")));
            }
        }
        let u = doc(|o| {
            let s = o.begin_el(DOC, b"$set");
            o.bool("draining", true);
            o.end(s);
        });
        boss.write(&alter("shards", &with_id(id), &u))?;
        o.str("msg", "draining started successfully");
        o.str("state", "started");
        o.str("shard", id);
    } else if !over {
        o.str("msg", "draining ongoing");
        o.str("state", "ongoing");
        let r = o.begin_el(DOC, b"remaining");
        o.i64("chunks", chunks);
        o.i64("dbs", dbs.len() as i64);
        o.i64("jumboChunks", 0);
        o.end(r);
    } else {
        o.str("msg", "removeshard completed successfully");
        o.str("state", "completed");
        o.str("shard", id);
        return Ok(());
    }
    let (mut whole, mut stays) = (vec![], vec![]);
    for c in boss.rows("collections", &doc(|o| o.raw(ARRAY, b"$or", &V::array(["unsplittable", "noBalance"].map(|k| V::own(DOC, doc(|o| o.bool(k, true))))).b)))? {
        let at = doc(|o| {
            get(&c, b"uuid").iter().for_each(|u| o.el(u));
            o.str("shard", id);
        });
        if !boss.rows("chunks", &at)?.is_empty() {
            let name = opt_str(&c, "_id").unwrap_or("").to_string();
            if opt_bool(&c, "unsplittable", false) { whole.push(name) } else { stays.push(name) }
        }
    }
    let mut note = waits.unwrap_or_else(|| "you need to call moveCollection for collectionsToMove and afterwards movePrimary for the dbsToMove".into());
    if !stays.is_empty() {
        // the balancer leaves these where they are
        note += &format!(". Balancing is switched off for {}: switch it on (configureCollectionBalancing), or move their chunks with moveChunk", stays.join(", "));
    }
    o.str("note", &note);
    o.raw(ARRAY, b"collectionsToMove", &V::array(whole.iter().map(|n| V::str(n))).b);
    o.raw(ARRAY, b"dbsToMove", &V::array(dbs.iter().filter_map(|d| opt_str(d, "_id")).map(V::str)).b);
    Ok(())
}
pub(super) fn list_shards(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let want = opt_doc(cx.body, "filter");
    fields("listShardsRequest.filter", want, &[("draining", "b")])?;
    let mut all = rows(cx.srv, "shards", EMPTY)?;
    if let Some(d) = get(want, b"draining") {
        all.retain(|x| opt_bool(x, "draining", false) == d.truthy());
    }
    // (the id of its replica set is for the cluster itself)
    let shown = all.iter().map(|d| V::own(DOC, doc(|o| iter(d).filter(|e| e.key != b"setId").for_each(|e| o.el(&e)))));
    o.raw(ARRAY, b"shards", &V::array(shown).b);
    Ok(())
}
pub(super) fn shard_map(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    let mut all = boss.shards()?;
    all.push(("config".into(), boss.own.at()));
    let m = o.begin_el(DOC, b"map");
    all.iter().for_each(|(id, at)| o.str(id, at));
    o.end(m);
    let h = o.begin_el(DOC, b"hosts");
    for (id, at) in &all {
        at.split('/').nth(1).unwrap_or("").split(',').for_each(|x| o.str(x, id));
    }
    o.end(h);
    let c = o.begin_el(DOC, b"connStrings");
    all.iter().for_each(|(id, at)| o.str(at, id));
    o.end(c);
    Ok(())
}

// ---- databases ----

pub(super) fn database(srv: &Server, name: &str, primary: &str, ver: i64, uuid: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.str("_id", name);
        o.str("primary", primary);
        let v = o.begin_el(DOC, b"version");
        o.raw(BIN, b"uuid", uuid);
        o.raw(TS, b"timestamp", &now_ts(srv).to_le_bytes());
        o.i32("lastMod", ver as i32);
        o.end(v);
    })
}
/// What is held while a database gets this name, or one that differs in nothing but capitals.
fn any_case(name: &str) -> String {
    format!("/database/{}", name.to_ascii_lowercase())
}
/// The database's document, after making one if there is none.
pub(super) fn have_db(boss: &Boss, name: &str, primary: Option<&str>) -> Res<Vec<u8>> {
    if !crate::storage::store::valid_db(name) || name.is_empty() {
        return err(INVALID_NAMESPACE, format!("Invalid database name: '{name}'"));
    }
    if matches!(name, "admin" | "local") {
        return err(INVALID_OPTIONS, format!("Cannot manually create or shard {name} db"));
    }
    if name == "config" {
        return Ok(database(boss.srv, name, "config", 1, &[]));
    }
    if let Some(p) = primary {
        shard_doc(boss, p)?;
    }
    let end = Instant::now() + SHORT / 2;
    let _one = loop {
        // one that is there needs no waiting for the end of a long change
        if let Some(d) = boss.one("databases", name)? {
            return match primary {
                Some(p) if opt_str(&d, "primary") != Some(p) => err(NAMESPACE_EXISTS, format!("Database {name} could not be created :: caused by :: database already exists with options {}", json(&El { t: DOC, key: b"", v: &d }))),
                _ => Ok(d),
            };
        }
        let one = Hold::get(boss.srv, name, false)?;
        // While the last database of this name is still being dropped, that would take what is written to a new one.
        if boss.one("databases", name)?.is_none() && boss.rows("ddl", &doc(|o| o.str("wait", name)))?.is_empty() {
            break one;
        }
        drop(one);
        if Instant::now() > end {
            return err(DATABASE_DROP_PENDING, format!("Database {name} is being dropped, and a shard could not be reached for that yet"));
        }
        work::look()?;
        crate::base::waits::pause(Duration::from_millis(50));
    };
    if let Some(p) = primary {
        may_take(boss, p)?;
    }
    let _case = Hold::get(boss.srv, &any_case(name), false)?;
    let all = boss.rows("databases", EMPTY)?;
    if let Some(d) = all.iter().find_map(|d| opt_str(d, "_id").filter(|n| n.eq_ignore_ascii_case(name))) {
        return err(DATABASE_DIFFER_CASE, format!("db already exists with different case already have: [{d}] trying to create [{name}]"));
    }
    let load = |s: &str| all.iter().filter(|d| opt_str(d, "primary") == Some(s)).count();
    loop {
        let p = match primary {
            Some(p) => Some(p.to_string()),
            None => usable(boss)?.into_iter().map(|s| s.0).min_by_key(|s| load(s)),
        };
        let Some(p) = p else { return err(SHARD_NOT_FOUND, "Database cannot be created because no shards were found") };
        let d = database(boss.srv, name, &p, 1, &binary(4, &new_uuid()));
        match boss.commit(None, &[set("databases", &with_id(name), &d)]) {
            // that one was removed just now: there are others
            Err(e) if e.code == SHARD_NOT_FOUND && primary.is_none() => work::look()?,
            r => return r.map(|_| d),
        }
    }
}
pub(super) fn create_database(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    have_db(&boss, cx.arg.as_str().unwrap_or(""), None).map(|_| ())
}
pub(super) fn enable_sharding(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(name) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'enableSharding.enableSharding' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
    let boss = Boss::new(cx.srv)?;
    have_db(&boss, name, opt_str(cx.body, "primaryShard")).map(|_| ())
}
