//! `twoStep`: the second step of a user's sign-in to the dashboard. Whoever may change passwords can turn it off, for one who has lost
//! their phone. Only the dashboard turns it on, after it has seen a code: it runs the command itself, which no client can do.
use super::said::{field, flag, named};
use super::{accounts, no_such};
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::commands::rights::On;
use crate::types::bson::*;
use std::sync::Arc;

/// The steps of half a minute by which the code of a phone may be off, and its server's clock since.
const NEAR: i64 = 4;
/// Can the code of this step count after the one of `last`? A last one that lies ahead comes from a clock that was wrong: the codes up to then
/// must not all be lost.
pub fn may_follow(step: i64, last: i64) -> bool {
    step > last || last > step.saturating_add(NEAR)
}

pub(super) fn run(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    if let Some(d) = field(cx, "used", DOC)? {
        if !cx.sess.makes_keys {
            return err(UNAUTHORIZED, "Only the dashboard says which codes were used.");
        }
        return used(cx, &name, d.v);
    }
    if let Some(d) = field(cx, "back", DOC)? {
        if !cx.sess.makes_keys {
            return err(UNAUTHORIZED, "Only the dashboard says which codes were not used.");
        }
        return back(cx, &name, d.v);
    }
    let new = match field(cx, "set", DOC)? {
        Some(_) if !cx.sess.makes_keys => return err(UNAUTHORIZED, "The second step is turned on in the dashboard, which asks for a code first."),
        Some(d) => d.v.to_vec(),
        None if !flag(cx, "off", false)? => return bad("twoStep needs off: true"),
        None => vec![],
    };
    if !cx.sess.makes_keys {
        cx.need(On::Db(cx.db), "changePassword")?;
    }
    accounts(cx, |cat| {
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name).map(Arc::make_mut) else { return no_such(&name, cx.db) };
        u.two_step = new;
        Ok(())
    })
}
/// Crosses out a code, in what is there now. An error of the kind AUTHENTICATION_FAILED: it has been used, or the second step is another one.
fn used(cx: &mut Cx, name: &str, d: &[u8]) -> Res<()> {
    let gone = || err(AUTHENTICATION_FAILED, "This code has been used.");
    accounts(cx, |cat| {
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name).map(Arc::make_mut) else { return gone() };
        let now = u.two_step.clone();
        if now.is_empty() || get(&now, b"secret").map(|s| s.v) != get(d, b"secret").map(|s| s.v) {
            return gone();
        }
        let (step, spare) = (opt_i64(d, "step"), opt_str(d, "spare"));
        let last = opt_i64(&now, "step");
        let mut left: Vec<&str> = get(&now, b"spare").iter().flat_map(|l| l.items()).filter_map(|c| c.as_str()).collect();
        let fits = match (step, spare) {
            (Some(s), None) => last.is_none_or(|l| may_follow(s, l)),
            (None, Some(c)) => left.iter().position(|x| *x == c).map(|i| left.remove(i)).is_some(),
            _ => false,
        };
        if !fits {
            return gone();
        }
        u.two_step = doc(|o| {
            get(&now, b"secret").iter().for_each(|s| o.raw(s.t, b"secret", s.v));
            o.raw(ARRAY, b"spare", &V::array(left.iter().map(|c| V::str(c))).b);
            if let Some(s) = step.or(last) {
                o.i64("step", s);
            }
        });
        Ok(())
    })
}
/// A spare code that was crossed out let nobody in: it counts again, if the second step is still the same one.
fn back(cx: &mut Cx, name: &str, d: &[u8]) -> Res<()> {
    accounts(cx, |cat| {
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name).map(Arc::make_mut) else { return Ok(()) };
        let (now, code) = (u.two_step.clone(), opt_str(d, "spare").unwrap_or(""));
        let same = !now.is_empty() && get(&now, b"secret").map(|s| s.v) == get(d, b"secret").map(|s| s.v);
        let mut all: Vec<&str> = get(&now, b"spare").iter().flat_map(|l| l.items()).filter_map(|c| c.as_str()).collect();
        // (with new spare codes since, the old ones are void)
        let as_before = get(d, b"left").is_some_and(|l| l.items().filter_map(|c| c.as_str()).filter(|c| *c != code).any(|c| all.contains(&c)) || all.is_empty());
        if !same || !as_before || code.is_empty() || all.contains(&code) {
            return Ok(());
        }
        all.push(code);
        u.two_step = doc(|o| {
            iter(&now).filter(|e| e.key != b"spare").for_each(|e| o.raw(e.t, e.key, e.v));
            o.raw(ARRAY, b"spare", &V::array(all.iter().map(|c| V::str(c))).b);
        });
        Ok(())
    })
}
fn opt_i64(d: &[u8], k: &str) -> Option<i64> {
    get(d, k.as_bytes())?.as_i64()
}
