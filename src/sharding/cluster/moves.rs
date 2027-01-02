//! What happens to collections and databases as a whole: dropping, renaming, moving and resharding.
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::work;
use crate::commands::cmd::Cx;
use crate::sharding::{mesh, moving};
use crate::sharding::route::{Key, Route, Table};
use crate::sharding::shard::put_majority;
use crate::storage::store::internal_db;
use crate::types::bson::*;
use crate::types::show::json;
use super::collections::{Zone, between, check_collation, check_key, check_ns, check_unique, chunk, collection, filled, hashed_parts, index_name, indexes, listed, listed_uuid, put_chunk, same_still, seated, serves, usable};
use super::shards::database;
use super::zones::zone_doc;
use super::{Boss, Edit, Fetch, Hold, LONG, Op, SHORT, alter, each_by, may_take, now_ts, of_uuid, range, set, unset, with_id};
use std::time::{Duration, Instant};

// ---- collections as a whole ----

/// Things that have been decided, and are now done on the shards, by whoever is primary.
pub(super) fn carry_out(boss: &Boss, d: &[u8]) -> Res<()> {
    let text = |k: &str| opt_str(d, k).unwrap_or("");
    // by one at a time, and not again: the names may belong to other collections by then
    let _one = Hold::get(boss.srv, &format!("/{}", text("_id")), false)?;
    if boss.one("ddl", text("_id"))?.is_none() {
        return Ok(());
    }
    let uuid = get(d, b"uuid").map_or(vec![], |u| u.v.to_vec());
    let db = text("ns").split('.').next().unwrap();
    let shards: Vec<String> = get(d, b"shards").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect();
    let id_at = |s: &str, ns: &str| -> Res<Vec<u8>> { Ok(listed(boss, s, ns)?.map_or(vec![], |d| listed_uuid(&d))) };
    let quiet = |s: &str, o: &mut Vec<u8>| o.bool("_quiet", s != text("shown"));
    // Each of these says which collection is meant. It may come late, when somebody else has carried out the decision and the name belongs to a new one
    let id = text("_id");
    let drop = |s: &str, ns: &str, uuid: &[u8]| drop_at(boss, id, s, ns, Some(uuid), s != text("shown"), SHORT);
    let drop_view = |s: &str, ns: &str| drop_at(boss, id, s, ns, None, s != text("shown"), SHORT);
    let rename = |s: &str, from: &str, to: &str, over: &[u8]| {
        let same = from.split('.').next() == to.split('.').next();
        let body = |sure: bool| {
            doc(|o| {
                o.str("renameCollection", from);
                o.str("to", to);
                match over {
                    // (a shard of an earlier version takes no ids across databases)
                    _ if !same && !sure => o.bool("dropTarget", true),
                    [] => o.bool("dropTarget", false),
                    u => o.raw(BIN, b"dropTarget", u),
                }
                if same || sure {
                    o.raw(BIN, b"collectionUUID", &uuid);
                }
                if sure {
                    o.str("_op", id);
                }
                quiet(s, o);
                put_majority(o);
                o.str("$db", "admin");
            })
        };
        match boss.ask(s, &body(true), SHORT) {
            Err(e) if e.code == IDL_UNKNOWN_FIELD => boss.ask(s, &body(false), SHORT),
            r => r,
        }
    };
    let copy = text("do") == "drop" && text("ns").contains(".system.resharding.");
    let here = |s: &str| -> Res<bool> { Ok(boss.one("shards", s)?.is_some()) };
    if text("do") == "name" {
        // Where the one that is to get the name is nowhere, the other one is all there is of either, and stays. (The copy that an $out filled may
        // have gone with a server that stopped)
        let mut found = false;
        for s in &shards {
            found = found || here(s)? && (id_at(s, text("from"))? == uuid || id_at(s, text("ns"))? == uuid);
        }
        if !found {
            crate::base::report::say('W', "SHARDING", &format!("{} can't be renamed to {}: it is on no shard any more. What has that name stays", text("from"), text("ns")));
            return boss.write(&unset("ddl", &with_id(text("_id")))).map(|_| ());
        }
    }
    for s in &shards {
        // one that has been removed since has nothing of the cluster's any more
        if !here(s)? {
            continue;
        }
        if copy {
            let d = doc(|o| {
                o.str("_taken", "");
                o.str("into", text("ns"));
                o.str("$db", "admin");
            });
            boss.ask(s, &d, SHORT)?;
        }
        match text("do") {
            "drop" => {
                let have = id_at(s, text("ns"))?;
                if have == uuid || copy && !have.is_empty() {
                    drop(s, text("ns"), &have)?;
                }
            }
            // the collection of this id gets the name
            "name" => {
                // (a view that a movePrimary left behind: the name belongs to a collection of the cluster)
                if listed(boss, s, text("ns"))?.is_some_and(|d| opt_str(&d, "type") == Some("view")) {
                    drop_view(s, text("ns"))?;
                }
                let have = id_at(s, text("ns"))?;
                if id_at(s, text("from"))? == uuid {
                    rename(s, text("from"), text("ns"), &have)?;
                } else if !have.is_empty() && have != uuid {
                    drop(s, text("ns"), &have)?;
                }
            }
            // unless the database has come back
            "views" if boss.one("databases", db)?.is_none_or(|d| opt_str(&d, "primary") != Some(s)) => {
                for v in get(d, b"views").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str()) {
                    let ns = format!("{db}.{v}");
                    if listed(boss, s, &ns)?.is_some_and(|d| opt_str(&d, "type") == Some("view")) {
                        drop_view(s, &ns)?;
                    }
                }
            }
            "dropDatabase" => {
                let all: Vec<V> = all_in(boss, s, db)?
                    .iter()
                    .map(|d| {
                        V::own(DOC, doc(|o| {
                            o.str("name", opt_str(d, "name").unwrap_or(""));
                            get(opt_doc(d, "info"), b"uuid").iter().for_each(|u| o.el(u));
                        }))
                    })
                    .collect();
                let body = |o: &mut Vec<u8>| {
                    o.i32("dropDatabase", 1);
                    quiet(s, o);
                    put_majority(o);
                    o.str("$db", db);
                };
                boss.order(id, s, body, |o| o.raw(ARRAY, b"_only", &V::array(all.iter().map(|v| V::of(v.el()))).b), SHORT)?;
            }
            _ => {}
        }
    }
    let mut w = vec![unset("ddl", &with_id(text("_id")))];
    if text("do") == "name" {
        // Only now is it under this name at all of them. Who reads at an earlier time, or at a member that is not as far yet, would find
        // what had the name before, or nothing. So this is the moment from which on it is there
        let now = now_ts(boss.srv).to_le_bytes();
        if boss.one("collections", text("ns"))?.is_some_and(|c| get(&c, b"uuid").is_some_and(|u| u.v == uuid)) {
            let set = doc(|o| {
                let s = o.begin_el(DOC, b"$set");
                o.raw(TS, b"onCurrentShardSince", &now);
                let h = o.begin_el(ARRAY, b"history");
                let x = o.begin_el(DOC, b"0");
                o.raw(TS, b"validAfter", &now);
                o.str("shard", "$shard");
                o.end(x);
                o.end(h);
                o.end(s);
            });
            w.push(each_by("chunks", &of_uuid(&uuid), &set));
        } else if text("from").contains(".system.resharding.") {
            w.push(alter("databases", &with_id(db), &doc(|o| o.doc("$set", &doc(|o| o.raw(TS, b"since", &now))))));
        }
    }
    boss.commit(None, &w)
}
/// Has a shard drop a collection with this id, or a view, as a part of the change `op`.
fn drop_at(boss: &Boss, op: &str, s: &str, ns: &str, uuid: Option<&[u8]>, quiet: bool, most: Duration) -> Res<Vec<u8>> {
    let (db, coll) = ns.split_once('.').unwrap();
    let body = |o: &mut Vec<u8>| {
        o.str("drop", coll);
        uuid.iter().for_each(|u| o.raw(BIN, b"collectionUUID", u));
        o.bool("_quiet", quiet);
        put_majority(o);
        o.str("$db", db);
    };
    boss.order(op, s, body, |o| if uuid.is_none() { o.str("_only", "view") }, most)
}
/// A decision, for `carry_out`. `wait`: who asks where this is waits until all is done. `shown`: the shard whose change is the one
/// that change streams tell of.
#[allow(clippy::too_many_arguments)]
pub(super) fn decision(id: &str, what: &str, ns: &str, from: &str, uuid: &[u8], shards: &[String], wait: &[&str], shown: &str) -> Vec<u8> {
    doc(|o| {
        o.str("shown", shown);
        o.str("_id", id);
        o.str("do", what);
        o.str("ns", ns);
        o.str("from", from);
        o.raw(BIN, b"uuid", uuid);
        o.raw(ARRAY, b"shards", &V::array(shards.iter().map(|s| V::str(s))).b);
        o.raw(ARRAY, b"wait", &V::array(wait.iter().map(|s| V::str(s))).b);
    })
}
pub(super) fn all_shards(boss: &Boss) -> Res<Vec<String>> {
    Ok(boss.shards()?.into_iter().map(|s| s.0).collect())
}
/// Commits what has to be done on all shards afterwards, and does it.
pub(super) fn decide(op: Op, boss: &Boss, mut w: Vec<Edit>, d: Vec<u8>) -> Res<()> {
    w.push(set("ddl", &with_id(opt_str(&d, "_id").unwrap()), &d));
    op.commit(&w, None)?;
    // should this fail, the thread for such things goes on with it
    carry_out(boss, &d)
}
pub(super) fn forget(t: &Table, ns: &str) -> Vec<Edit> {
    vec![unset("collections", &with_id(ns)), unset("chunks", &of_uuid(&t.uuid)), unset("tags", &tags_of(ns))]
}
fn tags_of(ns: &str) -> Vec<u8> {
    doc(|o| o.str("ns", ns))
}
/// Everything in a database, by its name.
fn all_of(db: &str) -> Vec<u8> {
    doc(|o| {
        o.str("$gte", &format!("{db}."));
        o.str("$lt", &format!("{db}/"));
    })
}
pub(super) fn drop_collection(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, ns)?;
    let Some(t) = boss.route(ns)?.table else { return err(STALE_CONFIG, format!("{ns} is not sharded")) };
    if get(cx.body, b"uuid").is_some_and(|u| u.v != t.uuid) {
        // the router knows an old one, or this has come late
        return err(STALE_CONFIG, format!("{ns} is another collection by now"));
    }
    let op = boss.begin(ns, t.owners().iter().map(|s| s.to_string()).collect())?;
    let d = decision(&op.id, "drop", ns, "", &t.uuid, &all_shards(&boss)?, &[ns], t.owners()[0]);
    decide(op, &boss, forget(&t, ns), d)
}
pub(super) fn drop_database(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = cx.arg.as_str().unwrap_or("");
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, name)?;
    let Some(db) = boss.one("databases", name)? else { return Ok(()) };
    if get(cx.body, b"uuid").is_some_and(|u| !u.v.is_empty() && get(opt_doc(&db, "version"), b"uuid").is_some_and(|x| x.v != u.v)) {
        return err(STALE_CONFIG, format!("{name} is another database by now"));
    }
    let pre = format!("{name}.");
    for c in boss.rows("collections", EMPTY)? {
        let ns = opt_str(&c, "_id").unwrap_or("").to_string();
        if !ns.starts_with(&pre) {
            continue;
        }
        let _two = Hold::new(cx.srv, &ns)?;
        let Some(t) = boss.route(&ns)?.table else { continue };
        let op = boss.begin(&ns, t.owners().iter().map(|s| s.to_string()).collect())?;
        let d = decision(&op.id, "drop", &ns, "", &t.uuid, &all_shards(&boss)?, &[&ns], t.owners()[0]);
        decide(op, &boss, forget(&t, &ns), d)?;
    }
    let op = boss.begin(name, vec![opt_str(&db, "primary").unwrap_or("").into()])?;
    let d = decision(&op.id, "dropDatabase", name, "", &binary(4, &[]), &all_shards(&boss)?, &[name], opt_str(&db, "primary").unwrap_or(""));
    // (also the zones of collections that were not sharded, or not any more)
    decide(op, &boss, vec![unset("databases", &with_id(name)), unset("tags", &doc(|o| o.doc("ns", &all_of(name))))], d)
}
pub(super) fn rename(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (from, to) = (cx.arg.as_str().unwrap_or(""), opt_str(cx.body, "to").unwrap_or(""));
    check_ns(from)?;
    check_ns(to)?;
    if from == to {
        return err(ILLEGAL_OPERATION, "Can't rename a collection to itself");
    }
    let boss = Boss::new(cx.srv)?;
    // always in the same order, so that two of them do not wait for each other
    let (a, b) = if from < to { (from, to) } else { (to, from) };
    let _dbs = (Hold::share(cx.srv, a)?, Hold::share(cx.srv, b)?);
    let _locks = (Hold::new(cx.srv, a)?, Hold::new(cx.srv, b)?);
    let (rf, rt) = (boss.route(from)?, boss.route(to)?);
    let none = || err(NS_NOT_FOUND, format!("Source collection {from} does not exist"));
    if rf.home.is_none() {
        return none();
    }
    if from.split('.').next() != to.split('.').next() {
        let home = |r: &Route| r.home.as_ref().map(|h| h.primary.clone());
        if rf.table.is_some() || rt.table.is_some() || rt.home.is_some() && home(&rf) != home(&rt) {
            return err(ILLEGAL_OPERATION, "Source and destination collections must be on same shard");
        }
    }
    let seat = rf.seat().to_string();
    let Some(have) = listed(&boss, &seat, from)? else { return none() };
    if opt_str(&have, "type") == Some("view") {
        return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {from} is a view, not a collection"));
    }
    let uuid = listed_uuid(&have);
    let taken = || -> Res<bool> { Ok(!opt_bool(cx.body, "dropTarget", false) && (rt.table.is_some() || rt.home.is_some() && listed(&boss, rt.seat(), to)?.is_some())) };
    if taken()? {
        return err(NAMESPACE_EXISTS, format!("Target collection {to} exists"));
    }
    let owners = |r: &Route| r.table.as_ref().map_or_else(|| vec![r.seat().to_string()], |t| t.owners().iter().map(|s| s.to_string()).collect());
    let target = boss.begin(to, if rt.home.is_some() { owners(&rt) } else { vec![] })?;
    target.stop_writes()?;
    target.tell(|o| o.bool("reads", true))?;
    let op = boss.begin(from, owners(&rf))?;
    op.stop_writes()?;
    // what was read of the two before they were held may be past
    same_still(&boss, &seat, from, &uuid)?;
    if taken()? {
        return err(NAMESPACE_EXISTS, format!("Target collection {to} exists"));
    }
    let mut w = vec![];
    match &rt.table {
        Some(t) => w.extend(forget(t, to)),
        // (one that is not sharded can have zones, for when it will be)
        None => w.push(unset("tags", &tags_of(to))),
    }
    if let Some(t) = &rf.table {
        w.push(unset("collections", &with_id(from)));
        let d = doc(|o| {
            iter(&t.doc).for_each(|e| match e.key {
                b"_id" => o.str("_id", to),
                b"lastmodEpoch" => o.raw(OID, b"lastmodEpoch", &random_bytes::<12>()),
                _ => o.el(&e),
            })
        });
        w.push(set("collections", &with_id(to), &d));
    }
    w.push(alter("tags", &tags_of(from), &doc(|o| o.doc("$set", &doc(|o| o.str("ns", to))))));
    let d = decision(&op.id, "name", to, from, &uuid, &all_shards(&boss)?, &[from, to], owners(&rf).first().map_or("", |s| s));
    decide(op, &boss, w, d)
}
pub(super) fn move_primary(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(name) = cx.arg.as_str() else { return err(TYPE, "movePrimary needs the name of a database") };
    let Some(to) = opt_str(cx.body, "to") else { return err(IDL_FAILED_TO_PARSE, "BSON field 'movePrimary.to' is missing but a required field") };
    if internal_db(name) {
        return err(INVALID_OPTIONS, format!("Can't move primary for {name} database"));
    }
    let boss = Boss::new(cx.srv)?;
    may_take(&boss, to).map_err(|e| if e.code == SHARD_NOT_FOUND { Err { msg: format!("requested primary shard {to} does not exist :: caused by :: {}", e.msg), ..e } } else { e })?;
    let _one = Hold::new(cx.srv, name)?;
    let Some(db) = boss.one("databases", name)? else { return err(NS_NOT_FOUND, format!("Database {name} not found")) };
    let from = opt_str(&db, "primary").unwrap_or("").to_string();
    if from == to {
        return Ok(());
    }
    let old = swept(&boss, name, &from, to)?;
    let op = boss.begin(name, vec![from.clone()])?;
    for v in old {
        drop_at(&boss, &op.id, to, &format!("{name}.{v}"), None, true, SHORT)?;
    }
    let (mut moved, mut views) = (vec![], vec![]);
    if let Err(e) = bring(&op, &boss, name, &from, to, &mut moved, &mut views).and_then(|_| op.still()) {
        // in a thread of its own, as this command may have been ended, and then nothing it asks is sent
        std::thread::scope(|s| {
            let clean = || {
                op.end(None); // nothing will be committed any more, so writes may go on
                leave(&op, &boss, name, to, &moved, &views);
            };
            let _ = std::thread::Builder::new().spawn_scoped(s, clean).map(|t| t.join());
        });
        return Err(e);
    }
    let v = opt_doc(&db, "version");
    let next = opt_int(v, "lastMod", 1) + 1;
    let new = database(cx.srv, name, to, next, get(v, b"uuid").map_or(&[], |u| u.v));
    let mut w = vec![set("databases", &with_id(name), &new)];
    // nobody can see the views at the old shard any more, and one that stayed would be in the way of a collection that gets its name
    let id = format!("{}/views", op.id);
    let left = doc(|o| {
        iter(&decision(&id, "views", name, "", &binary(4, &[]), std::slice::from_ref(&from), &[], "")).for_each(|e| o.el(&e));
        o.raw(ARRAY, b"views", &V::array(views.iter().map(|v| V::str(v))).b);
    });
    if !views.is_empty() {
        w.push(set("ddl", &with_id(&id), &left));
    }
    op.commit(&w, Some((next as u64, V::new(BIN, get(v, b"uuid").map_or(&[], |u| u.v)))))?;
    if !views.is_empty() {
        // (it has moved; should this fail, it is done later)
        let _ = carry_out(&boss, &left);
    }
    Ok(())
}
/// What an earlier move has left of the database at the shard that it goes to now would be taken for a part of it there, also what
/// was dropped since. So this waits until the shard has cleaned up. Gives the views there, which are no use and have to go.
fn swept(boss: &Boss, db: &str, from: &str, to: &str) -> Res<Vec<String>> {
    let end = Instant::now() + SHORT;
    loop {
        let q = doc(|o| {
            o.str("find", "rangeDeletions");
            o.doc("filter", &doc(|o| o.doc("nss", &all_of(db))));
            o.i32("batchSize", 100_000);
            o.str("$db", "config");
        });
        let marks = boss.ask(to, &q, SHORT)?;
        let mut left = None;
        for d in mesh::batch(&marks) {
            let ns = opt_str(d, "nss").unwrap_or("");
            // chunks of sharded collections stay until it is their time
            if !get(d, b"uuid").is_some_and(|u| boss.rows("collections", &of_uuid(u.v)).is_ok_and(|c| !c.is_empty())) {
                left = Some(ns.to_string());
            }
        }
        let Some(ns) = left else { break };
        if Instant::now() > end {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("what an earlier move of {ns} left at {to} is still being read there. Try again once that has ended"));
        }
        work::look()?;
        crate::base::waits::pause(Duration::from_millis(100));
    }
    let (here, mut there) = (entries(boss, from, db)?, entries(boss, to, db)?);
    let views = there.iter().filter(|e| e.kind == "view").map(|v| v.name.clone()).collect();
    there.retain(|e| e.kind != "view" && !e.name.starts_with("system.") && !here.iter().any(|h| h.uuid == e.uuid));
    match there.first() {
        Some(e) => err(NAMESPACE_EXISTS, format!("the shard {to} has a collection {db}.{} of its own, which is not part of the database in this cluster. Rename or drop it there first", e.name)),
        None => Ok(views),
    }
}
/// A collection or view that goes with its database: what it is called, what it is, which one, how and with which indexes, so
/// that a change shows.
#[derive(PartialEq)]
pub(super) struct Entry {
    name: String,
    kind: String,
    uuid: Vec<u8>,
    options: Vec<u8>,
    indexes: Vec<Vec<u8>>,
    /// When the last change to its options or indexes was: one that is the same again shows by that only.
    altered: i64,
}
/// What a shard has in a database, as listCollections shows it.
fn all_in(boss: &Boss, at: &str, db: &str) -> Res<Vec<Vec<u8>>> {
    let list = boss.ask(
        at,
        &doc(|o| {
            o.i32("listCollections", 1);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 100_000);
            o.end(c);
            o.str("$db", db);
        }),
        SHORT,
    )?;
    Ok(mesh::batch(&list).map(<[u8]>::to_vec).collect())
}
/// What the primary has of a database that has to come along: sharded collections have places of their own.
pub(super) fn entries(boss: &Boss, at: &str, db: &str) -> Res<Vec<Entry>> {
    let mut out = vec![];
    for d in &all_in(boss, at, db)? {
        let name = opt_str(d, "name").unwrap_or("");
        if name == "system.views" || name == "system.profile" || boss.one("collections", &format!("{db}.{name}"))?.is_some() {
            continue;
        }
        let kind = opt_str(d, "type").unwrap_or("");
        let (indexes, altered) = match kind {
            "view" => (vec![], 0),
            // one that is gone by now differs, and that shows when the entries are compared
            _ => boss.m.set(at).and_then(|s| moving::indexes(&s, &format!("{db}.{name}"))).map(|x| (x.ready.into_iter().map(|v| v.b.to_vec()).collect(), x.altered)).or_else(|e| if e.code == NS_NOT_FOUND { Ok((vec![], 0)) } else { Err(e) })?,
        };
        out.push(Entry { name: name.into(), kind: kind.into(), uuid: listed_uuid(d), options: opt_doc(d, "options").to_vec(), indexes, altered });
    }
    Ok(out)
}
/// How often movePrimary goes after collections that were made while it copied, before it gives up.
pub(super) const ROUNDS: usize = 4;
/// Copies a database's collections and views to another shard. What is made meanwhile comes in another round; anything that
/// is dropped or changed ends the move. `moved` and `views` say what may be at `to` by now. Writes are held back at the end.
pub(super) fn bring(op: &Op, boss: &Boss, db: &str, from: &str, to: &str, moved: &mut Vec<Entry>, views: &mut Vec<String>) -> Res<()> {
    let whole = doc(|o| o.i32("_id", 1));
    let key = Key::parse(&whole);
    let mut new = entries(boss, from, db)?;
    for round in 1.. {
        let (mut fetch, mut held) = (vec![], round > 1);
        for e in &new {
            if e.kind == "view" {
                views.push(e.name.clone()); // before: one whose answer does not come may have been made
                let body = |o: &mut Vec<u8>| {
                    o.str("create", &e.name);
                    iter(&e.options).for_each(|e| o.el(&e));
                    put_majority(o);
                    o.str("$db", db);
                };
                boss.order(&op.id, to, body, |_| (), SHORT)?;
                continue;
            }
            if e.kind == "timeseries" {
                // their documents need no _id by which to follow them, so nobody may write until all is there
                op.stop_writes()?;
                held = true;
            }
            let ns = format!("{db}.{}", e.name);
            op.mark(from, &ns, &e.uuid, &key.end(false), &key.end(true), false, false)?;
            fetch.push(Fetch { ns, into: None, from: from.into(), to: to.into(), uuid: e.uuid.clone(), range: range(&whole, &[(&key.end(false), &key.end(true))], false) });
        }
        moved.append(&mut new);
        // after the first round writes are held, and have to go on being while more is copied
        op.fetch(&fetch, held)?;
        // the hold runs out, and what was made before it began is only seen by looking again
        op.stop_writes()?;
        let now = entries(boss, from, db)?;
        if moved.iter().any(|e| !now.contains(e)) {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("a collection of {db} was dropped or changed while the database was copied"));
        }
        new = now.into_iter().filter(|e| !moved.contains(e)).collect();
        if new.is_empty() {
            break;
        }
        if round == ROUNDS {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("collections kept being made in {db} while it was copied"));
        }
    }
    Ok(())
}
/// How long movePrimary may take to clean up when it gives up. The database is held meanwhile, and the new shard may be gone.
const LEAVING: Duration = Duration::from_secs(10);
/// Takes away what a movePrimary that gave up has put on the new shard. Only for one that has certainly not been committed.
/// What it does not get to in its time stays: copies are found by `shard::clean` later, a view is in the way of the next move.
pub(super) fn leave(op: &Op, boss: &Boss, db: &str, to: &str, moved: &[Entry], views: &[String]) {
    // that this is written shows that this is still the primary and the change still its own: after another one, the names
    // at `to` may be the real ones
    let q = doc(|o| {
        o.str("_id", &op.ns);
        o.str("id", &op.id);
    });
    if !matches!(boss.write(&alter("pending", &q, &doc(|o| o.doc("$set", &doc(|o| o.bool("leaving", true)))))), Ok(1)) {
        return;
    }
    let end = Instant::now() + LEAVING;
    let left = || end.saturating_duration_since(Instant::now());
    let drop = |coll: &str, uuid: Option<&[u8]>| {
        if let Err(e) = drop_at(boss, &op.id, to, &format!("{db}.{coll}"), uuid, true, left()) {
            crate::base::report::say('W', "SHARDING", &format!("removing what was copied of {db}.{coll} from {to}: {}", e.in_log()));
        }
    };
    for v in views {
        if left().is_zero() {
            return;
        }
        drop(v, None);
    }
    for e in moved.iter().filter(|e| e.kind != "view") {
        if left().is_zero() {
            return;
        }
        // a copy that is still being filled would bring it back
        let d = doc(|o| {
            o.str("_taken", "");
            o.str("into", &format!("{db}.{}", e.name));
            o.str("$db", "admin");
        });
        let _ = boss.ask(to, &d, left());
        // only the one that came from here: another of the name is not this move's to remove
        if boss.m.set(to).and_then(|s| mesh::listing(&s, &format!("{db}.{}", e.name), left())).ok().flatten().is_some_and(|d| listed_uuid(&d) == e.uuid) {
            drop(&e.name, Some(&e.uuid));
        }
    }
}
/// Gives a collection another shard key, or another place, through a copy that takes its name at the end.
pub(super) fn redo(boss: &Boss, ns: &str, k: &[u8], whole: bool, zones: &[Zone], places: &dyn Fn(&Key) -> Res<Vec<(Vec<u8>, Vec<u8>, String)>>) -> Res<()> {
    let r = boss.route(ns)?;
    let donors: Vec<String> = r.table.as_ref().map_or_else(|| vec![r.seat().to_string()], |t| t.owners().iter().map(|s| s.to_string()).collect());
    let key = Key::parse(k);
    let op = boss.begin(ns, donors.clone())?;
    let had = listed(boss, &donors[0], ns)?.unwrap_or(EMPTY.to_vec());
    let db = ns.split('.').next().unwrap();
    let uuid = binary(4, &new_uuid());
    let into = format!("{db}.system.resharding.{}", hex(&uuid[5..]));
    let parts = places(&key)?;
    // whatever they were made from: chunks that overlap or leave a gap would be of no use to anybody, and nothing could be done about it
    let whole_line = parts.first().is_some_and(|p| key.bound(&p.0) == key.bound(&key.end(false))) && parts.last().is_some_and(|p| key.bound(&p.1) == key.bound(&key.end(true)));
    if !whole_line || parts.windows(2).any(|w| key.bound(&w[0].1) != key.bound(&w[1].0)) || parts.iter().any(|p| key.bound(&p.0) >= key.bound(&p.1)) {
        return bad(format!("the chunks for {ns} would overlap or leave gaps: see whether its zones have ranges that do, in config.tags"));
    }
    let mut to: Vec<&str> = parts.iter().map(|p| &p.2[..]).collect();
    to.sort_unstable();
    to.dedup();
    // whatever becomes of this, the copy does not stay
    let id = format!("{}/copy", op.id);
    let undo = decision(&id, "drop", &into, "", &uuid, &to.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &[], "");
    boss.write(&set("ddl", &with_id(&id), &undo))?;
    let work = || -> Res<()> {
        let mut all = vec![];
        for s in &to {
            let mine: Vec<(&[u8], &[u8])> = parts.iter().filter(|p| p.2 == **s).map(|p| (&p.0[..], &p.1[..])).collect();
            for d in &donors {
                all.push(Fetch { ns: ns.into(), into: Some(into.clone()), from: d.clone(), to: s.to_string(), uuid: uuid.clone(), range: range(k, &mine, true) });
            }
        }
        op.fetch(&all, false)
    };
    if let Err(e) = work() {
        drop(op);
        crate::base::waits::pause(Duration::from_millis(100));
        let _ = carry_out(boss, &undo);
        return Err(e);
    }
    op.still()?;
    let mut w = vec![];
    if let Some(t) = &r.table {
        w.extend(forget(t, ns));
    }
    let home = r.home.as_ref().map_or("", |h| &h.primary);
    if !(whole && parts[0].2 == home) {
        w.push(set("collections", &with_id(ns), &collection(boss.srv, ns, &uuid, k, false, whole, opt_doc(opt_doc(&had, "options"), "collation"))));
        w.extend(parts.iter().enumerate().map(|(i, p)| put_chunk(&chunk(boss.srv, &uuid, &p.0, &p.1, &p.2, (1, i as u64)))));
        w.extend(zones.iter().map(|z| {
            let id = new_oid();
            set("tags", &doc(|o| o.raw(OID, b"_id", &id)), &zone_doc(&id, ns, z))
        }));
    }
    // (somebody who took over for a while may have removed the copy already)
    w.push(unset("ddl", &with_id(&id)).must(1));
    let d = decision(&op.id, "name", ns, &into, &uuid, &all_shards(boss)?, &[ns], "");
    decide(op, boss, w, d)
}
/// How many chunks resharding may be told to begin with.
pub(super) const MOST_CHUNKS: i64 = 10_000;
pub(super) fn reshard(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    cx.fields(&[("key", "o!"), ("numInitialChunks", "n"), ("unique", "b"), ("collation", "o"), ("zones", "a"), ("shardDistribution", "a")])?;
    check_collation(cx)?;
    let k = opt_doc(cx.body, "key");
    check_key(k)?;
    // the index made for the new key is not unique, so neither may the key be
    if opt_bool(cx.body, "unique", false) {
        return bad("The unique field must be false");
    }
    if get(cx.body, b"presetReshardedChunks").is_some() {
        return err(NOT_IMPLEMENTED, "reshardCollection does not support presetReshardedChunks");
    }
    let chunks = match get(cx.body, b"numInitialChunks").filter(|e| !e.is_nullish()) {
        None => None,
        Some(e) => match e.as_i64() {
            Some(n) if (1..=MOST_CHUNKS).contains(&n) => Some(n as usize),
            _ => return bad(format!("numInitialChunks must be a whole number from 1 to {MOST_CHUNKS}, not {}", json(&e))),
        },
    };
    let boss = Boss::new(cx.srv)?;
    let _locks = (Hold::share(cx.srv, ns)?, Hold::new(cx.srv, ns)?);
    let t = boss.sharded(ns)?;
    let (key, same, again) = (Key::parse(k), t.key.doc == k, opt_bool(cx.body, "forceRedistribution", false));
    let had = boss.rows("tags", &doc(|o| o.str("ns", ns)))?;
    let zones = match get(cx.body, b"zones").filter(|z| z.t == ARRAY) {
        Some(z) => new_zones(&boss, &key, &z)?,
        // with the same key they still fit, else somebody has to say what becomes of them
        None if same && again => had.iter().map(|d| (opt_doc(d, "min").to_vec(), opt_doc(d, "max").to_vec(), opt_str(d, "tag").unwrap_or("").to_string())).collect(),
        None if !had.is_empty() => return bad("Must specify value for zones field"),
        None => vec![],
    };
    if same && !again {
        return Ok(());
    }
    let mut shards = usable(&boss)?;
    let fixed = match get(cx.body, b"shardDistribution").filter(|d| d.t == ARRAY) {
        Some(d) => distribution(&key, &d, &mut shards)?,
        None => None,
    };
    if shards.is_empty() {
        return err(ILLEGAL_OPERATION, "there is no shard to put the collection on: all of them are draining");
    }
    let seat = t.owners()[0].to_string();
    let ix = indexes(&boss, &seat, ns)?;
    check_unique(ns, &ix, k)?;
    let name = index_name(k);
    // it needs one, as in MongoDB, which makes it itself. Not every shard has to have what the first one has, if an earlier try was cut short
    let mut lack = vec![];
    for s in t.owners() {
        if !indexes(&boss, s, ns)?.iter().any(|i| serves(i, k)) {
            lack.push(s);
        }
    }
    if !lack.is_empty() {
        for s in &lack {
            boss.ask(
                s,
                &doc(|o| {
                    o.str("createIndexes", ns.split_once('.').unwrap().1);
                    let a = o.begin_el(ARRAY, b"indexes");
                    let x = o.begin_el(DOC, b"0");
                    o.doc("key", k);
                    o.str("name", &name);
                    o.doc("collation", &doc(|o| o.str("locale", "simple"))); // whatever the collection has
                    o.end(x);
                    o.end(a);
                    // (should this come late, it makes no collection that nobody knows of)
                    o.bool("_there", true);
                    put_majority(o);
                    o.str("$db", ns.split('.').next().unwrap());
                }),
                LONG,
            )?;
        }
    }
    let owners: Vec<String> = t.owners().iter().map(|s| s.to_string()).collect();
    let done = redo(&boss, ns, k, false, &zones, &|key| {
        if let Some(f) = &fixed {
            return Ok(f.clone());
        }
        let n = chunks.unwrap_or(shards.len());
        let parts = if key.hashed() && key.fields[0].1 { hashed_parts(key, n) } else { sampled(&boss, ns, &owners, key, n)? };
        let c = parts.len();
        if zones.is_empty() {
            return Ok(parts.into_iter().enumerate().map(|(i, (a, b))| (a, b, shards[i * shards.len() / c].0.clone())).collect());
        }
        // what lies in and between the zones is cut at the same points
        let (mut zones, at) = (zones.clone(), &parts[1..]);
        let mut all = vec![];
        for (min, max, z) in between(key, &mut zones) {
            let (mut min, hi) = (min, key.bound(&max));
            for (b, _) in at {
                if key.bound(b) > key.bound(&min) && key.bound(b) < hi {
                    all.push((std::mem::replace(&mut min, b.clone()), b.clone(), z));
                }
            }
            all.push((min, max, z));
        }
        Ok(seated(all, &zones, &shards))
    });
    // (it may have failed after it was decided)
    if !lack.is_empty() && done.is_err() && boss.route(ns).is_ok_and(|r| r.table.is_some_and(|now| now.uuid == t.uuid)) {
        // nothing has changed, so the index that was made for this goes too
        for s in lack {
            let d = doc(|o| {
                o.str("dropIndexes", ns.split_once('.').unwrap().1);
                o.str("index", &name);
                put_majority(o);
                o.str("$db", ns.split('.').next().unwrap());
            });
            let _ = boss.ask(s, &d, LONG);
        }
    }
    done
}
/// The zones that a reshardCollection gives a collection.
fn new_zones(boss: &Boss, key: &Key, all: &El) -> Res<Vec<Zone>> {
    let shown = |d: &[u8]| json(&El { t: DOC, key: b"", v: d });
    let known = usable(boss)?;
    let mut out: Vec<Zone> = vec![];
    for z in all.items() {
        for k in ["min", "max", "zone"] {
            if get(z.v, k.as_bytes()).is_none() {
                return err(IDL_FAILED_TO_PARSE, format!("BSON field 'reshardCollection.zones.{k}' is missing but a required field"));
            }
        }
        let (min, max, zone) = (opt_doc(z.v, "min"), opt_doc(z.v, "max"), opt_str(z.v, "zone").unwrap_or(""));
        if key.bound(min) >= key.bound(max) {
            return bad(format!("min: {} should be less than max: {}", shown(min), shown(max)));
        }
        let full = |d: &[u8]| {
            let f = filled(key, d);
            if iter(&f).map(|e| e.key).eq(iter(&key.doc).map(|e| e.key)) { Ok(f) } else { err(16634, format!("field names of bound {} do not match those of keyPattern {}", shown(d), shown(&key.doc))) }
        };
        let (min, max) = (full(min)?, full(max)?);
        if !known.iter().any(|s| s.1.iter().any(|t| t == zone)) {
            return err(ZONE_NOT_FOUND, format!("zone {zone} does not exist"));
        }
        out.push((min, max, zone.to_string()));
    }
    out.sort_by_key(|z| key.bound(&z.0));
    if out.windows(2).any(|w| key.bound(&w[0].1) > key.bound(&w[1].0)) {
        return bad("Zone ranges must not overlap");
    }
    Ok(out)
}
/// Which shards a reshardCollection is to use, or what each of them is to have.
type Parts = Vec<(Vec<u8>, Vec<u8>, String)>;
fn distribution(key: &Key, all: &El, shards: &mut Vec<(String, Vec<String>)>) -> Res<Option<Parts>> {
    let no = |m: &str| err(INVALID_OPTIONS, m);
    let v: Vec<(&str, Option<&[u8]>, Option<&[u8]>)> = all
        .items()
        .map(|d| {
            let bound = |k: &[u8]| get(d.v, k).filter(|e| e.t == DOC).map(|e| e.v);
            (opt_str(d.v, "shard").unwrap_or(""), bound(b"min"), bound(b"max"))
        })
        .collect();
    let Some(first) = v.first() else { return no("ShardDistribution should not be empty if provided") };
    if v.iter().any(|x| x.1.is_some() != x.2.is_some()) {
        return no("ShardKeyRange should have a pair of min/max or none of them");
    }
    if v.iter().any(|x| x.1.is_some() != first.1.is_some()) {
        return no("All ShardKeyRanges should have the same min/max pattern");
    }
    let out: Option<Parts> = v.iter().map(|x| Some((x.1?.to_vec(), x.2?.to_vec(), x.0.to_string()))).collect();
    if let Some(p) = &out {
        if key.bound(&p[0].0) != key.bound(&key.end(false)) {
            return no("ShardKeyRange must start at global min for the new shard key");
        }
        if p.windows(2).any(|w| key.bound(&w[0].1) != key.bound(&w[1].0)) {
            return no("ShardKeyRanges must be continuous");
        }
        if key.bound(&p[p.len() - 1].1) != key.bound(&key.end(true)) {
            return no("ShardKeyRange must end at global max for the new shard key");
        }
        if p.iter().any(|p| key.bound(&p.0) >= key.bound(&p.1)) {
            return no("ShardKeyRanges must be continuous");
        }
    } else if (1..v.len()).any(|i| v[..i].iter().any(|x| x.0 == v[i].0)) {
        return no("Non-explicit shardDistribution should have unique shardIds");
    }
    if let Some(x) = v.iter().find(|x| !shards.iter().any(|s| s.0 == x.0)) {
        return err(SHARD_NOT_FOUND, format!("Shard {} not found", x.0));
    }
    shards.retain(|s| v.iter().any(|x| x.0 == s.0));
    Ok(out)
}
/// Ranges with about as many documents each.
pub(super) fn sampled(boss: &Boss, ns: &str, owners: &[String], key: &Key, n: usize) -> Res<Vec<(Vec<u8>, Vec<u8>)>> {
    let (db, coll) = ns.split_once('.').unwrap();
    let mut seen = vec![];
    for s in owners {
        let d = boss.ask(
            s,
            &doc(|o| {
                o.str("aggregate", coll);
                let p = o.begin_el(ARRAY, b"pipeline");
                let x = o.begin_el(DOC, b"0");
                o.doc("$sample", &doc(|o| o.i64("size", (n * 100).min(20_000) as i64)));
                o.end(x);
                let x = o.begin_el(DOC, b"1");
                let y = o.begin_el(DOC, b"$project");
                key.fields.iter().for_each(|(p, _)| o.i32(&p.s, 1));
                o.end(y);
                o.end(x);
                o.end(p);
                o.doc("cursor", &doc(|o| o.i32("batchSize", 100_000)));
                o.str("$db", db);
            }),
            LONG,
        )?;
        for d in mesh::batch(&d) {
            seen.push(key.bound_of(d)?);
        }
    }
    seen.sort_by_key(|b| key.bound(b));
    let mut at: Vec<Vec<u8>> = (1..n).filter_map(|i| seen.get(i * seen.len() / n).cloned()).collect();
    at.dedup();
    at.retain(|b| ![false, true].iter().any(|max| key.bound(b) == key.bound(&key.end(*max))));
    let mut min = key.end(false);
    let mut out: Vec<_> = at.into_iter().map(|b| (std::mem::replace(&mut min, b.clone()), b)).collect();
    out.push((min, key.end(true)));
    Ok(out)
}
pub(super) fn whole(cx: &mut Cx, to: Option<&str>, sharded: bool) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _locks = (Hold::share(cx.srv, ns)?, Hold::new(cx.srv, ns)?);
    let r = boss.route(ns)?;
    let Some(home) = &r.home else { return err(NS_NOT_FOUND, format!("Database {} not found", ns.split('.').next().unwrap())) };
    if sharded != r.sharded().is_some() {
        return if sharded { err(NAMESPACE_NOT_SHARDED, format!("Namespace must be sharded to perform an unshardCollection command: {ns}")) } else { err(INVALID_OPTIONS, format!("{ns} is sharded: use unshardCollection or moveRange")) };
    }
    let to = to.unwrap_or(&home.primary).to_string();
    may_take(&boss, &to)?;
    match listed(&boss, r.seat(), ns)? {
        None => return err(NS_NOT_FOUND, format!("Collection {ns} does not exist")),
        Some(d) if opt_str(&d, "type") != Some("collection") => return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("{ns} is not a collection of documents that can be moved")),
        _ => {}
    }
    if !sharded && r.seat() == to {
        return Ok(());
    }
    redo(&boss, ns, &doc(|o| o.i32("_id", 1)), true, &[], &|key| Ok(vec![(key.end(false), key.end(true), to.clone())]))
}
pub(super) fn unshard(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let to = opt_str(cx.body, "toShard").map(str::to_string);
    whole(cx, to.as_deref(), true)
}
pub(super) fn move_collection(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(to) = opt_str(cx.body, "toShard").map(str::to_string) else { return err(IDL_FAILED_TO_PARSE, "BSON field 'moveCollection.toShard' is missing but a required field") };
    whole(cx, Some(&to), false)
}
