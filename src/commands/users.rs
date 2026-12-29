//! Users and roles: the commands that make, change and list them, and the system collections they show up in.
use crate::commands::table::{AtRouter, Command, Handler, Need, OnSecondary, row, SECRET, WRITES};
use crate::commands::auth::{self, Mech};
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::language::expr;
use crate::commands::params;
use crate::language::project::Proj;
use crate::language::query;
use crate::commands::rights::{self, On};
use crate::storage::people::{self, Role, User};
use crate::storage::people::put_roles;
use crate::storage::store::Catalog;
use crate::language::update::Update;
use std::sync::atomic::Ordering::*;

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
// ---- what a command says ----

fn wrong<T>(cx: &Cx, field: &str, t: u8, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{}.{field}' is the wrong type '{}', expected type '{want}'", cx.name, type_name(t)))
}
fn field<'a>(cx: &Cx<'a>, name: &str, t: u8) -> Res<Option<El<'a>>> {
    match get(cx.body, name.as_bytes()).filter(|e| e.t != NULL) {
        Some(e) if e.t != t => wrong(cx, name, e.t, type_name(t)),
        e => Ok(e),
    }
}
fn missing<T>(cx: &Cx, name: &str) -> Res<T> {
    crate::base::err::missing(&format!("{}.{name}", cx.name))
}
fn named(cx: &Cx) -> Res<String> {
    match cx.arg.as_str() {
        Some("") if cx.name == "createRole" => bad("Role name must be non-empty"),
        Some("") if cx.name == "createUser" => bad("User document needs 'user' field to be non-empty"),
        Some(n) if n.contains('\0') => err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters"),
        Some(n) => Ok(n.into()),
        None if cx.arg.t == NULL => missing(cx, cx.name),
        None => wrong(cx, cx.name, cx.arg.t, "string"),
    }
}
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
/// Roles as commands name them: "read" or {role, db}.
fn role_names(e: &El, db: &str) -> Res<Vec<Name>> {
    let mut v = vec![];
    for r in e.items() {
        let x = match r.t {
            STR => (r.as_str().unwrap_or("").to_string(), db.to_string()),
            DOC => {
                let part = |k: &str| opt_str(r.v, k).map_or_else(|| bad(format!("RoleName must contain a field named: {k}")), |s| Ok(s.to_string()));
                (part("role")?, part("db")?)
            }
            _ => return bad("Role name must be either a document or string"),
        };
        if x.1.contains('.') {
            return err(INVALID_NAMESPACE, format!("'.' is an invalid character in a db name: {}", x.1));
        }
        if x.1.len() > 63 {
            return err(INVALID_NAMESPACE, format!("db name must be at most 63 characters, found: {}", x.1.len()));
        }
        if !v.contains(&x) {
            v.push(x);
        }
    }
    Ok(v)
}
/// The roles a command names. Handing them out or taking them away needs that right on the database of each.
fn roles_of(cx: &mut Cx, act: &str) -> Res<Option<Vec<Name>>> {
    let Some(r) = field(cx, "roles", ARRAY)? else { return Ok(None) };
    let list = role_names(&r, cx.db)?;
    if cx.name.starts_with("grantRolesTo") && list.iter().any(|r| r.1.contains('\0')) {
        return err(INVALID_NAMESPACE, "namespace cannot have embedded null characters");
    }
    may_give(cx, &list, act)?;
    Ok(Some(list))
}
/// To give or take a role needs the right to it on the role's own database.
fn may_give(cx: &mut Cx, list: &[Name], act: &str) -> Res<()> {
    // "" would ask for the right on every database, which is not what a missing name means
    list.iter().try_for_each(|(_, db)| cx.need(On::Db(if db.is_empty() { "admin" } else { db }), act))
}
fn known(cat: &Catalog, list: &[Name]) -> Res<()> {
    match list.iter().find(|r| !rights::role_exists(cat, r)) {
        Some(r) => err(ROLE_NOT_FOUND, format!("Could not find role: {}@{}", r.0, r.1)),
        None => Ok(()),
    }
}
fn limits(cx: &mut Cx) -> Res<Option<Vec<u8>>> {
    let Some(e) = get(cx.body, b"authenticationRestrictions").filter(|e| e.t != NULL) else { return Ok(None) };
    let l = people::limits(cx.name, &e)?;
    if cx.name == "createUser" {
        auth::ranges_valid(&l)?;
    }
    cx.need(On::Db(cx.db), "setAuthenticationRestriction")?;
    Ok(Some(l))
}
fn mechanisms(cx: &Cx) -> Res<Option<Vec<Mech>>> {
    let Some(m) = field(cx, "mechanisms", ARRAY)? else { return Ok(None) };
    let mut v = vec![];
    for x in m.items() {
        let Some(n) = x.as_str() else { return wrong(cx, &format!("mechanisms.{}", String::from_utf8_lossy(x.key)), x.t, "string") };
        v.push(Mech::of(n).map_or_else(|| bad(format!("Unknown auth mechanism '{n}'")), Ok)?);
    }
    if v.is_empty() { bad("mechanisms field must not be empty") } else { Ok(Some(v)) }
}
/// The new password's traces, one for each way to sign in.
fn password(cx: &Cx, user: &str, mechs: Option<&[Mech]>) -> Res<Option<Creds>> {
    let Some(p) = field(cx, "pwd", STR)? else { return Ok(None) };
    if cx.db == "$external" {
        return bad("Cannot set the password for users defined on the '$external' database");
    }
    let digested = !flag(cx, "digestPassword", true)?;
    let pw = p.as_str().unwrap_or("");
    let mut c = (None, None);
    for m in mechs.unwrap_or(&Mech::ALL) {
        match m {
            Mech::Sha1 => c.0 = Some(m.secrets(user, pw, digested)?),
            Mech::Sha256 if digested => return bad("Use of SCRAM-SHA-256 requires undigested passwords"),
            Mech::Sha256 => c.1 = Some(m.secrets(user, pw, false)?),
        }
    }
    Ok(Some(c))
}
type Creds = (Option<auth::Cred>, Option<auth::Cred>);

