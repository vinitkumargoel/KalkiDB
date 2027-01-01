//! Signing in and out, and who a connection belongs to.
use crate::commands::auth::{self, Scram, X509};
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights;
use crate::commands::status;
use crate::storage::people::put_roles;
use crate::commands::users;
use super::{guesses, refused};
use std::time::Instant;

pub(super) fn put_certified(name: &str, o: &mut Vec<u8>) {
    o.str("dbname", "$external");
    o.str("user", name);
}
pub(super) fn authenticate(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("mechanism", "s!"), ("user", "s")])?;
    if opt_str(cx.body, "mechanism") != Some(X509) {
        return auth::auth_failed();
    }
    status::signed_in(X509, false, Option::None);
    let n = auth::certificate(&*cx.srv.db.catalog()?, cx.sess, cx.db, opt_str(cx.body, "user")).inspect_err(|e| refused::note(cx.sess.cert.as_ref().map_or("no certificate", |c| &c.name), &cx.sess.who.addr, "", &e.msg))?;
    status::signed_in(X509, false, Some(true));
    put_certified(&n, o);
    Ok(())
}
/// Lets a proof wait for its turn, if many wrong ones came from there. Nothing of it has been looked at until then, so that neither the time
/// nor the answer tells whether it is right. An error: it waits, or has to go.
fn in_turn(cx: &mut Cx, s: &mut Scram, who: &str) -> Res<()> {
    let refuse = |cx: &mut Cx| {
        cx.fault.close = true;
        refused::note(who, &cx.sess.who.addr, "", "too many wrong passwords came from there");
        err(AUTHENTICATION_FAILED, "Too many wrong passwords came from this address. Try again in a minute.")
    };
    let Err(left) = guesses::arrives(cx.sess.client, who) else { return Ok(()) };
    let end = *s.patience.get_or_insert_with(|| Instant::now() + guesses::PATIENCE);
    let next = Instant::now() + left;
    if next > end {
        return refuse(cx);
    }
    cx.wait.again = Some(next);
    // (a time limit of the client's own ends the wait, and not by a look at the proof)
    cx.later(guesses::PATIENCE).map_or_else(|| refuse(cx), Err)
}
pub(super) fn sasl_start(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.sess.scram = None;
    if cx.sess.wrong >= guesses::EACH {
        cx.fault.close = true;
        return auth::auth_failed();
    }
    status::signed_in(opt_str(cx.body, "mechanism").unwrap_or(""), false, Option::None);
    if opt_str(cx.body, "mechanism") == Some(X509) {
        auth::certificate_step(&*cx.srv.db.catalog()?, cx.sess, cx.db, cx.body, o)?;
        status::signed_in(X509, false, Some(true));
        return Ok(());
    }
    cx.sess.scram = Some(Scram::start(&*cx.srv.db.catalog()?, cx.db, cx.sess.line, cx.body, o)?);
    Ok(())
}
pub(super) fn sasl_continue(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let cat = cx.srv.db.catalog()?; // first: having to wait for it starts the command over
    let Some(mut s) = cx.sess.scram.take() else { return err(PROTOCOL_ERROR, "No SASL session state found") };
    if s.who().1 != cx.db {
        return auth::auth_failed(); // it belongs to another database
    }
    let who = format!("{}@{}", s.who().0, s.who().1);
    let proves = s.proves();
    if proves && let Err(e) = in_turn(cx, &mut s, &who) {
        cx.sess.scram = Some(s);
        return Err(e);
    }
    let done = s.step(cx.body, o).and_then(|done| if done { s.admit(&cat, cx.sess).map(|_| true) } else { Ok(false) });
    if matches!(done, Ok(true)) {
        status::signed_in(s.mech.name(), s.early, Some(true));
        guesses::judged(cx.sess.client, &who, true);
    }
    if let Err(e) = &done {
        refused::note(&who, &cx.sess.who.addr, "", &e.msg);
        cx.sess.wrong += 1;
        guesses::judged(cx.sess.client, &who, false);
    }
    if !done? {
        cx.sess.scram = Some(s);
    }
    Ok(())
}
pub(super) fn logout(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let cat = cx.srv.db.catalog()?;
    if cx.db == "$external" && cx.sess.ids == [auth::BY_CERT] {
        cx.sess.ids.clear();
    }
    let gone: Vec<_> = cat.users.iter().filter(|u| u.db == cx.db).map(|u| u.id).collect();
    cx.sess.ids.retain(|id| !gone.contains(id));
    cx.sess.users.retain(|u| u.1 != cx.db);
    cx.sess.ver = 0;
    Ok(())
}
pub(super) fn rotate_certificates(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("message", "s")])?;
    let Some(t) = &cx.srv.tls else { return Ok(()) };
    let others = cx.srv.repl.as_ref().is_some_and(|r| r.several()) || crate::base::cluster_part::part() != crate::base::cluster_part::Part::None;
    t.reload(others).or_else(|e| err(INVALID_SSL_CONFIGURATION, e))
}
pub fn put_users(o: &mut Vec<u8>, key: &str, users: &[(String, String)]) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    for (i, (u, d)) in users.iter().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        o.str("user", u);
        o.str("db", d);
        o.end(x);
    }
    o.end(a);
}
pub(super) fn connection_status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let show = users::flag(cx, "showPrivileges", false)?;
    let cat = cx.srv.db.catalog()?;
    let given = cx.roles()?;
    let roles = rights::closure(&cat, &given);
    let d = o.begin_el(DOC, b"authInfo");
    put_users(o, "authenticatedUsers", &cx.sess.users);
    put_roles(o, "authenticatedUserRoles", &roles);
    if show {
        rights::put(o, "authenticatedUserPrivileges", &rights::privileges(&cat, &given));
    }
    o.end(d);
    // a name for this connection
    static BASE: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| u128::from_le_bytes(random_bytes()));
    let id = as_v4((*BASE ^ cx.sess.id as u128).to_le_bytes());
    o.bin("uuid", 4, &id);
    Ok(())
}
