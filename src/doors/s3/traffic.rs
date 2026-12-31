//! What goes through the S3 door: sums for serverStatus and filesStatus, the newest requests for the dashboard, and a line in the log for
//! each if somebody wants that. Sums and requests are only in memory, and begin anew with the server.
use super::keys::S3Key;
use super::{Method, Query};
use crate::base::clock::now_ms;
use crate::base::events::{Event, note_kind, seen_kind};
use crate::commands::cmd::Server;
use crate::commands::diary;
use crate::doors::web_server::{Request, Sent, lock};
use crate::types::bson::*;
use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Instant;

/// So many requests are kept.
const KEPT: usize = 200;
/// The places of the sums behind Event::Files. status/report.rs has them in this order, too.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sum {
    /// Requests that have begun, and those that have ended. All others are only of the latter.
    Begun,
    Ended,
    Reads,
    Writes,
    Lists,
    Deletes,
    Refused,
    Failed,
    In,
    Out,
}
fn add(s: Sum, n: u64) {
    note_kind(Event::Files, s as usize, n);
}
fn sum(s: Sum) -> i64 {
    seen_kind(Event::Files, s as usize) as i64
}
static RECENT: Mutex<VecDeque<Passing>> = Mutex::new(VecDeque::new());
static LOGGED: AtomicBool = AtomicBool::new(false);

/// From now on each request leaves a line in the log files. Not with the name of the file: names may be as private as what is in documents,
/// and the log is made to be sent to others.
pub fn log() {
    LOGGED.store(true, Relaxed);
}

