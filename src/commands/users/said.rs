//! What the commands about users and roles are told: names, roles, restrictions, and whether the sender may hand those out.
use crate::commands::auth;
use crate::storage::people;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights::{self, On};
use crate::storage::store::Catalog;
use super::Name;

pub(super) fn wrong<T>(cx: &Cx, field: &str, t: u8, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{}.{field}' is the wrong type '{}', expected type '{want}'", cx.name, type_name(t)))
}
pub(super) fn field<'a>(cx: &Cx<'a>, name: &str, t: u8) -> Res<Option<El<'a>>> {
    match get(cx.body, name.as_bytes()).filter(|e| e.t != NULL) {
        Some(e) if e.t != t => wrong(cx, name, e.t, type_name(t)),
        e => Ok(e),
    }
}
pub(super) fn missing<T>(cx: &Cx, name: &str) -> Res<T> {
    crate::base::err::missing(&format!("{}.{name}", cx.name))
}
pub(super) fn named(cx: &Cx) -> Res<String> {
    match cx.arg.as_str() {
        Some("") if cx.name == "createRole" => bad("Role name must be non-empty"),
        Some("") if cx.name == "createUser" => bad("User document needs 'user' field to be non-empty"),
        Some(n) if n.contains('\0') => err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters"),
        Some(n) => Ok(n.into()),
        None if cx.arg.t == NULL => missing(cx, cx.name),
        None => wrong(cx, cx.name, cx.arg.t, "string"),
    }
}
/// Roles as commands name them: "read" or {role, db}.
pub(super) fn role_names(e: &El, db: &str) -> Res<Vec<Name>> {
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
pub(super) fn roles_of(cx: &mut Cx, act: &str) -> Res<Option<Vec<Name>>> {
    let Some(r) = field(cx, "roles", ARRAY)? else { return Ok(None) };
    let list = role_names(&r, cx.db)?;
    if cx.name.starts_with("grantRolesTo") && list.iter().any(|r| r.1.contains('\0')) {
        return err(INVALID_NAMESPACE, "namespace cannot have embedded null characters");
    }
    may_give(cx, &list, act)?;
    Ok(Some(list))
}
/// To give or take a role needs the right to it on the role's own database.
pub(super) fn may_give(cx: &mut Cx, list: &[Name], act: &str) -> Res<()> {
    // "" would ask for the right on every database, which is not what a missing name means
    list.iter().try_for_each(|(_, db)| cx.need(On::Db(if db.is_empty() { "admin" } else { db }), act))
}
pub(super) fn known(cat: &Catalog, list: &[Name]) -> Res<()> {
    let gone: Vec<String> = list.iter().filter(|r| !rights::role_exists(cat, r)).map(|r| format!("{}@{}", r.0, r.1)).collect();
    match &gone[..] {
        [] => Ok(()),
        [one] => err(ROLE_NOT_FOUND, format!("Could not find role: {one}")),
        _ => err(ROLE_NOT_FOUND, format!("Could not find roles: {}", gone.join(", "))),
    }
}
pub(super) fn limits(cx: &mut Cx) -> Res<Option<Vec<u8>>> {
    let Some(e) = get(cx.body, b"authenticationRestrictions").filter(|e| e.t != NULL) else { return Ok(None) };
    let l = people::limits(cx.name, &e)?;
    if cx.name == "createUser" {
        auth::ranges_valid(&l)?;
    }
    cx.need(On::Db(cx.db), "setAuthenticationRestriction")?;
    Ok(Some(l))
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
