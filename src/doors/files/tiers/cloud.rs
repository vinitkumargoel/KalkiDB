//! Speaks to a storage service: puts objects there, reads and deletes them. Three kinds are known: what speaks the protocol of Amazon S3,
//! Google Cloud Storage and Azure Blob Storage. The first two differ in how a request proves who asks, and in the names of some headers;
//! the third one has requests of its own (azure.rs).
//!
//! What is sent carries a checksum that the service compares, so what it has taken is what was sent.
use super::settings::{Kind, Tier};
use super::{azure, google};
use crate::backups::vault::s3::{Answer, Conn, Host, Keys, ask, escape, passing, sha, signed, tag, unescape};
use crate::base::base64::base64;
use crate::base::clock::now_ms;
use crate::base::hash::{hex, md5};
use crate::doors::files::events::{allowed, may_reach};
use crate::doors::web_server::lock;
use std::io::{self, ErrorKind, Read};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A file up to this size goes in one request, and larger ones in parts that have at least so much.
pub(super) const PART: u64 = 16 << 20;
/// Services take 10,000 parts.
const MOST_PARTS: u64 = 9_000;
const CONNECT: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(60);
/// A connection that nobody has used for so long may have been closed at the other end.
const IDLE: Duration = Duration::from_secs(5);
const MOST_IDLE: usize = 16;
const TRIES: u32 = 4;