// ---- users ----

/// Has the server no user yet, and is this someone at the machine itself? They may make the first one.
pub fn nobody(cx: &Cx) -> bool {
    cx.srv.auth && !cx.srv.settled.load(Relaxed) && cx.sess.local && cx.sess.users.is_empty() && params::on("enableLocalhostAuthBypass")
}

fn create_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    // the first user may be made from this machine without signing in
    let first = nobody(cx) && matches!(cx.db, "admin" | "$external");
    if !first {
        cx.need(On::Db(cx.db), "createUser")?;
    }
    if cx.db == "$external" && cx.srv.tls.as_ref().is_some_and(|t| t.is_member(&name)) {
        return bad("Cannot create an x.509 user with a subjectname that would be recognized as an internal cluster member");
    }
    let Some(r) = field(cx, "roles", ARRAY)? else { return missing(cx, "roles") };
    let roles = if first { role_names(&r, cx.db)? } else { roles_of(cx, "grantRole")?.unwrap_or_default() };
    let limits = if first { get(cx.body, b"authenticationRestrictions").filter(|e| e.t != NULL).map(|e| people::limits(cx.name, &e).and_then(|l| auth::ranges_valid(&l).map(|_| l))).transpose()? } else { limits(cx)? };
    if cx.db == "local" {
        return bad("Cannot create users in the local database");
    }
    let custom = field(cx, "customData", DOC)?.map_or(vec![], |c| c.v.to_vec());
    let mechs = mechanisms(cx)?;
    let creds = password(cx, &name, mechs.as_deref())?;
    if creds.is_none() && cx.db != "$external" {
        return bad("Must provide a 'pwd' field for all user documents, except those with '$external' as the user's source db");
    }
    let (sha1, sha256) = creds.unwrap_or_default();
    accounts(cx, |cat| {
        if first && cx.srv.settled.load(Relaxed) {
            return err(UNAUTHORIZED, "Command createUser requires authentication"); // someone else was first
        }
        known(cat, &roles)?;
        if cat.users.iter().any(|u| u.db == cx.db && u.name == name) {
            return err(51003, format!("User \"{name}@{}\" already exists", cx.db));
        }
        cat.users.push(User { id: new_uuid(), db: cx.db.into(), name, sha1, sha256, roles, custom, limits: limits.unwrap_or_default(), late: false });
        Ok(())
    })
}
fn no_user<T>(name: &str, db: &str) -> Res<T> {
    err(USER_NOT_FOUND, format!("User {name}@{db} not found"))
}
/// Checks the rights for updateUser. Gives the new roles.
fn may_update(cx: &mut Cx, name: &str) -> Res<Option<Vec<Name>>> {
    let has = |k: &str| get(cx.body, k.as_bytes()).is_some_and(|e| e.t != NULL);
    let (pwd, custom, new_roles) = (has("pwd") || has("mechanisms"), has("customData"), has("roles"));
    let own = cx.sess.users.iter().any(|u| u.0 == name && u.1 == cx.db);
    if pwd && !(own && cx.may(&On::Db(cx.db), "changeOwnPassword")) {
        cx.need(On::Db(cx.db), "changePassword")?;
    }
    if new_roles {
        cx.need(On::Db(""), "revokeRole")?; // a new list takes away whatever it leaves out
    }
    let roles = roles_of(cx, "grantRole")?;
    if custom && !(own && cx.may(&On::Db(cx.db), "changeOwnCustomData")) {
        cx.need(On::Db(cx.db), "changeCustomData")?;
    }
    Ok(roles)
}
/// Checks the rights that a command about users looks into by itself, for a member that will not run it.
pub fn may(cx: &mut Cx) -> Res<()> {
    match cx.name {
        "updateUser" => {
            let name = named(cx)?;
            may_update(cx, &name).map(|_| ())
        }
        // (who may still make the first user is told that this is not the primary)
        "grantRolesToUser" | "revokeRolesFromUser" if !nobody(cx) => roles_of(cx, if cx.name.starts_with("grant") { "grantRole" } else { "revokeRole" }).map(|_| ()),
        "usersInfo" => {
            let who = Who::of(cx)?;
            may_see(cx, &who, false)
        }
        _ => Ok(()),
    }
}
fn may_see(cx: &mut Cx, who: &Who, more: bool) -> Res<()> {
    match who {
        Who::All(Some(db)) => cx.need(On::Db(db), "viewUser")?,
        Who::All(None) => cx.need(On::Cluster, "viewUser")?,
        Who::These(list) => {
            for n in list {
                if more || !cx.sess.users.contains(n) {
                    cx.need(On::Db(&n.1), "viewUser")?;
                }
            }
        }
    }
    Ok(())
}
fn update_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    let has = |k: &str| get(cx.body, k.as_bytes()).is_some_and(|e| e.t != NULL);
    if !["pwd", "customData", "roles", "mechanisms", "authenticationRestrictions"].iter().any(|k| has(k)) {
        return bad("Must specify at least one field to update in updateUser");
    }
    let roles = may_update(cx, &name)?;
    let limits = limits(cx)?;
    let custom = field(cx, "customData", DOC)?;
    let mechs = mechanisms(cx)?;
    let creds = password(cx, &name, mechs.as_deref())?;
    accounts(cx, |cat| {
        known(cat, roles.as_deref().unwrap_or_default())?;
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name) else { return no_user(&name, cx.db) };
        match (creds, mechs) {
            (Some(c), _) => (u.sha1, u.sha256) = c,
            (None, Some(m)) => {
                if m.iter().any(|m| u.cred(*m).is_none()) {
                    return bad("mechanisms field must be a subset of previously set mechanisms");
                }
                u.sha1.take_if(|_| !m.contains(&Mech::Sha1));
                u.sha256.take_if(|_| !m.contains(&Mech::Sha256));
            }
            _ => {}
        }
        if let Some(r) = roles {
            u.roles = r;
        }
        if let Some(d) = custom {
            u.custom = d.v.to_vec();
        }
        if let Some(l) = limits {
            u.late = u.limits.is_empty() || u.late;
            u.limits = l;
        }
        Ok(())
    })
}
fn drop_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    accounts(cx, |cat| {
        let Some(i) = cat.users.iter().position(|u| u.db == cx.db && u.name == name) else { return err(USER_NOT_FOUND, format!("User '{name}@{}' not found", cx.db)) };
        cat.users.remove(i);
        Ok(())
    })
}
fn drop_users(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut n = 0;
    accounts(cx, |cat| {
        n = cat.users.len();
        cat.users.retain(|u| u.db != cx.db);
        n -= cat.users.len();
        Ok(())
    })?;
    o.int("n", n as i64);
    Ok(())
}
fn user_roles(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    let add = cx.name.starts_with("grant");
    let Some(list) = roles_of(cx, if add { "grantRole" } else { "revokeRole" })? else { return missing(cx, "roles") };
    if list.is_empty() {
        return bad(format!("{} command requires a non-empty \"roles\" array", cx.name));
    }
    accounts(cx, |cat| {
        if !cat.users.iter().any(|u| u.db == cx.db && u.name == name) {
            return err(USER_NOT_FOUND, format!("Could not find user \"{name}\" for db \"{}\"", cx.db));
        }
        known(cat, &list)?;
        let u = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name).unwrap();
        change_roles(&mut u.roles, list, add);
        Ok(())
    })
}
fn change_roles(have: &mut Vec<Name>, list: Vec<Name>, add: bool) {
    if add {
        for r in list {
            if !have.contains(&r) {
                have.push(r);
            }
        }
    } else {
        have.retain(|r| !list.contains(r));
    }
}
fn invalidate(_: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    Ok(()) // sessions look at the catalog's version, so nothing out of date is ever kept
}

