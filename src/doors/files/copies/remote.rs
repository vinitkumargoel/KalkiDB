//! The other side of a copy: a bucket on a server that speaks S3, and the few requests that copying takes. They are signed as in
//! backups/vault/s3.rs. Where they go is somebody's choice, so the name is resolved each time, and only addresses that may get copies are
//! spoken to (events/post.rs).
use super::REPLICA;
use super::settings::allowed;
use crate::backups::vault::s3::{Answer, Conn, Host, Keys, ask_with, Paced, again, escape, signed, tag, unescape};
use crate::base::base64::base64;
use crate::base::clock::{iso, now_ms};
use crate::base::hash::{hex, md5};
use crate::doors::files::events::post;
use crate::doors::files::locks::{self, Lock, Mode};
use crate::doors::files::{Card, HEADERS};
use crate::doors::s3::time_of_lock;
use crate::doors::web_server::lock;
use crate::types::convert_bin::unhex;
use std::collections::HashMap;
use std::cell::Cell;
use std::io::{self, ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Whoever waits for a place to be tried waits no longer than this for each of its answers.
const TRIAL: Duration = Duration::from_secs(10);
/// A connection that nobody has used for so long may have been closed at the other end.
const IDLE: Duration = Duration::from_secs(4);
const MOST_IDLE: usize = 16;
const TRIES: u32 = 3;
/// A file has no more parts than that.
const MOST_PARTS: u32 = 10_000;
/// Lists have at most 1,000 names, of 1,024 bytes each that can take three when they are escaped.
const ANSWER: u64 = 8 << 20;

/// Why something could not be done there.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Wrong {
    /// Nothing can be done there now.
    Down(String),
    /// This file is refused.
    File(String),
    /// The file has changed here, or this server is ending. That is no failure.
    Later,
}
type Done<T> = Result<T, Wrong>;
fn down<T>(why: impl Into<String>) -> Done<T> {
    Err(Wrong::Down(why.into()))
}

/// What a request sends. It is read twice, for its checksum and to send it, and once more for each time that it is sent again.
pub(super) struct Body<'a> {
    pub(super) len: u64,
    /// None: it is not there any more.
    pub(super) open: &'a dyn Fn() -> Option<Box<dyn Read + 'a>>,
}
/// What is known of a file there.
#[derive(Debug, Default, PartialEq)]
pub(super) struct There {
    pub(super) size: u64,
    pub(super) etag: String,
    /// As `about` gives them.
    pub(super) about: Vec<(String, String)>,
    pub(super) tags: usize,
    pub(super) lock: Lock,
}
pub(super) enum Look {
    There(There),
    None,
    /// The other side doesn't say.
    Unknown,
}
thread_local! {
    /// This thread has sent something that may change a file there, and has got no answer: it may still be carried out, whenever that is.
    static OPEN: Cell<bool> = const { Cell::new(false) };
}
/// Has that happened since this was asked last?
pub(super) fn left_open() -> bool {
    OPEN.take()
}
/// The headers with which a file is stored that say what it is, by their names.
pub(super) fn about(card: &Card) -> Vec<(String, String)> {
    let mut o = vec![("content-type".to_string(), card.kind.clone())];
    o.extend(card.headers.iter().cloned());
    // (as they go out to everyone else: s3/objects.rs)
    o.extend(card.meta.iter().map(|(k, v)| (format!("x-amz-meta-{k}"), if v.is_ascii() { v.clone() } else { format!("=?UTF-8?B?{}?=", base64(v.as_bytes())) })));
    o.iter_mut().for_each(|h| h.1 = h.1.split(|c: char| c.is_control()).collect::<String>().trim().to_string());
    o.retain(|h| !h.1.is_empty() || h.0.starts_with("x-amz-meta-"));
    o.sort();
    o
}
fn tagging(tags: &[(String, String)]) -> String {
    tags.iter().map(|(k, v)| format!("{}={}", escape(k, false), escape(v, false))).collect::<Vec<_>>().join("&")
}
fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// What S3 calls the lock of a file. A date that has passed says nothing any more, and nobody takes it.
const LOCK: [&str; 3] = ["x-amz-object-lock-mode", "x-amz-object-lock-retain-until-date", "x-amz-object-lock-legal-hold"];
fn locked(l: &Lock) -> Vec<(String, String)> {
    let mut o = vec![];
    if let Some((mode, t)) = l.until.filter(|u| u.1 > locks::now()) {
        o.push((LOCK[0].into(), mode.name().to_ascii_uppercase()));
        o.push((LOCK[1].into(), iso(t).replace("+00:00", "Z")));
    }
    if l.held {
        o.push((LOCK[2].into(), "ON".into()));
    }
    o
}