/// How large the parts of a file are that goes in several.
pub(super) fn part_of(size: u64) -> u64 {
    PART.max(size.div_ceil(MOST_PARTS))
}
/// A request. `query` is in order and escaped.
pub(super) struct Ask<'a> {
    pub method: &'static str,
    /// The object. Empty: the bucket.
    pub name: &'a str,
    pub query: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: &'a [u8],
}
impl<'a> Ask<'a> {
    pub fn new(method: &'static str, name: &'a str) -> Ask<'a> {
        Ask { method, name, query: String::new(), headers: vec![], body: b"" }
    }
    /// With a body, and its checksum.
    fn with(self, body: &'a [u8]) -> Ask<'a> {
        let mut headers = self.headers;
        headers.push(("content-md5", base64(&md5(body))));
        Ask { headers, body, ..self }
    }
}
/// The connection to a tier.
pub struct Cloud {
    pub(super) tier: Tier,
    pub(super) host: Host,
    /// What every path begins with: the bucket is the last of it.
    root: String,
    idle: Mutex<Vec<(Conn, Instant)>>,
    pub(super) pass: Mutex<Option<google::Pass>>,
}
/// Connects to a host, if it is one that this server may speak to: somebody else has said where it is (events/post.rs).
pub(super) fn connect(host: &Host) -> io::Result<Conn> {
    let name = host.name.trim_matches(['[', ']']);
    let all: Vec<_> = (name, host.port).to_socket_addrs().map_err(|e| io::Error::new(e.kind(), format!("the name {name} can't be resolved: {e}")))?.collect();
    let mut last = io::Error::other(format!("{name} has no address"));
    for a in all {
        if !may_reach(a.ip(), allowed()) {
            last = io::Error::other(format!("{name} leads to this machine or into a private network. The server has to be started with --fileEventsTo to allow that"));
            continue;
        }
        match TcpStream::connect_timeout(&a, CONNECT) {
            Err(e) => last = io::Error::new(e.kind(), format!("{name} can't be reached: {e}")),
            Ok(s) => {
                s.set_read_timeout(Some(SILENCE))?;
                s.set_write_timeout(Some(SILENCE))?;
                s.set_nodelay(true)?;
                return host.over(s);
            }
        }
    }
    Err(last)
}
impl Cloud {
    pub(super) fn new(tier: Tier) -> Result<Cloud, String> {
        let url = tier.endpoint();
        let (host, path) = Host::read(&url)?;
        let root = format!("{}/{}", path.trim_end_matches('/'), escape(&tier.bucket, false));
        Ok(Cloud { tier, host, root, idle: Mutex::default(), pass: Mutex::default() })
    }
    fn once(&self, q: &Ask) -> io::Result<Answer> {
        let path = if q.name.is_empty() { self.root.clone() } else { format!("{}/{}", self.root, escape(&format!("{}{}", self.tier.prefix, q.name), true)) };
        let target = if q.query.is_empty() { path.clone() } else { format!("{path}?{}", q.query) };
        let headers = match self.tier.kind {
            Kind::S3 => signed(&Keys::given(&self.tier.id, &self.tier.secret), &self.tier.region, &self.host.header(), q.method, &path, &q.query, &hex(&sha(q.body)), &q.headers, now_ms()),
            Kind::Google => google::signed(self, q)?,
            Kind::Azure => azure::signed(self, q, &path)?,
        };
        loop {
            let old = {
                let mut idle = lock(&self.idle);
                idle.retain(|c| c.1.elapsed() < IDLE);
                idle.pop()
            };
            // one that the other end has just closed says nothing about a new one
            match old {
                Some((c, _)) => {
                    if let Ok(a) = ask(c, q.method, &target, &headers, q.body) {
                        return Ok(a);
                    }
                }
                None => return ask(connect(&self.host)?, q.method, &target, &headers, q.body),
            }
        }
    }
    /// Sends a request until it works or can't. All that is sent here may be sent twice. An error of the kind NotFound: there is no such
    /// object.
    pub(super) fn send(&self, q: &Ask) -> io::Result<Answer> {
        let mut n = 0;
        loop {
            n += 1;
            let r = self.once(q);
            let again = r.as_ref().map_or(true, |a| passing(a.code));
            if again && n < TRIES {
                std::thread::sleep(Duration::from_millis(100 << n));
                continue;
            }
            let a = r?;
            // (a pass that was taken back: a new one is asked for)
            if a.code == 401 && self.tier.kind == Kind::Google && lock(&self.pass).take().is_some() && n < TRIES {
                continue;
            }
            return if (200..300).contains(&a.code) { Ok(a) } else { Err(self.refused(a)) };
        }
    }
    fn refused(&self, mut a: Answer) -> io::Error {
        let mut b = vec![];
        let _ = a.by_ref().take(64 << 10).read_to_end(&mut b);
        let text = String::from_utf8_lossy(&b);
        let word = a.header("x-ms-error-code").map(String::from).or_else(|| tag(&text, "Code").map(unescape)).unwrap_or_default();
        let why = tag(&text, "Message").map(unescape).unwrap_or_default();
        let why: String = why.lines().next().unwrap_or("").chars().take(300).collect();
        let m = [format!("it answers {}", a.code), word.clone(), why].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let gone = a.code == 404 && !matches!(&word[..], "NoSuchBucket" | "ContainerNotFound" | "ContainerBeingDeleted");
        io::Error::new(if gone { ErrorKind::NotFound } else { ErrorKind::Other }, m)
    }
    fn keep(&self, a: Answer) {
        if let Some(c) = a.spare() {
            let mut idle = lock(&self.idle);
            if idle.len() < MOST_IDLE {
                idle.push((c, Instant::now()));
            }
        }
    }
    /// Sends a request, and reads the short answer to its end.
    pub(super) fn text(&self, q: &Ask) -> io::Result<String> {
        let mut a = self.send(q)?;
        let mut b = vec![];
        a.by_ref().take(1 << 20).read_to_end(&mut b)?;
        self.keep(a);
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    /// The headers with which a new object gets its class.
    pub(super) fn class(&self) -> Vec<(&'static str, String)> {
        let name = match self.tier.kind {
            Kind::S3 => "x-amz-storage-class",
            Kind::Google => "x-goog-storage-class",
            Kind::Azure => "x-ms-access-tier",
        };
        let class = Some(&self.tier.class).filter(|c| !c.is_empty()).map(|c| (name, c.clone()));
        class.into_iter().chain([("content-type", "application/octet-stream".to_string())]).collect()
    }

    // ---- what is done there ----

    /// Puts an object. `part` gives the bytes from..to of its content. `begun` gets the id of an upload in parts before the first of them is
    /// sent, so that it can be given up later whatever happens.
    pub(super) fn put(&self, name: &str, size: u64, part: &mut dyn FnMut(u64, u64) -> io::Result<Vec<u8>>, begun: &mut dyn FnMut(&str) -> io::Result<()>) -> io::Result<()> {
        if self.tier.kind == Kind::Azure {
            return azure::put(self, name, size, part);
        }
        if size <= PART {
            let b = part(0, size)?;
            return self.text(&Ask { headers: self.class(), ..Ask::new("PUT", name) }.with(&b)).map(|_| ());
        }
        let t = self.text(&Ask { query: "uploads=".into(), headers: self.class(), ..Ask::new("POST", name) })?;
        let id = tag(&t, "UploadId").map(unescape).ok_or_else(|| io::Error::other("it begins no upload in parts"))?;
        begun(&id)?;
        let r = self.put_parts(name, &id, size, part);
        if r.is_err() {
            _ = self.give_up(name, &id);
        }
        r
    }
    fn put_parts(&self, name: &str, id: &str, size: u64, part: &mut dyn FnMut(u64, u64) -> io::Result<Vec<u8>>) -> io::Result<()> {
        let (mut at, mut n, mut list, step) = (0, 0, String::new(), part_of(size));
        while at < size {
            n += 1;
            let to = size.min(at + step);
            let b = part(at, to)?;
            let mut a = self.send(&Ask { query: format!("partNumber={n}&uploadId={}", escape(id, false)), ..Ask::new("PUT", name) }.with(&b))?;
            let etag = a.header("etag").unwrap_or("").to_string();
            io::copy(&mut a.by_ref().take(64 << 10), &mut io::sink())?;
            self.keep(a);
            list.push_str(&format!("<Part><PartNumber>{n}</PartNumber><ETag>{}</ETag></Part>", etag.replace('"', "&quot;")));
            at = to;
        }
        let done = format!("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{list}</CompleteMultipartUpload>");
        let r = self.text(&Ask { query: format!("uploadId={}", escape(id, false)), body: done.as_bytes(), ..Ask::new("POST", name) });
        match r {
            // it begins to answer before it knows
            Ok(t) if t.contains("CompleteMultipartUploadResult") && !t.contains("<Error>") => Ok(()),
            Ok(t) => Err(io::Error::other(format!("it can't put the parts together: {}", tag(&t, "Message").map(unescape).unwrap_or_default()))),
            // (the answer to the first request may have been lost, and then the upload is not there any more. The object is looked at next)
            Err(e) if e.kind() == ErrorKind::NotFound => self.size(name).map(|_| ()),
            Err(e) => Err(e),
        }
    }
    /// Gives an upload in parts up. One that is not there any more is given up already.
    pub(super) fn give_up(&self, name: &str, id: &str) -> io::Result<()> {
        gone(self.text(&Ask { query: format!("uploadId={}", escape(id, false)), ..Ask::new("DELETE", name) }))
    }
    pub(super) fn size(&self, name: &str) -> io::Result<u64> {
        let a = self.send(&Ask::new("HEAD", name))?;
        let n = a.header("content-length").and_then(|n| n.parse().ok()).ok_or_else(|| io::Error::other("it doesn't say how long an object is"));
        self.keep(a);
        n
    }
    /// Deletes an object. One that is not there is deleted already.
    pub(super) fn delete(&self, name: &str) -> io::Result<()> {
        gone(self.text(&Ask::new("DELETE", name)))
    }
    fn get(&self, name: &str, from: u64, to: u64, tag: Option<&str>) -> io::Result<Answer> {
        let range = if self.tier.kind == Kind::Azure { "x-ms-range" } else { "range" };
        let mut headers = vec![(range, format!("bytes={from}-{}", to - 1))];
        headers.extend(tag.map(|t| ("if-match", t.to_string())));
        let a = self.send(&Ask { headers, ..Ask::new("GET", name) })?;
        // (one that passes over the range would give other bytes)
        let begins = a.header("content-range").and_then(|r| r.trim_start_matches("bytes ").split(['-', '/']).next()?.parse::<u64>().ok());
        if a.code == 206 && begins == Some(from) || a.code == 200 && from == 0 { Ok(a) } else { Err(io::Error::other("it gives other bytes than those that were asked for")) }
    }
}
fn gone(r: io::Result<String>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
/// The bytes from..to of an object. It is asked for the rest of them if the connection breaks.
pub(super) struct Reader {
    cloud: Arc<Cloud>,
    name: String,
    at: u64,
    to: u64,
    etag: Option<String>,
    answer: Option<Answer>,
}
impl Reader {
    /// The first answer is there when this returns: an error says that it can't be read.
    pub fn open(cloud: &Arc<Cloud>, name: &str, from: u64, to: u64) -> io::Result<Reader> {
        let a = cloud.get(name, from, to, None)?;
        Ok(Reader { cloud: cloud.clone(), name: name.into(), at: from, to, etag: a.header("etag").map(String::from), answer: Some(a) })
    }
    pub fn all(mut self) -> io::Result<Vec<u8>> {
        let mut b = Vec::with_capacity((self.to - self.at) as usize);
        self.read_to_end(&mut b)?;
        Ok(b)
    }
}
impl Read for Reader {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let most = b.len().min((self.to - self.at).min(1 << 30) as usize);
        if most == 0 {
            return Ok(0);
        }
        let mut n = 0;
        loop {
            let r = match &mut self.answer {
                Some(a) => a.read(&mut b[..most]),
                None => self.cloud.get(&self.name, self.at, self.to, self.etag.as_deref()).and_then(|a| self.answer.insert(a).read(&mut b[..most])),
            };
            match r {
                Ok(k) if k > 0 => {
                    self.at += k as u64;
                    if self.at == self.to
                        && let Some(a) = self.answer.take()
                    {
                        self.cloud.keep(a);
                    }
                    return Ok(k);
                }
                r => {
                    self.answer = None;
                    n += 1;
                    if n >= TRIES {
                        return Err(r.err().unwrap_or_else(|| ErrorKind::UnexpectedEof.into()));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parts_are_not_too_many() {
        assert_eq!(part_of(PART + 1), PART);
        let most = 50 << 40; // (what S3 takes at the most)
        assert!(most / part_of(most) < 10_000 && part_of(most) < 6 << 30);
    }
}
