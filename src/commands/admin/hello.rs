//! What a client says and asks first: hello, a session, its own address.
use crate::base::events::{self, Event};
use crate::base::cluster_part::{self, Part};
use crate::base::clock::now_ms;
use crate::commands::auth::{self, Scram, X509};
use crate::types::bson::*;
use crate::commands::check;
use crate::commands::cmd::{Cx, MAX_WRITES};
use crate::base::err::*;
use crate::base::compress;
use crate::storage::store::Catalog;
use crate::commands::seen;
use crate::commands::status;
use std::sync::LazyLock;
use std::sync::atomic::Ordering::*;
use std::time::Duration;
use super::guesses;
use super::signin::put_certified;

/// How long clients are told a session lasts without use. txn.rs and across.rs end idle transactions by their own `IDLE`.
const SESSION_MINUTES: i32 = 30;
pub(super) fn ping(_: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    Ok(())
}
pub(super) fn start_session(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let id = new_uuid();
    let d = o.begin_el(DOC, b"id");
    o.bin("id", 4, &id);
    o.end(d);
    o.i32("timeoutMinutes", SESSION_MINUTES);
    seen::note(cx, &id);
    Ok(())
}

/// What tells a server without a replica set from others.
static ALONE: LazyLock<[u8; 12]> = LazyLock::new(random_bytes);
pub(super) fn hello(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let met = cx.sess.met;
    greet(cx, o).inspect_err(|e| {
        // it will run again on another thread, which must not take it for the second one
        if e.code == OFFLOAD {
            cx.sess.met = met;
        }
    })
}
fn greet(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let client = get(cx.body, b"client");
    if client.is_some() && cx.sess.met && !cx.waited() {
        return err(CLIENT_METADATA_CANNOT_BE_MUTATED, "The client metadata document may only be sent in the first hello");
    }
    check::hello(cx.name, cx.body)?;
    // first: having to wait for it starts the command over
    let cat = if [&b"saslSupportedMechs"[..], b"speculativeAuthenticate"].iter().any(|k| get(cx.body, k).is_some()) { Some(cx.srv.db.catalog()?) } else { None };
    if let Some(c) = client {
        cx.srv.clients.introduce(&cx.sess.who, c.v);
    }
    cx.sess.met = true;
    await_change(cx)?;
    agree_on_compression(cx, o);
    if get(cx.body, b"helloOk").is_some_and(|e| !e.is_nullish()) {
        o.bool("helloOk", true);
    }
    put_server(cx, o);
    if let (Some(u), Some(cat)) = (get(cx.body, b"saslSupportedMechs"), &cat) {
        put_mechs(cx, cat, &u, o)?;
    }
    // the first sign-in step may ride along; when it fails the client goes the long way
    if let (Some(s), Some(cat)) = (get(cx.body, b"speculativeAuthenticate").filter(|s| s.t != NULL), &cat) {
        sign_in_early(cx, cat, &s, o)?;
    }
    Ok(())
}
/// A client that says which state of the server it has seen hears of the next change as soon as there is one.
fn await_change(cx: &mut Cx) -> Res<()> {
    let (seen, most) = (get(cx.body, b"topologyVersion").filter(|e| e.t == DOC), get(cx.body, b"maxAwaitTimeMS").and_then(|e| e.as_i64()));
    if cx.sess.exhaust && most.is_none() {
        return err(51756, "An isMaster or hello request with exhaust must specify 'maxAwaitTimeMS'");
    }
    // a router has numbers of its own for the same mistakes
    let (unpaired, ahead, who) = if cluster_part::part() == Part::Router { (51760, 51761, "mongos") } else { (31368, 31382, "server") };
    let (seen, most) = match (seen, most) {
        (None, None) => return Ok(()),
        (Some(_), None) => return err(unpaired, "A request with a 'topologyVersion' must include 'maxAwaitTimeMS'"),
        (None, Some(_)) => return err(unpaired, "A request with 'maxAwaitTimeMS' must include a 'topologyVersion'"),
        (Some(v), Some(m)) => (v, m),
    };
    let (process, now) = cx.srv.repl.as_ref().map_or((*ALONE, 0), |r| (r.process, r.counter.load(Acquire) as i64));
    if get(seen.v, b"processId").is_none_or(|p| p.v != process) {
        return Ok(());
    }
    let seen = opt_int(seen.v, "counter", -1);
    if seen > now {
        return err(ahead, format!("Received a topology version with counter: {seen} which is greater than the {who} topology version counter: {now}"));
    }
    if seen == now && let Some(wait) = cx.later(Duration::from_millis(most as u64)) {
        return Err(wait);
    }
    Ok(())
}
/// Without the field a client hears again what was agreed on.
fn agree_on_compression(cx: &mut Cx, o: &mut Vec<u8>) {
    if let Some(c) = get(cx.body, b"compression").filter(|c| !c.is_nullish()) {
        cx.sess.packs = compress::common(c.items().filter_map(|x| x.as_str()));
    }
    let common = cx.sess.packs.clone();
    if !common.is_empty() {
        o.raw(ARRAY, b"compression", &V::array(common.into_iter().map(V::str)).b);
    }
}
/// What kind of server this is, and what it can take.
fn put_server(cx: &Cx, o: &mut Vec<u8>) {
    let old = cx.name != "hello";
    match &cx.srv.repl {
        Some(r) => r.hello(cx.srv, old, o),
        None => {
            o.bool(if old { "ismaster" } else { "isWritablePrimary" }, true);
            if cluster_part::part() == Part::Router {
                o.str("msg", "isdbgrid");
            }
            let d = o.begin_el(DOC, b"topologyVersion");
            o.raw(OID, b"processId", &*ALONE);
            o.i64("counter", 0);
            o.end(d);
        }
    }
    o.i32("maxBsonObjectSize", MAX_DOC as i32);
    o.i32("maxMessageSizeBytes", MAX_MSG as i32);
    o.i32("maxWriteBatchSize", MAX_WRITES as i32);
    o.date("localTime", now_ms());
    o.i32("logicalSessionTimeoutMinutes", SESSION_MINUTES);
    o.int("connectionId", cx.sess.id);
    o.i32("minWireVersion", 0);
    o.i32("maxWireVersion", 29);
    if cluster_part::part() != Part::Router {
        o.bool("readOnly", false);
    }
}
/// The ways in which the user that saslSupportedMechs names can sign in.
fn put_mechs(cx: &Cx, cat: &Catalog, user: &El, o: &mut Vec<u8>) -> Res<()> {
    events::note(Event::MechsAsked, 1);
    let name = match user.t {
        STR => user.as_str().unwrap_or("").to_string(),
        DOC if opt_str(user.v, "user").is_none() => return bad("UserName must contain a field named: user"),
        DOC => format!("{}.{}", opt_str(user.v, "db").unwrap_or(""), opt_str(user.v, "user").unwrap_or("")),
        t => return err(TYPE, format!("BSON field '{}.saslSupportedMechs' is the wrong type '{}', expected types '[string, object]'", cx.name, type_name(t))),
    };
    let m = auth::mechs(cat, &name)?;
    o.raw(ARRAY, b"saslSupportedMechs", &V::array(m.into_iter().map(V::str)).b);
    Ok(())
}
/// Takes the first step of a sign-in that came along. If it can't be taken the reply says nothing of it.
fn sign_in_early(cx: &mut Cx, cat: &Catalog, step: &El, o: &mut Vec<u8>) -> Res<()> {
    if step.t != DOC {
        return err(TYPE, format!("BSON field '{}.speculativeAuthenticate' is the wrong type '{}', expected type 'object'", cx.name, type_name(step.t)));
    }
    let s = step.v;
    match iter(s).next().map(|e| e.key) {
        None => return bad(format!("{}.speculativeAuthenticate must be a non-empty Object", cx.name)),
        Some(b"saslStart" | b"authenticate") => {}
        Some(k) => return err(51769, format!("Unknown speculativeAuthenticate command '{}'", String::from_utf8_lossy(k))),
    }
    let mark = o.len();
    let mech = opt_str(s, "mechanism").unwrap_or("");
    status::signed_in(mech, true, Option::None);
    let d = o.begin_el(DOC, b"speculativeAuthenticate");
    let r = if get(s, b"saslStart").is_some() && mech == X509 {
        auth::certificate_step(cat, cx.sess, opt_str(s, "db").unwrap_or(""), s, o)
    } else if get(s, b"saslStart").is_some() {
        // (after as many wrong passwords as a connection may send, saslStart ends it)
        if cx.sess.wrong >= guesses::EACH { auth::auth_failed() } else { Scram::start(cat, opt_str(s, "db").unwrap_or(""), cx.sess.line, s, o).map(|x| cx.sess.scram = Some(x)) }
    } else if get(s, b"authenticate").is_some() && mech == X509 {
        auth::certificate(cat, cx.sess, "$external", opt_str(s, "user")).map(|n| put_certified(&n, o))
    } else {
        auth::auth_failed()
    };
    match r {
        Ok(()) => {
            o.end(d);
            if mech == X509 {
                status::signed_in(mech, true, Some(true));
            }
            if let Some(s) = &mut cx.sess.scram {
                s.early = true;
            }
        }
        Err(_) => o.truncate(mark),
    }
    Ok(())
}
pub(super) fn whatsmyuri(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.str("you", &cx.sess.who.addr);
    Ok(())
}