/// Tells a file that can't be read from a connection that breaks.
struct Watched<'a> {
    from: Box<dyn Read + 'a>,
    broke: bool,
}
impl Read for Watched<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let r = self.from.read(b);
        // (nobody asks for more than there should be)
        self.broke |= !matches!(r, Ok(n) if n > 0);
        r
    }
}

pub(super) struct Remote {
    host: Host,
    /// What every path begins with, and the bucket.
    root: String,
    bucket: String,
    region: String,
    keys: Keys,
    idle: Mutex<Vec<(Conn, Instant)>>,
    patience: Option<Duration>,
    /// It doesn't know requests that are only for a file as it was seen, and refuses them or takes them for something else.
    plain: AtomicBool,
}
impl Remote {
    pub(super) fn new(url: &str, bucket: &str, region: &str, keys: Keys) -> Result<Remote, String> {
        let (host, path) = Host::read(url)?;
        if path.contains(['?', '%']) {
            return Err("The address of a server looks like https://files.example.com. The bucket has a field of its own.".into());
        }
        Ok(Remote { root: format!("{}/{bucket}", path.trim_end_matches('/')), bucket: bucket.into(), host, region: region.into(), keys, idle: Mutex::default(), patience: None, plain: AtomicBool::new(false) })
    }
    fn connect(&self) -> io::Result<Conn> {
        let other = |why: String| io::Error::other(why);
        let name = &self.host.name;
        let all = post::resolve(&self.host.name, self.host.port, allowed()).ok_or_else(|| other(format!("The name {name} can't be resolved.")))?;
        if all.is_empty() {
            return Err(other(format!("{name} leads to this machine or into a private network. The server has to be started with --bucketCopiesTo to allow that.")));
        }
        let mut last = None;
        for a in all {
            match Paced::connect(&a, self.patience) {
                Err(e) => last = Some(e),
                Ok(s) => return self.host.over(s),
            }
        }
        Err(last.unwrap_or_else(|| ErrorKind::NotFound.into()))
    }
    /// What an error of the connection means, for people.
    fn away(&self, e: &io::Error) -> String {
        let at = self.host.header();
        match e.kind() {
            ErrorKind::Other => e.to_string(),
            ErrorKind::InvalidData => format!("No encrypted connection to {at} comes about: its certificate may not hold."),
            ErrorKind::ConnectionRefused => format!("Nothing listens at {at}."),
            ErrorKind::TimedOut | ErrorKind::WouldBlock => format!("{at} doesn't answer in time."),
            _ => format!("The connection to {at} was cut off or doesn't come about."),
        }
    }
    /// Sends a request once. None: the body is not there any more.
    fn once(&self, method: &str, key: &str, query: &str, headers: &[(&str, String)], body: &Body, hash: &str) -> Option<io::Result<Answer>> {
        // (the bucket itself has no slash behind it, as the oldest servers want it)
        let path = if key.is_empty() { self.root.clone() } else { format!("{}/{}", self.root, escape(key, true)) };
        let target = if query.is_empty() { path.clone() } else { format!("{path}?{query}") };
        let h = signed(&self.keys, &self.region, &self.host.header(), method, &path, query, hash, headers, now_ms());
        loop {
            let old = {
                let mut idle = lock(&self.idle);
                idle.retain(|c| c.1.elapsed() < IDLE);
                idle.pop().map(|c| c.0)
            };
            let was_old = old.is_some();
            let conn = match old.map_or_else(|| self.connect(), Ok) {
                Ok(c) => c,
                Err(e) => return Some(Err(e)),
            };
            let mut from = Watched { from: (body.open)()?, broke: false };
            let r = ask_with(conn, method, &target, &h, body.len, &mut from);
            // (it was read once, so it is the file that has gone meanwhile)
            if from.broke {
                return None;
            }
            // one that the other end has just closed says nothing about a new one
            if was_old && r.as_ref().is_err_and(|e| !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)) {
                continue;
            }
            return Some(r);
        }
    }
    /// Sends a request until it is answered, and gives the answer whatever it is.
    fn send(&self, method: &str, key: &str, query: &str, headers: &[(&str, String)], body: &Body) -> Done<Answer> {
        let mut sum = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
        if body.len > 0 {
            let (mut from, mut b, mut n) = ((body.open)().ok_or(Wrong::Later)?, vec![0; body.len.min(256 << 10) as usize], 0);
            loop {
                match from.read(&mut b) {
                    Ok(0) => break,
                    Ok(k) => {
                        sum.update(&b[..k]);
                        n += k as u64;
                    }
                    Err(e) => return Err(Wrong::File(format!("The file can't be read here: {e}."))),
                }
            }
            if n != body.len {
                return Err(Wrong::Later);
            }
        }
        let hash = hex(sum.finish().as_ref());
        // (a part changes nothing before the last request of its upload)
        let changes = !matches!(method, "GET" | "HEAD") && !query.starts_with("partNumber=") && query != "uploads=";
        let mut n = 0;
        loop {
            n += 1;
            let r = self.once(method, key, query, headers, body, &hash).ok_or(Wrong::Later)?;
            // (a 503 says that nothing was done. Others may come from something in between that has lost patience)
            if changes && r.as_ref().map_or_else(|e| e.kind() != ErrorKind::ConnectionRefused, |a| matches!(a.code, 500 | 502 | 504..=599)) {
                OPEN.set(true);
            }
            if again(&r, n, if self.patience.is_some() { 1 } else { TRIES }) {
                std::thread::sleep(Duration::from_millis(100 << n));
                continue;
            }
            return r.map_err(|e| Wrong::Down(self.away(&e)));
        }
    }
    fn small(&self, method: &str, key: &str, query: &str, headers: &[(&str, String)], body: &[u8]) -> Done<Answer> {
        self.send(method, key, query, headers, &Body { len: body.len() as u64, open: &|| Some(Box::new(body)) })
    }
    /// Reads an answer to its end, and keeps the connection.
    fn read(&self, mut a: Answer) -> Done<String> {
        let mut b = vec![];
        if let Err(e) = a.by_ref().take(ANSWER).read_to_end(&mut b) {
            return down(self.away(&e));
        }
        if let Some(c) = a.spare() {
            let mut idle = lock(&self.idle);
            if idle.len() < MOST_IDLE {
                idle.push((c, Instant::now()));
            }
        }
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    /// The text of an answer that says yes.
    fn good(&self, a: Answer) -> Done<String> {
        let code = a.code;
        let t = self.read(a)?;
        // (some begin to answer before they know)
        if (200..300).contains(&code) && !t.contains("<Error>") { Ok(t) } else { Err(self.refused(code, &t)) }
    }
    fn refused(&self, code: u16, text: &str) -> Wrong {
        let (word, why) = (tag(text, "Code").unwrap_or(""), unescape(tag(text, "Message").unwrap_or("")));
        let word: String = word.chars().filter(char::is_ascii_alphanumeric).take(60).collect();
        let why: String = why.chars().filter(|c| !c.is_control()).take(300).collect();
        let at = self.host.header();
        let whole = match (&word[..], code) {
            ("NoSuchBucket", _) => format!("There is no bucket {} at {at}.", self.bucket),
            ("InvalidAccessKeyId", _) => format!("{at} doesn't know the key."),
            ("SignatureDoesNotMatch", _) => format!("{at} refuses the signature: the secret of the key may be wrong."),
            ("PermanentRedirect" | "AuthorizationHeaderMalformed" | "IllegalLocationConstraintException", _) => format!("The bucket {} is in another region than {}. {why}", self.bucket, self.region),
            ("RequestTimeTooSkewed", _) => format!("The clocks of this server and {at} differ too much."),
            (_, 300..=399 | 401 | 429 | 500 | 502..=599) | ("ExpiredToken" | "InvalidToken" | "AccountProblem" | "QuotaExceeded" | "XMinioStorageFull", _) => format!("{at} answers {code} {word}. {why}"),
            // (what is there now is not what was seen: it is looked at once more)
            ("PreconditionFailed" | "ConditionalRequestConflict", _) | (_, 412) => return Wrong::Later,
            _ => return Wrong::File(format!("{at} answers {code} {word}. {why}").trim_end().into()),
        };
        Wrong::Down(whole.trim_end().into())
    }
    /// Can the bucket be reached with this key? Nothing is written.
    pub(super) fn test(mut self) -> Result<(), String> {
        self.patience = Some(TRIAL);
        let text = |w| match w {
            Wrong::Down(s) | Wrong::File(s) => s,
            Wrong::Later => "It could not be tried.".to_string(),
        };
        let a = self.small("GET", "", "list-type=2&max-keys=1", &[], b"").map_err(text)?;
        let t = self.good(a).map_err(|w| match w {
            Wrong::File(s) if s.contains("AccessDenied") => format!("The key may not list the files of the bucket {}. {s}", self.bucket),
            w => text(w),
        })?;
        if t.contains("<ListBucketResult") { Ok(()) } else { Err(format!("{} answers, but not as a server for S3 does.", self.host.header())) }
    }

    // ---- files ----

    pub(super) fn look(&self, key: &str) -> Done<Look> {
        let a = self.small("HEAD", key, "", &[], b"")?;
        let mut t = There { etag: a.header("etag").unwrap_or("").trim_matches('"').into(), ..There::default() };
        t.size = a.header("content-length").and_then(|n| n.parse().ok()).unwrap_or(0);
        t.tags = a.header("x-amz-tagging-count").and_then(|n| n.parse().ok()).unwrap_or(0);
        t.about = a.headers().iter().filter(|(k, v)| k == "content-type" || HEADERS.contains(&&k[..]) && !v.is_empty() || k.starts_with("x-amz-meta-")).cloned().collect();
        t.about.sort();
        let until = || Some((Mode::named(&a.header(LOCK[0])?.to_ascii_lowercase())?, time_of_lock(a.header(LOCK[1])?)?));
        t.lock = Lock { until: until(), held: a.header(LOCK[2]) == Some("ON") };
        let code = a.code;
        self.read(a)?;
        match code {
            200..=299 => Ok(Look::There(t)),
            404 => Ok(Look::None),
            // (an answer to HEAD has no text that would say why. What is sent next will be told)
            _ => Ok(Look::Unknown),
        }
    }
    pub(super) fn tags(&self, key: &str) -> Done<Vec<(String, String)>> {
        let t = self.good(self.small("GET", key, "tagging=", &[], b"")?)?;
        self.ended(&t, "Tagging")?;
        Ok(t.split("<Tag>").skip(1).filter_map(|x| Some((unescape(tag(x, "Key")?), unescape(tag(x, "Value").unwrap_or(""))))).collect())
    }
    pub(super) fn set_tags(&self, key: &str, tags: &[(String, String)]) -> Done<()> {
        let replica = (REPLICA, "1".to_string());
        if tags.is_empty() {
            return self.good(self.small("DELETE", key, "tagging=", &[replica], b"")?).map(|_| ());
        }
        let all: String = tags.iter().map(|(k, v)| format!("<Tag><Key>{}</Key><Value>{}</Value></Tag>", xml(k), xml(v))).collect();
        let b = format!("<Tagging xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><TagSet>{all}</TagSet></Tagging>").into_bytes();
        self.good(self.small("PUT", key, "tagging=", &[("content-md5", base64(&md5(&b))), replica], &b)?).map(|_| ())
    }
    /// Locks the newest version there until a time.
    pub(super) fn lock_until(&self, key: &str, (mode, t): (Mode, i64)) -> Done<()> {
        self.lock(key, "retention=", format!("<Retention><Mode>{}</Mode><RetainUntilDate>{}</RetainUntilDate></Retention>", mode.name().to_ascii_uppercase(), iso(t).replace("+00:00", "Z")))
    }
    pub(super) fn hold(&self, key: &str, held: bool) -> Done<()> {
        self.lock(key, "legal-hold=", format!("<LegalHold><Status>{}</Status></LegalHold>", if held { "ON" } else { "OFF" }))
    }
    fn lock(&self, key: &str, what: &str, xml: String) -> Done<()> {
        let b = xml.as_bytes();
        self.good(self.small("PUT", key, what, &[("content-md5", base64(&md5(b))), (REPLICA, "1".into())], b)?).map(|_| ())
    }
    /// The headers with which a file is stored.
    fn headers(card: &Card) -> Vec<(String, String)> {
        let mut h = about(card);
        h.extend(locked(&card.lock));
        if !card.tags.is_empty() {
            h.push(("x-amz-tagging".into(), tagging(&card.tags)));
        }
        h.push((REPLICA.into(), "1".into()));
        h
    }
    /// Sends a request only for the file as it was seen, so that one which comes late does no harm to a newer file: `how` gets the header that
    /// says so, if there is one. Servers that don't know this heed it not, or refuse it: then it goes without.
    fn only(&self, key: &str, was: &Look, name: Option<&'static str>, how: &dyn Fn(Option<(&'static str, String)>) -> Done<()>) -> Done<()> {
        let only = match was {
            Look::There(t) if !t.etag.is_empty() => Some((name.unwrap_or("if-match"), format!("\"{}\"", t.etag))),
            Look::None if name.is_none() => Some(("if-none-match", "*".to_string())),
            _ => None,
        };
        let only = only.filter(|_| !self.plain.load(Relaxed));
        let asked = only.is_some();
        let r = how(only);
        let same = || match (self.look(key), was) {
            (Ok(Look::There(a)), Look::There(b)) => a.etag == b.etag && a.size == b.size,
            (Ok(Look::None), Look::None) => true,
            _ => false,
        };
        match r {
            Err(Wrong::File(why)) if asked && (why.contains(" answers 400 ") || why.contains(" answers 501 ")) => {}
            Err(Wrong::Later) if asked && same() => {}
            r => return r,
        }
        how(None)?;
        self.plain.store(true, Relaxed);
        Ok(())
    }
    pub(super) fn put(&self, card: &Card, was: &Look, body: &Body) -> Done<()> {
        let mut h = Remote::headers(card);
        // (S3 wants it with a lock)
        let mut sum = [0; 16];
        if card.etag.len() == 32 && unhex(card.etag.as_bytes(), &mut sum).is_ok() {
            h.push(("content-md5".into(), base64(&sum)));
        }
        // (those that every server knows, and only those of the whole file)
        if let Some((k, v)) = card.sums.iter().find(|s| ["crc32", "crc32c", "sha1", "sha256"].contains(&&s.0[..]) && !s.1.contains('-')) {
            h.push((format!("x-amz-checksum-{k}"), v.clone()));
        }
        self.only(&card.key, was, None, &|only| {
            let h: Vec<_> = h.iter().map(|(k, v)| (&k[..], v.clone())).chain(only).collect();
            self.good(self.send("PUT", &card.key, "", &h, body)?).map(|_| ())
        })
    }
    /// Gives a file that has the right content new headers and tags.
    pub(super) fn describe(&self, card: &Card, was: &Look) -> Done<()> {
        let mut h = Remote::headers(card);
        h.push(("x-amz-copy-source".into(), format!("/{}/{}", self.bucket, escape(&card.key, true))));
        h.extend(["x-amz-metadata-directive", "x-amz-tagging-directive"].map(|k| (k.to_string(), "REPLACE".to_string())));
        self.only(&card.key, was, Some("x-amz-copy-source-if-match"), &|only| {
            let h: Vec<_> = h.iter().map(|(k, v)| (&k[..], v.clone())).chain(only).collect();
            self.good(self.small("PUT", &card.key, "", &h, b"")?).map(|_| ())
        })
    }
    pub(super) fn delete(&self, key: &str, was: &Look) -> Done<()> {
        self.only(key, was, None, &|only| {
            let h: Vec<_> = [(REPLICA, "1".into())].into_iter().chain(only).collect();
            match self.good(self.small("DELETE", key, "", &h, b"")?) {
                Ok(_) => Ok(()),
                Err(Wrong::File(s)) if s.contains("NoSuchKey") => Ok(()),
                Err(e) => Err(e),
            }
        })
    }

    // ---- files in parts ----

    pub(super) fn begin(&self, card: &Card) -> Done<String> {
        let h = Remote::headers(card);
        let h: Vec<_> = h.iter().map(|(k, v)| (&k[..], v.clone())).collect();
        let t = self.good(self.small("POST", &card.key, "uploads=", &h, b"")?)?;
        tag(&t, "UploadId").map(unescape).filter(|i| !i.is_empty()).ok_or_else(|| Wrong::File(format!("{} names no upload.", self.host.header())))
    }
    /// The parts that are there: by their number the size and the ETag. None: there is no such upload any more.
    pub(super) fn parts(&self, key: &str, id: &str, goes_on: &dyn Fn() -> bool) -> Done<Option<HashMap<u32, (u64, String)>>> {
        let (mut all, mut after) = (HashMap::new(), 0u32);
        loop {
            let mark = if after == 0 { String::new() } else { format!("part-number-marker={after}&") };
            let a = self.small("GET", key, &format!("{mark}uploadId={}", escape(id, false)), &[], b"")?;
            if a.code == 404 {
                self.read(a)?;
                return Ok(None);
            }
            let t = self.good(a)?;
            // (this is about one file, and no reason to let all others wait)
            self.ended(&t, "ListPartsResult").map_err(|w| if let Wrong::Down(why) = w { Wrong::File(why) } else { w })?;
            for p in t.split("<Part>").skip(1) {
                if let (Some(n @ 1..=MOST_PARTS), Some(size), Some(etag)) = (tag(p, "PartNumber").and_then(|n| n.parse().ok()), tag(p, "Size").and_then(|n| n.parse().ok()), tag(p, "ETag")) {
                    all.insert(n, (size, unescape(etag)));
                }
            }
            if tag(&t, "IsTruncated") != Some("true") {
                return Ok(Some(all));
            }
            if !goes_on() {
                return Err(Wrong::Later);
            }
            // (each list begins further on, so that there is an end to them)
            match tag(&t, "NextPartNumberMarker").and_then(|n| n.parse().ok()) {
                Some(n) if n > after && n <= MOST_PARTS => after = n,
                _ => return Err(Wrong::File(format!("{} answers with a list of parts that doesn't end.", self.host.header()))),
            }
        }
    }
    pub(super) fn part(&self, key: &str, id: &str, n: u32, body: &Body) -> Done<String> {
        let a = self.send("PUT", key, &format!("partNumber={n}&uploadId={}", escape(id, false)), &[(REPLICA, "1".into())], body)?;
        let etag = a.header("etag").unwrap_or("").to_string();
        self.good(a)?;
        Ok(etag)
    }
    pub(super) fn finish(&self, key: &str, was: &Look, id: &str, etags: &[String]) -> Done<()> {
        let all: String = etags.iter().enumerate().map(|(i, e)| format!("<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>", i + 1, xml(e))).collect();
        let b = format!("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{all}</CompleteMultipartUpload>");
        self.only(key, was, None, &|only| {
            let h: Vec<_> = [(REPLICA, "1".into())].into_iter().chain(only).collect();
            self.good(self.small("POST", key, &format!("uploadId={}", escape(id, false)), &h, b.as_bytes())?).map(|_| ())
        })
    }
    /// (If this fails, the other side gives the upload up by itself some day.)
    pub(super) fn abort(&self, key: &str, id: &str) {
        // (a service could take a DELETE without an id for one of the file itself)
        if !id.is_empty()
            && let Ok(a) = self.small("DELETE", key, &format!("uploadId={}", escape(id, false)), &[], b"") {
            _ = self.read(a);
        }
    }

    // ---- lists ----

    /// Files after this key that begin with `prefix`, with their size and ETag, in the order of their keys, and whether there are more.
    pub(super) fn list(&self, prefix: &str, after: &str) -> Done<(Vec<(String, u64, String)>, bool)> {
        let last = after;
        let after = if after.is_empty() { String::new() } else { format!("&start-after={}", escape(after, false)) };
        let t = self.good(self.small("GET", "", &format!("encoding-type=url&list-type=2&max-keys=1000&prefix={}{after}", escape(prefix, false)), &[], b"")?)?;
        if !t.contains("<ListBucketResult") {
            return down(format!("{} answers with something else than a list.", self.host.header()));
        }
        self.ended(&t, "ListBucketResult")?;
        let encoded = tag(&t, "EncodingType") == Some("url");
        let name = |k: &str| if encoded { String::from_utf8(crate::doors::s3::unescape(&unescape(k).replace('+', " "))).ok() } else { Some(unescape(k)) };
        let one = |x: &str| Some((name(tag(x, "Key")?)?, tag(x, "Size")?.parse().ok()?, unescape(tag(x, "ETag")?).trim_matches('"').to_string()));
        let all: Vec<_> = t.split("<Contents>").skip(1).filter_map(one).collect();
        let more = tag(&t, "IsTruncated") == Some("true");
        if more && all.last().is_none_or(|l| *l.0 <= *last) {
            return down(format!("{} says that there are more files, but not which.", self.host.header()));
        }
        Ok((all, more))
    }
    /// An answer that was cut off must not pass for a list with less in it.
    fn ended(&self, t: &str, root: &str) -> Done<()> {
        if t.trim_end().ends_with(&format!("</{root}>")) { Ok(()) } else { down(format!("{} answers with a list that is cut off.", self.host.header())) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_a_file_is_sent_with() {
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let c = Card { kind: "text/plain".into(), headers: vec![pair("expires", " 0 "), pair("cache-control", "a\r\nb")], meta: vec![pair("by", "\u{fc}"), pair("a", "")], tags: vec![pair("a b", "c&d")], ..Card::default() };
        let want = [pair("cache-control", "ab"), pair("content-type", "text/plain"), pair("expires", "0"), pair("x-amz-meta-a", ""), pair("x-amz-meta-by", "=?UTF-8?B?w7w=?=")];
        assert_eq!(about(&c), want);
        assert_eq!(tagging(&c.tags), "a%20b=c%26d");
    }
    #[test]
    fn who_is_to_blame() {
        let r = Remote::new("https://a.example/", "bbb", "eu", Keys::given("K", "S")).unwrap();
        let of = |code, word: &str| r.refused(code, &format!("<Error><Code>{word}</Code><Message>m</Message></Error>"));
        for (code, word) in [(404, "NoSuchBucket"), (403, "InvalidAccessKeyId"), (403, "SignatureDoesNotMatch"), (503, "SlowDown"), (301, "PermanentRedirect"), (500, "")] {
            assert!(matches!(of(code, word), Wrong::Down(_)), "{word}");
        }
        for (code, word) in [(403, "AccessDenied"), (400, "MetadataTooLarge"), (501, "NotImplemented")] {
            assert!(matches!(of(code, word), Wrong::File(_)), "{word}");
        }
        assert!(Remote::new("https://a/?x", "b", "eu", Keys::given("", "")).is_err());
    }
}
