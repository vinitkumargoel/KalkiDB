//! Users and roles: the commands that make, change and list them, and the system collections they show up in.
use crate::commands::table::{AtRouter, Command, Handler, Need, OnSecondary, row, PEOPLE, SECRET, WRITES};
use crate::commands::cmd::{Cx, Server};
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::commands::first;
use crate::storage::people::{Listed, Role, User};
use crate::storage::store::Catalog;
use crate::storage::txn;
use crate::types::bson::new_uuid;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering::*;

mod listing;
mod role;
mod said;
mod system;
mod two_step;
mod user;
mod views;
pub use listing::listed;
pub use said::flag;
pub use system::{SYSTEM, stages, system, system_index, system_names, write};
pub use two_step::{may_follow, note_step, put_steps, used_steps};
pub use user::may;
pub use views::{may_create, may_show, views};
use listing::{roles_info, users_info};
use role::{create_role, drop_role, drop_roles, role_parts, update_role};
use system::merge;
use user::{create_user, drop_user, drop_users, update_user, user_roles};

fn no_such<T>(name: &str, db: &str) -> Res<T> {
    err(USER_NOT_FOUND, format!("User {name}@{db} not found"))
}

/// A user or a role: its name and its database.
type Name = (String, String);

/// A command that changes users or roles, which the config servers of a cluster keep.
const fn change(name: &'static str, run: Handler, need: Need, options: &'static [&'static str]) -> Command {
    row(name, run, need).pooled().options(options).with(WRITES | PEOPLE).secondary(OnSecondary::Refuses).router(AtRouter::AsksConfig)
}
pub const COMMANDS: &[Command] = &[
    change("createUser", create_user, Need::None, &["pwd", "customData", "roles", "digestPassword", "mechanisms", "authenticationRestrictions"]).with(SECRET),
    change("updateUser", update_user, Need::Signed, &["pwd", "customData", "roles", "digestPassword", "mechanisms", "authenticationRestrictions"]).with(SECRET),
    change("dropUser", drop_user, Need::Db("dropUser"), &[]),
    change("dropAllUsersFromDatabase", drop_users, Need::Db("dropUser"), &[]),
    change("grantRolesToUser", user_roles, Need::Signed, &["roles"]),
    change("revokeRolesFromUser", user_roles, Need::Signed, &["roles"]),
    row("usersInfo", users_info, Need::Signed)
        .pooled()
        .options(&["filter", "showCredentials", "showCustomData", "showPrivileges", "showAuthenticationRestrictions"])
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksConfig),
    change("createRole", create_role, Need::Db("createRole"), &["privileges", "roles", "authenticationRestrictions"]),
    change("updateRole", update_role, Need::Signed, &["privileges", "roles", "authenticationRestrictions"]),
    change("dropRole", drop_role, Need::Db("dropRole"), &[]),
    change("dropAllRolesFromDatabase", drop_roles, Need::Db("dropRole"), &[]),
    change("grantPrivilegesToRole", role_parts, Need::Signed, &["privileges"]),
    change("revokePrivilegesFromRole", role_parts, Need::Signed, &["privileges"]),
    change("grantRolesToRole", role_parts, Need::Signed, &["roles"]),
    change("revokeRolesFromRole", role_parts, Need::Signed, &["roles"]),
    row("rolesInfo", roles_info, Need::Signed)
        .pooled()
        .options(&["showPrivileges", "showBuiltinRoles", "showAuthenticationRestrictions"])
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksConfig),
    change("twoStep", two_step::run, Need::Signed, &["off", "set", "used", "back"]).with(SECRET),
    row("invalidateUserCache", invalidate, Need::Cluster("invalidateUserCache")).options(&[]),
    row("_mergeAuthzCollections", merge, Need::Signed).pooled().options(&["tempUsersCollection", "tempRolesCollection", "db", "drop"]).with(WRITES | PEOPLE).secondary(OnSecondary::Refuses),
];

