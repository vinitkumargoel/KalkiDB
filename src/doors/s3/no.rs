//! Refusals, with the codes that programs for S3 know.
use super::xml::escaped;
use crate::base::err::*;
use crate::doors::files::{locks, room};
use crate::base::report;
use crate::doors::limits::Meter;
use crate::doors::web_server::{Answer, lock};
use std::io;
use std::sync::{LazyLock, Mutex};

/// Why a request was not carried out.
#[derive(Debug)]
pub struct No {
    /// The status, as "404 Not Found".
    pub status: &'static str,
    /// The word that programs look at.
    pub code: &'static str,
    pub why: String,
    /// More headers, each with its line break.
    pub more: String,
}
pub fn no(status: &'static str, code: &'static str, why: impl Into<String>) -> No {
    No { status, code, why: why.into(), more: String::new() }
}
pub fn invalid(why: impl Into<String>) -> No {
    no("400 Bad Request", "InvalidArgument", why)
}
pub fn denied(why: impl Into<String>) -> No {
    no("403 Forbidden", "AccessDenied", why)
}
pub fn no_key() -> No {
    no("404 Not Found", "NoSuchKey", "There is no file with this key.")
}
pub fn no_bucket() -> No {
    no("404 Not Found", "NoSuchBucket", "There is no bucket with this name.")
}
pub fn not_here(what: &str) -> No {
    no("501 Not Implemented", "NotImplemented", format!("KalkiDB doesn't have this part of S3: {what}."))
}
pub fn busy() -> No {
    No { more: "Retry-After: 1\r\n".into(), ..no("503 Service Unavailable", "SlowDown", "The server has too many requests at a time. Try again.") }
}
/// Something is wrong here that no other request would change. What it is goes to the log alone: it can name folders of this machine.
fn broken(why: &str) -> No {
    static TOLD: LazyLock<Mutex<Meter>> = LazyLock::new(Mutex::default);
    if lock(&TOLD).tells() {
        report::say('W', "STORAGE", &format!("s3: a request failed: {why}. Others that fail soon after it are not told of"));
    }
    no("500 Internal Server Error", "InternalError", "The server could not do this. Its log says why.")
}
/// The database could not do it.
impl From<Err> for No {
    fn from(e: Err) -> No {
        match e.code {
            // what a full disk gives
            14031 => no("507 Insufficient Storage", "InsufficientStorage", "The server's disk is full."),
            room::FULL => no("403 Forbidden", "QuotaExceeded", e.msg),
            locks::LOCKED => denied(e.msg),
            locks::NO_LOCKS => no("400 Bad Request", "InvalidRequest", "Bucket is missing Object Lock Configuration"),
            locks::NEEDS_VERSIONS => no("409 Conflict", "InvalidBucketState", e.msg),
            NS_NOT_FOUND => no_bucket(),
            WRITE_CONFLICT => no("409 Conflict", "OperationAborted", e.msg),
            NOT_PRIMARY | NOT_READY | SHUTDOWN_IN_PROGRESS | STEPPED_DOWN | WRITE_CONCERN_TIMEOUT | INTERRUPTED_AT_SHUTDOWN | HOST_UNREACHABLE => no("503 Service Unavailable", "ServiceUnavailable", e.msg),
            // (who began this has lost his right to it meanwhile: files/which.rs)
            UNAUTHORIZED => denied(e.msg),
            _ => broken(&e.msg),
        }
    }
}
/// The blob store could not do it, or the sender has gone, who won't read this then.
impl From<io::Error> for No {
    fn from(e: io::Error) -> No {
        match e.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => no("400 Bad Request", "IncompleteBody", "The body of the request is not as its headers say."),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => no("400 Bad Request", "RequestTimeout", "Nothing of the body came for too long."),
            // (drives with files are missing: storage/spread)
            io::ErrorKind::NotConnected => no("503 Service Unavailable", "ServiceUnavailable", "Too many of the drives with stored files are missing."),
            _ => Err::from(e).into(),
        }
    }
}
impl No {
    /// `id`: of the request, as in the header.
    pub fn answer(self, resource: &str, id: &str) -> Answer {
        let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{}</Code><Message>{}</Message><Resource>{}</Resource><RequestId>{id}</RequestId></Error>", self.code, escaped(&self.why), escaped(resource));
        Answer { code: self.status, kind: "application/xml", more: self.more, body: body.into() }
    }
}
