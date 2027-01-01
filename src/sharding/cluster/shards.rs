//! Which shards and databases there are.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{Cx, Server};
use crate::language::args::fields;
use crate::sharding::mesh::Set;
use crate::sharding::shard::put_majority;
use crate::storage::store::internal_db;
use crate::types::bson::*;
use crate::types::show::json;
use super::collections::usable;
use super::{Boss, Hold, SHORT, alter, arrival, may_take, now_ts, rows, set, shard_doc, unset, with_id};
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
    for (have, host) in boss.shards()? {
        if have == id || host.split('/').next() == Some(&set1.name) {
            if have == id && host.split('/').next() == Some(&set1.name) {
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
    for n in &names {
        if let Some(d) = boss.one("databases", n)? {
            return err(ILLEGAL_OPERATION, format!("can't add shard '{at}' because a local database '{n}' exists in another {}", opt_str(&d, "primary").unwrap_or("")));
        }
    }
    let config = cx.srv.repl.as_ref().and_then(|r| r.config().map(|c| format!("{}/{}", r.name, c.members.iter().map(|m| m.host.clone()).collect::<Vec<_>>().join(",")))).unwrap_or_default();
    set1.ask(
        &doc(|o| {
            o.str("_beShard", &id);
            o.str("config", &config);
            put_majority(o);
            o.str("$db", "admin");
        }),
        SHORT,
    )
    .map_err(|e| if e.code == COMMAND_NOT_FOUND { fault(ILLEGAL_OPERATION, format!("{at} was not started with --shardsvr")) } else { e })?;
    let mut w = vec![set(
        "shards",
        &with_id(&id),
        &doc(|o| {
            o.str("_id", &id);
            o.str("host", &set1.at());
            o.i32("state", 1);
            o.raw(TS, b"topologyTime", &now_ts(cx.srv).to_le_bytes());
        }),
    )];
    w.extend(names.iter().map(|n| set("databases", &with_id(n), &database(cx.srv, n, &id, 1, &binary(4, &new_uuid())))));
    boss.commit(None, &w)?;
    o.str("shardAdded", &id);
    Ok(())
}
pub(super) fn remove_shard(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(id) = cx.arg.as_str() else { return err(TYPE, "removeShard needs the name of a shard") };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, "config.shards")?;
    let Ok(d) = shard_doc(&boss, id) else {
        // as if it had been removed already
        o.str("msg", "removeshard completed successfully");
        o.str("state", "completed");
        o.str("shard", id);
        return Ok(());
    };
    let count = || -> Res<_> { Ok((boss.rows("chunks", &doc(|o| o.str("shard", id)))?.len() as i64, boss.rows("databases", &doc(|o| o.str("primary", id)))?)) };
    let (mut chunks, mut dbs) = count()?;
    let mut over = false;
    if opt_bool(&d, "draining", false) && chunks == 0 && dbs.is_empty() {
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
    o.str("note", "you need to call moveCollection for collectionsToMove and afterwards movePrimary for the dbsToMove");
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
    o.raw(ARRAY, b"shards", &V::array(all.iter().map(|d| V::new(DOC, d))).b);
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
        std::thread::sleep(Duration::from_millis(50));
    };
    if let Some(p) = primary {
        may_take(boss, p)?;
    }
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
