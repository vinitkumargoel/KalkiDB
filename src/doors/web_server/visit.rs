//! A connection. It has one request at a time, and each is checked as if it were the first.
use super::request::{self, Request};
use super::{Answer, Peer, Place, Site, late, not_understood, refuse};
use crate::base::work;
use crate::commands::cmd::Server;
use crate::base::threads::STACK;
use crate::network::tls::Secure;
use std::io::{self, ErrorKind, Read, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// For a body to arrive. An answer has as long, and a second more for each SLOWEST bytes.
pub(super) const BODY_TIME: Duration = Duration::from_secs(60);
const SLOWEST: usize = 256 << 10;
/// For a body that nobody reads.
const WASTE_TIME: Duration = Duration::from_secs(1);
/// What a refused request may bring along and still have it read, so that the answer arrives.
pub const MAX_WASTE: usize = 64 << 10;
pub(super) const MAX_HEAD: usize = 16 << 10;
/// A body that comes from elsewhere goes out in parts of this size.
const PART: usize = 256 << 10;
/// A larger answer is the last one of its connection.
const LARGE: usize = 256 << 10;
/// The pages can load and do nothing but what comes from here, and no other page can show them inside itself.
pub(super) const ALWAYS: &str = "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";

enum Line {
    Plain,
    Tls(Box<Secure>),
}
pub struct Visit {
    site: Arc<Site>,
    sock: Arc<TcpStream>,
    peer: Peer,
    place: Place,
    line: Line,
    /// What has come and was not used yet.
    pub(super) input: Vec<u8>,
    /// Nothing has been read yet.
    new: bool,
    /// The next answer goes without its body.
    bare: bool,
    /// What the service keeps until the answer is sent.
    held: Option<Box<dyn Send>>,
    /// The body of the next answer, in place of the one it has, and its length.
    source: Option<(u64, Box<dyn Read + Send>)>,
    /// Has the body of this request been read, or a part of it?
    pub(super) begun: bool,
    /// No other request may follow this one.
    last: bool,
}
impl Drop for Visit {
    fn drop(&mut self) {
        if let Line::Tls(s) = &mut self.line {
            s.bye(&self.sock);
        }
        self.site.leave(&self.place);
    }
}

/// Takes a new connection.
pub(super) fn meet(site: &Arc<Site>, sock: TcpStream, from: SocketAddr) {
    let (client, sock) = (from.ip().to_canonical(), Arc::new(sock));
    let Some(place) = site.take(&sock, client) else {
        if site.service.rules().programs.is_some() && site.srv.tls.is_none() && !site.quits() {
            let at = site.clone();
            let told = site.told.fetch_add(1, SeqCst) < site.service.rules().most && std::thread::Builder::new().stack_size(64 << 10).spawn(move || turn_away(&at, &sock)).is_ok();
            if !told {
                site.told.fetch_sub(1, SeqCst);
            }
        }
        return;
    };
    let peer = Peer { addr: from.to_string(), client, server: Ipv4Addr::UNSPECIFIED.into() };
    let v = Visit { site: site.clone(), sock, peer, place, line: Line::Plain, input: vec![], new: true, bare: false, held: None, source: None, last: true, begun: false };
    // when there is no thread to be had, the visit is dropped and the browser tries again
    // (the log shows this name, for all services)
    let _ = std::thread::Builder::new().name("dashboard".into()).stack_size(STACK).spawn(move || {
        let (mut v, mut big) = (v, false);
        while let Ok(a) = v.serve() {
            big = work::was_big();
            v.last |= big;
            if v.send(a).is_err() || !v.rest() {
                break;
            }
        }
        drop(v);
        if big || work::was_big() {
            crate::base::work::trim();
        }
    });
}
/// Tells a program that there is no place for its request, once that has come, so that it doesn't take it for a lost answer.
fn turn_away(site: &Site, sock: &TcpStream) {
    let until = Instant::now() + WASTE_TIME;
    let mut buf = [0; 4 << 10];
    let mut read = |until: Instant| {
        let mut sock = sock;
        let left = until.saturating_duration_since(Instant::now());
        left.as_millis() > 0 && sock.set_read_timeout(Some(left)).is_ok() && matches!(sock.read(&mut buf), Ok(1..))
    };
    if let Some(p) = site.service.rules().programs.as_ref().filter(|_| read(until)) {
        let _ = sock.set_write_timeout(Some(WASTE_TIME));
        let mut out = sock;
        if out.write_all(p.full).is_ok() && sock.shutdown(std::net::Shutdown::Write).is_ok() {
            while read(until) {}
        }
    }
    site.told.fetch_sub(1, SeqCst);
}
/// The time that is left. An error if there is none.
fn time_left(until: Instant) -> io::Result<Duration> {
    until.checked_duration_since(Instant::now()).filter(|d| d.as_millis() > 0).ok_or_else(late)
}

/// What a service can ask of a connection.
impl Visit {
    pub fn server(&self) -> &Arc<Server> {
        &self.site.srv
    }
    /// Who is at the other end, as far as the connection tells.
    pub fn peer(&self) -> &Peer {
        &self.peer
    }
    pub fn encrypted(&self) -> bool {
        matches!(self.line, Line::Tls(_))
    }
    /// Has the other side closed? Looks without taking any input, and without waiting. Only the end of the stream counts: a browser that
    /// waits sends nothing, and may still be there. Through TLS a goodbye comes before the end, so reading would not show it: this does.
    pub fn gone(&self) -> bool {
        crate::base::sys::ended(&self.sock)
    }
    /// Whoever it is has shown a key, and gets one of the places that strangers can't take. False: there is none.
    pub fn known(&mut self) -> io::Result<bool> {
        if !self.site.admit(self.peer.client) {
            return Ok(false);
        }
        if self.move_to(Place::Busy) { Ok(true) } else { Err(late()) } // it has just been ended
    }
    /// Says whether another request may follow this one.
    pub fn stay(&mut self, yes: bool) {
        self.last = !yes;
    }
    /// Keeps something until the answer has been sent.
    pub fn hold(&mut self, what: impl Send + 'static) {
        self.held = Some(Box::new(what));
    }
    /// Sends so many bytes from here as the body of the next answer. An error there ends the connection, so that nobody takes a part for
    /// the whole. The kind goes into the answer's own headers if `Answer::kind` is empty.
    pub fn stream(&mut self, len: u64, from: Box<dyn Read + Send>) {
        self.source = Some((len, from));
    }
    /// Is all of the body of this request still to be read?
    pub fn is_unread(&self) -> bool {
        !self.begun
    }
    /// Reads the body of a request that is refused, if it is not too large: whoever still sends when the connection ends may never read
    /// why. False: it has not come in time.
    pub fn waste(&mut self, r: &Request) -> bool {
        self.body_until(r.len, Instant::now() + WASTE_TIME).is_ok()
    }
}

// ---- in and out ----

impl Visit {
    /// Gives its place back for another one. False: it had lost it.
    fn move_to(&mut self, place: Place) -> bool {
        let was = std::mem::replace(&mut self.place, place);
        self.site.leave(&was)
    }
    /// Reads until there are more bytes than before.
    pub(super) fn more(&mut self, until: Instant) -> io::Result<()> {
        let was = self.input.len();
        let mut buf = [0; 16 << 10];
        while self.input.len() == was {
            self.sock.set_read_timeout(Some(time_left(until)?))?;
            let n = match (&*self.sock).read(&mut buf) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            match &mut self.line {
                Line::Tls(s) => _ = s.take(&self.sock, &buf[..n], self.site.srv.tls.as_ref().unwrap(), &mut self.input)?,
                Line::Plain => self.input.extend_from_slice(&buf[..n]),
            }
        }
        Ok(())
    }
    /// Is there anything to read, or the end of the stream? Doesn't wait. None: that can't be told.
    fn peeks(&self) -> Option<io::Result<usize>> {
        self.sock.set_nonblocking(true).ok()?;
        let r = self.sock.peek(&mut [0]);
        self.sock.set_nonblocking(false).ok()?;
        Some(r)
    }
    /// Has the client sent nothing beyond its request?
    fn quiet(&self) -> bool {
        self.input.is_empty() && matches!(self.peeks(), Some(Err(e)) if e.kind() == ErrorKind::WouldBlock)
    }
    /// Waits for another request. False: the connection ends here.
    fn rest(&mut self) -> bool {
        if !matches!(self.place, Place::Idle) {
            return false;
        }
        let rules = self.site.service.rules();
        let came = self.sock.set_read_timeout(Some(rules.idle_time)).is_ok() && matches!(self.sock.peek(&mut [0]), Ok(1));
        let place = if came { self.site.take(&self.sock, self.peer.client) } else { None };
        if let Some(p) = place {
            self.move_to(p);
            return true;
        }
        if rules.programs.is_some() && matches!(self.line, Line::Plain) && matches!(self.peeks(), Some(Ok(1))) {
            self.site.told.fetch_add(1, SeqCst);
            turn_away(&self.site, &self.sock);
        }
        false
    }
    fn send(&mut self, a: Answer) -> io::Result<()> {
        let source = self.source.take();
        let len = source.as_ref().map_or(a.body.len() as u64, |s| s.0);
        let rules = self.site.service.rules();
        let good = rules.programs.is_some() || matches!(a.code, "200 OK" | "202 Accepted" | "304 Not Modified");
        let mut stays = "close".to_string();
        if !self.last
            && good
            && (a.body.len() <= LARGE && source.is_none() || self.site.service.takes_files())
            && self.quiet()
            && !self.site.quits()
            && let Some(p) = self.site.rest()
        {
            self.move_to(p);
            stays = format!("keep-alive\r\nKeep-Alive: timeout={}", rules.idle_time.as_secs() - 1);
        }
        let kind = if a.kind.is_empty() { String::new() } else { format!("Content-Type: {}\r\n", a.kind) };
        // (answers of these kinds have no body, and say so by their code alone)
        let length = if a.code.starts_with("204") || a.code.starts_with("304") { String::new() } else { format!("Content-Length: {len}\r\n") };
        let mut o = format!("HTTP/1.1 {}\r\nConnection: {stays}\r\n{}{kind}{length}{}\r\n", a.code, self.site.service.headers(), a.more).into_bytes();
        let bare = std::mem::take(&mut self.bare);
        if !bare && source.is_none() {
            o.extend_from_slice(&a.body);
        }
        drop(a.body);
        let mut sent = self.put(&o);
        if let Some((len, mut from)) = source.filter(|_| !bare) {
            let (mut left, mut b) = (len, vec![0; PART]);
            while sent.is_ok() && left > 0 {
                let most = b.len().min(left as usize);
                sent = from.read(&mut b[..most]).and_then(|n| if n == 0 { Err(ErrorKind::UnexpectedEof.into()) } else { left -= n as u64; self.put(&b[..n]) });
            }
        }
        self.held = None;
        sent
    }
    /// Sends all of it, but not for ever to one who reads a little now and then.
    pub(super) fn put(&mut self, o: &[u8]) -> io::Result<()> {
        let until = Instant::now() + BODY_TIME + Duration::from_secs((o.len() / SLOWEST) as u64);
        let mut at = 0;
        while at < o.len() {
            self.sock.set_write_timeout(Some(time_left(until)?))?;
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
}

// ---- requests ----

impl Visit {
    /// Reads a request and has it answered.
    fn serve(&mut self) -> io::Result<Answer> {
        self.last = true;
        self.begun = false;
        let time = self.site.service.rules().head_time;
        let until = Instant::now() + time;
        if std::mem::take(&mut self.new) {
            self.greet(time)?;
        }
        let r = match self.head(until)? {
            Ok(r) => r,
            Err(no) => return Ok(no),
        };
        if !self.encrypted() && self.site.srv.tls.as_ref().is_some_and(|t| t.mode() == 3) {
            let mut a = refuse("308 Permanent Redirect", "This server takes encrypted connections only.");
            if r.method == super::Method::Post {
                a.code = "403 Forbidden";
            } else {
                a.more = format!("Location: https://{}{}\r\n", r.host, r.path);
            }
            return Ok(a);
        }
        let bare = r.method == super::Method::Head;
        if (r.chunked || bare) && self.site.service.rules().programs.is_none() {
            return Ok(not_understood());
        }
        self.bare = bare;
        let site = self.site.clone();
        site.service.answer(self, &r)
    }
    /// Begins the connection, with TLS if that is what comes.
    fn greet(&mut self, time: Duration) -> io::Result<()> {
        self.sock.set_nodelay(true)?;
        self.sock.set_write_timeout(Some(BODY_TIME))?;
        self.peer.server = self.sock.local_addr()?.ip().to_canonical();
        let Some(t) = &self.site.srv.tls else { return Ok(()) };
        self.sock.set_read_timeout(Some(time))?;
        let mut first = [0; 4 << 10];
        let n = self.sock.peek(&mut first)?;
        if first[..n].starts_with(&[0x16]) {
            self.line = Line::Tls(Box::new(Secure::web(t, &first[..n])?));
        }
        Ok(())
    }
    /// The head of the next request, or the answer if it is none.
    fn head(&mut self, until: Instant) -> io::Result<Result<Request, Answer>> {
        let end = loop {
            if let Some(i) = self.input.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if self.input.len() > MAX_HEAD {
                return Ok(Err(refuse("431 Request Header Fields Too Large", "The request has too long a head.")));
            }
            self.more(until)?;
        };
        let Some(r) = std::str::from_utf8(&self.input[..end]).ok().and_then(|h| request::read(h, self.site.service.takes_files())) else { return Ok(Err(not_understood())) };
        self.input.drain(..end + 4);
        Ok(Ok(r))
    }
}
