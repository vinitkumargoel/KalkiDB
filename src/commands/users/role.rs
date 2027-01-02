//! The commands that make, change and drop roles.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights::{self, On};
use crate::storage::people::Role;
use crate::storage::store::Catalog;
use super::{accounts, Name};
use std::sync::Arc;
use super::said::{field, known, limits, missing, named, roles_of, wrong};

pub(super) fn change_roles(have: &mut Vec<Name>, list: Vec<Name>, add: bool) {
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
/// The database that a privilege is about. None: all of them, or the cluster.
pub(super) fn reach(p: &rights::Priv) -> Option<String> {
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
/// Can a role be given these? They have to be there, and it must not end up inside itself.
fn may_have(cat: &Catalog, me: &Name, add: &[Name]) -> Res<()> {
    if add.contains(me) {
        return err(INVALID_ROLE_MODIFICATION, format!("Cannot grant role {}@{} to itself.", me.0, me.1));
    }
    if rights::closure(cat, add).contains(me) {
        return err(INVALID_ROLE_MODIFICATION, format!("Granting roles to {}@{} would introduce a cycle in the role graph", me.0, me.1));
    }
    known(cat, add).map_err(|e| Err { msg: format!("Cannot grant roles to '{}@{}': {}", me.0, me.1, e.msg), ..e })
}
pub(super) fn create_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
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
        may_have(cat, &me, &roles)?;
        if rights::role(cat, &me).is_some() {
            return err(51002, format!("Role \"{name}@{}\" already exists", cx.db));
        }
        cat.roles.push(Arc::new(Role { db: cx.db.into(), name, privileges, roles, limits }));
        Ok(())
    })
}
/// The role a command changes.
fn mine<'c>(cat: &'c mut Catalog, me: &Name) -> Res<&'c mut Role> {
    match cat.roles.iter_mut().find(|r| r.name == me.0 && r.db == me.1) {
        Some(r) => Ok(Arc::make_mut(r)),
        None => err(ROLE_NOT_FOUND, format!("Role {}@{} not found", me.0, me.1)),
    }
}
fn no_builtin(me: &Name) -> Res<()> {
    if rights::is_builtin(me) { bad(format!("{}@{} is a built-in role and cannot be modified", me.0, me.1)) } else { Ok(()) }
}
pub(super) fn update_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let me = (named(cx)?, cx.db.to_string());
    if !["privileges", "roles", "authenticationRestrictions"].iter().any(|k| get(cx.body, k.as_bytes()).is_some_and(|e| e.t != NULL)) {
        return bad("Must specify at least one field to update in updateRole");
    }
    cx.need(On::Db(""), "revokeRole")?;
    let (p, roles, limits) = (priv_docs(cx, "grantRole")?, sub_roles(cx, "grantRole")?, limits(cx)?);
    accounts(cx, |cat| {
        known(cat, std::slice::from_ref(&me))?;
        may_have(cat, &me, roles.as_deref().unwrap_or_default())?;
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
pub(super) fn role_parts(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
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
            may_have(cat, &me, &list)?;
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
/// Takes these roles from every user and role that has one.
fn take_away(cat: &mut Catalog, these: impl Fn(&Name) -> bool) {
    cat.users.iter_mut().filter(|u| u.roles.iter().any(&these)).for_each(|u| Arc::make_mut(u).roles.retain(|r| !these(r)));
    cat.roles.iter_mut().filter(|u| u.roles.iter().any(&these)).for_each(|u| Arc::make_mut(u).roles.retain(|r| !these(r)));
}
fn forget(cat: &mut Catalog, gone: &[Name]) {
    take_away(cat, |r| gone.contains(r));
}
pub(super) fn drop_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let me = (named(cx)?, cx.db.to_string());
    no_builtin(&me)?;
    accounts(cx, |cat| {
        known(cat, std::slice::from_ref(&me))?;
        cat.roles.retain(|r| r.name != me.0 || r.db != me.1);
        forget(cat, &[me]);
        Ok(())
    })
}
pub(super) fn drop_roles(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut n = 0;
    accounts(cx, |cat| {
        let gone: Vec<Name> = cat.roles.extract_if(.., |r| r.db == cx.db).map(|r| (r.name.clone(), r.db.clone())).collect();
        forget(cat, &gone);
        // the built-in ones of this database go from everyone, too
        take_away(cat, |r| r.1 == cx.db);
        n = gone.len();
        Ok(())
    })?;
    o.int("n", n as i64);
    Ok(())
}
