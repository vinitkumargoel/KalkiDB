//! The smaller replSet commands.
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::replication::handover::after;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::storage::log::NOTE;
use crate::storage::oplog;
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

pub const NONE: &str = "not running with --replSet";
const NOT_SECONDARY: i32 = 95;

impl Repl {
    pub(super) fn wait_for(&self, cx: &Cx, what: impl Fn(&State) -> bool) -> Res<bool> {
        let end = Instant::now() + Duration::from_secs(10);
        let mut st = self.lock();
        while !what(&st) {
            if Instant::now() > end || cx.srv.quit.load(Acquire) {
                return Ok(false);
            }
            st = self.news.wait_timeout(st, Duration::from_millis(20)).unwrap().0;
            drop(st);
            crate::base::work::look()?;
            st = self.lock();
        }
        Ok(true)
    }
}
pub(super) fn none<T>() -> Res<T> {
    err(NOT_YET_INITIALIZED, "no replset config has been received")
}
pub(super) fn repl<'a>(cx: &Cx<'a>) -> Res<&'a Arc<Repl>> {
    cx.srv.repl.as_ref().map_or_else(|| err(NO_REPLICATION_ENABLED, NONE), Ok)
}
pub fn is_self(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(r) = &cx.srv.repl {
        o.raw(OID, b"id", &r.process);
    }
    Ok(())
}
/// appendOplogNote: a record that changes nothing, so that time goes on.
pub fn note(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let wrong = |k: &str, e: &El, want: &str| err(TYPE, format!("\"{k}\" had the wrong type. Expected {want}, found {}", crate::types::bson::type_name(e.t)));
    let most = match get(cx.body, b"maxClusterTime") {
        Some(e) if e.t != TS => return wrong("maxClusterTime", &e, "timestamp"),
        e => e.map(|e| u64::from_le_bytes(e.v.try_into().unwrap())),
    };
    let data = match get(cx.body, b"data") {
        Some(e) if e.t == DOC => e.v,
        Some(e) => return wrong("data", &e, "object"),
        None => return err(NO_SUCH_KEY, "Missing expected field \"data\""),
    };
    if cx.db != "admin" {
        return err(UNAUTHORIZED, "appendOplogNote may only be run against the admin database.");
    }
    let log = &cx.srv.db.log;
    if !log.replicated() {
        return err(NO_REPLICATION_ENABLED, "Must have replication set up to run \"appendOplogNote\"");
    }
    if let Some(m) = most.filter(|m| log.last().ts >= *m) {
        return err(
            STALE_CLUSTER_TIME,
            format!("Requested maxClusterTime {{ ts: Timestamp({}, {}) }} is less or equal to the last primary OpTime: {{ ts: Timestamp({}, {}) }}", m >> 32, m as u32, log.last().ts >> 32, log.last().ts as u32),
        );
    }
    log.put(NOTE, 0, 0, &oplog::noop(data))?;
    cx.reply.lsn = log.written();
    Ok(())
}
pub fn freeze(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let secs = cx.arg.as_i64().unwrap_or(0);
    let until = if secs > 0 { Some(after(secs)?) } else { None };
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if secs < 0 && st.role != Role::Primary {
        return bad("Freeze time must be non-negative");
    }
    if st.role == Role::Primary {
        return err(NOT_SECONDARY, "Cannot freeze node when primary or running for election, state: Primary");
    }
    if secs == 0 {
        o.str("info", "unfreezing");
    } else if secs == 1 {
        o.str("warning", "you really want to freeze for only 1 second?");
    }
    st.election.frozen = until;
    r.news.notify_all();
    Ok(())
}
pub fn maintenance(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    match (cx.arg.truthy(), st.role) {
        (_, Role::Primary) => return err(NOT_SECONDARY, "primaries can't modify maintenance mode"),
        (true, _) => st.health.maintenance += 1,
        (false, _) if st.health.maintenance == 0 => return err(OPERATION_FAILED, "already out of maintenance mode"),
        (false, _) => st.health.maintenance -= 1,
    }
    r.changed(cx.srv);
    Ok(())
}
pub fn sync_from(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    // as status() does: a server that has not found itself has no list of the others
    let (Some(c), Some(_)) = (&st.kept.config, st.me) else { return none() };
    let host = cx.arg.as_str().unwrap_or("");
    if host.is_empty() {
        return err(PARSE, "Cannot parse HostAndPort from empty string");
    }
    if st.role == Role::Primary {
        return err(NOT_SECONDARY, "primaries don't sync");
    }
    let host = crate::network::peer::host_port(host).map_or(host.to_string(), |(h, p)| format!("{h}:{p}"));
    match c.members.iter().position(|m| m.host == host) {
        None => err(NODE_NOT_FOUND, format!("Could not find member \"{host}\" in replica set")),
        i if i == st.me => err(INVALID_OPTIONS, "I cannot sync from myself"),
        Some(i) if c.members[i].arbiter => err(INVALID_OPTIONS, format!("Cannot sync from \"{host}\" because it is an arbiter")),
        Some(i) if !st.others[i].up(st.timeout()) => err(HOST_UNREACHABLE, format!("I cannot reach the requested member: {host}")),
        Some(i) => {
            if (st.others[i].applied.ts >> 32) + 10 < cx.srv.db.log.last().ts >> 32 {
                o.str("warning", &format!("requested member \"{host}\" is more than 10 seconds behind us"));
            }
            if let Some(s) = &st.copies.source {
                o.str("prevSyncTarget", s);
            }
            st.copies.asked = Some(host);
            r.moves.fetch_add(1, AcqRel);
            r.news.notify_all();
            Ok(())
        }
    }
}
pub fn abort_catch_up(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if st.election.catching.is_none() {
        return err(ILLEGAL_OPERATION, "The node is not in catch-up mode.");
    }
    r.reign(cx.srv, &mut st);
    Ok(())
}
pub fn resize_oplog(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(r) = &cx.srv.repl else { return err(NS_NOT_FOUND, "oplog does not exist") };
    if let Some(e) = iter(cx.body).skip(1).find(|e| !matches!(e.key, b"size" | b"minRetentionHours") && !crate::commands::cmd::generic(e.key)) {
        return err(IDL_UNKNOWN_FIELD, format!("BSON field 'replSetResizeOplog.{}' is an unknown field.", String::from_utf8_lossy(e.key)));
    }
    let (size, hours) = (get(cx.body, b"size"), get(cx.body, b"minRetentionHours"));
    for (k, e) in [("size", size), ("minRetentionHours", hours)] {
        if let Some(e) = e.filter(|e| !e.is_num()) {
            return err(TYPE, format!("BSON field 'replSetResizeOplog.{k}' is the wrong type '{}', expected types '[long, int, decimal, double]'", type_name(e.t)));
        }
    }
    if let Some(s) = size.filter(|s| s.as_f64().is_nan() || s.as_f64() < 990.0) {
        return bad(format!("BSON field 'size' value must be >= 990, actual value '{}'", crate::types::show::json(&s)));
    }
    // megabytes, so 1 PB as in MongoDB; far more would be no bytes at all once shifted into them
    const MOST: i64 = 1 << 30;
    if let Some(s) = size.filter(|s| s.as_f64() > MOST as f64) {
        return bad(format!("BSON field 'size' value must be <= {MOST}, actual value '{}'", crate::types::show::json(&s)));
    }
    if let Some(h) = hours.filter(|h| h.as_f64() < 0.0) {
        return bad(format!("BSON field 'minRetentionHours' value must be >= 0, actual value '{}'", crate::types::show::json(&h)));
    }
    let mut st = r.lock();
    r.update(&mut st, |k| {
        k.size = size.map(|s| s.as_f64() as i64).or(k.size);
        k.hours = hours.map(|h| h.as_f64()).or(k.hours);
    })?;
    st.kept.limit(&cx.srv.db);
    Ok(())
}
pub fn rollback_id(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.int("rbid", repl(cx)?.lock().kept.rollbacks);
    Ok(())
}