// ---- listings ----

/// Whom a usersInfo or rolesInfo asks for.
enum Who {
    /// Every one of a database, or of all of them.
    All(Option<String>),
    These(Vec<Name>),
}
impl Who {
    fn of(cx: &Cx) -> Res<Who> {
        let (what, field) = if cx.name == "usersInfo" { ("UserName", "user") } else { ("RoleName", "role") };
        let one = |e: &El| -> Res<Name> {
            if e.t == STR {
                return Ok((e.as_str().unwrap_or("").into(), cx.db.into()));
            }
            if e.t != DOC {
                return bad(format!("{what} must be either a string or an object"));
            }
            if let Some(x) = iter(e.v).find(|x| x.key != b"db" && x.key != field.as_bytes()).filter(|_| field == "user") {
                return bad(format!("{what} contains an unknown field named: '{}", String::from_utf8_lossy(x.key)));
            }
            let part = |k: &str| match get(e.v, k.as_bytes()) {
                None => bad(format!("{what} must contain a field named: {k}")),
                Some(x) => x.as_str().map_or_else(|| bad(format!("{what} must contain a string field named: {k}. But, has type {}", type_name(x.t))), |s| Ok(s.to_string())),
            };
            Ok((part(field)?, part("db")?))
        };
        Ok(match cx.arg.t {
            DOC if field == "user" && opt_bool(cx.arg.v, "forAllDBs", false) => Who::All(None),
            ARRAY if field == "user" && is_empty(cx.arg.v) => return bad("$or argument must be a non-empty array"),
            ARRAY => Who::These(cx.arg.items().map(|x| one(&x)).collect::<Res<_>>()?),
            STR | DOC => Who::These(vec![one(&cx.arg)?]),
            _ if cx.arg.as_i64() == Some(1) => Who::All(Some(cx.db.into())),
            _ => return one(&cx.arg).map(|_| Who::All(None)),
        })
    }
}
/// A list of address restrictions as MongoDB shows inherited ones: every address as a range.
fn ranges(list: &[u8]) -> V<'static> {
    let one = |s: &str| if s.contains('/') { s.to_string() } else { format!("{s}/{}", if s.contains(':') { 128 } else { 32 }) };
    V::array(iter(list).map(|r| {
        let mut o = vec![];
        let d = o.begin();
        iter(r.v).for_each(|f| o.raw(ARRAY, f.key, &V::array(iter(f.v).map(|s| V::str(&one(s.as_str().unwrap_or(""))))).b));
        o.end(d);
        V::own(DOC, o)
    }))
}
/// What roles bring along: the roles inside them, their rights and their address restrictions.
fn put_inherited(cat: &Catalog, roles: &[Name], o: &mut Vec<u8>) {
    let all = rights::closure(cat, roles);
    put_roles(o, "inheritedRoles", &all);
    rights::put(o, "inheritedPrivileges", &rights::privileges(cat, roles));
    put_ranges(cat, &all, o);
}
/// Roles as $$USER_ROLES gives them.
pub fn listed(roles: &[Name]) -> V<'static> {
    V::array(roles.iter().map(|(role, db)| {
        let mut o = Vec::new();
        let d = o.begin();
        o.str("_id", &format!("{db}.{role}"));
        o.str("role", role);
        o.str("db", db);
        o.end(d);
        V::own(DOC, o)
    }))
}
fn put_ranges(cat: &Catalog, roles: &[Name], o: &mut Vec<u8>) {
    let l = roles.iter().filter_map(|r| rights::role(cat, r)).filter(|r| !r.limits.is_empty()).map(|r| ranges(&r.limits));
    o.raw(ARRAY, b"inheritedAuthenticationRestrictions", &V::array(l).b);
}
/// A field that switches something on, given as a boolean or a number.
pub fn flag(cx: &Cx, name: &str, or: bool) -> Res<bool> {
    match get(cx.body, name.as_bytes()) {
        None => Ok(or),
        Some(e) if e.t == NULL => Ok(or),
        Some(e) if matches!(e.t, BOOL | DOUBLE | DEC | I32 | I64) => Ok(e.truthy()),
        Some(e) => err(TYPE, format!("BSON field '{}.{name}' is the wrong type '{}', expected types '[bool, double, decimal, int, long]'", cx.name, type_name(e.t))),
    }
}
fn users_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (secrets, limits, custom) = (flag(cx, "showCredentials", false)?, flag(cx, "showAuthenticationRestrictions", false)?, flag(cx, "showCustomData", true)?);
    let whole = flag(cx, "showPrivileges", false)? || limits;
    let who = Who::of(cx)?;
    may_see(cx, &who, secrets || limits)?;
    if whole && (matches!(who, Who::All(_)) || get(cx.body, b"filter").is_some()) {
        return err(ILLEGAL_OPERATION, "Privilege or restriction details require exact-match usersInfo queries");
    }
    let filter = cx.filter(field(cx, "filter", DOC)?)?;
    let cat = cx.srv.db.catalog()?;
    let mut list: Vec<&User> = match &who {
        Who::All(db) => cat.users.iter().filter(|u| db.as_ref().is_none_or(|d| *d == u.db)).collect(),
        Who::These(l) => l.iter().filter_map(|n| cat.users.iter().find(|u| u.name == n.0 && u.db == n.1)).collect(),
    };
    if !whole {
        list.sort_by(|a, b| (&a.name, &a.db).cmp(&(&b.name, &b.db)));
        list.dedup_by_key(|u| u.id);
    }
    let a = o.begin_el(ARRAY, b"users");
    let mut n = 0;
    for u in list {
        let mut x = vec![];
        let d = x.begin();
        u.put_name(&mut x);
        let mechs = |x: &mut Vec<u8>| x.raw(ARRAY, b"mechanisms", &V::array(u.mechs().into_iter().map(V::str)).b);
        if whole {
            mechs(&mut x);
        }
        if secrets {
            u.put_creds(&mut x);
        }
        u.put_rest(&mut x, custom, limits);
        if limits && u.limits.is_empty() {
            x.raw(ARRAY, b"authenticationRestrictions", EMPTY);
        }
        if whole {
            put_inherited(&cat, &u.roles, &mut x);
        } else {
            mechs(&mut x);
        }
        x.end(d);
        if filter.matches(&x) {
            o.raw(DOC, &idx(n), &x);
            n += 1;
        }
    }
    o.end(a);
    Ok(())
}
fn roles_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let fragment = opt_str(cx.body, "showPrivileges") == Some("asUserFragment");
    if !fragment && get(cx.body, b"showPrivileges").is_some_and(|e| e.t == STR) {
        return bad("Failed to parse 'showPrivileges'. 'showPrivileges' should either be a boolean or the string 'asUserFragment'");
    }
    let privs = fragment || flag(cx, "showPrivileges", false)?;
    let (limits, builtins) = (flag(cx, "showAuthenticationRestrictions", false)?, flag(cx, "showBuiltinRoles", false)?);
    let who = Who::of(cx)?;
    match &who {
        Who::All(_) => cx.need(On::Db(cx.db), "viewRole")?,
        Who::These(list) => {
            // the roles first: finding them reads the catalog too, and a second read would queue behind a waiting writer
            let held = cx.roles()?;
            let held = rights::closure(&*cx.srv.db.catalog()?, &held);
            for n in list.iter().filter(|n| !held.contains(n)) {
                cx.need(On::Db(&n.1), "viewRole")?;
            }
        }
    }
    let cat = cx.srv.db.catalog()?;
    if fragment {
        let Who::These(list) = who else { return bad("Cannot get user fragment for all roles in a database") };
        let d = o.begin_el(DOC, b"userFragment");
        put_roles(o, "roles", &list);
        put_roles(o, "inheritedRoles", &rights::closure(&cat, &list));
        rights::put(o, "inheritedPrivileges", &rights::privileges(&cat, &list));
        if limits {
            put_ranges(&cat, &rights::closure(&cat, &list), o);
        }
        o.end(d);
        return Ok(());
    }
    let exact = matches!(who, Who::These(_));
    let list: Vec<Name> = match who {
        Who::These(l) => l.into_iter().filter(|n| rights::role_exists(&cat, n)).collect(),
        Who::All(_) => {
            let mut v: Vec<_> = cat.roles.iter().filter(|r| r.db == cx.db).map(|r| r.name.clone()).collect();
            v.sort();
            v.extend(rights::builtins(cx.db).filter(|_| builtins).map(str::to_string));
            v.into_iter().map(|n| (n, cx.db.to_string())).collect()
        }
    };
    let a = o.begin_el(ARRAY, b"roles");
    for (i, name) in list.iter().enumerate() {
        let d = o.begin_el(DOC, &idx(i));
        role_info(&cat, name, exact, privs, limits, o);
        o.end(d);
    }
    o.end(a);
    Ok(())
}
/// One role as rolesInfo shows it. The order of the fields depends on how it was asked for.
fn role_info(cat: &Catalog, name: &Name, exact: bool, privs: bool, limits: bool, o: &mut Vec<u8>) {
    let r = rights::role(cat, name);
    let sub = r.map_or(&[][..], |r| &r.roles);
    let below = rights::closure(cat, sub);
    let own = rights::own(cat, name);
    if r.is_some() {
        o.str("_id", &format!("{}.{}", name.1, name.0));
    }
    let names = if r.is_none() && exact { [("db", &name.1), ("role", &name.0)] } else { [("role", &name.0), ("db", &name.1)] };
    names.iter().for_each(|(k, v)| o.str(k, v));
    if r.is_none() && !exact {
        o.bool("isBuiltin", true);
    }
    if privs && r.is_some() {
        rights::put(o, "privileges", &own);
    }
    put_roles(o, "roles", sub);
    if privs && r.is_none() && exact {
        rights::put(o, "privileges", &own);
    }
    let mine = r.filter(|r| !r.limits.is_empty());
    if limits {
        o.raw(ARRAY, b"authenticationRestrictions", &V::array(mine.map(|r| V::new(ARRAY, &r.limits))).b);
    }
    if r.is_some() && !exact {
        o.bool("isBuiltin", false);
    }
    put_roles(o, "inheritedRoles", &below);
    if privs {
        if r.is_none() && !exact {
            rights::put(o, "privileges", &own);
        }
        let mut all = own;
        all.extend(rights::privileges(cat, sub));
        rights::put(o, "inheritedPrivileges", &all);
    }
    if limits {
        let all = mine.map(|r| V::new(ARRAY, &r.limits)).into_iter().chain(below.iter().filter_map(|r| rights::role(cat, r)).filter(|r| !r.limits.is_empty()).map(|r| ranges(&r.limits)));
        o.raw(ARRAY, b"inheritedAuthenticationRestrictions", &V::array(all).b);
    }
    if exact {
        o.bool("isBuiltin", r.is_none());
    }
}

