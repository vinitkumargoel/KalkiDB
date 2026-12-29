//! The dashboard: a small web server. The pages come out of the program itself, and ask for everything with the commands that
//! drivers use too, so that the roles of whoever has signed in decide what they get. Commands and answers are BSON: no type
//! gets lost on the way, and a form on another website can't send it.
use crate::base::report;
use crate::network::net::STACK;
use crate::commands::auth::{self, Check};
use crate::types::bson::*;
use crate::commands::cmd::{Cx, MAX_STRANGER, Outcome, Server, Session, Who, handle};
use crate::base::err::*;
use crate::commands::rights::On;
use crate::storage::store::User;
use crate::network::tls::Secure;
use crate::{doors::agents, doors::http::apps, doors::http::data_api, commands::diary, doors::http, doors::agents::mcp, commands::recent, commands::status, base::waits};
use aws_lc_rs::constant_time;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, ErrorKind, Read, Write as _};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Path, kind and content of every file, packed with zlib. tools/pack_web.py makes them from src/doors/web.
type File = (&'static str, &'static str, &'static [u8]);
const FILES: &[File] = &[
    ("/", "text/html; charset=utf-8", include_bytes!("../web/packed/index.html.z")),
    ("/app.css", "text/css; charset=utf-8", include_bytes!("../web/packed/app.css.z")),
    ("/bson.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/bson.js.z")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/app.js.z")),
    ("/logo.svg", "image/svg+xml", include_bytes!("../web/packed/logo.svg.z")),
    ("/icon.svg", "image/svg+xml", include_bytes!("../web/packed/icon.svg.z")),
    // a font of this kind is packed already
    ("/inter.woff2", "font/woff2", include_bytes!("../web/inter.woff2")),
];
const BSON: &str = "application/bson";
/// The pages can load and do nothing but what comes from here, and no other page can show them inside itself.
const ALWAYS: &str = "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";

/// Requests at a time, for browsers and for agents. A quarter is left for those at the machine itself.
const MOST: usize = 32;
const MOST_AGENTS: usize = 128;
const MOST_APPS: usize = 256;
/// For a request to arrive: its head, then the rest. Programs type nothing, and so they have less.
const HEAD_TIME: Duration = Duration::from_secs(10);
const HEAD_TIME_APPS: Duration = Duration::from_secs(5);
const BODY_TIME: Duration = Duration::from_secs(60);
/// For a body that nobody reads.
const WASTE_TIME: Duration = Duration::from_secs(1);
/// An answer has BODY_TIME, and a second more for so many bytes.
const SLOWEST: usize = 256 << 10;
const MAX_HEAD: usize = 16 << 10;
/// Programs hear this when there are too many requests. Nothing of theirs was read.
const TOO_MANY: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nRetry-After: 1\r\nX-KalkiDB: busy\r\nContent-Type: application/json\r\nContent-Length: 104\r\n\r\n\
    {\"ok\":0.0,\"errmsg\":\"The server has too many requests at a time. Nothing was done; try again.\",\"code\":91}";
/// Connections to the door for programs that have not shown a key yet: how many there may be, and from one address, unless it passes on
/// those of others. When there are more, the oldest ends, once it had time enough to say something.
const MOST_NEW: usize = 512;
const MOST_NEW_EACH: usize = 128;
const ENOUGH: Duration = Duration::from_secs(1);
/// So many of them can be told so at a time.
static TOLD: AtomicUsize = AtomicUsize::new(0);
/// Connections that wait for another request, all together, and how long each does. They are not among those of MOST, and one that
/// would be too many ends with its answer. Browsers are told a second less, so that they don't ask just as it ends.
const MOST_IDLE: usize = 4;
const MOST_IDLE_AGENTS: usize = 32;
const MOST_IDLE_APPS: usize = MOST_APPS;
const IDLE_TIME: Duration = Duration::from_secs(5);
/// Longer than the 90 seconds after which cloudflared, and programs in Go, end one themselves: they can't send a command again that
/// meets an end which came just then.
const IDLE_TIME_APPS: Duration = Duration::from_secs(100);
/// A larger answer is the last one of its connection.
const LARGE: usize = 256 << 10;

/// How long a sign-in lasts, and how many there are at a time.
const STAYS: Duration = Duration::from_secs(12 * 3600);
const MAX_LOGINS: usize = 1000;
/// So many wrong passwords, and the address has to wait this long.
const TRIES: u32 = 5;
const PAUSE: Duration = Duration::from_secs(60);

struct Login {
    token: [u8; 32],
    user: (String, String),
    id: [u8; 16],
    /// What was kept of the password then: a new one ends what the old one had opened.
    key: Vec<u8>,
    since: Instant,
}
struct Web {
    srv: Arc<Server>,
    port: u16,
    logins: Mutex<Vec<Login>>,
    /// Wrong passwords of each address, and when the last one came.
    wrong: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    busy: AtomicUsize,
    idle: AtomicUsize,
    /// Those of MOST_NEW, with their address and since when they are here, by numbers that only grow.
    news: Mutex<BTreeMap<u64, (Arc<TcpStream>, IpAddr, Instant)>>,
    next: AtomicU64,
    kind: Kind,
}
/// Where agents and programs come in, for the dashboard to show.
#[derive(Default)]
pub struct Doors {
    pub agents: Option<SocketAddr>,
    pub apps: Option<(SocketAddr, Arc<http::Door>)>,
}
/// What is served.
pub enum Kind {
    /// The dashboard.
    Pages(Doors),
    /// The Model Context Protocol, and no pages.
    Agents(mcp::Door),
    /// Commands over HTTP, and no pages.
    Apps(Arc<http::Door>),
}
impl Kind {
    /// Requests at a time, connections that wait for another one, and how long each does.
    fn most(&self) -> (usize, usize, Duration) {
        match self {
            Kind::Pages(_) => (MOST, MOST_IDLE, IDLE_TIME),
            Kind::Agents(_) => (MOST_AGENTS, MOST_IDLE_AGENTS, IDLE_TIME),
            Kind::Apps(_) => (MOST_APPS, MOST_IDLE_APPS, IDLE_TIME_APPS),
        }
    }
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes the addresses. `at`: an address with a port, or a port alone.
pub fn listen(at: &str, auth: bool) -> io::Result<Vec<TcpListener>> {
    let at = if at.parse::<u16>().is_ok() { format!("127.0.0.1:{at}") } else { at.into() };
    let all: Vec<SocketAddr> = at.to_socket_addrs()?.collect();
    if !auth && all.iter().any(|a| !a.ip().is_loopback()) {
        return Err(io::Error::other("without --auth, the dashboard can only be opened on this machine: anyone could change everything"));
    }
    let mut o = vec![];
    for a in all {
        match TcpListener::bind(a) {
            Ok(l) => o.push(l),
            // "localhost" may name an address this machine does not have
            Err(e) if e.kind() == ErrorKind::AddrNotAvailable && at.starts_with("localhost:") => {}
            Err(e) => return Err(e),
        }
    }
    if o.is_empty() { Err(io::Error::other("no address to listen on")) } else { Ok(o) }
}
/// Serves in threads of its own from now on.
pub fn start(srv: &Arc<Server>, all: Vec<TcpListener>, kind: Kind) -> io::Result<()> {
    recent::start(srv);
    let port = all[0].local_addr()?.port();
    let web = Arc::new(Web { srv: srv.clone(), port, logins: Mutex::default(), wrong: Mutex::default(), busy: AtomicUsize::new(0), idle: AtomicUsize::new(0), news: Mutex::default(), next: AtomicU64::new(0), kind });
    let what = match web.kind {
        Kind::Pages(_) => "dashboard",
        Kind::Agents(_) => "mcp",
        Kind::Apps(_) => "http",
    };
    for l in all {
        let at = l.local_addr()?;
        let web = web.clone();
        std::thread::Builder::new().name(what.into()).stack_size(64 << 10).spawn(move || {
            loop {
                match l.accept() {
                    Ok((sock, from)) => web.meet(sock, from),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)), // out of descriptors, most likely
                }
            }
        })?;
        let name = if at.ip().is_loopback() { "localhost".into() } else { at.ip().to_string() };
        let s = if srv.tls.is_some() { "s" } else { "" };
        let url = format!("http{s}://{name}:{}", at.port());
        let said = match what {
            "mcp" => format!("agents can connect to {url}/mcp"),
            "http" => format!("programs can send commands to {url}/v1/command"),
            _ => format!("dashboard on {url}"),
        };
        report::say('I', "CONTROL", &said);
        if what != "dashboard" && !at.ip().is_loopback() && srv.tls.as_ref().is_none_or(|t| t.mode() != 3) {
            let who = if what == "mcp" { "agents" } else { "programs" };
            report::say('W', "ACCESS", &format!("{what}: {who} on other machines may send their keys and get data without encryption. Use --tlsMode requireTLS, or a web server in front that takes https only"));
        }
    }
    Ok(())
}

// ---- requests ----

enum Line {
    Plain,
    Tls(Box<Secure>),
}
/// A connection. It has one request at a time, and each is checked as if it were the first.
struct Visit {
    web: Arc<Web>,
    sock: Arc<TcpStream>,
    from: IpAddr,
    /// It has a place among those of MOST, or this number among those of MOST_NEW.
    placed: bool,
    number: Option<u64>,
    line: Line,
    input: Vec<u8>,
    /// Nothing has been read yet.
    new: bool,
    /// The next answer goes without its body.
    bare: bool,
    /// The address at the other end, with its port, and ours.
    ends: Option<(SocketAddr, IpAddr)>,
    /// What a program's request takes of its key's limits, until its answer is sent.
    held: Option<(http::Running, http::Room)>,
    /// No other request may follow this one.
    last: bool,
    /// It is counted in `idle`, not in `busy`.
    idle: bool,
}
impl Drop for Visit {
    fn drop(&mut self) {
        if let Line::Tls(s) = &mut self.line {
            s.bye(&self.sock);
        }
        self.leave();
        if self.idle {
            self.web.idle.fetch_sub(1, SeqCst);
        }
    }
}
#[derive(Default)]
pub struct Request {
    post: bool,
    /// A method that only agents' programs use.
    delete: bool,
    pub path: String,
    host: String,
    origin: Option<String>,
    site: String,
    pub kind: String,
    /// The kinds of answer that the sender takes.
    pub accept: String,
    /// The client can unpack what is packed with zlib, which HTTP calls deflate.
    pub unpacks: bool,
    cookie: String,
    tag: String,
    len: usize,
    /// Another web server has passed it on, so that its sender may be anywhere.
    passed: bool,
    /// The sender wants no other answer on this connection, or doesn't say that it can take one.
    last: bool,
    /// The same, but not only because it was passed on.
    closes: bool,
    /// The body comes in pieces, each with its length.
    chunked: bool,
    /// The sender waits for a word before it sends the body.
    waits: bool,
    /// The addresses that it has come by, as the servers which passed it on say.
    pub via: String,
    // what agents send
    pub auth: String,
    /// The key of a program that was written for the Atlas Data API.
    pub key: String,
    /// It asks for the head of the answer only.
    head: bool,
    pub agent: String,
    pub version: Option<String>,
    pub method: Option<String>,
    pub name: Option<String>,
}
pub struct Answer {
    pub code: &'static str,
    pub kind: &'static str,
    pub more: String,
    pub body: Vec<u8>,
}
fn answer(kind: &'static str, body: Vec<u8>) -> Answer {
    Answer { code: "200 OK", kind, more: String::new(), body }
}
/// An answer in words, which the page shows.
pub fn refuse(code: &'static str, why: &str) -> Answer {
    Answer { code, kind: "text/plain; charset=utf-8", more: String::new(), body: why.as_bytes().to_vec() }
}
fn reply(f: impl FnOnce(&mut Vec<u8>)) -> Answer {
    answer(BSON, crate::types::bson::doc(f))
}

impl Web {
    /// Counts one more request, if there is room for it.
    fn admit(&self, from: IpAddr) -> bool {
        let most = self.kind.most().0;
        let most = if from.is_loopback() { most } else { most / 4 * 3 };
        let ok = self.busy.fetch_add(1, SeqCst) < most && !self.srv.quit.load(Acquire);
        if !ok {
            self.busy.fetch_sub(1, SeqCst);
        }
        ok
    }
    /// A place among those who have not shown a key yet. None: there is none, and nobody had one for long.
    fn knock(&self, door: &http::Door, sock: &Arc<TcpStream>, from: IpAddr) -> Option<u64> {
        if self.srv.quit.load(Acquire) {
            return None;
        }
        let mut all = lock(&self.news);
        let each = all.len() >= MOST_NEW_EACH && !from.is_loopback() && !door.trusts(from) && all.values().filter(|n| n.1 == from).count() >= MOST_NEW_EACH;
        if each || all.len() >= MOST_NEW {
            let old = all.iter().find(|n| !each || n.1.1 == from).filter(|n| n.1.2.elapsed() >= ENOUGH).map(|n| *n.0)?;
            // (its own thread sees that and goes)
            let _ = all.remove(&old)?.0.shutdown(std::net::Shutdown::Both);
        }
        let n = self.next.fetch_add(1, SeqCst);
        all.insert(n, (sock.clone(), from, Instant::now()));
        Some(n)
    }
    /// Whether another request may come in: the place it has, and its number.
    fn take(&self, sock: &Arc<TcpStream>, from: IpAddr) -> Option<(bool, Option<u64>)> {
        match &self.kind {
            Kind::Apps(door) => self.knock(door, sock, from).map(|n| (false, Some(n))),
            _ => self.admit(from).then_some((true, None)),
        }
    }
    fn meet(self: &Arc<Web>, sock: TcpStream, from: SocketAddr) {
        let (from, sock) = (from.ip().to_canonical(), Arc::new(sock));
        let Some((placed, number)) = self.take(&sock, from) else {
            if matches!(self.kind, Kind::Apps(_)) && self.srv.tls.is_none() && !self.srv.quit.load(Acquire) {
                if TOLD.fetch_add(1, SeqCst) < MOST_APPS && std::thread::Builder::new().stack_size(64 << 10).spawn(move || turn_away(&sock)).is_ok() {
                    return;
                }
                TOLD.fetch_sub(1, SeqCst);
            }
            return;
        };
        let v = Visit { web: self.clone(), sock, from, placed, number, line: Line::Plain, input: vec![], new: true, bare: false, ends: None, held: None, last: true, idle: false };
        // when there is no thread to be had, the visit is dropped and the browser tries again
        let _ = std::thread::Builder::new().name("dashboard".into()).stack_size(STACK).spawn(move || {
            let (mut v, mut big) = (v, false);
            while let Ok(Some(a)) = v.serve() {
                big = crate::base::work::was_big();
                v.last |= big;
                if v.send(a).is_err() || !v.rest() {
                    break;
                }
            }
            drop(v);
            if big || crate::base::work::was_big() {
                crate::network::net::trim();
            }
        });
    }
}
/// Tells a program that there is no place for its request, once that has come, so that it doesn't take it for a lost answer.
fn turn_away(sock: &TcpStream) {
    let until = Instant::now() + WASTE_TIME;
    let mut buf = [0; 4 << 10];
    let mut read = |until: Instant| {
        let mut sock = sock;
        let left = until.saturating_duration_since(Instant::now());
        left.as_millis() > 0 && sock.set_read_timeout(Some(left)).is_ok() && matches!(sock.read(&mut buf), Ok(1..))
    };
    if read(until) {
        let _ = sock.set_write_timeout(Some(WASTE_TIME));
        let mut out = sock;
        if out.write_all(TOO_MANY).is_ok() && sock.shutdown(std::net::Shutdown::Write).is_ok() {
            while read(until) {}
        }
    }
    TOLD.fetch_sub(1, SeqCst);
}
fn late() -> io::Error {
    ErrorKind::TimedOut.into()
}
impl Visit {
    /// Gives back its place.
    fn leave(&mut self) {
        if std::mem::take(&mut self.placed) {
            self.web.busy.fetch_sub(1, SeqCst);
        }
        if let Some(n) = self.number.take() {
            lock(&self.web.news).remove(&n);
        }
    }
    /// It has shown a key, and gets one of the places that strangers can't take. False: there is none.
    fn known(&mut self) -> io::Result<bool> {
        if !self.web.admit(self.from) {
            return Ok(false);
        }
        self.placed = true;
        let here = self.number.take().is_some_and(|n| lock(&self.web.news).remove(&n).is_some());
        if here { Ok(true) } else { Err(late()) } // it has just been ended
    }
    /// Reads until there are more bytes than before.
    fn more(&mut self, until: Instant) -> io::Result<()> {
        let was = self.input.len();
        let mut buf = [0; 16 << 10];
        while self.input.len() == was {
            let left = until.checked_duration_since(Instant::now()).filter(|d| d.as_millis() > 0).ok_or_else(late)?;
            self.sock.set_read_timeout(Some(left))?;
            let n = match (&*self.sock).read(&mut buf) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            match &mut self.line {
                Line::Tls(s) => _ = s.take(&self.sock, &buf[..n], self.web.srv.tls.as_ref().unwrap(), &mut self.input)?,
                Line::Plain => self.input.extend_from_slice(&buf[..n]),
            }
        }
        Ok(())
    }
    /// Has the client sent nothing beyond its request?
    fn quiet(&self) -> bool {
        if !self.input.is_empty() || self.sock.set_nonblocking(true).is_err() {
            return false;
        }
        let nothing = matches!(self.sock.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock);
        // (also when there is something: the answer must not be sent without waiting)
        self.sock.set_nonblocking(false).is_ok() && nothing
    }
    /// Waits for another request. False: the connection ends here.
    fn rest(&mut self) -> bool {
        let came = self.idle && self.sock.set_read_timeout(Some(self.web.kind.most().2)).is_ok() && matches!(self.sock.peek(&mut [0]), Ok(1));
        let place = if came { self.web.take(&self.sock, self.from) } else { None };
        let came = place.is_some();
        if !came && self.idle && matches!(self.web.kind, Kind::Apps(_)) && matches!(self.line, Line::Plain) && self.sock.set_nonblocking(true).is_ok() {
            let asks = matches!(self.sock.peek(&mut [0]), Ok(1));
            if self.sock.set_nonblocking(false).is_ok() && asks {
                TOLD.fetch_add(1, SeqCst);
                turn_away(&self.sock);
            }
        }
        if let Some(p) = place {
            (self.placed, self.number) = p;
            self.web.idle.fetch_sub(1, SeqCst);
            self.idle = false;
        }
        came
    }
    fn send(&mut self, a: Answer) -> io::Result<()> {
        let web = self.web.clone();
        let (_, most, time) = web.kind.most();
        let good = matches!(web.kind, Kind::Apps(_)) || matches!(a.code, "200 OK" | "202 Accepted" | "304 Not Modified");
        if !self.last && good && a.body.len() <= LARGE && self.quiet() && !web.srv.quit.load(Acquire) {
            self.idle = web.idle.fetch_add(1, SeqCst) < most;
            if self.idle {
                self.leave();
            } else {
                web.idle.fetch_sub(1, SeqCst);
            }
        }
        let stays = if self.idle { format!("keep-alive\r\nKeep-Alive: timeout={}", time.as_secs() - 1) } else { "close".into() };
        let mut o = format!("HTTP/1.1 {}\r\nConnection: {stays}\r\n{ALWAYS}Content-Type: {}\r\nContent-Length: {}\r\n{}\r\n", a.code, a.kind, a.body.len(), a.more).into_bytes();
        if !std::mem::take(&mut self.bare) {
            o.extend_from_slice(&a.body);
        }
        drop(a.body);
        let sent = self.put(&o);
        self.held = None;
        sent
    }
    /// Sends all of it, but not for ever to one who reads a little now and then.
    fn put(&mut self, o: &[u8]) -> io::Result<()> {
        let until = Instant::now() + BODY_TIME + Duration::from_secs((o.len() / SLOWEST) as u64);
        let mut at = 0;
        while at < o.len() {
            let left = until.checked_duration_since(Instant::now()).filter(|d| d.as_millis() > 0).ok_or_else(late)?;
            self.sock.set_write_timeout(Some(left))?;
            let part = &o[at..o.len().min(at + SLOWEST)];
            let n = match &mut self.line {
                Line::Plain => match (&*self.sock).write(part) {
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    n => n?,
                },
                Line::Tls(s) => s.send(&self.sock, part)?,
            };
            if n == 0 {
                return Err(ErrorKind::WriteZero.into());
            }
            at += n;
        }
        Ok(())
    }
    /// None: whoever is there doesn't speak HTTP.
    fn serve(&mut self) -> io::Result<Option<Answer>> {
        let web = self.web.clone();
        let srv = &web.srv;
        let time = if matches!(web.kind, Kind::Apps(_)) { HEAD_TIME_APPS } else { HEAD_TIME };
        let until = Instant::now() + time;
        self.last = true;
        let new = std::mem::take(&mut self.new);
        if new {
            self.sock.set_nodelay(true)?;
            self.sock.set_write_timeout(Some(BODY_TIME))?;
            self.ends = Some((self.sock.peer_addr()?, self.sock.local_addr()?.ip().to_canonical()));
        }
        if let Some(t) = srv.tls.as_ref().filter(|_| new) {
            self.sock.set_read_timeout(Some(time))?;
            let mut first = [0; 4 << 10];
            let n = self.sock.peek(&mut first)?;
            if first[..n].starts_with(&[0x16]) {
                self.line = Line::Tls(Box::new(Secure::web(t, &first[..n])?));
            }
        }
        let end = loop {
            if let Some(i) = self.input.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if self.input.len() > MAX_HEAD {
                return Ok(Some(refuse("431 Request Header Fields Too Large", "The request has too long a head.")));
            }
            self.more(until)?;
        };
        let r = match std::str::from_utf8(&self.input[..end]).ok().and_then(read) {
            Some(r) => r,
            None => return Ok(Some(refuse("400 Bad Request", "This is no request that this server understands."))),
        };
        self.input.drain(..end + 4);
        let secret = matches!(self.line, Line::Tls(_));
        if !secret && srv.tls.as_ref().is_some_and(|t| t.mode() == 3) {
            let mut a = refuse("308 Permanent Redirect", "This server takes encrypted connections only.");
            if r.post {
                a.code = "403 Forbidden";
            } else {
                a.more = format!("Location: https://{}{}\r\n", r.host, r.path);
            }
            return Ok(Some(a));
        }
        match &web.kind {
            Kind::Apps(door) => return self.app(door, &r).map(Some),
            // (only the door for programs takes these)
            _ if r.chunked || r.head => return Ok(Some(refuse("400 Bad Request", "This is no request that this server understands."))),
            Kind::Agents(door) => return self.agent(door, &r).map(Some),
            Kind::Pages(_) => {}
        }
        if r.delete {
            return Ok(Some(refuse("400 Bad Request", "This is no request that this server understands.")));
        }
        // A website can give its own name the address of this machine. Only the name in the request tells the difference, and
        // where nobody signs in, all depends on it.
        let local = self.from.is_loopback() && here(&r.host) && !r.passed;
        if !srv.auth && !local {
            return Ok(Some(refuse("403 Forbidden", "This server doesn't ask for a sign-in, so its dashboard only opens on the machine itself, as http://localhost.")));
        }
        if !r.post {
            self.last = r.last || r.len > 0;
            return Ok(Some(file(&r)));
        }
        if !r.own() || r.kind != BSON {
            return Ok(Some(refuse("403 Forbidden", "Only the dashboard's own pages can ask for this.")));
        }
        let user = web.who(&r.cookie);
        let most = if srv.auth && user.is_none() { MAX_STRANGER } else { MAX_MSG };
        if r.len > most {
            return Ok(Some(refuse("413 Content Too Large", "This is larger than the server takes.")));
        }
        let body = self.body(r.len, BODY_TIME)?;
        let body = if r.len == 0 { EMPTY } else { &body[..] };
        self.last = r.last;
        if validate_sent(body).map_or(true, |d| d.len() != body.len()) {
            return Ok(Some(refuse("400 Bad Request", "This is no BSON document.")));
        }
        let ask = Ask { web: &web, from: self.from, server: self.sock.local_addr()?.ip().to_canonical(), addr: self.sock.peer_addr()?.to_string(), local, secret, user, sock: &self.sock };
        Ok(Some(ask.answer(&r, body)))
    }
    /// What follows the head of a request.
    fn body(&mut self, len: usize, time: Duration) -> io::Result<Vec<u8>> {
        let until = Instant::now() + time;
        while self.input.len() < len {
            self.more(until)?;
        }
        let more = self.input.split_off(len);
        Ok(std::mem::replace(&mut self.input, more))
    }
    /// The body of a request to the door for programs, whichever way it comes. None: it is too large, or there is no room for it now.
    fn body_in(&mut self, r: &Request, room: &mut http::Room) -> io::Result<Option<Vec<u8>>> {
        let broken = || io::Error::from(ErrorKind::InvalidData);
        if !r.chunked && r.len > http::MAX_BODY {
            return Ok(None);
        }
        // what was only announced takes no room yet
        let until = Instant::now() + BODY_TIME;
        let mut more = |v: &mut Visit| {
            let was = v.input.len();
            v.more(until).map(|()| room.more(v.input.len() - was))
        };
        if r.waits && self.input.is_empty() {
            self.put(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        if !r.chunked {
            while self.input.len() < r.len {
                if !more(self)? {
                    return Ok(None);
                }
            }
            return self.body(r.len, BODY_TIME).map(Some);
        }
        let mut all = vec![];
        loop {
            let head = self.line_in(until)?;
            // what may follow the length means nothing to us
            let n = head.split(';').next().unwrap_or("").trim_end_matches([' ', '\t']);
            let n = Some(n).filter(|n| (1..=8).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|n| usize::from_str_radix(n, 16).ok()).ok_or_else(broken)?;
            if n == 0 {
                break;
            }
            if all.len() + n > http::MAX_BODY {
                return Ok(None);
            }
            while self.input.len() < n + 2 {
                if !more(self)? {
                    return Ok(None);
                }
            }
            if self.input[n..n + 2] != *b"\r\n" {
                return Err(broken());
            }
            all.extend_from_slice(&self.input[..n]);
            self.input.drain(..n + 2);
        }
        // more headers may follow, up to an empty line
        let mut left = MAX_HEAD;
        loop {
            let l = self.line_in(until)?;
            if l.is_empty() {
                return Ok(Some(all));
            }
            left = left.checked_sub(l.len() + 2).ok_or_else(broken)?;
        }
    }
    /// A line of a body that comes in pieces.
    fn line_in(&mut self, until: Instant) -> io::Result<String> {
        loop {
            if let Some(i) = self.input.windows(2).take(MAX_HEAD).position(|w| w == b"\r\n") {
                let l = String::from_utf8(self.input[..i].to_vec()).map_err(|_| io::Error::from(ErrorKind::InvalidData))?;
                self.input.drain(..i + 2);
                // others might take a stray one of these for the end of the line
                if l.bytes().any(|c| c < b' ' && c != b'\t') {
                    return Err(ErrorKind::InvalidData.into());
                }
                return Ok(l);
            }
            if self.input.len() > MAX_HEAD {
                return Err(ErrorKind::InvalidData.into());
            }
            self.more(until)?;
        }
    }
    /// Answers a program.
    fn app(&mut self, door: &Arc<http::Door>, r: &Request) -> io::Result<Answer> {
        self.bare = r.head;
        let srv = self.web.srv.clone();
        let (addr, server) = self.ends.ok_or_else(late)?;
        let client = door.sender(&r.via, self.from);
        // only who has shown a key may stay for another request
        let mut stays = false;
        let no = match &r.path[..] {
            // whoever has a key in a web page has given it to everyone who sees the page
            _ if r.origin.is_some() || !r.site.is_empty() => {
                http::refuse(r, "403 Forbidden", 13, "Web pages can't use the database themselves, because everyone could read their key. Let your own server or Worker ask it.")
            }
            "/v1/health" if !r.post && !r.delete => http::health(&srv, r),
            p if p != "/v1/command" && p != "/v1/batch" && data_api::action(p).is_none() => http::refuse(r, "404 Not Found", 59, "There is only /v1/command, /v1/batch, /v1/health, and what the Atlas Data API had."),
            _ if !r.post => {
                let mut a = http::refuse(r, "405 Method Not Allowed", 59, "Send commands with POST.");
                a.more.push_str("Allow: POST\r\n");
                a
            }
            _ => match door.enter(&srv, r, client, server) {
                Err(a) => a,
                Ok(_) if !self.known()? => http::busy(r),
                Ok(_) if !http::reads(r) => {
                    http::refuse(r, "415 Unsupported Media Type", 9, if data_api::action(&r.path).is_some() { "Send application/json or application/ejson." } else { "Send application/json or application/bson." })
                }
                Ok(a) => match door.begin(&a, (!r.chunked).then_some(r.len)) {
                    Err((why, secs)) => {
                        stays = true;
                        http::too_many(r, &why, secs)
                    }
                    Ok(mut place) => {
                        let mut room = door.room();
                        let a = Ok(match self.body_in(r, &mut room)? {
                            Some(body) => {
                                self.last = r.closes;
                                http::answer(&http::Caller { door, srv: &srv, app: &a, r, addr: &addr.to_string(), client, server, there: &|| !left(&self.sock) }, &mut place, body, &mut room)
                            }
                            None if r.len > http::MAX_BODY || r.chunked => http::refuse(r, "413 Content Too Large", 10334, "A request can have 24 MB. Send large amounts in several."),
                            None => http::busy(r),
                        });
                        self.held = Some((place, room));
                        return a;
                    }
                },
            },
        };
        // whoever still sends when the connection ends may never read why
        if !r.chunked && !(r.waits && r.len > 0) && r.len <= mcp::MAX_WASTE {
            // (whoever is too slow gets the answer all the same, and then the end)
            if self.body(r.len, WASTE_TIME).is_ok() {
                self.last = r.closes || !stays;
            }
        }
        Ok(no)
    }
    /// Answers an agent.
    fn agent(&mut self, door: &mcp::Door, r: &Request) -> io::Result<Answer> {
        let web = self.web.clone();
        let from = mcp::From { addr: self.sock.peer_addr()?.to_string(), client: self.from, server: self.sock.local_addr()?.ip().to_canonical() };
        let no = if r.path != "/mcp" {
            refuse("404 Not Found", "Agents connect to /mcp.")
        } else if !r.own() {
            refuse("403 Forbidden", "Websites can't connect to this server.")
        } else if !r.post {
            let mut a = refuse("405 Method Not Allowed", "Agents send their requests with POST.");
            a.more = "Allow: POST\r\n".into();
            a
        } else {
            match door.enter(&web.srv, r, &from) {
                Err(a) => a,
                Ok(_) if r.len > mcp::MAX_BODY => refuse("413 Content Too Large", "This is larger than the server takes."),
                Ok(_) if !r.kind.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/json") => refuse("415 Unsupported Media Type", "Send application/json."),
                Ok(a) => {
                    let body = self.body(r.len, BODY_TIME)?;
                    self.last = r.last;
                    return Ok(mcp::answer(door, &web.srv, &a, r, &from, &body));
                }
            }
        };
        // whoever still sends when the connection ends may never read why
        if r.len <= mcp::MAX_WASTE {
            self.body(r.len, BODY_TIME)?;
        }
        Ok(no)
    }
}
impl Request {
    /// Browsers say which page sends a request: it has to be one of ours.
    fn own(&self) -> bool {
        self.origin.as_ref().is_none_or(|o| o.split_once("://").is_some_and(|(_, h)| h.eq_ignore_ascii_case(&self.host))) && matches!(&self.site[..], "" | "same-origin")
    }
}
/// Takes the head of a request apart. None: something in it is wrong, or means more than we know.
fn read(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path, version) = (first.next()?, first.next()?, first.next()?);
    if first.next().is_some() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") || !path.starts_with('/') || path.bytes().any(|c| c <= b' ' || c > b'~') {
        return None;
    }
    let mut r =
        Request { path: path.split('?').next()?.into(), post: method == "POST", delete: method == "DELETE", head: method == "HEAD", last: version == "HTTP/1.0", closes: version == "HTTP/1.0", ..Default::default() };
    if !matches!(method, "GET" | "HEAD" | "POST" | "DELETE") {
        return None;
    }
    let (mut hosts, mut lens) = (0, 0);
    for l in lines {
        let (name, v) = l.split_once(':')?;
        let v = v.trim_matches([' ', '\t']);
        // a stray line break or NUL would let one request pass for two
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)) || v.bytes().any(|c| c < b' ' && c != b'\t') {
            return None;
        }
        match &name.to_ascii_lowercase()[..] {
            "host" => {
                hosts += 1;
                r.host = v.into();
            }
            "content-length" => {
                lens += 1;
                r.len = v.parse().ok().filter(|_| v.bytes().all(|c| c.is_ascii_digit()))?;
            }
            // one that names a length too could be read in two ways
            "transfer-encoding" if v.eq_ignore_ascii_case("chunked") && !r.chunked && version == "HTTP/1.1" => r.chunked = true,
            "transfer-encoding" => return None,
            "expect" => r.waits = v.eq_ignore_ascii_case("100-continue"),
            "accept" => r.accept = v.to_ascii_lowercase(),
            "accept-encoding" => r.unpacks |= unpacks(v),
            "origin" => r.origin = Some(v.into()),
            "sec-fetch-site" => r.site = v.into(),
            "content-type" => r.kind = v.into(),
            "cookie" => r.cookie = v.into(),
            "if-none-match" => r.tag = v.into(),
            // with two of them, a server before this one might have looked at the other
            "authorization" if !r.auth.is_empty() => return None,
            "authorization" => r.auth = v.into(),
            "apikey" | "api-key" if !r.key.is_empty() => return None,
            "apikey" | "api-key" => r.key = v.into(),
            "user-agent" => r.agent = v.into(),
            "mcp-protocol-version" => r.version = Some(v.into()),
            "mcp-method" => r.method = Some(v.into()),
            "mcp-name" => r.name = Some(v.into()),
            "connection" => {
                r.closes |= v.to_ascii_lowercase().contains("close");
                r.last |= r.closes;
            }
            // (what another server sends on one connection may come from many people)
            "forwarded" | "x-forwarded-for" | "x-real-ip" | "x-forwarded-host" | "via" => {
                (r.passed, r.last) = (true, true);
                if name.eq_ignore_ascii_case("x-forwarded-for") {
                    // several of these are one list
                    r.via = if r.via.is_empty() { v.into() } else { format!("{},{v}", r.via) };
                }
            }
            _ => {}
        }
    }
    let named = hosts == 1 && r.host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_:[]".contains(&c));
    (named && lens <= 1 && !(r.chunked && lens > 0)).then_some(r)
}
/// Does this name, with or without a port, mean the machine itself?
fn here(host: &str) -> bool {
    match host.strip_prefix('[') {
        Some(h) => h.split_once(']').is_some_and(|(ip, _)| ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())),
        None => {
            let name = host.split(':').next().unwrap_or("");
            name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
    }
}
/// Does an Accept-Encoding header allow deflate? Without one, as curl asks, a page is sent as it is.
fn unpacks(v: &str) -> bool {
    let allows = |name: &str| {
        v.split(',').find_map(|e| {
            let mut p = e.split(';').map(str::trim);
            let is = p.next()?.eq_ignore_ascii_case(name);
            let q = p.find_map(|p| p.strip_prefix("q=").or(p.strip_prefix("Q="))).map_or(1.0, |q| q.trim().parse::<f32>().unwrap_or(0.0));
            is.then_some(q > 0.0)
        })
    };
    allows("deflate").or_else(|| allows("*")).unwrap_or(false)
}
fn file(r: &Request) -> Answer {
    let Some((path, kind, body)) = FILES.iter().find(|f| f.0 == r.path) else { return refuse("404 Not Found", "There is no such page.") };
    let packed = !path.ends_with("woff2");
    let plain = packed && !r.unpacks;
    let tag = format!("\"{:x}{}\"", hash_bytes(0, body), if plain { "-plain" } else { "" });
    let how = match (packed, plain) {
        (false, _) => "",
        (_, false) => "Content-Encoding: deflate\r\nVary: Accept-Encoding\r\n",
        (_, true) => "Vary: Accept-Encoding\r\n",
    };
    let more = format!("Cache-Control: no-cache\r\nETag: {tag}\r\n{how}");
    if r.tag == tag {
        return Answer { code: "304 Not Modified", kind, more, body: vec![] };
    }
    Answer { code: "200 OK", kind, more, body: if plain { crate::base::compress::unzlib(body, 4 << 20).expect("our own pages can be unpacked") } else { body.to_vec() } }
}