/// A request on its way. It is counted when this is dropped, which is when its answer has gone, or never will.
#[derive(Clone)]
struct Passing {
    at: i64,
    begun: Instant,
    /// The label and the id of its key.
    key: (String, String),
    from: IpAddr,
    what: &'static str,
    sum: Option<Sum>,
    bucket: String,
    file: String,
    /// The status of the answer, as "404 Not Found", and the word for programs if it is a refusal.
    status: &'static str,
    code: &'static str,
    /// Of its body, and of that of the answer.
    bytes: [u64; 2],
    /// Milliseconds, once it has ended.
    took: i64,
}
pub struct Trace(Option<Passing>);
impl Trace {
    pub fn begin(from: IpAddr) -> Trace {
        add(Sum::Begun, 1);
        let none = String::new;
        Trace(Some(Passing { at: now_ms(), begun: Instant::now(), key: (none(), none()), from, what: "unknown", sum: None, bucket: none(), file: none(), status: "", code: "", bytes: [0; 2], took: 0 }))
    }
    /// Something that is done over SFTP. `key`: the label and the id of a key, or the name of a user. It has been done to its end when it is told
    /// how it was answered.
    #[cfg(not(feature = "embed"))]
    pub fn of_sftp(from: IpAddr, key: (String, String), what: &'static str, sum: Option<Sum>, bucket: &str, file: &str) -> Trace {
        let mut t = Trace::begin(from);
        t.set(|p| (p.key, p.what, p.sum, p.bucket, p.file) = (key, what, sum, bucket.into(), file.into()));
        // (a file that is written has its answer when it is closed)
        let left = matches!(sum, Some(Sum::Writes));
        t.set(|p| (p.status, p.code) = if left { ("400 Bad Request", "IncompleteBody") } else { ("200 OK", "") });
        t
    }
    /// Nothing that counts.
    #[cfg(not(feature = "embed"))]
    pub fn none() -> Trace {
        Trace(None)
    }
    fn set(&mut self, f: impl FnOnce(&mut Passing)) {
        if let Some(p) = &mut self.0 {
            f(p);
        }
    }
    /// What it asks for.
    pub fn about(&mut self, r: &Request, q: &Query, bucket: &str, file: &str, about: &'static str) {
        self.set(|p| {
            (p.what, p.sum) = what(r.method, q, bucket, file, about, r.header("x-amz-copy-source").is_some());
            (p.bucket, p.file) = (bucket.into(), file.into());
        });
    }
    pub fn from(&mut self, from: IpAddr) {
        self.set(|p| p.from = from);
    }
    pub fn key(&mut self, key: &S3Key) {
        self.set(|p| p.key = (key.label().into(), key.id.clone()));
    }
    pub fn refused(&mut self, code: &'static str) {
        self.set(|p| p.code = code);
    }
    /// How it was answered. `came`: the bytes of its body.
    pub fn answered(&mut self, status: &'static str, came: u64) {
        self.set(|p| (p.status, p.bytes[0]) = (status, came));
    }
    /// The answer has gone, or a part of it.
    pub fn sent(&mut self, bytes: u64, how: Sent) {
        self.set(|p| {
            p.bytes[1] = bytes;
            match how {
                Sent::Whole => {}
                Sent::Left => p.code = "ClientLeft",
                Sent::Broken => p.code = "ContentUnreadable",
            }
        });
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        let Some(mut p) = self.0.take() else { return };
        p.took = p.begun.elapsed().as_millis() as i64;
        add(Sum::Ended, 1);
        p.sum.into_iter().chain(p.verdict()).for_each(|s| add(s, 1));
        add(Sum::In, p.bytes[0]);
        add(Sum::Out, p.bytes[1]);
        if LOGGED.load(Relaxed) {
            diary::line('I', "S3", diary::id::FILE_REQUEST, "Request for files", &p.shown(false));
        }
        // (what falls out is let go when nobody waits for the lock)
        let _old = {
            let mut all = lock(&RECENT);
            all.push_front(p);
            if all.len() > KEPT { all.pop_back() } else { None }
        };
    }
}
impl Passing {
    /// Was it refused, or has the server failed? That there is no such file, or that it is still the same, is an answer like others.
    fn verdict(&self) -> Option<Sum> {
        match self.status.as_bytes() {
            [b'5', ..] | [] => Some(Sum::Failed),
            _ if self.code == "ContentUnreadable" => Some(Sum::Failed),
            [b'4', b'0', b'4', ..] | [b'4', b'1', b'2', ..] => None,
            [b'4', ..] => Some(Sum::Refused),
            _ => None,
        }
    }
    fn shown(&self, names: bool) -> Vec<u8> {
        doc(|o| {
            if names {
                o.date("at", self.at);
            }
            o.str("key", &self.key.0);
            o.str("id", &self.key.1);
            o.str("from", &self.from.to_string());
            o.str("what", self.what);
            o.str("bucket", &self.bucket);
            if names {
                o.str("file", &self.file);
            }
            o.i32("status", self.status.get(..3).and_then(|s| s.parse().ok()).unwrap_or(0));
            if !self.code.is_empty() {
                o.str("code", self.code);
            }
            o.i64("millis", self.took);
            o.i64("bytesIn", self.bytes[0] as i64);
            o.i64("bytesOut", self.bytes[1] as i64);
        })
    }
}
/// The words for a request, and what it counts as.
fn what(m: Method, q: &Query, bucket: &str, file: &str, about: &'static str, copies: bool) -> (&'static str, Option<Sum>) {
    use Method::*;
    let part = q.has("uploadId");
    let (reads, writes, lists, deletes) = (Some(Sum::Reads), Some(Sum::Writes), Some(Sum::Lists), Some(Sum::Deletes));
    match m {
        Options => ("preflight", None),
        Get if about == "versions" => ("list versions", lists),
        Post if about == "select" => ("select", reads),
        _ if !about.is_empty() => (about, None),
        Post if bucket.is_empty() => ("temporary key", None),
        Get if bucket.is_empty() => ("list buckets", lists),
        Get if file.is_empty() => (if q.has("uploads") { "list uploads" } else { "list" }, lists),
        Get => {
            if part {
                ("list parts", lists)
            } else {
                ("get", reads)
            }
        }
        Head if file.is_empty() => ("look for bucket", None),
        Head => ("head", reads),
        Put if file.is_empty() => ("make bucket", None),
        Put => (
            match (part, copies) {
                (false, false) => "put",
                (true, false) => "put part",
                (false, true) => "copy",
                (true, true) => "copy part",
            },
            writes,
        ),
        Delete if file.is_empty() => ("delete bucket", None),
        Delete => {
            if part {
                ("give up upload", None)
            } else {
                ("delete", deletes)
            }
        }
        Post if q.has("delete") => ("delete many", deletes),
        Post if q.has("uploads") => ("begin upload", writes),
        Post if part => ("end upload", writes),
        Post => ("post", writes),
    }
}
/// The fields `traffic` and `recent` of filesStatus.
pub fn put(srv: &Server, o: &mut Vec<u8>) {
    let d = o.begin_el(DOC, b"traffic");
    o.date("since", now_ms() - srv.db.started.elapsed().as_millis() as i64);
    // (first those that have ended, so that no more of them are seen than have begun)
    let ended = sum(Sum::Ended);
    o.i64("requests", ended);
    for (k, s) in [("reads", Sum::Reads), ("writes", Sum::Writes), ("lists", Sum::Lists), ("deletes", Sum::Deletes), ("refused", Sum::Refused), ("failed", Sum::Failed), ("bytesIn", Sum::In), ("bytesOut", Sum::Out)] {
        o.i64(k, sum(s));
    }
    o.i64("running", sum(Sum::Begun) - ended);
    o.end(d);
    let all: Vec<Passing> = lock(&RECENT).iter().cloned().collect();
    o.raw(ARRAY, b"recent", &V::array(all.iter().map(|p| V::own(DOC, p.shown(true)))).b);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_have_names() {
        let of = |m, q: &str, bucket: &str, file: &str| what(m, &Query::read(q).unwrap(), bucket, file, "", false);
        assert_eq!(of(Method::Get, "", "b", "k"), ("get", Some(Sum::Reads)));
        assert_eq!(of(Method::Get, "list-type=2", "b", ""), ("list", Some(Sum::Lists)));
        assert_eq!(of(Method::Get, "", "", ""), ("list buckets", Some(Sum::Lists)));
        assert_eq!(of(Method::Put, "partNumber=1&uploadId=a", "b", "k"), ("put part", Some(Sum::Writes)));
        assert_eq!(of(Method::Post, "delete", "b", ""), ("delete many", Some(Sum::Deletes)));
        assert_eq!(of(Method::Delete, "uploadId=a", "b", "k"), ("give up upload", None));
        assert_eq!(what(Method::Put, &Query::default(), "b", "", "cors", false), ("cors", None));
        assert_eq!(what(Method::Post, &Query::default(), "b", "k", "select", false), ("select", Some(Sum::Reads)));
        assert_eq!(what(Method::Get, &Query::default(), "b", "", "versions", false), ("list versions", Some(Sum::Lists)));
    }
    #[test]
    fn what_counts_as_refused() {
        let of = |status, code| {
            let mut t = Trace::begin([127, 0, 0, 1].into());
            t.answered(status, 0);
            t.refused(code);
            let p = t.0.take().unwrap();
            add(Sum::Ended, 1);
            p.verdict()
        };
        assert_eq!([of("200 OK", ""), of("404 Not Found", "NoSuchKey"), of("412 Precondition Failed", ""), of("304 Not Modified", "")], [None; 4]);
        assert_eq!([of("403 Forbidden", "AccessDenied"), of("503 Slow Down", ""), of("200 OK", "ContentUnreadable"), of("", "")], [Some(Sum::Refused), Some(Sum::Failed), Some(Sum::Failed), Some(Sum::Failed)]);
        assert_eq!(of("200 OK", "ClientLeft"), None);
    }
}