// ---- roles ----

/// The database that a privilege is about. None: all of them, or the cluster.
fn reach(p: &rights::Priv) -> Option<String> {
    match &p.on {
        rights::Target::Ns(d, _) | rights::Target::Buckets(d, _) => d.clone(),
        _ => None,
    }
}
fn priv_docs(cx: &mut Cx, act: &str) -> Res<Option<Vec<Vec<u8>>>> {
    let Some(p) = field(cx, "privileges", ARRAY)? else { return Ok(None) };
    let mut v: Vec<rights::Priv> = vec![];
    for x in p.items() {
        if x.t != DOC {
            return wrong(cx, &format!("privileges.{}", String::from_utf8_lossy(x.key)), x.t, "object");
        }
        let p = rights::parse(cx.name, x.v)?;
        let db = reach(&p);
        if act == "grantRole" && cx.db != "admin" && (db.as_deref() != Some(cx.db) || matches!(p.on, rights::Target::Buckets(..))) {
            return err(INVALID_ROLE_MODIFICATION, format!("Roles on the '{}' database cannot be granted privileges that target other databases or the cluster", cx.db));
        }
        cx.need(On::Db(db.as_deref().unwrap_or("admin")), act)?;
        rights::join(&mut v, p);
    }
    Ok(Some(v.iter().map(rights::Priv::to_doc).collect()))
}
/// The roles a role is given: outside admin only those of its own database.
fn sub_roles(cx: &mut Cx, act: &str) -> Res<Option<Vec<Name>>> {
    let list = roles_of(cx, act)?;
    if act == "grantRole" && cx.db != "admin" && list.iter().flatten().any(|r| r.1 != cx.db) {
        return err(INVALID_ROLE_MODIFICATION, format!("Roles on the '{}' database cannot be granted roles from other databases", cx.db));
    }
    Ok(list)
}
/// A role must not end up inside itself.
fn no_loop(cat: &Catalog, me: &Name, add: &[Name]) -> Res<()> {
    if add.contains(me) {
        return err(INVALID_ROLE_MODIFICATION, format!("Cannot grant role {}@{} to itself.", me.0, me.1));
    }
    if rights::closure(cat, add).contains(me) {
        return err(INVALID_ROLE_MODIFICATION, format!("Granting roles to {}@{} would introduce a cycle in the role graph", me.0, me.1));
    }
    Ok(())
}
fn create_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    let Some(privileges) = priv_docs(cx, "grantRole")? else { return missing(cx, "privileges") };
    let Some(roles) = sub_roles(cx, "grantRole")? else { return missing(cx, "roles") };
    let limits = limits(cx)?.unwrap_or_default();
    let me = (name.clone(), cx.db.to_string());
    if matches!(cx.db, "local" | "$external") {
        return bad(format!("Cannot create roles in the {} database", cx.db));
    }
    if rights::is_builtin(&me) {
        return bad("Cannot create roles with the same name as a built-in role");
    }
    accounts(cx, |cat| {
        if rights::role(cat, &me).is_some() {
            return err(51002, format!("Role \"{name}@{}\" already exists", cx.db));
        }
        no_loop(cat, &me, &roles)?;
        known(cat, &roles)?;
        cat.roles.push(Role { db: cx.db.into(), name, privileges, roles, limits });
        Ok(())
    })
}
/// The role a command changes.
fn mine<'c>(cat: &'c mut Catalog, me: &Name) -> Res<&'c mut Role> {
    match cat.roles.iter_mut().find(|r| r.name == me.0 && r.db == me.1) {
        Some(r) => Ok(r),
        None => err(ROLE_NOT_FOUND, format!("Role {}@{} not found", me.0, me.1)),
    }
}
fn no_builtin(me: &Name) -> Res<()> {
    if rights::is_builtin(me) { bad(format!("{}@{} is a built-in role and cannot be modified", me.0, me.1)) } else { Ok(()) }
}
fn update_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let me = (named(cx)?, cx.db.to_string());
    if !["privileges", "roles", "authenticationRestrictions"].iter().any(|k| get(cx.body, k.as_bytes()).is_some_and(|e| e.t != NULL)) {
        return bad("Must specify at least one field to update in updateRole");
    }
    cx.need(On::Db(""), "revokeRole")?;
    let (p, roles, limits) = (priv_docs(cx, "grantRole")?, sub_roles(cx, "grantRole")?, limits(cx)?);
    accounts(cx, |cat| {
        mine(cat, &me)?;
        no_loop(cat, &me, roles.as_deref().unwrap_or_default())?;
        known(cat, roles.as_deref().unwrap_or_default())?;
        let r = mine(cat, &me)?;
        if let Some(p) = p {
            r.privileges = p;
        }
        if let Some(x) = roles {
            r.roles = x;
        }
        if let Some(l) = limits {
            r.limits = l;
        }
        Ok(())
    })
}
fn role_parts(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let me = (named(cx)?, cx.db.to_string());
    let add = cx.name.starts_with("grant");
    let act = if add { "grantRole" } else { "revokeRole" };
    let what = if cx.name.contains("Privileges") { "privileges" } else { "roles" };
    let (p, list) = (priv_docs(cx, act)?, sub_roles(cx, act)?);
    match (&p, &list) {
        (None, None) => return missing(cx, what),
        (Some(p), _) if p.is_empty() => return bad(format!("{} command requires a non-empty \"privileges\" array", cx.name)),
        (_, Some(l)) if l.is_empty() => return bad(format!("{} command requires a non-empty \"roles\" array", cx.name)),
        _ => no_builtin(&me)?,
    }
    let list = list.unwrap_or_default();
    accounts(cx, |cat| {
        if add {
            mine(cat, &me)?;
            no_loop(cat, &me, &list)?;
            known(cat, &list)?;
        }
        let r = mine(cat, &me)?;
        for p in p.iter().flatten() {
            let mut new = rights::parse(cx.name, p)?;
            let asked = new.acts;
            if !add {
                new.acts = Default::default();
            }
            // one entry for each resource, with all of its actions
            r.privileges.retain(|x| match rights::parse("", x) {
                Ok(x) if x.on == new.on => {
                    new.acts.add(if add { x.acts } else { x.acts.without(asked) });
                    false
                }
                _ => true,
            });
            if !new.acts.is_empty() {
                r.privileges.push(new.to_doc());
            }
        }
        change_roles(&mut r.roles, list, add);
        Ok(())
    })
}
fn forget(cat: &mut Catalog, gone: &[Name]) {
    cat.users.iter_mut().for_each(|u| u.roles.retain(|r| !gone.contains(r)));
    cat.roles.iter_mut().for_each(|u| u.roles.retain(|r| !gone.contains(r)));
}
fn drop_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let me = (named(cx)?, cx.db.to_string());
    no_builtin(&me)?;
    accounts(cx, |cat| {
        mine(cat, &me)?;
        cat.roles.retain(|r| r.name != me.0 || r.db != me.1);
        forget(cat, &[me]);
        Ok(())
    })
}
fn drop_roles(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut n = 0;
    accounts(cx, |cat| {
        let gone: Vec<Name> = cat.roles.extract_if(.., |r| r.db == cx.db).map(|r| (r.name, r.db)).collect();
        forget(cat, &gone);
        // the built-in ones of this database go from everyone, too
        cat.users.iter_mut().for_each(|u| u.roles.retain(|r| r.1 != cx.db));
        cat.roles.iter_mut().for_each(|u| u.roles.retain(|r| r.1 != cx.db));
        n = gone.len();
        Ok(())
    })?;
    o.int("n", n as i64);
    Ok(())
}

