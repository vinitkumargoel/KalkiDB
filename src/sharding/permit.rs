//! Rights at a router. The shards take its commands as those of a member and ask no further, so everything is checked here,
//! with the users and roles that the config servers keep. Commands for the config servers themselves name the user instead.
use crate::types::bson::*;
use crate::commands::cmd::{self, Cx, Server};
use crate::base::err::*;
use crate::storage::people::{BY_CERT, Role, User};
use crate::pipeline::parse::{self, At};
use crate::commands::rights::On;
use crate::commands::table::{AtRouter, Need};
use crate::commands::{admin, bulk, explain, first, upkeep, users};
use std::hash::Hasher;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// For a router: the users and roles, unless it has them.
pub fn users_of(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let cat = cx.srv.db.catalog()?;
    let users = V::array(cat.users.iter().map(|u| V::own(DOC, u.to_doc())));
    let roles = V::array(cat.roles.iter().map(|r| V::own(DOC, r.to_doc())));
    let mut h = std::hash::DefaultHasher::new();
    h.write(&users.b);
    h.write(&roles.b);
    let ver = h.finish() as i64 | 1;
    o.i64("ver", ver);
    if Some(ver) != cx.arg.as_i64() {
        o.raw(ARRAY, b"users", &users.b);
        o.raw(ARRAY, b"roles", &roles.b);
    }
    Ok(())
}
/// The same for a write, where it changes users and roles by writing to their collections: a config server takes none without it.
pub fn put_writer(cx: &Cx, ns: &str, o: &mut Vec<u8>) {
    if ns.starts_with("admin.system.") {
        put_user(cx, o);
    }
}
/// Brings the router's users and roles up to date.
pub fn learn(srv: &Server) -> Res<()> {
    let ask = doc(|o| {
        o.i64("_users", srv.cluster().rights.load(Acquire));
        srv.cluster().put_common(o, "admin");
    });
    let asked = Instant::now();
    let d = srv.cluster().config()?.ask(&ask, Duration::from_secs(5))?;
    let (Some(u), Some(r)) = (get(&d, b"users"), get(&d, b"roles")) else {
        *srv.cluster().rights_at.write().unwrap() = asked;
        return Ok(());
    };
    let odd = || Err { code: UNKNOWN_ERROR, msg: "the config servers have users or roles that this router does not understand".into(), extra: vec![] };
    let users: Vec<User> = u.items().map(|d| User::parse(d.v)).collect::<Option<_>>().ok_or_else(odd)?;
    let roles: Vec<Role> = r.items().map(|d| Role::parse(d.v)).collect::<Option<_>>().ok_or_else(odd)?;
    srv.settled.store(!users.is_empty(), Release);
    let old = srv.db.catalog()?.users.clone();
    srv.db.set_people(users, roles);
    let now = srv.db.catalog()?.users.clone();
    users::gone(srv, &old, &now);
    srv.cluster().rights.store(opt_int(&d, "ver", 0), Release);
    *srv.cluster().rights_at.write().unwrap() = asked;
    Ok(())
}
/// For so long a router goes by the users and roles that it knows while it can't reach the config servers. Who was dropped or lost a role since
/// must not go on for longer.
const OLDEST: Duration = Duration::from_secs(30);
/// Refuses to go by users and roles that are older than that, after another try.
pub fn fresh(cx: &mut Cx) -> Res<()> {
    let old = |srv: &Server| srv.cluster().rights_at.read().unwrap().elapsed() > OLDEST;
    if !old(cx.srv) {
        return Ok(());
    }
    cx.run.heavy()?;
    match learn(cx.srv) {
        Err(e) if old(cx.srv) => err(FAILED_TO_SATISFY_READ_PREFERENCE, format!("the config servers could not be reached for a while, so this router does not know whether the user still has its rights: {}", e.msg)),
        _ => Ok(()),
    }
}
/// The same when somebody signs in: the newest users, or for a while those that are known.
fn meet(cx: &mut Cx) -> Res<()> {
    cx.run.heavy()?;
    if learn(cx.srv).is_err() { fresh(cx) } else { Ok(()) }
}
/// Says to the config servers who asks for a command.
pub fn put_user(cx: &Cx, o: &mut Vec<u8>) {
    if !cx.srv.auth {
        return;
    }
    let d = o.begin_el(DOC, b"$as");
    let all = cx.sess.users.iter().enumerate().map(|(i, (u, db))| {
        V::own(
            DOC,
            doc(|o| {
                o.str("user", u);
                o.str("db", db);
                // (the name alone may be somebody else's by now)
                if let Some(id) = cx.sess.ids.get(i) {
                    o.bin("id", 4, id);
                }
                // nobody else knows what the certificate says, and this router has checked it
                if cx.sess.ids == [BY_CERT]
                    && let Some(c) = &cx.sess.cert
                {
                    let role = |r: &(String, String)| {
                        V::own(
                            DOC,
                            doc(|o| {
                                o.str("role", &r.0);
                                o.str("db", &r.1);
                            }),
                        )
                    };
                    o.raw(ARRAY, b"roles", &V::array(c.roles.iter().map(role)).b);
                }
            }),
        )
    });
    o.raw(ARRAY, b"users", &V::array(all).b);
    // Whether somebody at this machine may make the first user is found out here: the config servers see neither the connection nor what runs
    // beside this router.
    let may = cx.sess.local && first::may_come();
    if cx.sess.local && !may && cx.sess.users.is_empty() && !cx.srv.settled.load(Acquire) {
        first::tell();
    }
    o.bool("local", may);
    o.bool("looked", true);
    o.bool("makesKeys", cx.sess.makes_keys);
    o.end(d);
}
/// Checks what the command's own code would check at a server that has the data.
pub fn check(cx: &mut Cx) -> Res<()> {
    let b = cx.body;
    match cx.name {
        "saslStart" | "authenticate" => meet(cx)?,
        "hello" | "isMaster" if get(b, b"speculativeAuthenticate").is_some() => meet(cx)?,
        _ if !cx.srv.auth => {}
        "aggregate" => {
            let at = At { db: cx.db, coll: cx.arg.as_str() };
            let stages = parse::parse(&get(b, b"pipeline").unwrap_or(El::MISSING), &at)?;
            cmd::may_run(cx, &stages, &at)?;
        }
        "explain" => {
            if let Some(e) = get(b, b"explain").filter(|e| e.t == DOC) {
                let c = iter(e.v).next().unwrap_or(El::MISSING);
                let (name, coll) = (String::from_utf8_lossy(c.key).into_owned(), c.as_str().unwrap_or(""));
                if name == "bulkWrite" {
                    // its operation names a collection of its own, in any database
                    let (db, one) = bulk::to_explain(e.v)?;
                    let c = iter(&one).next().unwrap_or(El::MISSING);
                    return explain::may(cx, &db, c.as_str().unwrap_or(""), &String::from_utf8_lossy(c.key), &one);
                }
                explain::may(cx, cx.db, coll, &name, e.v)?;
                if name == "mapReduce" {
                    crate::commands::mapreduce::may_explain(cx, e.v)?;
                }
                if name == "aggregate" {
                    let at = At { db: cx.db, coll: Some(coll) };
                    let stages = parse::parse(&get(e.v, b"pipeline").unwrap_or(El::MISSING), &at)?;
                    cmd::may_run(cx, &stages, &at)?;
                }
            }
        }
        "dataSize" => {
            let ns = cx.arg.as_str().unwrap_or("");
            let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
            cx.need(On::Ns(db, coll), "find")?;
        }
        "renameCollection" => admin::may_rename(cx)?,
        "create" => users::may_create(cx, cx.arg.as_str().unwrap_or(""))?,
        "collMod" => users::may_show(cx, cx.arg.as_str().unwrap_or(""))?,
        "cloneCollectionAsCapped" => upkeep::may_clone(cx)?,
        "update" => cmd::may_upsert(cx)?,
        "findAndModify" => cmd::may_modify(cx)?,
        // these look into the rights here at the router
        "listCollections" | "listDatabases" | "mapReduce" | "commitTransaction" | "abortTransaction" => {}
        // Its own code asks for rights, but it runs at the shards, where everything is allowed. It needs a case above.
        _ if cx.command.at_router == AtRouter::AsksShards && cx.command.need() == Need::Signed => return err(UNAUTHORIZED, format!("not authorized to run {} through a router", cx.name)),
        _ => {}
    }
    Ok(())
}
/// Every so often, for as long as the router runs.
pub fn tend(srv: &Server) {
    if srv.auth {
        let _ = learn(srv);
    }
}
