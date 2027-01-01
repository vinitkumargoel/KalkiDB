//! A bucket of Amazon S3, or of anything that speaks its protocol, as a place for backups: s3://bucket/prefix.
//!
//! The environment says the rest, under the names that Amazon's own tools use: AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and
//! AWS_SESSION_TOKEN, AWS_REGION, and AWS_ENDPOINT_URL_S3 for a service that is not Amazon's. Without keys the machine's or
//! container's role is asked for some. CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET are the service token that lets it through Cloudflare
//! Access, where that stands before such a service.
//!
//! Every upload carries a SHA-256 of its bytes. The service checks it, and buckets that lock their objects ask for one.
use super::seal::read_full;
use super::{Item, Place};
use crate::base::base64::base64;
use crate::base::hash::hex;
use crate::base::lock::Mutex;
use aws_lc_rs::{digest, hmac};
use rustls::{ClientConnection, StreamOwned};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Larger objects are sent in parts of this size, of which only the last may be smaller than 5 MB.
const PART: usize = 8 << 20;
const CONNECT: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(60);
/// A connection is given up when nothing confirms for so long that what was sent has come, as when a tunnel or a network in between is cut.
const DEAF: Duration = Duration::from_secs(30);
/// So long a request and its answer may take in all, apart from what they carry: for that there is a second more for each of so many bytes.
const PATIENCE: Duration = Duration::from_secs(120);
const SLOWEST: u64 = 16 << 10;
/// The most lines that an answer has before what it carries.
const LINES: usize = 400;
/// A connection that nobody has used for so long may have been closed at the other end.
const IDLE: Duration = Duration::from_secs(5);
const TRIES: u32 = 5;
/// The longest answer that is taken into memory: lists have at most 1,000 names.
const ANSWER: u64 = 16 << 20;

pub(crate) trait Wire: Read + Write + Send {
    /// A new request goes out.
    fn begin(&mut self) {}
}
impl Wire for TcpStream {}
impl<S: Wire> Wire for StreamOwned<ClientConnection, S> {
    fn begin(&mut self) {
        self.sock.begin();
    }
}
/// A connection whose other end has to get on with it: one that sends a little now and then, and never comes to an end, would hold whoever
/// waits for it. Only the time counts that is spent waiting for it.
pub(crate) struct Paced {
    s: TcpStream,
    patience: Duration,
    waited: Duration,
    bytes: u64,
}
impl Paced {
    /// Connects. `patience`: as PATIENCE, for who can't wait that long.
    pub(crate) fn connect(a: &SocketAddr, patience: Option<Duration>) -> io::Result<Paced> {
        let patience = patience.unwrap_or(PATIENCE);
        let s = TcpStream::connect_timeout(a, CONNECT.min(patience))?;
        s.set_nodelay(true)?;
        crate::base::sys::give_up_after(&s, DEAF);
        Ok(Paced { s, patience, waited: Duration::ZERO, bytes: 0 })
    }
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = (self.patience + Duration::from_secs(self.bytes / SLOWEST)).saturating_sub(self.waited);
        if left < Duration::from_millis(1) { Err(io::Error::new(ErrorKind::TimedOut, "the answer takes too long")) } else { Ok(Some(left.min(SILENCE))) }
    }
    fn count(&mut self, from: Instant, r: io::Result<usize>) -> io::Result<usize> {
        self.waited += from.elapsed();
        self.bytes += *r.as_ref().unwrap_or(&0) as u64;
        // (what the system says of it differs)
        r.map_err(|e| if e.kind() == ErrorKind::WouldBlock { io::Error::new(ErrorKind::TimedOut, "there is no answer in time") } else { e })
    }
}
impl Read for Paced {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.s.set_read_timeout(self.left()?)?;
        let from = Instant::now();
        let r = self.s.read(b);
        self.count(from, r)
    }
}
impl Write for Paced {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.s.set_write_timeout(self.left()?)?;
        let from = Instant::now();
        let r = self.s.write(b);
        self.count(from, r)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.s.flush()
    }
}
impl Wire for Paced {
    fn begin(&mut self) {
        (self.waited, self.bytes) = (Duration::ZERO, 0);
    }
}
/// Is a request that came to this end worth another try, after so many? One that took too long has cost enough the second time.
pub(crate) fn again(r: &io::Result<Answer>, n: u32, tries: u32) -> bool {
    match r {
        Ok(a) => passing(a.code) && n < tries,
        Err(e) => n < if e.kind() == ErrorKind::TimedOut { tries.min(2) } else { tries },
    }
}
pub(crate) type Conn = BufReader<Box<dyn Wire>>;