// ---- who is there ----

/// What tells a user's password from the next one.
fn key(u: &User) -> Vec<u8> {
    auth::Mech::ALL.into_iter().filter_map(|m| u.cred(m)).flat_map(|c| c.stored.clone()).collect()
}
pub type Known = ((String, String), [u8; 16]);
impl Web {
    /// Browsers send cookies to every port of a machine, so each server needs a name of its own.
    fn cookie(&self) -> String {
        format!("kalkidb_{}", self.port)
    }
    /// What this server's cookie holds, among all that a browser sends.
    fn token<'c>(&self, cookies: &'c str) -> Option<&'c str> {
        let name = self.cookie();
        cookies.split(';').find_map(|c| c.trim().strip_prefix(&name[..])?.strip_prefix('='))
    }
    /// The user whom this cookie belongs to.
    fn who(&self, cookies: &str) -> Option<Known> {
        let text = self.token(cookies)?;
        let mut token = [0; 32];
        crate::types::convert_bin::unhex(text.as_bytes(), &mut token).ok().filter(|_| text.len() == 64)?;
        let mut all = lock(&self.logins);
        all.retain(|l| l.since.elapsed() < STAYS);
        let i = all.iter().position(|l| constant_time::verify_slices_are_equal(&l.token, &token).is_ok())?;
        let cat = self.srv.db.catalog().ok()?;
        let l = &all[i];
        if !cat.users.iter().any(|u| u.id == l.id && key(u) == l.key) {
            all.remove(i);
            return None;
        }
        Some((l.user.clone(), l.id))
    }
    /// Counts one more try of this address. The seconds it has to wait instead, if it has used them up.
    fn may_try(&self, from: IpAddr) -> Result<(), u64> {
        // who has one address of the newer kind as a rule has 2^64 of them
        let from = match from {
            IpAddr::V6(a) => IpAddr::V6((u128::from(a) >> 64 << 64).into()),
            a => a,
        };
        let mut all = lock(&self.wrong);
        if all.len() >= 10_000 {
            all.retain(|_, w| w.1.elapsed() < PAUSE);
        }
        let w = all.entry(from).or_insert((0, Instant::now()));
        if w.1.elapsed() >= PAUSE {
            w.0 = 0;
        }
        if w.0 >= TRIES {
            return Err((PAUSE.saturating_sub(w.1.elapsed())).as_secs() + 1);
        }
        *w = (w.0 + 1, Instant::now());
        if w.0 == TRIES {
            report::say('W', "ACCESS", &format!("dashboard: {TRIES} tries to sign in from {from}; it has to wait for a minute if this one fails too"));
        }
        Ok(())
    }
    fn forgive(&self, from: IpAddr) {
        lock(&self.wrong).retain(|a, _| match (a, from) {
            (IpAddr::V6(a), IpAddr::V6(b)) => u128::from(*a) >> 64 != u128::from(b) >> 64,
            (a, b) => *a != b,
        });
    }
}

