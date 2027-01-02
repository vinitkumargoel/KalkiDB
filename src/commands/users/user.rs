//! The commands that make, change and drop users.
use crate::commands::auth::{self, Mech};
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights::On;
use crate::storage::people::{self, User};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use super::{accounts, nobody, Name};
use super::listing::{Who, may_see};
use super::role::change_roles;
use super::said::{field, flag, known, limits, missing, named, role_names, roles_of, wrong};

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
    // SCRAM-SHA-256 refuses it by itself, and before this
    if pw.is_empty() || digested && pw == auth::empty_digest(user) {
        return bad("Password must not be empty");
    }
    Ok(Some(c))
}
type Creds = (Option<auth::Cred>, Option<auth::Cred>);
pub(super) fn create_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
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
        let new = User { id: new_uuid(), db: cx.db.into(), name, sha1, sha256, roles, custom, limits: limits.unwrap_or_default(), late: false, two_step: vec![] };
        if !cx.sess.makes_keys && new.settings_field().is_some_and(|f| get(&new.custom, f.as_bytes()).is_some()) {
            return err(UNAUTHORIZED, KEY);
        }
        cat.users.push(Arc::new(new));
        Ok(())
    })
}
const KEY: &str = "What a key may do can't be set in customData. The commands for keys do that, as manageS3Keys, and the dashboard.";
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
pub(super) fn update_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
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
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name).map(Arc::make_mut) else { return no_user(&name, cx.db) };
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
            if !cx.sess.makes_keys && u.changes_settings(d.v) {
                return err(UNAUTHORIZED, KEY);
            }
            u.custom = d.v.to_vec();
        }
        if let Some(l) = limits {
            u.late = u.limits.is_empty() || u.late;
            u.limits = l;
        }
        Ok(())
    })
}
pub(super) fn drop_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    accounts(cx, |cat| {
        let Some(i) = cat.users.iter().position(|u| u.db == cx.db && u.name == name) else { return err(USER_NOT_FOUND, format!("User '{name}@{}' not found", cx.db)) };
        cat.users.remove(i);
        Ok(())
    })
}
pub(super) fn drop_users(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
pub(super) fn user_roles(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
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
        let u = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name).map(Arc::make_mut).unwrap();
        change_roles(&mut u.roles, list, add);
        Ok(())
    })
}