/// Where requests go.
pub(crate) struct Host {
    secure: bool,
    pub(crate) name: String,
    pub(crate) port: u16,
}
impl Host {
    /// Reads the beginning of an address, and returns what comes after it.
    pub(crate) fn read(url: &str) -> Result<(Host, &str), String> {
        let (secure, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
            (Some(r), _) => (true, r),
            (_, Some(r)) => (false, r),
            _ => return Err(format!("{url} does not begin with https:// or http://")),
        };
        let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
        let (name, port) = match host.rsplit_once(':') {
            Some((n, p)) if !p.contains(']') => (n, p.parse().map_err(|_| format!("{url}: {p} is no port"))?),
            _ => (host, if secure { 443 } else { 80 }),
        };
        if name.is_empty() {
            return Err(format!("{url} names no host"));
        }
        Ok((Host { secure, name: name.into(), port }, path))
    }
    pub(crate) fn of(name: &str, port: u16, secure: bool) -> Host {
        Host { secure, name: name.into(), port }
    }
    pub(crate) fn header(&self) -> String {
        if self.port == if self.secure { 443 } else { 80 } { self.name.clone() } else { format!("{}:{}", self.name, self.port) }
    }
    fn connect(&self) -> io::Result<Conn> {
        let mut last = io::Error::other(format!("{} has no address", self.name));
        for a in (self.name.trim_matches(['[', ']']), self.port).to_socket_addrs().map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", self.name)))? {
            match Paced::connect(&a, None) {
                Err(e) => last = io::Error::new(e.kind(), format!("{}: {e}", self.name)),
                Ok(s) => return self.over(s),
            }
        }
        Err(last)
    }
    /// Speaks to it over this connection, encrypted if its address says so.
    pub(crate) fn over(&self, s: impl Wire + 'static) -> io::Result<Conn> {
        let w: Box<dyn Wire> = if self.secure {
            let name = rustls::pki_types::ServerName::try_from(self.name.trim_matches(['[', ']']).to_string()).map_err(io::Error::other)?;
            let c = ClientConnection::new(crate::network::tls::outside().map_err(io::Error::other)?, name).map_err(io::Error::other)?;
            Box::new(StreamOwned::new(c, s))
        } else {
            Box::new(s)
        };
        Ok(BufReader::with_capacity(64 << 10, w))
    }
}