// ---- answers ----

/// A request for data, and who sent it.
struct Ask<'a> {
    web: &'a Web,
    from: IpAddr,
    server: IpAddr,
    addr: String,
    local: bool,
    secret: bool,
    user: Option<Known>,
    /// The connection it came on.
    sock: &'a TcpStream,
}
/// Has the other side closed? Looks without taking any input, and without waiting. Only the end of the stream counts: a browser that
/// waits sends nothing, and may still be there. Through TLS a goodbye comes before the end, so reading would not show it: this does.
fn left(sock: &TcpStream) -> bool {
    crate::base::sys::ended(sock)
}
impl Ask<'_> {
    fn answer(&self, r: &Request, body: &[u8]) -> Answer {
        let srv = &self.web.srv;
        // someone at the machine itself may make the first user
        let first = || srv.auth && self.local && !srv.settled.load(Relaxed) && crate::commands::params::on("enableLocalhostAuthBypass");
        let doors = if let Kind::Pages(d) = &self.web.kind { Some(d) } else { None };
        let apps_at = doors.and_then(|d| d.apps.as_ref());
        match &r.path[..] {
            "/api/state" => {
                return reply(|o| {
                    o.bool("auth", srv.auth);
                    o.bool("first", first());
                    if let Some(((user, db), _)) = &self.user {
                        o.str("user", user);
                        o.str("db", db);
                    }
                    if !srv.auth || self.user.is_some() {
                        o.str("version", env!("CARGO_PKG_VERSION"));
                        o.i32("port", srv.port as i32);
                        o.bool("tls", srv.tls.is_some());
                        if let Some(at) = doors.and_then(|d| d.agents) {
                            o.str("agentsAt", &at.ip().to_string());
                            o.i32("agentsPort", at.port() as i32);
                        }
                        if let Some((at, _)) = apps_at {
                            o.str("httpAt", &at.ip().to_string());
                            o.i32("httpPort", at.port() as i32);
                        }
                        if let Some(r) = &srv.repl {
                            o.str("set", &r.name);
                        }
                    }
                });
            }
            "/api/signin" => return self.sign_in(body),
            "/api/first" if !first() => return refuse("403 Forbidden", "The first user has been made already, or this browser is not on the server's own machine."),
            "/api/first" => {
                let (name, pw) = (opt_str(body, "user").unwrap_or(""), opt_str(body, "pwd").unwrap_or(""));
                return match make_root(srv, name, pw) {
                    Ok(()) => self.sign_in(body),
                    Err(e) => refuse("400 Bad Request", &e.msg),
                };
            }
            _ if srv.auth && self.user.is_none() => return refuse("401 Unauthorized", "Sign in first."),
            _ => {}
        }
        let own = |right: &str, f: fn(&mut Cx, &mut Vec<u8>) -> Res<()>| {
            reply(|o| {
                let at = o.len();
                let r = Cx::own(srv, &mut self.session(), &srv.retired, body, "admin", |cx| {
                    cx.refresh()?;
                    cx.need(On::Cluster, right)?;
                    f(cx, o)
                });
                match r {
                    Ok(()) => o.f64("ok", 1.0),
                    Err(e) => {
                        o.truncate(at);
                        crate::commands::cmd::write_error(&e, o);
                    }
                }
            })
        };
        match &r.path[..] {
            "/api/command" | "/api/look" => {
                // what the page asks for by itself is not counted: who watches the numbers wants to see those of others
                let stats = if r.path == "/api/look" { Default::default() } else { srv.thread_stats() };
                // a command that waits is given up with its browser: it keeps a thread and a place, and a write would still be done
                let wanted = || !left(self.sock) && !srv.quit.load(Acquire);
                let o = run_while(srv, &mut self.session(), &stats, body, &wanted);
                if r.path != "/api/look" {
                    srv.retire(&stats);
                }
                o.map_or_else(|| refuse("400 Bad Request", "The server can't read this command."), |o| answer(BSON, o))
            }
            "/api/now" => own("serverStatus", recent::now),
            "/api/past" => own("serverStatus", recent::past),
            // what others ran shows the values they looked for, as the list of running operations does
            "/api/slow" => own("inprog", recent::slow),
            "/api/agents" | "/api/keys" => {
                let by = self.user.as_ref().map_or("", |u| &u.0.0);
                let keys = r.path == "/api/keys";
                reply(|o| {
                    let at = o.len();
                    let r = if keys { apps::manage(srv, &mut self.session(), apps_at.map(|a| &*a.1), by, body, o) } else { agents::manage(srv, &mut self.session(), by, body, o) };
                    match r {
                        Ok(()) => o.f64("ok", 1.0),
                        Err(e) => {
                            o.truncate(at);
                            crate::commands::cmd::write_error(&e, o);
                        }
                    }
                })
            }
            "/api/logs" => {
                let r = Cx::own(srv, &mut self.session(), &srv.retired, body, "admin", |cx| {
                    cx.refresh()?;
                    cx.need(On::Cluster, "getLog")?;
                    logs(cx.body)
                });
                r.map_or_else(|e| refuse(if e.code == UNAUTHORIZED { "403 Forbidden" } else { "400 Bad Request" }, &e.msg), |o| answer("text/plain; charset=utf-8", o))
            }
            "/api/limit" => own("setParameter", recent::set_limit),
            "/api/signout" => {
                if let Some(t) = self.web.token(&r.cookie) {
                    lock(&self.web.logins).retain(|l| crate::base::hash::hex(&l.token) != t);
                }
                let mut a = reply(|_| {});
                a.more = format!("Set-Cookie: {}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict\r\n", self.web.cookie());
                a
            }
            _ => refuse("404 Not Found", "There is no such page."),
        }
    }
    fn session(&self) -> Session {
        session(&self.web.srv, DASHBOARD, &self.addr, self.from, self.server, self.user.as_ref())
    }
    fn sign_in(&self, body: &[u8]) -> Answer {
        let srv = &self.web.srv;
        if let Err(secs) = self.web.may_try(self.from) {
            let mut a = refuse("429 Too Many Requests", &format!("Too many wrong passwords. Try again in {secs} seconds."));
            a.more = format!("Retry-After: {secs}\r\n");
            return a;
        }
        let (user, db, pw) = (opt_str(body, "user").unwrap_or(""), opt_str(body, "db").unwrap_or("admin"), opt_str(body, "pwd").unwrap_or(""));
        let wrong = || refuse("403 Forbidden", "The username or password is wrong.");
        let Ok(check) = srv.db.catalog().map(|c| Check::of(&c, db, user)) else { return wrong() };
        status::signed_in(check.mech.name(), false, None);
        // (this takes some milliseconds, and nothing may be locked meanwhile)
        let holds = check.holds(pw);
        let Ok(cat) = srv.db.catalog() else { return wrong() };
        let mut sess = session(srv, DASHBOARD, &self.addr, self.from, self.server, None);
        let known = holds && auth::signed_in(&cat, &mut sess, (user.into(), db.into())).is_ok();
        status::signed_in(check.mech.name(), false, Some(known));
        let Some(u) = cat.users.iter().find(|u| known && sess.ids == [u.id]) else { return wrong() };
        let l = Login { token: random_bytes(), user: (user.into(), db.into()), id: u.id, key: key(u), since: Instant::now() };
        drop(cat);
        self.web.forgive(self.from);
        let mut a = reply(|_| {});
        let secure = if self.secret { "; Secure" } else { "" };
        a.more = format!("Set-Cookie: {}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}\r\n", self.web.cookie(), crate::base::hash::hex(&l.token), STAYS.as_secs());
        let mut all = lock(&self.web.logins);
        if all.len() >= MAX_LOGINS {
            all.remove(0);
        }
        all.push(l);
        a
    }
}
/// The log files' lines between two moments, as `kalkidb logs` puts them together.
fn logs(ask: &[u8]) -> Res<Vec<u8>> {
    /// It is made in memory.
    const MOST: u64 = 32 << 20;
    let Some(dir) = diary::place() else { return bad("This server keeps no log files: --logDir says where they go.") };
    let at = |k: &str| get(ask, k.as_bytes()).filter(|e| e.t == DATE).map(|e| e.millis());
    let (Some(from), Some(to)) = (at("from"), at("to")) else { return bad("The time frame has to have a beginning and an end.") };
    if from >= to {
        return bad("The time frame ends before it begins.");
    }
    diary::flush();
    let mut o = vec![];
    if diary::export::copy(&dir, from, to, MOST, &mut o)?.cut {
        return bad(format!("The log of this time is larger than {} MB. Choose a shorter time, or run kalkidb logs on the server's machine.", MOST >> 20));
    }
    Ok(o)
}
const DASHBOARD: &str = "KalkiDB dashboard";
/// A session as if this user had signed in, for a program of this name.
pub fn session(srv: &Server, name: &str, addr: &str, client: IpAddr, server: IpAddr, user: Option<&Known>) -> Session {
    let about = crate::types::bson::doc(|o| {
        let a = o.begin_el(DOC, b"application");
        o.str("name", name);
        o.end(a);
    });
    let who = Arc::new(Who { addr: addr.into(), about: Default::default() });
    srv.introduce(&who, &about);
    let (users, ids) = (user.iter().map(|u| u.0.clone()).collect(), user.iter().map(|u| u.1).collect());
    // no localhost exception here: the first user is made by make_root alone
    Session { client, server, users, ids, ..Session::new(who, false, true) }
}
/// Runs a command to its end, as an event loop and the pool would together. None: it breaks the protocol.
pub fn run(srv: &Server, sess: &mut Session, stats: &status::Stats, body: &[u8]) -> Option<Vec<u8>> {
    run_while(srv, sess, stats, body, &|| true)
}
/// The same, but a command that waits is given up, with None, once `wanted` says no. A write that waits for other members is done
/// by then, and its reply says that they haven't confirmed it.
pub fn run_while(srv: &Server, sess: &mut Session, stats: &status::Stats, body: &[u8], wanted: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    const HEAD: usize = 21;
    let mut m = vec![0; HEAD];
    m[..4].copy_from_slice(&((HEAD + body.len()) as u32).to_le_bytes());
    m[12..16].copy_from_slice(&2013u32.to_le_bytes());
    m.extend_from_slice(body);
    let (mut until, mut held) = (None, None);
    loop {
        let mut o = vec![];
        waits::resume(&held);
        let r = handle(srv, sess, stats, &m, true, until, &mut o);
        drop(crate::base::work::handed());
        if !matches!(r, Outcome::Later(..)) {
            waits::released(&held);
        }
        let (lsn, owes) = match r {
            Outcome::Done(l) => (l, None),
            Outcome::Owes(l, w) => (l, Some(w)),
            Outcome::Later(t, _) => {
                held = held.or(waits::held());
                std::thread::sleep(Duration::from_millis(20).min(t.saturating_duration_since(Instant::now())));
                if !wanted() {
                    waits::released(&held);
                    return None;
                }
                until = Some(t);
                continue;
            }
            Outcome::Offload | Outcome::Packs(..) | Outcome::Close => return None,
        };
        // nobody may hear of a write before it is safe
        srv.db.log.push();
        if lsn > srv.db.log.synced() {
            let start = Instant::now();
            srv.db.log.sync();
            waits::waited(waits::Why::Disk, start, waits::tail().as_ref(), owes.is_none());
        }
        if let (Some(w), Some(r)) = (owes, &srv.repl) {
            let done = loop {
                match r.settled(srv, &w) {
                    Some(r) => break r,
                    None if w.until.is_some_and(|t| t <= Instant::now()) || srv.quit.load(Acquire) || !wanted() => break err(WRITE_CONCERN_TIMEOUT, "waiting for replication timed out"),
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            waits::waited(waits::Why::Members, w.since, w.tail.as_ref(), true);
            if let Err(e) = done {
                w.fail(&e, &mut o);
            }
        }
        return Some(o.split_off(HEAD));
    }
}
/// Makes the first user, who may do everything.
pub fn make_root(srv: &Server, name: &str, pw: &str) -> Res<()> {
    let body = crate::types::bson::doc(|o| {
        o.str("createUser", name);
        o.str("pwd", pw);
        o.raw(ARRAY, b"roles", &V::array([V::str("root")]).b);
        o.str("$db", "admin");
    });
    let here = IpAddr::from([127, 0, 0, 1]);
    let mut sess = session(srv, DASHBOARD, "127.0.0.1:0", here, here, None);
    sess.local = true;
    let stats = srv.thread_stats();
    let o = run(srv, &mut sess, &stats, &body);
    srv.retire(&stats);
    match o {
        Some(o) if get(&o, b"ok").is_some_and(|x| x.truthy()) => Ok(()),
        Some(o) => err(opt_int(&o, "code", 1) as i32, opt_str(&o, "errmsg").unwrap_or("")),
        None => bad("The name or password can't be read"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_files_are_the_newest() {
        for (path, _, packed) in FILES.iter().filter(|f| !f.0.ends_with("woff2")) {
            let name = if *path == "/" { "index.html" } else { &path[1..] };
            let plain = std::fs::read(format!("{}/src/doors/web/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            let mut o = vec![];
            assert!(crate::base::compress::expand(crate::base::compress::ZLIB, packed, plain.len(), &mut o) && o == plain, "{name} has changed: run tools/pack_web.py");
        }
    }
    #[test]
    fn names_of_this_machine() {
        assert!(["localhost", "LOCALHOST:28017", "127.0.0.1:1", "127.9.9.9", "[::1]:28017", "[::1]"].iter().all(|h| here(h)));
        assert!(!["", "localhost.evil.com", "evil.com:127", "127.0.0.1.nip.io", "0.0.0.0", "10.0.0.1", "[::2]:1", "2130706433", "[localhost"].iter().any(|h| here(h)));
    }
    #[test]
    fn heads() {
        let head = |more: &str| read(&format!("POST /api/state?x HTTP/1.1\r\nHost: a:1\r\n{more}"));
        let r = head("Content-LENGTH: 12\r\nOrigin: http://a:1").unwrap();
        assert!(r.post && r.path == "/api/state" && r.host == "a:1" && r.len == 12 && !r.passed);
        for bad in [
            "Host: b",
            "Content-Length: +1",
            "Content-Length: 1\r\nContent-Length: 1",
            "Transfer-Encoding: gzip",
            "Transfer-Encoding: chunked\r\nContent-Length: 1",
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: gzip, chunked",
            "No colon",
            "Space : x",
            " folded: x",
            "X: a\nb",
            "X: a\0",
        ] {
            assert!(head(bad).is_none(), "{bad:?}");
        }
        for bad in ["1, 1", "", "1\r", "\x0b1", "\u{a0}1"] {
            assert!(head(&format!("Content-Length: {bad}")).is_none(), "{bad:?}");
        }
        assert!(head("X-Forwarded-For: 1.2.3.4").is_some_and(|r| r.passed && r.last && !r.closes));
        assert!(head("X-Forwarded-For: 1.1.1.1\r\nX-Forwarded-For: 2.2.2.2").is_some_and(|r| r.via == "1.1.1.1,2.2.2.2"));
        assert!(head("Transfer-Encoding: chunked").is_some_and(|r| r.chunked) && read("POST / HTTP/1.0\r\nHost: a\r\nTransfer-Encoding: chunked").is_none());
        assert!(!r.last && head("Connection: x, Close").unwrap().last && read("GET / HTTP/1.0\r\nHost: a").unwrap().last);
        for bad in ["GET / HTTP/1.1", "GET http://a/ HTTP/1.1\r\nHost: a", "PUT / HTTP/1.1\r\nHost: a", "GET /  HTTP/1.1\r\nHost: a", "GET / HTTP/2\r\nHost: a", "GET / HTTP/1.1\r\nHost: a/b"] {
            assert!(read(bad).is_none(), "{bad:?}");
        }
    }
}
