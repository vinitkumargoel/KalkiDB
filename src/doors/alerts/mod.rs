//! Alerts by email, Slack and webhook: when the disk fills up, a backup fails or a member goes down. The command manageAlerts, with
//! which scripts and the dashboard set them, and the thread that looks and sends (checks.rs, watch.rs, send.rs, smtp.rs).
mod checks;
mod send;
mod settings;
mod smtp;
mod watch;

use super::run;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::rights::On;
use crate::types::bson::*;
pub(super) use settings::{KEEPER, keep, kept};
use std::sync::Arc;

pub(super) fn start(srv: &Arc<Server>) {
    watch::start(srv);
}

const ACTIONS: [&str; 5] = ["get", "setRules", "setChannel", "deleteChannel", "test"];

/// The command manageAlerts. "get" shows the settings and what is wrong now, "setRules" says what to look at, "setChannel" adds or
/// changes a place that is told, "deleteChannel" removes one and "test" sends a message to one. Passwords and addresses of Slack
/// are never shown again. Nothing that it doesn't understand passes silently: someone would wait for alerts that never come.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() == Part::Router {
        return bad("Alerts are set on the servers that hold the data, not through mongos.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in anyone could have this server send messages. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageAlerts has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    cx.need(On::Cluster, if what == "get" { "serverStatus" } else { "setParameter" })?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let done = run::as_sender(cx, "manageAlerts", |srv, _, o| settings::manage(srv, what, &by, body, o))?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"rules" => what == "setRules" && e.t == DOC,
            b"repeatHours" => what == "setRules" && e.is_num(),
            b"resolved" => what == "setRules" && e.t == BOOL,
            b"channel" => what == "setChannel" && e.t == DOC,
            b"id" => matches!(what, "deleteChannel" | "test") && e.t == STR,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!("\"{}\" has no place in \"{what}\", or is wrong.", String::from_utf8_lossy(e.key)));
        }
    }
    Ok(())
}