/// Held while users or roles change.
static TURN: Mutex<()> = Mutex::new(());
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&TURN, ());
}
/// Changes users or roles and stores that. All or nothing.
fn accounts(cx: &Cx, f: impl FnOnce(&mut Catalog) -> Res<()>) -> Res<()> {
    // one after the other, up to the end of what belongs to users that are dropped: nobody gets their name before that
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut cat = cx.srv.db.change_catalog();
    // (there can be very many: these are pointers, and whoever is not changed stays the same one in both lists)
    let old = (cat.users.clone(), cat.roles.clone());
    let same = |cat: &Catalog| same(&cat.users, &old.0) && same(&cat.roles, &old.1);
    let r = f(&mut cat).and_then(|_| settle(cx, &old.0, &mut cat.users)).and_then(|_| {
        keep_same(&old.1, &mut cat.roles);
        // a role granted to someone who has it already is nothing to write down
        if cx.srv.db.up_to_date() && same(&cat) {
            return Ok(());
        }
        fits((&old.0, &old.1), (&cat.users, &cat.roles))?;
        cx.srv.db.save(&cat)
    });
    if r.is_err() {
        (cat.users, cat.roles) = old.clone();
    }
    // looked at after the rollback: a first user that could not be stored must not end the localhost exception
    if !cat.users.is_empty() {
        cx.srv.settled.store(true, Relaxed);
    }
    if r.is_ok() {
        // without the catalog: ending a transaction locks its collections
        let now = cat.users.clone();
        std::mem::drop(cat);
        gone(cx.srv, &old.0, &now);
    }
    r
}
fn same<T>(a: &[Arc<T>], b: &[Arc<T>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(a, b))
}
/// Those of a list that are not in the old one, each with the one that had its name: their places in both.
fn changed<T: Listed>(old: &[Arc<T>], now: &[Arc<T>]) -> Vec<(usize, Option<usize>)> {
    let had: HashSet<*const T> = old.iter().map(Arc::as_ptr).collect();
    let new: Vec<usize> = (0..now.len()).filter(|&i| !had.contains(&Arc::as_ptr(&now[i]))).collect();
    let names: HashSet<(&str, &str)> = new.iter().map(|&i| now[i].key()).collect();
    let was: HashMap<(&str, &str), usize> = old.iter().enumerate().filter(|_| !names.is_empty()).map(|(i, x)| (x.key(), i)).filter(|(k, _)| names.contains(k)).collect();
    new.iter().map(|&i| (i, was.get(&now[i].key()).copied())).collect()
}
/// Puts back those that have been written anew and say what they did.
fn keep_same<T: Listed>(old: &[Arc<T>], now: &mut [Arc<T>]) {
    for (i, was) in changed(old, now) {
        if let Some(o) = was.map(|w| &old[w]).filter(|o| o.bytes() == now[i].bytes()) {
            now[i] = o.clone();
        }
    }
}
/// What holds for every user that a command has written, whichever it was.
fn settle(cx: &Cx, old: &[Arc<User>], now: &mut [Arc<User>]) -> Res<()> {
    for (i, was) in changed(old, now) {
        let (u, o) = (Arc::make_mut(&mut now[i]), was.map(|w| &old[w]));
        if u.key() == (txn::MEMBER.1, txn::MEMBER.0) {
            return bad("no user can be called __system in the database local: that is how the servers of a cluster sign in");
        }
        // only the command for it changes the second step: a user that another command has written anew keeps it
        if cx.name != "twoStep"
            && u.two_step.is_empty()
            && let Some(o) = o
        {
            u.two_step = o.two_step.clone();
        }
        if !cx.sess.makes_keys {
            u.keep_settings(o.map(|o| &**o));
        }
        // Users get their ids here and nowhere else, whatever a record says that a client has sent: a connection is known by the id of its
        // user, so whoever could choose one would be somebody else. A user that keeps its name stays the one that is signed in.
        u.id = o.map_or_else(new_uuid, |o| o.id);
    }
    let new = changed(old, now);
    let mut names = HashSet::new();
    for u in now.iter().filter(|_| !new.is_empty()) {
        if !names.insert(u.key()) {
            return err(DUP, format!("there can't be two users {}@{}", u.name, u.db));
        }
    }
    drop(names);
    keep_same(old, now);
    Ok(())
}
/// What the users and roles of one database may take. Whoever has the rights for one database could fill up what all share otherwise, and every
/// change makes the others wait for as long as the list takes to write.
const MOST_OF_ONE: usize = 32 << 20;
/// What all of them may take: they are in one file, which a new member gets in one piece.
const MOST_OF_ALL: usize = 1 << 30;
type People<'a> = (&'a [Arc<User>], &'a [Arc<Role>]);
/// Refuses a change that lets them grow further than that. Any other is fine, also when there are too many already.
fn fits(old: People, now: People) -> Res<()> {
    fn grown<'a, T: Listed>(old: &'a [Arc<T>], now: &'a [Arc<T>], dbs: &mut HashSet<&'a str>) {
        let more = changed(old, now).into_iter().filter(|(i, was)| was.is_none_or(|w| now[*i].size() > old[w].size()));
        dbs.extend(more.map(|(i, _)| now[i].key().0));
    }
    let mut dbs = HashSet::new();
    grown(old.0, now.0, &mut dbs);
    grown(old.1, now.1, &mut dbs);
    if dbs.is_empty() {
        return Ok(());
    }
    let size = |p: People, db: Option<&str>| {
        let here = |x: &str| db.is_none_or(|db| db == x);
        p.0.iter().filter(|u| here(&u.db)).map(|u| u.size()).sum::<usize>() + p.1.iter().filter(|r| here(&r.db)).map(|r| r.size()).sum::<usize>()
    };
    let too_much = |db, most| {
        let n = size(now, db);
        (n > most && n > size(old, db)).then_some(n >> 20)
    };
    // (only those who look after the whole server make users in these)
    for db in dbs.into_iter().filter(|d| !matches!(*d, "admin" | "$external")) {
        if let Some(n) = too_much(Some(db), MOST_OF_ONE) {
            return err(BSON_OBJECT_TOO_LARGE, format!("the users and roles of the database {db} would take {n} MB, and may take {} MB. Drop some, or keep less in their customData", MOST_OF_ONE >> 20));
        }
    }
    if let Some(n) = too_much(None, MOST_OF_ALL) {
        return err(BSON_OBJECT_TOO_LARGE, format!("the users and roles of all databases would take {n} MB, and may take {} MB. Drop some, or keep less in their customData", MOST_OF_ALL >> 20));
    }
    Ok(())
}
/// Whoever is dropped takes their cursors and open transactions along: the next user of that name is somebody else. The caller must not
/// have the catalog locked.
pub fn gone(srv: &Server, old: &[Arc<User>], now: &[Arc<User>]) {
    if same(old, now) {
        return;
    }
    let there: HashSet<[u8; 16]> = now.iter().map(|u| u.id).collect();
    let left: Vec<&Arc<User>> = old.iter().filter(|u| !there.contains(&u.id)).collect();
    if !left.is_empty() {
        srv.cursors.lock().unwrap().retain(|_, c| !c.is_of(|id| left.iter().any(|u| u.id == *id)));
        let keys: Vec<Vec<u8>> = left.iter().map(|u| txn::user(&u.name, &u.db)).collect();
        srv.db.sessions.kill(&srv.db, Some(&|k| keys.iter().any(|u| k[16..] == u[..])));
        if part() == Part::Router {
            srv.cluster().txns.end_of(srv.cluster(), &keys);
        }
    }
}
/// Has the server no user yet, and is this someone at the machine itself? They may make the first one, but only where it belongs: the
/// users of a cluster are on its config servers, and a shard may get some of its own only before it is added. An arbiter never has any, and
/// neither does a member that is still copying the others.
pub fn nobody(cx: &Cx) -> bool {
    newcomer(cx) && cx.srv.repl.as_ref().is_none_or(|r| r.starts_out()) && !(part() == Part::Shard && cx.srv.cluster().config().is_ok())
}
/// The same for any member. They may at least see what the set says of itself, to find the member where the first user can be made.
pub fn newcomer(cx: &Cx) -> bool {
    if !(cx.srv.auth && !cx.srv.settled.load(Relaxed) && cx.sess.local && cx.sess.users.is_empty()) {
        return false;
    }
    let may = cx.sess.vouched || first::may_come();
    if !may {
        first::tell();
    }
    may
}
fn invalidate(_: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    Ok(()) // sessions look at the catalog's version, so nothing out of date is ever kept
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_database_keeps_to_its_share() {
        let user = |db: &str, name: &str, n: usize| Arc::new(User { db: db.into(), name: name.into(), id: [1; 16], sha1: None, sha256: None, roles: vec![], custom: vec![0; n], limits: vec![], late: false, two_step: vec![] });
        let (small, large) = (user("a", "x", 10), user("a", "y", MOST_OF_ONE));
        let ok = |old: &[Arc<User>], now: &[Arc<User>]| fits((old, &[]), (now, &[])).is_ok();
        assert!(ok(&[], &[small.clone(), user("b", "y", MOST_OF_ONE / 2)]) && !ok(&[], std::slice::from_ref(&large)));
        // others, and whoever looks after the server, are not held up by that
        let both = [small.clone(), large.clone()];
        assert!(ok(&both, &[small.clone(), large.clone(), user("b", "x", 10)]) && ok(&[], &[user("$external", "x", MOST_OF_ONE)]));
        // it can't grow any more, and everything else goes on
        assert!(!ok(&both, &[small.clone(), large.clone(), user("a", "z", 0)]) && !ok(&both, &[user("a", "x", 11), large.clone()]));
        assert!(ok(&both, &[user("a", "x", 10), large.clone()]) && ok(&both, &[user("a", "x", 9), large]) && ok(&both, &[small]));
    }
}
