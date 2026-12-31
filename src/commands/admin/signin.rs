//! Signing in and out, and who a connection belongs to.
use crate::base::clock::now_ms;
use crate::commands::auth::{self, Scram, X509};
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights;
use crate::base::report::say;
use crate::commands::status;
use crate::storage::people::put_roles;
use crate::commands::users;
use super::guesses;
use std::time::Duration;
use std::sync::atomic::{AtomicI64, Ordering::*};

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
    let n = auth::certificate(&*cx.srv.db.catalog()?, cx.sess, cx.db, opt_str(cx.body, "user")).inspect_err(|e| failed(cx.sess.cert.as_ref().map_or("no certificate", |c| &c.name), &cx.sess.who.addr, e))?;
    status::signed_in(X509, false, Some(true));
    put_certified(&n, o);
    Ok(())
}
/// Notes a failed sign-in, once a second at most: a guessing run must not fill the disk with these.
fn failed(who: &str, addr: &str, e: &Err) {
    // the second of the last one, whatever connection it was on
    static LAST: AtomicI64 = AtomicI64::new(0);
    if LAST.swap(now_ms() / 1000, Relaxed) != now_ms() / 1000 {
        say('I', "ACCESS", &format!("sign-in failed for {who:?} from {addr}: {}", e.msg));
    }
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
    if cx.waited() {
        // the password was wrong, and this is only about when to say so
        return cx.later(Duration::ZERO).map_or_else(auth::auth_failed, Err);
    }
    let cat = cx.srv.db.catalog()?; // first: having to wait for it starts the command over
    let Some(mut s) = cx.sess.scram.take() else { return err(PROTOCOL_ERROR, "No SASL session state found") };
    if s.who().1 != cx.db {
        return auth::auth_failed(); // it belongs to another database
    }
    let done = s.step(cx.body, o).and_then(|done| if done { s.admit(&cat, cx.sess).map(|_| true) } else { Ok(false) });
    if matches!(done, Ok(true)) {
        status::signed_in(s.mech.name(), s.early, Some(true));
    }
    if let Err(e) = &done {
        failed(&format!("{}@{}", s.who().0, s.who().1), &cx.sess.who.addr, e);
        cx.sess.wrong += 1;
        let pause = guesses::wrong(cx.sess.client);
        if e.code == AUTHENTICATION_FAILED && !pause.is_zero() && let Some(wait) = cx.later(pause) {
            return Err(wait);
        }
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
    t.reload().or_else(|e| err(INVALID_SSL_CONFIGURATION, e))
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
