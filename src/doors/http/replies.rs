//! What the door reads and writes: JSON or BSON, whichever the program wants, and errors in the form of a command that failed.
use super::data_api;
use super::places::{Full, Room};
use crate::base::err::*;
use crate::commands::cmd::{Server, write_error};
use crate::doors::web_server::{Answer, Request};
use crate::types::ejson;
use crate::types::bson::*;

pub(super) const BSON: &str = "application/bson";
const JSON: &str = "application/json";
pub(super) const BAD: &str = "400 Bad Request";
pub(super) const LIMIT: &str = "429 Too Many Requests";
pub(super) const BUSY: &str = "503 Service Unavailable";

/// Why a command is not carried out.
pub(super) struct No {
    pub status: &'static str,
    /// MongoDB's.
    pub code: i32,
    pub why: String,
}
impl No {
    pub fn new(status: &'static str, code: i32, why: impl Into<String>) -> No {
        No { status, code, why: why.into() }
    }
    /// The request itself is wrong.
    pub fn bad(why: impl Into<String>) -> No {
        No::new(BAD, PARSE, why)
    }
    pub fn answer(self, r: &Request) -> Answer {
        match self.status {
            BUSY => busy(r),
            LIMIT => too_many(r, &Full { why: self.why, secs: 1 }),
            _ => refuse(r, self.status, self.code, &self.why),
        }
    }
}

/// Does the sender want BSON? If it doesn't say, it gets what it sends.
fn wants_bson(r: &Request) -> bool {
    if r.accept.contains(BSON) { true } else { r.is(BSON) && !r.accept.contains(JSON) }
}
/// Is the request of a kind that can be read?
pub(super) fn reads(r: &Request) -> bool {
    r.is(JSON) || r.is(data_api::EJSON) || data_api::action(&r.path).is_none() && r.is(BSON)
}
pub(super) fn write(r: &Request, code: &'static str, d: Vec<u8>) -> Answer {
    let more = "Cache-Control: no-store\r\n".to_string();
    if wants_bson(r) {
        return Answer { code, kind: BSON, more, body: d };
    }
    let mut body = vec![];
    match ejson::write_exact(&d, &mut body) {
        Ok(()) => Answer { code, kind: JSON, more, body },
        // what was done is done: say that the answer alone is missing
        Err(e) => {
            body.clear();
            let _ = ejson::write_exact(&problem(e.code, &format!("The command ran, but its reply can't be written as JSON: {}. Ask for {BSON}.", e.msg)), &mut body);
            Answer { code: "500 Internal Server Error", kind: JSON, more, body }
        }
    }
}
pub(super) fn problem(code: i32, why: &str) -> Vec<u8> {
    doc(|o| write_error(&Err { code, msg: why.into(), extra: vec![] }, o))
}
/// An answer from the door itself, in the form of a command that failed.
pub(super) fn refuse(r: &Request, status: &'static str, code: i32, why: &str) -> Answer {
    if data_api::action(&r.path).is_some() {
        return data_api::refuse(status, code, why);
    }
    write(r, status, problem(code, why))
}
pub(super) fn busy(r: &Request) -> Answer {
    let mut a = refuse(r, BUSY, SHUTDOWN_IN_PROGRESS, "The server is busy. Try again.");
    a.more.push_str("Retry-After: 1\r\n");
    a
}
/// For a member of a replica set that may not know who has lost his rights since.
pub(super) fn behind(r: &Request) -> Answer {
    let mut a = refuse(r, BUSY, NOT_READY, "This member of the replica set has not had the newest data for a while. Ask another one.");
    a.more.push_str("Retry-After: 1\r\n");
    a
}
/// Whether the server is there, for whoever looks after it. It tells programs too if a write that was sent twice is done once.
pub(super) fn health(srv: &Server, r: &Request) -> Answer {
    write(
        r,
        "200 OK",
        doc(|o| {
            o.bool("retryableWrites", srv.repl.is_some());
            o.f64("ok", 1.0);
        }),
    )
}
pub(super) fn too_many(r: &Request, full: &Full) -> Answer {
    let mut a = refuse(r, LIMIT, SHUTDOWN_IN_PROGRESS, &full.why);
    a.more.push_str(&format!("Retry-After: {}\r\n", full.secs.max(1)));
    a
}
/// The document in a body.
pub(super) fn read_body(r: &Request, body: Vec<u8>, room: &mut Room) -> Result<Vec<u8>, No> {
    if r.is(BSON) {
        return match validate_sent(&body) {
            Ok(d) if d.len() == body.len() => Ok(body),
            _ => Err(No::new(BAD, INVALID_BSON, "This is no BSON document.")),
        };
    }
    if !room.more(2 * body.len()) {
        return Err(No::new(BUSY, SHUTDOWN_IN_PROGRESS, String::new()));
    }
    match ejson::read_sent(&body) {
        // (JSON can say what BSON can't, such as a name with a NUL in it)
        Ok(d) if validate_sent(&d).is_ok_and(|v| v.len() == d.len()) => Ok(d),
        Ok(_) => Err(No::new(BAD, INVALID_BSON, "This JSON is no valid document.")),
        Err(e) => Err(No::bad(format!("This is no valid JSON: {}", e.msg))),
    }
}

// ---- the replies of commands ----

/// Does a reply say that its command failed?
pub(super) fn failed(reply: &[u8]) -> bool {
    !get(reply, b"ok").is_some_and(|x| x.truthy())
}
/// The status that fits a reply.
pub(super) fn status(reply: &[u8]) -> &'static str {
    match opt_int(reply, "code", 0) {
        _ if !failed(reply) => "200 OK",
        c if c == UNAUTHORIZED as i64 => "403 Forbidden",
        _ => BAD,
    }
}
/// The first error in a reply, also one of a single statement.
pub(super) fn first_error(o: &[u8]) -> Option<Vec<u8>> {
    if failed(o) {
        return Some(o.into());
    }
    let e = match get(o, b"writeErrors") {
        Some(l) => iter(l.v).next(),
        // bulkWrite tells them in its cursor
        None if opt_int(o, "nErrors", 0) > 0 => {
            return Some(
                get(o, b"cursor")
                    .and_then(|c| get(c.v, b"firstBatch"))
                    .and_then(|l| iter(l.v).find(|e| e.t == DOC && failed(e.v)))
                    .map_or_else(|| problem(UNKNOWN_ERROR, "Some of the statements failed."), |e| one_error(e.v)),
            );
        }
        None => None,
    };
    e.filter(|e| e.t == DOC).map(|e| one_error(e.v))
}
fn one_error(e: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.f64("ok", 0.0);
        iter(e).filter(|f| !matches!(f.key, b"index" | b"idx" | b"ok" | b"n" | b"nModified")).for_each(|f| o.el(&f));
    })
}
