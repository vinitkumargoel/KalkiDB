//! Users and roles: the commands that make, change and list them, and the system collections they show up in.
use crate::commands::table::{AtRouter, Command, Handler, Need, OnSecondary, row, SECRET, WRITES};
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::params;
use crate::storage::people::{Role, User};
use crate::storage::store::Catalog;
use std::sync::atomic::Ordering::*;

mod listing;
mod role;
mod said;
mod system;
mod user;
mod views;
pub use listing::listed;
pub use said::flag;
pub use system::{SYSTEM, stages, system, system_index, system_names, write};
pub use user::may;
pub use views::{may_create, may_show, views};
use listing::{roles_info, users_info};
use role::{create_role, drop_role, drop_roles, role_parts, update_role};
use system::merge;
use user::{create_user, drop_user, drop_users, update_user, user_roles};

/// A user or a role: its name and its database.
type Name = (String, String);

/// A command that changes users or roles, which the config servers of a cluster keep.
const fn change(name: &'static str, run: Handler, need: Need, options: &'static [&'static str]) -> Command {
    row(name, run, need).pooled().options(options).with(WRITES).secondary(OnSecondary::Refuses).router(AtRouter::AsksConfig)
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
    row("invalidateUserCache", invalidate, Need::Cluster("invalidateUserCache")).options(&[]),
    row("_mergeAuthzCollections", merge, Need::Signed).pooled().options(&["tempUsersCollection", "tempRolesCollection", "db", "drop"]).with(WRITES).secondary(OnSecondary::Refuses),
];

/// Changes users or roles and stores that. All or nothing.
fn accounts(cx: &Cx, f: impl FnOnce(&mut Catalog) -> Res<()>) -> Res<()> {
    let mut cat = cx.srv.db.change_catalog();
    let old = (cat.users.clone(), cat.roles.clone());
    let list = |users: &[User], roles: &[Role]| (users.iter().map(User::entry).collect::<Vec<_>>(), roles.iter().map(Role::entry).collect::<Vec<_>>());
    // a role granted to someone who has it already is nothing to write down
    let r = f(&mut cat).and_then(|_| if cx.srv.db.up_to_date() && list(&cat.users, &cat.roles) == list(&old.0, &old.1) { Ok(()) } else { cx.srv.db.save(&cat) });
    if r.is_err() {
        (cat.users, cat.roles) = old;
    }
    // looked at after the rollback: a first user that could not be stored must not end the localhost exception
    if !cat.users.is_empty() {
        cx.srv.settled.store(true, Relaxed);
    }
    r
}
/// Has the server no user yet, and is this someone at the machine itself? They may make the first one.
pub fn nobody(cx: &Cx) -> bool {
    cx.srv.auth && !cx.srv.settled.load(Relaxed) && cx.sess.local && cx.sess.users.is_empty() && params::on("enableLocalhostAuthBypass")
}
fn invalidate(_: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    Ok(()) // sessions look at the catalog's version, so nothing out of date is ever kept
}
