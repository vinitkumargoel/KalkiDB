//! Commands that a router sends to the config servers for one of its users. They run with the rights of that user, though the
//! connection is one of a member. The router's side is in sharding/permit.rs.
use crate::commands::auth;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::storage::people::User;
use crate::commands::rights;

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
    s.makes_keys = opt_bool(a.v, "makesKeys", false);
    let roles: Vec<_> = mine.iter().flat_map(|u| u.roles.iter().cloned()).collect();
    s.privs = rights::privileges(&cat, &roles);
    Ok(())
}
/// After such a command the connection is one of a member again.
pub fn restore(cx: &mut Cx) {
    let s = &mut *cx.sess;
    if std::mem::take(&mut s.acts) {
        s.makes_keys = false;
        auth::be_member(s);
    }
}
