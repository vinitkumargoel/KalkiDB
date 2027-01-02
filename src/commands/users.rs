//! Users and roles: the commands that make, change and list them, and the system collections they show up in.
use crate::commands::table::{AtRouter, Command, Handler, Need, OnSecondary, row, PEOPLE, SECRET, WRITES};
use crate::commands::cmd::{Cx, Server};
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::commands::first;
use crate::storage::people::{Role, User};
use crate::storage::store::Catalog;
use crate::storage::txn;
use crate::types::bson::new_uuid;
use std::collections::HashMap;
use std::sync::Mutex;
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
    let old = (cat.users.clone(), cat.roles.clone());
    let list = |users: &[User], roles: &[Role]| (users.iter().map(User::entry).collect::<Vec<_>>(), roles.iter().map(Role::entry).collect::<Vec<_>>());
    // a role granted to someone who has it already is nothing to write down
    let r = f(&mut cat);
    // only the command for it changes the second step: a user that another command has written anew keeps it
    if cx.name != "twoStep" {
        cat.users.iter_mut().filter(|u| u.two_step.is_empty()).for_each(|u| if let Some(o) = old.0.iter().find(|o| (&o.db, &o.name) == (&u.db, &u.name)) { u.two_step = o.two_step.clone() });
    }
    if !cx.sess.makes_keys {
        // (whichever command it was)
        cat.users.iter_mut().filter(|u| u.settings_field().is_some()).for_each(|u| u.keep_settings(old.0.iter().find(|o| (&o.db, &o.name) == (&u.db, &u.name))));
    }
    let r = r.and_then(|_| own_ids(&old.0, &mut cat.users)).and_then(|_| if cx.srv.db.up_to_date() && list(&cat.users, &cat.roles) == list(&old.0, &old.1) { Ok(()) } else { cx.srv.db.save(&cat) });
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
/// Whoever is dropped takes their cursors and open transactions along: the next user of that name is somebody else. The caller must not
/// have the catalog locked.
pub fn gone(srv: &Server, old: &[User], now: &[User]) {
    let left: Vec<&User> = old.iter().filter(|u| !now.iter().any(|n| n.id == u.id)).collect();
    if !left.is_empty() {
        srv.cursors.lock().unwrap().retain(|_, c| !c.is_of(|id| left.iter().any(|u| u.id == *id)));
        let keys: Vec<Vec<u8>> = left.iter().map(|u| txn::user(&u.name, &u.db)).collect();
        srv.db.sessions.kill(&srv.db, Some(&|k| keys.iter().any(|u| k[16..] == u[..])));
        if part() == Part::Router {
            srv.cluster().txns.end_of(srv.cluster(), &keys);
        }
    }
}
/// Users get their ids here and nowhere else, whatever a record says that a client has sent: a connection is known by the id of its user,
/// so whoever could choose one would be somebody else. A user that keeps its name stays the one that is signed in, and none gets the
/// name that the servers of a cluster go by.
fn own_ids(old: &[User], users: &mut [User]) -> Res<()> {
    if users.iter().any(|u| (&u.name[..], &u.db[..]) == crate::storage::txn::MEMBER) {
        return bad("no user can be called __system in the database local: that is how the servers of a cluster sign in");
    }
    let had: HashMap<(&str, &str), [u8; 16]> = old.iter().map(|u| ((&u.db[..], &u.name[..]), u.id)).collect();
    for u in users {
        u.id = had.get(&(&u.db[..], &u.name[..])).copied().unwrap_or_else(new_uuid);
    }
    Ok(())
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