// ---- the system collections ----

/// The documents of a system collection that is really a view of the catalog. None: an ordinary collection.
pub fn system(cx: &Cx, name: &str) -> Res<Option<Vec<u8>>> {
    if let Some(r) = &cx.srv.repl {
        match (cx.db, name) {
            ("local", "system.replset") => return Ok(Some(r.config().map_or(vec![], |c| c.to_doc()))),
            ("config", "transactions") => return Ok(Some(cx.srv.db.sessions.docs(&cx.srv.db.log))),
            _ => {}
        }
    }
    if !name.starts_with("system.") {
        return Ok(None);
    }
    if name == "system.views" {
        let v = views(&*cx.srv.db.catalog()?, cx.db);
        return Ok(Some(v.concat()));
    }
    if cx.db != "admin" {
        return Ok(None);
    }
    let cat = cx.srv.db.catalog()?;
    Ok(Some(match name {
        "system.users" => cat.users.iter().flat_map(User::to_doc).collect(),
        "system.roles" => cat.roles.iter().flat_map(Role::to_doc).collect(),
        "system.version" => {
            let mut o = vec![];
            let d = o.begin();
            o.str("_id", "featureCompatibilityVersion");
            o.str("version", crate::commands::admin::FCV);
            o.end(d);
            o
        }
        _ => return Ok(None),
    }))
}
pub const SYSTEM: [&str; 3] = ["system.version", "system.roles", "system.users"];
/// Their indexes besides the one on _id.
pub fn system_index(name: &str) -> Option<Vec<u8>> {
    let field = match name {
        "system.users" => "user",
        "system.roles" => "role",
        _ => return None,
    };
    let mut o = vec![];
    let d = o.begin();
    o.i32("v", 2);
    let k = o.begin_el(DOC, b"key");
    o.i32(field, 1);
    o.i32("db", 1);
    o.end(k);
    o.str("name", &format!("{field}_1_db_1"));
    o.bool("unique", true);
    o.end(d);
    Some(o)
}
/// The documents of system.views: a database's views.
pub fn views(cat: &Catalog, db: &str) -> Vec<Vec<u8>> {
    let pre = format!("{db}.");
    let all = cat.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre));
    all.filter_map(|(ns, c)| Some((ns, c.options().view.clone()?, c.rule)))
        .map(|(ns, v, rule)| {
            let mut o = vec![];
            let d = o.begin();
            o.str("_id", ns);
            o.str("viewOn", &v.on);
            o.raw(ARRAY, b"pipeline", &v.pipeline);
            if let Some(r) = rule {
                o.doc("collation", &r.to_doc());
            }
            o.end(d);
            o
        })
        .collect()
}
/// The names of those that hold something, for listCollections.
pub fn system_names(cx: &Cx, cat: &Catalog) -> Vec<&'static str> {
    match cx.db {
        "admin" => {}
        "local" if cx.srv.db.log.replicated() => return vec!["oplog.rs", "system.replset"],
        "config" if cx.srv.db.log.replicated() => return vec!["transactions"],
        _ => return vec![],
    }
    let mut v = vec!["system.version"];
    if !cat.roles.is_empty() {
        v.push("system.roles");
    }
    if !cat.users.is_empty() {
        v.push("system.users");
    }
    v
}
/// Takes in users and roles that were written to ordinary collections before: how mongorestore brings them back.
fn merge(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let db = opt_str(cx.body, "db").unwrap_or("").to_string();
    let drop = opt_bool(cx.body, "drop", false);
    for a in ["createUser", "createRole", "grantRole"].iter().chain(drop.then_some(["dropUser", "dropRole", "revokeRole"].iter()).into_iter().flatten()) {
        cx.need(On::Db(&db), a)?;
    }
    for k in ["tempUsersCollection", "tempRolesCollection"] {
        if let Some((d, c)) = opt_str(cx.body, k).and_then(|n| n.split_once('.')) {
            cx.need(On::Ns(d, c), "find")?;
        }
    }
    let docs = |k: &str| -> Res<Option<Vec<Vec<u8>>>> {
        let Some(ns) = opt_str(cx.body, k).filter(|n| !n.is_empty()) else { return Ok(None) };
        let Some(c) = cx.srv.db.coll(ns)? else { return Ok(Some(vec![])) };
        let d = c.read();
        let all = d.ids.all().filter_map(|r| d.doc(&cx.srv.db.log, r));
        Ok(Some(all.filter(|x| db.is_empty() || opt_str(x, "db") == Some(&db)).map(<[u8]>::to_vec).collect()))
    };
    let (users, roles) = (docs("tempUsersCollection")?, docs("tempRolesCollection")?);
    if users.is_none() && roles.is_none() {
        return bad("Must provide at least one of \"tempUsersCollection\" and \"tempRolescollection\"");
    }
    let odd = |what: &str, d: &[u8]| Err { code: BAD_VALUE, msg: format!("this is not a {what}: {}", opt_str(d, "_id").unwrap_or("?")), extra: vec![] };
    let users = users.map(|v| v.iter().map(|d| User::parse(d).ok_or_else(|| odd("user", d))).collect::<Res<Vec<_>>>()).transpose()?;
    let roles = roles.map(|v| v.iter().map(|d| Role::parse(d).ok_or_else(|| odd("role", d))).collect::<Res<Vec<_>>>()).transpose()?;
    // nobody can hand out more this way than with createUser and createRole
    for u in users.iter().flatten() {
        may_give(cx, &u.roles, "grantRole")?;
    }
    for r in roles.iter().flatten() {
        may_give(cx, &r.roles, "grantRole")?;
        for p in &r.privileges {
            let db = reach(&rights::parse("", p)?);
            cx.need(On::Db(db.as_deref().unwrap_or("admin")), "grantRole")?;
        }
    }
    accounts(cx, |cat| {
        let here = |d: &str| db.is_empty() || d == db;
        if let Some(v) = roles {
            cat.roles.retain(|r| !(drop && here(&r.db)) && !v.iter().any(|x| x.name == r.name && x.db == r.db));
            cat.roles.extend(v);
        }
        if let Some(mut v) = users {
            // a user of the same name stays the one that is signed in: the restore itself, as a rule
            for x in &mut v {
                if let Some(old) = cat.users.iter().find(|r| x.name == r.name && x.db == r.db) {
                    x.id = old.id;
                }
            }
            cat.users.retain(|r| !(drop && here(&r.db)) && !v.iter().any(|x| x.name == r.name && x.db == r.db));
            cat.users.extend(v);
        }
        Ok(())
    })
}
/// Writes to admin.system.users and system.roles, which change the catalog. None: an ordinary collection.
pub fn write(cx: &mut Cx, o: &mut Vec<u8>) -> Option<Res<()>> {
    let roles = match cx.arg.as_str() {
        Some("system.users") if cx.db == "admin" => false,
        Some("system.roles") if cx.db == "admin" => true,
        _ => return None,
    };
    Some(cx.run.heavy().and_then(|_| write_to(cx, roles, o)))
}
fn write_to(cx: &mut Cx, roles: bool, o: &mut Vec<u8>) -> Res<()> {
    let ns = if roles { "system.roles" } else { "system.users" };
    let (mut n, mut modified) = (0, 0);
    accounts(cx, |cat| {
        let mut all: Vec<Vec<u8>> = if roles { cat.roles.iter().map(Role::to_doc).collect() } else { cat.users.iter().map(User::to_doc).collect() };
        match cx.name {
            "insert" => {
                for d in cx.docs("documents")?.0 {
                    let id = format!("{}.{}", opt_str(d, "db").unwrap_or(""), opt_str(d, if roles { "role" } else { "user" }).unwrap_or(""));
                    if all.iter().any(|x| opt_str(x, "_id") == Some(&id)) {
                        return err(DUP, format!("E11000 duplicate key error collection: admin.{ns} index: _id_ dup key: {{ _id: \"{id}\" }}"));
                    }
                    all.push(d.to_vec());
                    n += 1;
                }
            }
            "delete" => {
                for s in cx.docs("deletes")?.0 {
                    let f = cx.filter(get(s, b"q"))?;
                    let mut left = if opt_int(s, "limit", 0) == 1 { 1 } else { usize::MAX };
                    all.retain(|d| {
                        let hit = left > 0 && f.matches(d);
                        left -= hit as usize;
                        n += hit as i64;
                        !hit
                    });
                }
            }
            _ => {
                for s in cx.docs("updates")?.0 {
                    let f = cx.filter(get(s, b"q"))?;
                    let Some(u) = get(s, b"u") else { return crate::base::err::missing("update.updates.u") };
                    let u = Update::parse(&u, get(s, b"arrayFilters"))?;
                    let most = if opt_bool(s, "multi", false) { usize::MAX } else { 1 };
                    // there is no building a user or a role out of a query, and saying nothing would look like success
                    if opt_bool(s, "upsert", false) && !all.iter().any(|d| f.matches(d)) {
                        return bad(format!("upsert is not supported on admin.{ns}"));
                    }
                    for d in all.iter_mut().filter(|d| f.matches(d)).take(most) {
                        let (new, wrote) = u.apply(d, &f, false)?;
                        n += 1;
                        modified += (wrote || new != *d) as i64;
                        *d = new;
                    }
                }
            }
        }
        if roles && let Some(v) = all.iter().map(|d| Role::parse(d)).collect() {
            cat.roles = v;
        } else if !roles && let Some(v) = all.iter().map(|d| User::parse(d)).collect() {
            cat.users = v;
        } else {
            return bad(format!("this would leave a document in {ns} that is not a complete {}", if roles { "role" } else { "user" }));
        }
        Ok(())
    })?;
    o.int("n", n);
    if cx.name == "update" {
        o.int("nModified", modified);
    }
    Ok(())
}
/// The rights check for creating a collection: whoever may insert into it may also create it, unless it is a view.
pub fn may_create(cx: &mut Cx, name: &str) -> Res<()> {
    let view = get(cx.body, b"viewOn").is_some_and(|e| e.t == STR);
    if view || !cx.may(&On::Ns(cx.db, name), "insert") {
        cx.need(On::Ns(cx.db, name), "createCollection")?;
    }
    if opt_bool(cx.body, "capped", false) {
        cx.need(On::Ns(cx.db, name), "convertToCapped")?;
    }
    may_show(cx, name)
}
/// A view lets others read what its maker may read. So who could read the view may only make or change it with the rights to
/// read what it shows.
pub fn may_show(cx: &mut Cx, name: &str) -> Res<()> {
    let Some(on) = opt_str(cx.body, "viewOn").filter(|v| !v.is_empty()) else { return Ok(()) };
    if !cx.srv.auth || !cx.may(&On::Ns(cx.db, name), "find") {
        return Ok(());
    }
    let p = get(cx.body, b"pipeline").filter(|p| p.t == ARRAY).unwrap_or(El::MISSING);
    crate::commands::cmd::reads(cx.db, on, &p)?.iter().try_for_each(|(db, c, act)| cx.need(On::Ns(db, c), act))
}
/// Reads a system collection with what an ordinary find, count or distinct would ask of it.
pub fn stages(b: &[u8]) -> Res<V<'static>> {
    let mut v = vec![];
    let mut add = |name: &str, t: u8, val: &[u8]| {
        let mut o = vec![];
        let d = o.begin();
        o.raw(t, name.as_bytes(), val);
        o.end(d);
        v.push(V::own(DOC, o));
    };
    if let Some(f) = get(b, b"filter").filter(|f| f.t == DOC) {
        query::parse_match(f.v)?;
        add("$match", DOC, f.v);
    }
    let shown = get(b, b"projection").filter(|p| p.t == DOC && !is_empty(p.v));
    if let Some(p) = shown {
        // it has to be right for a find first, and for the stage it becomes after that
        let vars = opt_doc(b, "let");
        expr::giving(iter(vars).filter_map(|e| key_str(e.key).ok()), || expr::folding("", || Proj::parse(p.v, true)))?;
    }
    if let Some(s) = get(b, b"sort").filter(|s| s.t == DOC && !is_empty(s.v) && get(s.v, b"$natural").is_none()) {
        add("$sort", DOC, s.v);
    }
    for (k, name) in [("skip", "$skip"), ("limit", "$limit")] {
        match opt_int(b, k, 0) {
            0 => {}
            n if n < 0 => return bad(format!("BSON field '{k}' value must be >= 0, actual value '{n}'")),
            n => add(name, I64, &n.to_le_bytes()),
        }
    }
    if let Some(p) = shown {
        add("$project", DOC, p.v);
    }
    Ok(V::array(v))
}
