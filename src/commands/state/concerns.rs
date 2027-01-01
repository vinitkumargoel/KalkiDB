//! The default read and write concern of the set.
use crate::base::clock::now_ms;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::session::{self, CUSTOM, Concern, IMPLICIT, W};
use super::{READ, WRITE, in_use, set_use, own};
use super::system::keep;

// The usual read and write concern

pub(super) const SETTINGS_OF_ALL: &str = "config.settings";
pub(super) const CONCERNS_ID: &str = "ReadWriteConcernDefaults";
#[derive(Clone, Default)]
pub(super) struct Concerns {
    pub(super) read: Option<&'static str>,
    pub(super) write: Option<Concern>,
    /// When they were set: the optime, and by the clock. And when this member heard of it.
    pub(super) at: Option<u64>,
    pub(super) wall: i64,
    pub(super) seen: i64,
}

pub(super) fn level(l: &str) -> Option<&'static str> {
    ["local", "available", "majority"].into_iter().find(|x| *x == l)
}
pub(super) fn put_concerns(c: Concerns) {
    let (read, write) = (c.read.is_some(), c.write.is_some());
    *own().concerns.write().unwrap() = c;
    set_use(READ, read);
    set_use(WRITE, write);
}
/// Inside an application, writes that say nothing about it do not wait for the disk, whether there are transactions or not. A
/// member of a replica set would wait until a majority has them, which here is this disk.
#[cfg(feature = "embed")]
pub fn no_waiting() {
    let mut c = own().concerns.read().unwrap().clone();
    c.write.get_or_insert(Concern { w: W::N(1), j: false, most: 0, from: CUSTOM });
    put_concerns(c);
}
pub fn has_read_default() -> bool {
    in_use(READ)
}
/// Has somebody said how far writes have to get that say nothing about it?
pub fn has_write_default() -> bool {
    in_use(WRITE)
}
/// The level that reads have which name none.
pub fn read_default() -> &'static str {
    own().concerns.read().unwrap().read.unwrap_or("")
}
fn no_set(cx: &Cx) -> Res<()> {
    if cx.srv.repl.is_some() { Ok(()) } else { err(51300, format!("'{}' is not supported on standalone nodes.", cx.name)) }
}
fn show_concerns(cx: &Cx, o: &mut Vec<u8>) {
    let c = own().concerns.read().unwrap().clone();
    let r = o.begin_el(DOC, b"defaultReadConcern");
    o.str("level", c.read.unwrap_or("local"));
    o.end(r);
    let w = o.begin_el(DOC, b"defaultWriteConcern");
    match (&c.write, &cx.srv.repl) {
        (Some(w), _) => w.put(o),
        (None, Some(r)) => r.usual().put(o),
        (None, None) => Concern { w: W::Mode("majority".into()), j: false, most: 0, from: IMPLICIT }.put(o),
    }
    o.end(w);
    if let Some(at) = c.at {
        o.raw(TS, b"updateOpTime", &at.to_le_bytes());
        o.date("updateWallClockTime", c.wall);
    }
    let source = |set| if set { "global" } else { "implicit" };
    o.str("defaultWriteConcernSource", source(c.write.is_some()));
    o.str("defaultReadConcernSource", source(c.read.is_some()));
}
/// For serverStatus.
pub fn concerns(cx: &Cx) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    show_concerns(cx, &mut o);
    o.date("localUpdateWallClockTime", own().concerns.read().unwrap().seen);
    o.end(d);
    o
}
pub(super) fn get_concerns(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("inMemory", "b")])?;
    no_set(cx)?;
    show_concerns(cx, o);
    if opt_bool(cx.body, "inMemory", false) {
        o.bool("inMemory", true);
    }
    o.date("localUpdateWallClockTime", own().concerns.read().unwrap().seen);
    Ok(())
}
pub(super) fn set_concerns(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("defaultReadConcern", "o"), ("defaultWriteConcern", "o")])?;
    let given = |k: &[u8]| get(cx.body, k).filter(|e| e.t == DOC);
    let (read, write) = (given(b"defaultReadConcern"), given(b"defaultWriteConcern"));
    no_set(cx)?;
    if read.is_none() && write.is_none() {
        return bad("At least one of the \"defaultReadConcern\" or \"defaultWriteConcern\" fields must be present");
    }
    let _one = own().change.lock().unwrap();
    let mut c = own().concerns.read().unwrap().clone();
    if let Some(e) = write {
        if is_empty(e.v) {
            if c.write.is_some() {
                return err(ILLEGAL_OPERATION, "The global default write concern cannot be unset once it is set.");
            }
        } else {
            let w = Concern::parse(&e, cx.name)?;
            if w.from == IMPLICIT {
                return bad("Default write concern must have 'w' field.");
            }
            if get(e.v, b"provenance").is_some() {
                return bad("'provenance' must be unset in default write concern");
            }
            if w.w == W::N(0) {
                return bad("Unacknowledged write concern is not suitable for the default write concern");
            }
            if let Some(r) = &cx.srv.repl
                && let Err(e) = r.can_meet(&w.w)
                && e.code == UNKNOWN_REPL_WRITE_CONCERN
            {
                return Err(e);
            }
            c.write = Some(Concern { from: CUSTOM, ..w });
        }
    }
    if let Some(e) = read {
        c.read = match opt_str(e.v, "level") {
            None if is_empty(e.v) => None,
            Some(l @ ("snapshot" | "linearizable")) => return bad(format!("level: '{l}' is not suitable for the default read concern")),
            l => {
                session::read_concern(cx, &e)?;
                if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"level" | b"provenance")) {
                    return bad(format!("'{}' is not suitable for the default read concern", String::from_utf8_lossy(x.key)));
                }
                if l.is_some() && get(e.v, b"provenance").is_some() {
                    return bad("'provenance' must be unset in default read concern");
                }
                l.and_then(level)
            }
        };
    }
    (c.at, c.wall, c.seen) = (Some(cx.srv.db.log.clock().max(cx.srv.db.log.last().ts)), now_ms(), now_ms());
    let mut d = vec![];
    let at = d.begin();
    d.str("_id", CONCERNS_ID);
    if let Some(l) = c.read {
        let r = d.begin_el(DOC, b"defaultReadConcern");
        d.str("level", l);
        d.end(r);
    }
    if let Some(w) = &c.write {
        let x = d.begin_el(DOC, b"defaultWriteConcern");
        w.put(&mut d);
        d.end(x);
    }
    d.raw(TS, b"updateOpTime", &c.at.unwrap().to_le_bytes());
    d.date("updateWallClockTime", c.wall);
    d.end(at);
    keep(&cx.srv.db, SETTINGS_OF_ALL, CONCERNS_ID, Some(&d))?;
    let seen = c.seen;
    put_concerns(c);
    show_concerns(cx, o);
    o.date("localUpdateWallClockTime", seen);
    Ok(())
}
