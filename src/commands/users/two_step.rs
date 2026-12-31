//! `twoStep`: the second step of a user's sign-in to the dashboard. Whoever may change passwords can turn it off, for one who has lost
//! their phone. Only the dashboard turns it on, after it has seen a code: it runs the command itself, which no client can do.
use super::said::{field, flag, named};
use super::{accounts, no_such};
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::commands::rights::On;
use crate::types::bson::*;

pub(super) fn run(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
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
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name) else { return no_such(&name, cx.db) };
        u.two_step = new;
        Ok(())
    })
}
