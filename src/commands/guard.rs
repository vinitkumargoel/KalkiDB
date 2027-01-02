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
    let who: Vec<&[u8]> = get(a.v, b"users").iter().flat_map(|u| u.items()).map(|u| u.v).collect();
    // (a router of an older version says no id)
    let is = |w: &[u8], u: &User| (opt_str(w, "user"), opt_str(w, "db")) == (Some(&u.name), Some(&u.db)) && get(w, b"id").is_none_or(|id| uuid_in(&id) == Some(u.id));
    let mine: Vec<&User> = cat.users.iter().map(|u| &**u).filter(|u| who.iter().any(|w| is(w, u))).collect();
    let s = &mut *cx.sess;
    s.acts = true;
    s.users = mine.iter().map(|u| (u.name.clone(), u.db.clone())).collect();
    s.ids = mine.iter().map(|u| u.id).collect();
    s.local = opt_bool(a.v, "local", false);
    s.vouched = opt_bool(a.v, "looked", false);
    s.makes_keys = opt_bool(a.v, "makesKeys", false);
    let mut roles: Vec<_> = mine.iter().flat_map(|u| u.roles.iter().cloned()).collect();
    // one whose certificate says what it may do is not among the users that are kept
    if let [w] = who[..]
        && get(w, b"id").is_some_and(|id| uuid_in(&id) == Some(auth::BY_CERT))
        && let (Some(user), Some(db)) = (opt_str(w, "user"), opt_str(w, "db"))
    {
        s.users = vec![(user.into(), db.into())];
        s.ids = vec![auth::BY_CERT];
        roles = get(w, b"roles").iter().flat_map(|r| r.items()).filter_map(|r| Some((opt_str(r.v, "role")?.to_string(), opt_str(r.v, "db")?.to_string()))).collect();
    }
    s.privs = rights::privileges(&cat, &roles);
    Ok(())
}
/// After such a command the connection is one of a member again.
pub fn restore(cx: &mut Cx) {
    let s = &mut *cx.sess;
    if std::mem::take(&mut s.acts) {
        (s.makes_keys, s.vouched) = (false, false);
        auth::be_member(s);
    }
}
