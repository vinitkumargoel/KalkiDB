//! The cluster time: the newest moment that this server has heard of, and what goes along with commands and answers.
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::types::bson::*;
use super::set::PATIENCE;
use super::srv;
use std::cell::Cell;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::*;

thread_local! {
    /// The newest moment that answers to the running command spoke of.
    static HEARD: Cell<u64> = const { Cell::new(0) };
}
/// The newest cluster time this process has heard of, where it has no log to keep that.
static CLOCK: AtomicU64 = AtomicU64::new(0);
pub fn clock() -> u64 {
    match srv().filter(|_| part() != Part::Router) {
        Some(s) => s.db.log.clock(),
        None => CLOCK.load(Relaxed),
    }
}
/// The same for a moment that must not be long past. A router that has just started asks for it.
pub fn now() -> Res<u64> {
    if clock() == 0
        && let Some(m) = srv().and_then(|s| s.mesh.as_ref())
    {
        m.config()?.ask(
            &doc(|o| {
                o.i32("ping", 1);
                o.str("$db", "admin");
            }),
            PATIENCE,
        )?;
    }
    Ok(clock())
}
pub fn hear(t: u64) {
    match srv().filter(|_| part() != Part::Router) {
        Some(s) => s.db.log.advance(t),
        None => _ = CLOCK.fetch_max(t, Relaxed),
    }
}
/// Adds the time that the other side shall not be behind of.
pub fn put_clock(o: &mut Vec<u8>) {
    let now = clock();
    if now > 0 {
        let d = o.begin_el(DOC, b"$clusterTime");
        o.raw(TS, b"clusterTime", &now.to_le_bytes());
        let g = o.begin_el(DOC, b"signature");
        o.raw(BIN, b"hash", &[&[20, 0, 0, 0, 0][..], &[0; 20]].concat());
        o.i64("keyId", 0);
        o.end(g);
        o.end(d);
    }
}
/// Begins to listen for operation times. Returns what was heard so far.
pub fn listen() -> u64 {
    HEARD.replace(0)
}
pub(super) fn note(d: &[u8]) {
    if let Some(t) = get(opt_doc(d, "$clusterTime"), b"clusterTime").filter(|e| e.t == TS) {
        hear(rd64(t.v));
    }
    if let Some(t) = get(d, b"operationTime").filter(|e| e.t == TS) {
        HEARD.set(HEARD.get().max(rd64(t.v)));
    }
}
/// Adds the times to a router's answer.
pub fn put_times(o: &mut Vec<u8>) {
    let (now, op) = (clock(), listen());
    if now == 0 {
        return;
    }
    put_clock(o);
    o.raw(TS, b"operationTime", &(if op == 0 { now } else { op }).to_le_bytes());
}