pub(crate) struct Answer {
    pub(crate) code: u16,
    pub(crate) headers: Vec<(String, String)>,
    left: Left,
    /// Bytes around its chunks, and what was in them. One who sends much of the first and little of the second means no good.
    around: (u64, u64),
    conn: Conn,
    /// The connection can be used again.
    stays: bool,
}
enum Left {
    Bytes(u64),
    /// Of the chunk that is being read.
    Chunks(u64),
    Close,
    End,
}
impl Answer {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0 == name).map(|h| &h.1[..])
    }
    pub(crate) fn headers(&self) -> &[(String, String)] {
        &self.headers
    }
    /// How many bytes are left of its body. None: that shows when they end.
    pub(crate) fn len(&self) -> Option<u64> {
        match self.left {
            Left::Bytes(n) => Some(n),
            Left::End => Some(0),
            Left::Chunks(_) | Left::Close => None,
        }
    }
    /// The connection, if it can be used again: the answer has been read to its end.
    pub(crate) fn spare(self) -> Option<Conn> {
        (self.stays && matches!(self.left, Left::End | Left::Bytes(0))).then_some(self.conn)
    }
}
fn cut() -> io::Error {
    io::Error::new(ErrorKind::UnexpectedEof, "the connection was cut off")
}
fn line(c: &mut Conn) -> io::Result<String> {
    let mut s = String::new();
    c.by_ref().take(16 << 10).read_line(&mut s)?;
    if !s.ends_with('\n') { Err(cut()) } else { Ok(s.trim_end().into()) }
}
impl Read for Answer {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        if let Left::Chunks(0) = self.left {
            let l = line(&mut self.conn)?;
            self.around.0 += l.len() as u64;
            if self.around.0 > (64 << 10) + 8 * self.around.1 {
                return Err(io::Error::other("the answer is not HTTP as it should be"));
            }
            let n = u64::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).map_err(|_| cut())?;
            if n == 0 {
                let mut n = 0;
                while !line(&mut self.conn)?.is_empty() {
                    n += 1;
                    if n > LINES {
                        return Err(cut());
                    }
                }
                self.left = Left::End;
            } else {
                self.left = Left::Chunks(n);
            }
        }
        match &mut self.left {
            Left::End | Left::Bytes(0) => Ok(0),
            Left::Close => self.conn.read(b),
            Left::Bytes(n) | Left::Chunks(n) => {
                let most = b.len().min((*n).min(1 << 30) as usize);
                let k = self.conn.read(&mut b[..most])?;
                if k == 0 {
                    return Err(cut());
                }
                *n -= k as u64;
                self.around.1 += k as u64;
                if let Left::Chunks(0) = self.left {
                    line(&mut self.conn)?; // the end of the line behind each
                }
                Ok(k)
            }
        }
    }
}
/// Sends a request and reads the beginning of the answer.
pub(crate) fn ask(conn: Conn, method: &str, target: &str, headers: &[(String, String)], body: &[u8]) -> io::Result<Answer> {
    ask_with(conn, method, target, headers, body.len() as u64, &mut &*body)
}
/// The same with a body of this length that is read while it is sent. Whoever refuses it may answer before all of it has come.
pub(crate) fn ask_with(mut conn: Conn, method: &str, target: &str, headers: &[(String, String)], len: u64, body: &mut dyn Read) -> io::Result<Answer> {
    let mut head = format!("{method} {target} HTTP/1.1\r\n");
    headers.iter().for_each(|(k, v)| head.push_str(&format!("{k}: {v}\r\n")));
    head.push_str(&format!("content-length: {len}\r\n\r\n"));
    let w = conn.get_mut();
    w.begin();
    w.write_all(head.as_bytes())?;
    let (mut left, mut b, mut cut_off) = (len, vec![0; len.min(256 << 10) as usize], None);
    while left > 0 {
        let most = b.len().min(left.min(1 << 30) as usize);
        let n = body.read(&mut b[..most])?;
        if n == 0 {
            return Err(io::Error::new(ErrorKind::InvalidInput, "the body is shorter than it was said to be"));
        }
        if let Err(e) = w.write_all(&b[..n]) {
            cut_off = Some(e);
            break;
        }
        left -= n as u64;
    }
    drop(b);
    match cut_off {
        None => w.flush()?,
        // (the answer that says why may be here already)
        Some(e) => return answer_to(conn, method).map(|a| Answer { stays: false, ..a }).map_err(|_| e),
    }
    answer_to(conn, method)
}
fn answer_to(mut conn: Conn, method: &str) -> io::Result<Answer> {
    let mut lines = 0;
    loop {
        let first = line(&mut conn)?;
        let code = first.strip_prefix("HTTP/1.").and_then(|s| s.get(2..5)).and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| io::Error::other("the answer is not HTTP"))?;
        let mut got = vec![];
        loop {
            let l = line(&mut conn)?;
            lines += 1;
            if lines > LINES {
                return Err(io::Error::other("the answer has too many lines before it begins"));
            }
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                got.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
            if got.len() > 200 {
                return Err(io::Error::other("the answer has too many headers"));
            }
        }
        if (100..200).contains(&code) {
            continue;
        }
        let mut a = Answer { code, headers: got, left: Left::Close, around: (0, 0), conn, stays: true };
        a.stays = first.starts_with("HTTP/1.1") && !a.header("connection").is_some_and(|c| c.eq_ignore_ascii_case("close"));
        a.left = if method == "HEAD" || matches!(code, 204 | 304) {
            Left::End
        } else if a.header("transfer-encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked")) {
            Left::Chunks(0)
        } else if let Some(n) = a.header("content-length") {
            Left::Bytes(n.parse().map_err(|_| cut())?)
        } else {
            a.stays = false;
            Left::Close
        };
        return Ok(a);
    }
}

