//! Rights at a router. The shards take its commands as those of a member and ask no further, so everything is checked here,
//! with the users and roles that the config servers keep. Commands for the config servers themselves name the user instead.
use crate::commands::auth;
use crate::types::bson::*;
use crate::commands::cmd::{self, Cx, Server};
use crate::base::err::*;
use crate::storage::people::{Role, User};
use crate::types::bson::doc;
use crate::pipeline::stage::{self, At};
use crate::{commands::admin, commands::explain, commands::rights, sharding::router, commands::upkeep, commands::users};
use std::hash::Hasher;
use std::sync::atomic::{AtomicI64, Ordering::*};
use std::time::Duration;

/// Which version of the users and roles this router has.
static HAVE: AtomicI64 = AtomicI64::new(0);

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
/// Brings the router's users and roles up to date.
pub fn learn(srv: &Server) -> Res<()> {
    let ask = doc(|o| {
        o.i64("_users", HAVE.load(Acquire));
        router::put_common(o, "admin");
    });
    let d = srv.mesh.as_ref().unwrap().config()?.ask(&ask, Duration::from_secs(5))?;
    let (Some(u), Some(r)) = (get(&d, b"users"), get(&d, b"roles")) else { return Ok(()) };
    let odd = || Err { code: UNKNOWN_ERROR, msg: "the config servers have users or roles that this router does not understand".into(), extra: vec![] };
    let users: Vec<User> = u.items().map(|d| User::parse(d.v)).collect::<Option<_>>().ok_or_else(odd)?;
    let roles: Vec<Role> = r.items().map(|d| Role::parse(d.v)).collect::<Option<_>>().ok_or_else(odd)?;
    let mut cat = srv.db.change_catalog();
    srv.settled.store(!users.is_empty(), Release);
    (cat.users, cat.roles) = (users, roles);
    srv.db.version.fetch_add(1, Release);
    HAVE.store(opt_int(&d, "ver", 0), Release);
    Ok(())
}
/// Says to the config servers who asks for a command.
pub fn put_user(cx: &Cx, o: &mut Vec<u8>) {
    if !cx.srv.auth {
        return;
    }
    let d = o.begin_el(DOC, b"$as");
    let all = cx.sess.users.iter().map(|(u, db)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("user", u);
                o.str("db", db);
            }),
        )
    });
    o.raw(ARRAY, b"users", &V::array(all).b);
    o.bool("local", cx.sess.local);
    o.end(d);
}
/// At a config server: the command of a router counts as one of the user it names.
pub fn act_as(cx: &mut Cx) -> Res<()> {
    let Some(a) = get(cx.body, b"$as").filter(|a| a.t == DOC) else { return Ok(()) };
    let cat = cx.srv.db.catalog()?;
    let who: Vec<(&str, &str)> = get(a.v, b"users").iter().flat_map(|u| u.items()).map(|u| (opt_str(u.v, "user").unwrap_or(""), opt_str(u.v, "db").unwrap_or(""))).collect();
    let mine: Vec<&User> = cat.users.iter().filter(|u| who.contains(&(&u.name, &u.db))).collect();
    let s = &mut *cx.sess;
    s.acts = true;
    s.users = mine.iter().map(|u| (u.name.clone(), u.db.clone())).collect();
    s.ids = mine.iter().map(|u| u.id).collect();
    s.local = opt_bool(a.v, "local", false);
    let roles: Vec<_> = mine.iter().flat_map(|u| u.roles.iter().cloned()).collect();
    s.privs = rights::privileges(&cat, &roles);
    Ok(())
}
/// Checks what the command's own code would check at a server that has the data.
pub fn check(cx: &mut Cx) -> Res<()> {
    let b = cx.body;
    match cx.name {
        "saslStart" | "authenticate" => {
            cx.run.heavy()?;
            // when they cannot be reached, those known have to do
            let _ = learn(cx.srv);
        }
        "hello" | "isMaster" | "ismaster" if get(b, b"speculativeAuthenticate").is_some() => {
            cx.run.heavy()?;
            let _ = learn(cx.srv);
        }
        _ if !cx.srv.auth => {}
        "aggregate" => {
            let at = At { db: cx.db, coll: cx.arg.as_str() };
            let stages = stage::parse(&get(b, b"pipeline").unwrap_or(El::MISSING), &at)?;
            cmd::may_run(cx, &stages, &at)?;
        }
        "explain" => {
            if let Some(e) = get(b, b"explain").filter(|e| e.t == DOC) {
                let c = iter(e.v).next().unwrap_or(El::MISSING);
                let (name, coll) = (String::from_utf8_lossy(c.key).into_owned(), c.as_str().unwrap_or(""));
                explain::may(cx, cx.db, coll, &name, e.v)?;
                if name == "aggregate" {
                    let at = At { db: cx.db, coll: Some(coll) };
                    let stages = stage::parse(&get(e.v, b"pipeline").unwrap_or(El::MISSING), &at)?;
                    cmd::may_run(cx, &stages, &at)?;
                }
            }
        }
        "renameCollection" => admin::may_rename(cx)?,
        "create" => users::may_create(cx, cx.arg.as_str().unwrap_or(""))?,
        "collMod" => users::may_show(cx, cx.arg.as_str().unwrap_or(""))?,
        "cloneCollectionAsCapped" => upkeep::may_clone(cx)?,
        "update" => cmd::may_upsert(cx)?,
        "findAndModify" | "findandmodify" => cmd::may_modify(cx)?,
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
/// Does a set take this for one of its members' connections?
pub fn restore(cx: &mut Cx) {
    let s = &mut *cx.sess;
    if std::mem::take(&mut s.acts) {
        auth::be_member(s);
    }
}
