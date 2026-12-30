//! usersInfo and rolesInfo.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights::{self, On};
use crate::storage::people::{User, put_roles};
use crate::storage::store::Catalog;
use super::Name;
use super::said::{field, flag};

pub(super) fn may_see(cx: &mut Cx, who: &Who, more: bool) -> Res<()> {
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
/// Whom a usersInfo or rolesInfo asks for.
pub(super) enum Who {
    /// Every one of a database, or of all of them.
    All(Option<String>),
    These(Vec<Name>),
}
impl Who {
    pub(super) fn of(cx: &Cx) -> Res<Who> {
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
pub(super) fn users_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
pub(super) fn roles_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