#[derive(Clone)]
pub(crate) struct Keys {
    pub(crate) id: String,
    pub(crate) secret: String,
    token: String,
    /// When they are to be asked for again. None: they were given.
    until: Option<Instant>,
}
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}
/// Asks something nearby that hands out keys.
fn plain(method: &str, url: &str, headers: &[(&str, String)]) -> io::Result<Vec<u8>> {
    let (host, path) = Host::read(url).map_err(io::Error::other)?;
    let mut h = vec![("host".to_string(), host.header())];
    h.extend(headers.iter().map(|(k, v)| (k.to_string(), v.clone())));
    let mut a = ask(host.connect()?, method, if path.is_empty() { "/" } else { path }, &h, b"")?;
    let mut b = vec![];
    a.by_ref().take(1 << 20).read_to_end(&mut b)?;
    if a.code == 200 { Ok(b) } else { Err(io::Error::other(format!("{url} answers {}", a.code))) }
}
impl Keys {
    /// Those that somebody has given.
    pub(crate) fn given(id: &str, secret: &str) -> Keys {
        Keys { id: id.into(), secret: secret.into(), token: String::new(), until: None }
    }
    fn find() -> io::Result<Keys> {
        if let (Some(id), Some(secret)) = (env("AWS_ACCESS_KEY_ID"), env("AWS_SECRET_ACCESS_KEY")) {
            return Ok(Keys { id, secret, token: env("AWS_SESSION_TOKEN").unwrap_or_default(), until: None });
        }
        let answer = if let Some(url) = env("AWS_CONTAINER_CREDENTIALS_FULL_URI").or_else(|| env("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI").map(|p| format!("http://169.254.170.2{p}"))) {
            let token = env("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE").map(std::fs::read_to_string).transpose()?.or_else(|| env("AWS_CONTAINER_AUTHORIZATION_TOKEN"));
            let h: Vec<_> = token.map(|t| ("authorization", t.trim().to_string())).into_iter().collect();
            plain("GET", &url, &h)
        } else {
            let at = env("AWS_EC2_METADATA_SERVICE_ENDPOINT").unwrap_or("http://169.254.169.254".into());
            let at = at.trim_end_matches('/');
            (|| {
                let token = String::from_utf8_lossy(&plain("PUT", &format!("{at}/latest/api/token"), &[("x-aws-ec2-metadata-token-ttl-seconds", "300".into())])?).into_owned();
                let h = [("x-aws-ec2-metadata-token", token)];
                let list = format!("{at}/latest/meta-data/iam/security-credentials/");
                let role = String::from_utf8_lossy(&plain("GET", &list, &h)?).lines().next().unwrap_or("").to_string();
                plain("GET", &format!("{list}{role}"), &h)
            })()
        };
        let none = |why: String| io::Error::other(format!("there are no keys for S3: set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or give this machine a role ({why})"));
        let b = answer.map_err(|e| none(e.to_string()))?;
        let text = String::from_utf8_lossy(&b);
        let field = |name: &str| {
            let rest = text.split_once(&format!("\"{name}\""))?.1.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
            Some(rest.split_once('"')?.0.replace("\\/", "/"))
        };
        match (field("AccessKeyId"), field("SecretAccessKey")) {
            // they are good for hours, and new ones are there some minutes before
            (Some(id), Some(secret)) => Ok(Keys { id, secret, token: field("Token").unwrap_or_default(), until: Some(Instant::now() + Duration::from_secs(240)) }),
            _ => Err(none("the answer holds none".into())),
        }
    }
}

struct Inner {
    host: Host,
    /// What every path begins with: the bucket, unless the host's name has it.
    root: String,
    bucket: String,
    region: String,
    /// What lets requests through to the service, beside their signature, which doesn't cover it: whoever asks for it takes it out.
    pass: Vec<(String, String)>,
    keys: Mutex<Option<Keys>>,
    idle: Mutex<Vec<(Conn, Instant)>>,
}
/// See above.
pub struct Bucket {
    inner: Arc<Inner>,
    /// What all names begin with. Empty, or it ends with a slash.
    prefix: String,
}
pub(crate) fn sha(b: &[u8]) -> [u8; 32] {
    digest::digest(&digest::SHA256, b).as_ref().try_into().unwrap()
}
fn sign(key: &[u8], b: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), b.as_bytes())
}
/// As signatures want it.
pub(crate) fn escape(s: &str, slash: bool) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => o.push(b as char),
            b'/' if slash => o.push('/'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}
