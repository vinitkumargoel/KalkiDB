//! What the dashboard's page "Agents" asks for.
use super::agent::Agent;
use super::{changes, log};
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::doors::keys::{Changing, put_sources, sources};
use crate::doors::run;
use crate::types::bson::*;

/// `body.do` says what is to be done, and `by` who asks. Whoever may see users sees agents, and whoever may change them may change these.
pub fn manage(srv: &Server, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    if !srv.auth {
        return bad("Agents need a server that asks for a sign-in. Start it with --auth.");
    }
    run::may_see_users(srv, sess, body)?;
    let what = opt_str(body, "do").unwrap_or("");
    // these read an agent, change it and write all of it back
    let _alone = if matches!(what, "change" | "key" | "stop" | "delete") { opt_str(body, "id").map(Changing::begin).transpose()? } else { None };
    let old = || Agent::with_id(&*srv.db.catalog()?, opt_str(body, "id").unwrap_or(""));
    match what {
        "list" => list(srv, o),
        "writes" | "write" | "approve" | "refuse" => changes::manage(srv, sess, by, body, o),
        "log" => log::past(srv, opt_str(body, "id"), opt_bool(body, "recent", false), o),
        "new" => {
            let (mut a, key) = Agent::new(by);
            a.set(body)?;
            changes::managed(srv, &a, by, "made", true, || a.save(srv, sess, true, Some(&sources(body))))?;
            o.str("id", &a.key.id);
            o.str("key", &key);
            Ok(())
        }
        "change" => {
            let mut a = old()?;
            a.set(body)?;
            changes::managed(srv, &a, by, "changed", true, || a.save(srv, sess, false, Some(&sources(body))))
        }
        "key" => {
            let mut a = old()?;
            let key = a.key.renew();
            changes::managed(srv, &a, by, "new key", false, || a.save(srv, sess, false, None))?;
            o.str("key", &key);
            Ok(())
        }
        "stop" => stop(srv, sess, by, old()?, opt_bool(body, "stopped", true)),
        "stopAll" => {
            let all: Vec<String> = srv.db.catalog()?.users.iter().filter_map(|u| Agent::of(u)).map(|a| a.key.id).collect();
            all.into_iter().try_for_each(|id| {
                let _alone = Changing::begin(&id)?;
                // one may have been deleted by now (in a line of its own: stopping needs the catalog)
                let now = Agent::with_id(&*srv.db.catalog()?, &id);
                match now {
                    Ok(a) if !a.key.stopped => stop(srv, sess, by, a, true),
                    _ => Ok(()),
                }
            })
        }
        "delete" => {
            let a = old()?;
            changes::managed(srv, &a, by, "deleted", false, || a.key.delete(srv, sess))
        }
        _ => bad("The page asks for something that this server doesn't know."),
    }
}
/// Stops an agent, or lets it in again.
fn stop(srv: &Server, sess: &mut Session, by: &str, mut a: Agent, stopped: bool) -> Res<()> {
    a.key.stopped = stopped;
    changes::managed(srv, &a, by, if stopped { "stopped" } else { "started" }, false, || a.save(srv, sess, false, None))
}
fn list(srv: &Server, o: &mut Vec<u8>) -> Res<()> {
    let cat = srv.db.catalog()?;
    let all = cat.users.iter().filter_map(|u| Some((Agent::of(u)?, u))).map(|(a, u)| {
        let d = doc(|o| {
            a.key.show(o);
            a.put_settings(o);
            put_sources(u, o);
        });
        V::own(DOC, d)
    });
    o.raw(ARRAY, b"agents", &V::array(all).b);
    Ok(())
}
