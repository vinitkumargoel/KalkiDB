//! The log of what agents do, on each member for itself. The dashboard shows it.
use super::Agent;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::doors::run::{self, ask};
use crate::doors::web_server::Peer;
use crate::types::bson::*;

/// The oldest entries go when it is full.
const LOG: (&str, &str) = ("local", "agentLog");
const LOG_SIZE: i64 = 32 << 20;

/// How a call ended.
pub(super) enum End<'a> {
    Ok,
    /// A person has to approve it.
    Asked,
    /// It was not allowed, and why.
    Refused(&'a str),
    Failed(&'a str),
}
impl End<'_> {
    pub fn put(&self, o: &mut Vec<u8>) {
        let (outcome, why) = match self {
            End::Ok => ("ok", ""),
            End::Asked => ("asked", ""),
            End::Refused(why) => ("refused", *why),
            End::Failed(why) => ("failed", *why),
        };
        o.str("outcome", outcome);
        if !why.is_empty() {
            o.str("why", &why.chars().take(300).filter(|c| *c != '\0').collect::<String>());
        }
    }
}
/// Writes down what an agent did or tried, which is on the disk when this returns. `client`: the program it says it is. `tool`: the one it
/// used, if it came so far. `rest` adds how that ended, and more.
pub(super) fn note(srv: &Server, a: &Agent, client: &str, peer: &Peer, tool: &str, rest: impl FnOnce(&mut Vec<u8>)) -> Res<()> {
    let short = |s: &str, n: usize| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    let entry = doc(|o| {
        o.date("ts", now_ms());
        o.str("agent", &a.key.id);
        o.str("label", &a.key.label);
        o.str("client", &short(client, 100));
        o.str("from", &peer.client.to_string());
        if !tool.is_empty() {
            o.str("tool", &short(tool, 64));
        }
        rest(o);
    });
    write(srv, &entry)
}
fn write(srv: &Server, entry: &[u8]) -> Res<()> {
    let mut s = run::own_session(srv);
    if srv.db.any(&format!("{}.{}", LOG.0, LOG.1))?.is_none() {
        let make = doc(|o| {
            o.str("create", LOG.1);
            o.bool("capped", true);
            o.i64("size", LOG_SIZE);
            o.str("$db", LOG.0);
        });
        // another one may have been faster
        ask(srv, &mut s, &make).or_else(|e| if e.code == NAMESPACE_EXISTS { Ok(vec![]) } else { Err(e) })?;
    }
    let r = ask(
        srv,
        &mut s,
        &doc(|o| {
            o.str("insert", LOG.1);
            o.raw(ARRAY, b"documents", &V::array([V::own(DOC, entry.to_vec())]).b);
            o.str("$db", LOG.0);
        }),
    )?;
    match get(&r, b"writeErrors").and_then(|e| e.items().next()) {
        Some(e) => err(opt_int(e.v, "code", 1) as i32, opt_str(e.v, "errmsg").unwrap_or("")),
        None => Ok(()),
    }
}
/// The newest entries, of one agent or all, and when each agent was here last, unless only what is `recent` is wanted.
pub(super) fn past(srv: &Server, id: Option<&str>, recent: bool, o: &mut Vec<u8>) -> Res<()> {
    let list = |body: Vec<u8>| -> Res<Vec<u8>> { Ok(get_path(&ask(srv, &mut run::own_session(srv), &body)?, b"cursor.firstBatch").map_or(EMPTY, |b| b.v).to_vec()) };
    let end = |o: &mut Vec<u8>| {
        o.doc("$readPreference", &doc(|o| o.str("mode", "secondaryPreferred")));
        o.str("$db", LOG.0);
    };
    let newest = list(doc(|o| {
        o.str("find", LOG.1);
        o.doc("filter", &doc(|o| id.iter().for_each(|id| o.str("agent", id))));
        o.doc("sort", &doc(|o| o.i32("$natural", -1)));
        o.i32("limit", 200);
        o.i32("batchSize", 200);
        end(o);
    }))?;
    o.raw(ARRAY, b"log", &newest);
    if recent {
        return Ok(());
    }
    let group = doc(|o| {
        o.str("_id", "$agent");
        o.doc("last", &doc(|o| o.str("$last", "$ts")));
        o.doc("calls", &doc(|o| o.i32("$sum", 1)));
    });
    let last = list(doc(|o| {
        o.str("aggregate", LOG.1);
        o.raw(ARRAY, b"pipeline", &V::array([V::own(DOC, doc(|o| o.doc("$group", &group)))]).b);
        o.doc("cursor", &doc(|o| o.i32("batchSize", 10_000)));
        end(o);
    }))?;
    o.raw(ARRAY, b"last", &last);
    Ok(())
}