/// The headers that prove who asks: Signature Version 4. `query` is in order and escaped, `hash` the SHA-256 of the body in hex.
#[allow(clippy::too_many_arguments)]
pub(crate) fn signed(k: &Keys, region: &str, host: &str, method: &str, path: &str, query: &str, hash: &str, more: &[(&str, String)], ms: i64) -> Vec<(String, String)> {
    let at = crate::types::date_format::iso(ms, "").unwrap_or_default(); // 2026-12-29T15:36:50.123
    let day = at[..10].replace('-', "");
    let time = format!("{day}T{}Z", at[11..19].replace(':', ""));
    let mut h: Vec<(String, String)> =
        [("host", host.to_string()), ("x-amz-content-sha256", hash.to_string()), ("x-amz-date", time.clone())].into_iter().chain(more.iter().cloned()).map(|(k, v)| (k.to_string(), v)).collect();
    if !k.token.is_empty() {
        h.push(("x-amz-security-token".into(), k.token.clone()));
    }
    h.sort();
    let names = h.iter().map(|x| &x.0[..]).collect::<Vec<_>>().join(";");
    let lines: String = h.iter().map(|(k, v)| format!("{k}:{}\n", v.split_ascii_whitespace().collect::<Vec<_>>().join(" "))).collect();
    let request = format!("{method}\n{path}\n{query}\n{lines}\n{names}\n{hash}");
    let scope = format!("{day}/{region}/s3/aws4_request");
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", hex(&sha(request.as_bytes())));
    let key = [region, "s3", "aws4_request"].iter().fold(sign(format!("AWS4{}", k.secret).as_bytes(), &day), |t, s| sign(t.as_ref(), s));
    let sum = hex(sign(key.as_ref(), &text).as_ref());
    h.push(("authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={sum}", k.id)));
    h
}
/// The headers that Cloudflare Access wants to see from a program, if it was given a service token.
fn access(id: Option<String>, secret: Option<String>) -> Result<Vec<(String, String)>, String> {
    let (id, secret) = match (id, secret) {
        (None, None) => return Ok(vec![]),
        (Some(id), Some(secret)) => (id, secret),
        _ => return Err("CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET have to be set together".into()),
    };
    if [&id, &secret].iter().any(|v| v.chars().any(|c| !c.is_ascii_graphic())) {
        return Err("CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET have to be as Cloudflare shows them, without the names of the headers".into());
    }
    Ok(vec![("cf-access-client-id".into(), id), ("cf-access-client-secret".into(), secret)])
}
/// What stands between two tags, the first time.
pub(crate) fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let rest = xml.split_once(&format!("<{name}>"))?.1;
    Some(rest.split_once(&format!("</{name}>"))?.0)
}
pub(crate) fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}
/// Is it worth another try?
pub(crate) fn passing(code: u16) -> bool {
    matches!(code, 408 | 429 | 500..=599)
}
impl Inner {
    fn keys(&self) -> io::Result<Keys> {
        let mut k = self.keys.lock().unwrap();
        if k.as_ref().is_none_or(|k| k.until.is_some_and(|t| t <= Instant::now())) {
            *k = Some(Keys::find()?);
        }
        Ok(k.clone().unwrap())
    }
    fn once(&self, method: &str, name: &str, query: &str, headers: &[(&str, String)], body: &[u8]) -> io::Result<Answer> {
        let path = format!("{}/{}", self.root, escape(name, true));
        let target = if query.is_empty() { path.clone() } else { format!("{path}?{query}") };
        let mut h = signed(&self.keys()?, &self.region, &self.host.header(), method, &path, query, &hex(&sha(body)), headers, crate::base::clock::now_ms());
        h.extend(self.pass.iter().cloned());
        loop {
            let old = {
                let mut idle = self.idle.lock().unwrap();
                idle.retain(|c| c.1.elapsed() < IDLE);
                idle.pop()
            };
            // one that the other end has just closed says nothing about a new one
            match old {
                Some((c, _)) => match ask(c, method, &target, &h, body) {
                    Ok(a) => return Ok(a),
                    // (but where nobody answers, the others would only take as long to find that out)
                    Err(e) if e.kind() == ErrorKind::TimedOut => self.idle.lock().unwrap().clear(),
                    Err(_) => {}
                },
                None => return ask(self.host.connect()?, method, &target, &h, body),
            }
        }
    }
    /// Sends a request until it works or cannot. All that is sent here may be sent twice.
    fn send(&self, method: &str, name: &str, query: &str, headers: &[(&str, String)], body: &[u8]) -> io::Result<Answer> {
        let mut n = 0;
        loop {
            n += 1;
            let r = self.once(method, name, query, headers, body);
            if again(&r, n, TRIES) {
                std::thread::sleep(Duration::from_millis(100 << n));
                continue;
            }
            let a = r?;
            return if (200..300).contains(&a.code) { Ok(a) } else { Err(self.refused(a)) };
        }
    }
    fn refused(&self, mut a: Answer) -> io::Error {
        let mut b = vec![];
        let _ = a.by_ref().take(1 << 20).read_to_end(&mut b);
        let text = String::from_utf8_lossy(&b);
        let (code, why) = (tag(&text, "Code").unwrap_or(""), unescape(tag(&text, "Message").unwrap_or("")));
        let m = format!("s3://{} answers {} {code}: {why}", self.bucket, a.code);
        match (a.code, code) {
            (404, "NoSuchBucket") => io::Error::other(m),
            (404, _) => io::Error::new(ErrorKind::NotFound, m),
            (412, _) | (409, "ConditionalRequestConflict") => io::Error::new(ErrorKind::AlreadyExists, m),
            (301 | 400, "PermanentRedirect" | "AuthorizationHeaderMalformed") => io::Error::other(format!("{m} AWS_REGION names the region that the bucket is in")),
            // (its answers are pages, not S3's errors)
            (302 | 401 | 403, "") if a.header("server").is_some_and(|s| s.eq_ignore_ascii_case("cloudflare")) => {
                io::Error::other(format!("{m} If Cloudflare Access protects it, CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET have to hold a service token that its policy lets in"))
            }
            _ => io::Error::other(m),
        }
    }
    /// Reads an answer to its end, and keeps the connection.
    fn text(&self, mut a: Answer) -> io::Result<String> {
        let mut b = vec![];
        a.by_ref().take(ANSWER).read_to_end(&mut b)?;
        self.keep(a);
        String::from_utf8(b).map_err(|_| io::Error::other("the answer is not text"))
    }
    /// Sends a request and reads the answer to its end. One that is cut off on the way is asked for once more.
    fn ask(&self, method: &str, name: &str, query: &str, headers: &[(&str, String)], body: &[u8]) -> io::Result<String> {
        let mut n = 0;
        loop {
            n += 1;
            match self.send(method, name, query, headers, body).map(|a| self.text(a))? {
                Err(e) if n < if e.kind() == ErrorKind::TimedOut { 2 } else { TRIES } => std::thread::sleep(Duration::from_millis(100 << n)),
                r => return r,
            }
        }
    }
    fn keep(&self, a: Answer) {
        if let Some(c) = a.spare() {
            self.idle.lock().unwrap().push((c, Instant::now()));
        }
    }
    fn send_parts(&self, name: &str, id: &str, first: Vec<u8>, from: &mut dyn Read) -> io::Result<()> {
        let (mut b, mut n, mut list) = (first, 0, String::new());
        while !b.is_empty() {
            n += 1;
            let sum = base64(&sha(&b));
            let a = self.send("PUT", name, &format!("partNumber={n}&uploadId={}", escape(id, false)), &[("x-amz-checksum-sha256", sum.clone())], &b)?;
            let etag = a.header("etag").unwrap_or("").to_string();
            self.text(a)?;
            list.push_str(&format!("<Part><ETag>{}</ETag><ChecksumSHA256>{sum}</ChecksumSHA256><PartNumber>{n}</PartNumber></Part>", etag.replace('"', "&quot;")));
            let full = b.len() == PART;
            if !full {
                break;
            }
            let k = read_full(from, &mut b)?;
            b.truncate(k);
        }
        let done = format!("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{list}</CompleteMultipartUpload>");
        let a = self.send("POST", name, &format!("uploadId={}", escape(id, false)), &[], done.as_bytes())?;
        // it begins to answer before it knows
        let t = self.text(a)?;
        if t.contains("<Error>") || !t.contains("CompleteMultipartUploadResult") {
            return Err(io::Error::other(format!("s3://{} could not put {name} together: {}", self.bucket, unescape(tag(&t, "Message").unwrap_or("")))));
        }
        Ok(())
    }
}
impl Bucket {
    /// `at` is what comes after s3://.
    pub fn open(at: &str) -> Result<Bucket, String> {
        let (bucket, prefix) = at.split_once('/').unwrap_or((at, ""));
        if bucket.len() < 3 || !bucket.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._".contains(&b)) {
            return Err(format!("s3://{at}: {bucket:?} is no name of a bucket"));
        }
        let region = env("AWS_REGION").or_else(|| env("AWS_DEFAULT_REGION")).unwrap_or("us-east-1".into());
        let own = env("AWS_ENDPOINT_URL_S3").or_else(|| env("AWS_ENDPOINT_URL"));
        // (Amazon has no use for it, and it is a secret)
        let pass = if own.is_some() { access(env("CF_ACCESS_CLIENT_ID"), env("CF_ACCESS_CLIENT_SECRET"))? } else { vec![] };
        let (host, root) = match own {
            Some(url) => {
                let (h, path) = Host::read(&url)?;
                (h, format!("{}/{bucket}", path.trim_end_matches('/')))
            }
            None => {
                let end = if region.starts_with("cn-") { "amazonaws.com.cn" } else { "amazonaws.com" };
                // a certificate holds for one more name before the first dot
                let (name, root) = if bucket.contains('.') { (format!("s3.{region}.{end}"), format!("/{bucket}")) } else { (format!("{bucket}.s3.{region}.{end}"), String::new()) };
                (Host { secure: true, name, port: 443 }, root)
            }
        };
        let prefix = prefix.trim_matches('/');
        let prefix = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };
        Ok(Bucket { inner: Arc::new(Inner { host, root, bucket: bucket.into(), region, pass, keys: Mutex::new(None), idle: Mutex::default() }), prefix })
    }
    /// Goes through a list, page by page.
    fn pages(&self, under: &str, groups: bool, each: &mut dyn FnMut(&str)) -> io::Result<()> {
        let mut next: Option<String> = None;
        loop {
            // in the order of their names, as the signature has it
            let mut q = vec![];
            if let Some(t) = &next {
                q.push(format!("continuation-token={}", escape(t, false)));
            }
            if groups {
                q.push("delimiter=%2F".into());
            }
            q.push("list-type=2".into());
            q.push(format!("prefix={}", escape(&format!("{}{under}", self.prefix), false)));
            let t = self.inner.ask("GET", "", &q.join("&"), &[], b"")?;
            if !t.contains("<ListBucketResult") {
                return Err(io::Error::other(format!("s3://{} answers with something else than a list", self.inner.bucket)));
            }
            // (without a length nothing else tells that the line broke)
            if !t.trim_end().ends_with("</ListBucketResult>") {
                return Err(io::Error::other(format!("s3://{} did not answer with a whole list", self.inner.bucket)));
            }
            each(&t);
            next = tag(&t, "NextContinuationToken").map(unescape).filter(|_| tag(&t, "IsTruncated") == Some("true"));
            if next.is_none() {
                if tag(&t, "IsTruncated") == Some("true") {
                    return Err(io::Error::other(format!("s3://{} has more in its list, and does not say how to get it", self.inner.bucket)));
                }
                return Ok(());
            }
        }
    }
}
impl Place for Bucket {
    fn put(&self, name: &str, from: &mut dyn Read) -> io::Result<()> {
        let name = format!("{}{name}", self.prefix);
        let mut b = vec![0; PART];
        let n = read_full(from, &mut b)?;
        b.truncate(n);
        if n < PART {
            return self.inner.ask("PUT", &name, "", &[("x-amz-checksum-sha256", base64(&sha(&b)))], &b).map(|_| ());
        }
        let t = self.inner.ask("POST", &name, "uploads=", &[("x-amz-checksum-algorithm", "SHA256".into())], b"")?;
        let id = tag(&t, "UploadId").map(unescape).ok_or_else(|| io::Error::other("S3 names no upload"))?;
        let r = self.inner.send_parts(&name, &id, b, from);
        if r.is_err() {
            // else the parts stay there, and cost money
            let _ = self.inner.once("DELETE", &name, &format!("uploadId={}", escape(&id, false)), &[], b"");
        }
        r
    }
    fn put_new(&self, name: &str, b: &[u8]) -> io::Result<bool> {
        let at = format!("{}{name}", self.prefix);
        match self.inner.ask("PUT", &at, "", &[("if-none-match", "*".into()), ("x-amz-checksum-sha256", base64(&sha(b)))], b) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
            // Some servers don't know this condition. Whoever asks looks again after a while
            Err(e) => match self.inner.send("GET", &at, "", &[], b"") {
                Err(g) if g.kind() == ErrorKind::NotFound => self.put(name, &mut &b[..]).map(|_| true),
                Ok(_) => Ok(false),
                Err(_) => Err(e),
            },
        }
    }
    fn get(&self, name: &str) -> io::Result<Box<dyn Read>> {
        let name = format!("{}{name}", self.prefix);
        let a = self.inner.send("GET", &name, "", &[], b"")?;
        let etag = a.header("etag").unwrap_or("").to_string();
        let all = a.header("content-length").and_then(|n| n.parse().ok());
        Ok(Box::new(Body { inner: self.inner.clone(), name, etag, all, from: Some(a), at: 0, tries: 0 }))
    }
    fn list(&self, under: &str) -> io::Result<Vec<Item>> {
        let mut v = vec![];
        self.pages(under, false, &mut |t| {
            for x in t.split("<Contents>").skip(1) {
                let Some(name) = tag(x, "Key").map(unescape).and_then(|k| Some(k.strip_prefix(&self.prefix)?.to_string())) else { continue };
                let at = tag(x, "LastModified").and_then(|d| crate::types::date_text::read(d.as_bytes(), None, &crate::types::zone::Zone::Utc).ok());
                // one whose age is not known is not old
                v.push(Item { name, bytes: tag(x, "Size").and_then(|n| n.parse().ok()).unwrap_or(0), at: at.unwrap_or(i64::MAX) });
            }
        })?;
        v.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }
    fn groups(&self, under: &str) -> io::Result<Vec<String>> {
        let mut v = vec![];
        let before = format!("{}{under}", self.prefix);
        self.pages(under, true, &mut |t| {
            for x in t.split("<CommonPrefixes>").skip(1) {
                v.extend(tag(x, "Prefix").map(unescape).and_then(|p| Some(p.strip_prefix(&before)?.trim_end_matches('/').to_string())));
            }
        })?;
        v.sort_unstable();
        Ok(v)
    }
    fn delete(&self, name: &str) -> io::Result<()> {
        match self.inner.ask("DELETE", &format!("{}{name}", self.prefix), "", &[], b"") {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}
/// The bytes of an object. When the connection breaks, it goes on where it was.
struct Body {
    inner: Arc<Inner>,
    name: String,
    etag: String,
    all: Option<u64>,
    from: Option<Answer>,
    at: u64,
    tries: u32,
}
impl Read for Body {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(a) = &mut self.from else { return Ok(0) };
            match a.read(b) {
                Ok(0) if b.is_empty() => return Ok(0),
                Ok(0) => {
                    self.inner.keep(self.from.take().unwrap());
                    return Ok(0);
                }
                Ok(n) => {
                    (self.at, self.tries) = (self.at + n as u64, 0);
                    return Ok(n);
                }
                Err(e) if self.all.is_none() || self.tries >= TRIES => return Err(e),
                Err(_) => {
                    self.tries += 1;
                    std::thread::sleep(Duration::from_millis(100 << self.tries));
                    let a = self.inner.send("GET", &self.name, "", &[("if-match", self.etag.clone()), ("range", format!("bytes={}-", self.at))], b"")?;
                    if a.code != 206 {
                        return Err(io::Error::other(format!("{} can't be read on from where it was", self.name)));
                    }
                    self.from = Some(a);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key and the request of an example in Amazon's documentation.
    #[test]
    fn signatures() {
        let k = Keys { id: "AKIAIOSFODNN7EXAMPLE".into(), secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(), token: String::new(), until: None };
        let ms = 1_369_353_600_000; // 2013-05-24
        let h = signed(&k, "us-east-1", "examplebucket.s3.amazonaws.com", "GET", "/test.txt", "", &hex(&sha(b"")), &[("range", "bytes=0-9".into())], ms);
        assert!(h.last().unwrap().1.ends_with("Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"), "{h:?}");
        let h = signed(&k, "us-east-1", "examplebucket.s3.amazonaws.com", "GET", "/", "max-keys=2&prefix=J", &hex(&sha(b"")), &[], ms);
        assert!(h.last().unwrap().1.ends_with("Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"), "{h:?}");
    }
    #[test]
    fn addresses() {
        let of = |s: &str| Host::read(s).map(|(h, p)| (h.secure, h.header(), h.port, p.to_string()));
        assert_eq!(of("https://a.b"), Ok((true, "a.b".into(), 443, "".into())));
        assert_eq!(of("http://127.0.0.1:9000/x/"), Ok((false, "127.0.0.1:9000".into(), 9000, "/x/".into())));
        assert!(of("a.b").is_err() && of("http://").is_err() && of("http://a:b").is_err());
        assert!(Bucket::open("No/x").is_err() && Bucket::open("").is_err() && Bucket::open("a..?").is_err());
    }
    /// A service token for Cloudflare Access: both halves or none, and nothing that would add a header of its own.
    #[test]
    fn service_tokens() {
        let of = |id: Option<&str>, secret: Option<&str>| access(id.map(String::from), secret.map(String::from));
        assert_eq!(of(None, None), Ok(vec![]));
        assert_eq!(of(Some("a.access"), Some("b")).unwrap(), [("cf-access-client-id".to_string(), "a.access".to_string()), ("cf-access-client-secret".into(), "b".into())]);
        for (id, secret) in [(Some("a"), None), (None, Some("b")), (Some("CF-Access-Client-Id: a"), Some("b")), (Some("a"), Some("b\r\nx: y"))] {
            assert!(of(id, secret).is_err(), "{id:?} {secret:?}");
        }
    }
}
