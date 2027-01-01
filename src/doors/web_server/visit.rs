//! A connection. It has one request at a time, and each is checked as if it were the first.
use super::input::Input;
use super::pace::Pace;
use super::request::{self, Request};
use super::crowd::Flow;
use super::{Answer, Peer, Place, Site, Who, late, not_understood, refuse};
use crate::base::threads::STACK;
use crate::base::work;
use crate::commands::cmd::Server;
use crate::network::tls::Secure;
use std::io::{self, ErrorKind, Read, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// For a body to arrive. An answer has as long, and a second more for each SLOWEST bytes.
pub(super) const BODY_TIME: Duration = Duration::from_secs(60);
const SLOWEST: usize = 256 << 10;
/// A body of up to this has to be there before its request gets a place.
const EARLY: usize = 64 << 10;
/// For a body that nobody reads.
const WASTE_TIME: Duration = Duration::from_secs(1);
/// So long is read on, all in all and without a byte, when the connection ends while the other side may still send a file.
const LINGER: Duration = Duration::from_secs(10);
const LINGER_QUIET: Duration = Duration::from_secs(2);
/// The longest silence of one who takes a file. The system may have megabytes on their way, and says nothing until a good part of them
/// has arrived.
const TAKE_TIME: Duration = Duration::from_secs(300);
/// What a refused request may bring along and still have it read, so that the answer arrives.
pub const MAX_WASTE: usize = 64 << 10;
pub(super) const MAX_HEAD: usize = 16 << 10;
/// A body that comes from elsewhere goes out in parts of this size.
const PART: usize = 256 << 10;
/// A larger answer is the last one of its connection.
const LARGE: usize = 256 << 10;
/// The pages can load and do nothing but what comes from here, and no other page can show them inside itself.
pub(super) const ALWAYS: &str = "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";

enum Line {
    Plain,
    Tls(Box<Secure>),
}
/// How the body of an answer went.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sent {
    Whole,
    /// Whoever wanted it has gone, or was too slow.
    Left,
    /// It could not be read here.
    Broken,
}
type Hears = Box<dyn FnOnce(u64, Sent) + Send>;
pub struct Visit {
    site: Arc<Site>,
    sock: Arc<TcpStream>,
    peer: Peer,
    place: Place,
    /// How fast the other side is.
    flow: Arc<Flow>,
    line: Line,
    /// What has come and was not used yet.
    pub(super) input: Input,
    /// How many bytes have come, as they were sent.
    pub(super) came: u64,
    /// Nothing has been read yet.
    new: bool,
    /// The next answer goes without its body.
    bare: bool,
    /// What the service keeps until the answer is sent.
    held: Option<Box<dyn Send>>,
    /// The body of the next answer, in place of the one it has, and its length, if that is known.
    source: Option<(Option<u64>, Box<dyn Read + Send>)>,
    /// The request is of HTTP/1.0, which knows no answers in pieces.
    old: bool,
    /// Hears how much of the next answer's body has gone, once it has ended.
    hears: Option<Hears>,
    went: u64,
    broken: bool,
    /// Has the body of this request been read, or a part of it?
    pub(super) begun: bool,
    /// Something of it is still to come, so that nobody knows where another request would begin.
    pub(super) unread: bool,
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
    let v = Visit { site: site.clone(), sock, peer, place, flow: Arc::new(Flow::new()), line: Line::Plain, input: Input::default(), came: 0, new: true, bare: false, held: None, source: None, old: false, hears: None, went: 0, broken: false, last: true, begun: false, unread: false };
    // when there is no thread to be had, the visit is dropped and the browser tries again
    // (the log shows this name, for all services)
    let _ = std::thread::Builder::new().name("dashboard".into()).stack_size(STACK).spawn(move || {
        let (mut v, mut big) = (v, false);
        while let Ok(a) = v.serve() {
            big = work::was_big();
            v.last |= big;
            if v.send(a).is_err() {
                break;
            }
            if !matches!(v.place, Place::Idle) {
                v.linger();
                break;
            }
            if !v.rest() {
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
        self.known_as(Who::Known)
    }
    /// The same for one of whom it is said who he is, as each kind can have a part of the places only. Addresses there are those that send
    /// the request, which a proxy may have passed on.
    pub fn known_as(&mut self, who: Who) -> io::Result<bool> {
        let Some((place, flow)) = self.site.admit(&self.sock, who, self.peer.client) else { return Ok(false) };
        self.flow = flow;
        if self.move_to(place) { Ok(true) } else { Err(late()) } // it has just been ended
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
        self.source = Some((Some(len), from));
    }
    /// The same if nobody knows how much it will be. What `from` gives with one read goes out at once.
    pub fn stream_open(&mut self, from: Box<dyn Read + Send>) {
        self.source = Some((None, from));
    }
    /// Tells how the body of the next answer went, when that has ended: how many bytes of it have been sent, and whether that was all.
    pub fn when_sent(&mut self, f: impl FnOnce(u64, Sent) + Send + 'static) {
        self.hears = Some(Box::new(f));
    }
    /// How many bytes of the connection have been used so far. The difference of two is what a request's body took, as it was sent.
    pub fn used(&self) -> u64 {
        self.came - self.input.len() as u64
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
        self.more_by(&mut [0; 16 << 10], until)
    }
    /// The same, with a buffer of the caller's.
    pub(super) fn more_by(&mut self, buf: &mut [u8], until: Instant) -> io::Result<()> {
        let was = self.input.len();
        while self.input.len() == was {
            let n = self.receive(buf, until)?;
            match &mut self.line {
                Line::Tls(s) => _ = s.take(&self.sock, &buf[..n], self.site.srv.tls.as_ref().unwrap(), self.input.end())?,
                Line::Plain => self.input.end().extend_from_slice(&buf[..n]),
            }
        }
        Ok(())
    }
    /// Reads what the socket has, one byte at least.
    pub(super) fn receive(&mut self, buf: &mut [u8], until: Instant) -> io::Result<usize> {
        loop {
            self.sock.set_read_timeout(Some(time_left(until)?))?;
            self.flow.waits();
            let r = (&*self.sock).read(buf);
            self.flow.moved(*r.as_ref().unwrap_or(&0));
            match r {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    self.came += n as u64;
                    return Ok(n);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    /// Ends a connection on which a file may still be coming: says that nothing more follows, and reads on for a while. If it just closed,
    /// the system would tell the sender so at once, who might then never see the answer.
    fn linger(&mut self) {
        if !self.site.service.takes_files() || !self.unread && self.quiet() {
            return;
        }
        if let Line::Tls(s) = &mut self.line {
            s.bye(&self.sock);
        }
        if self.sock.shutdown(std::net::Shutdown::Write).is_err() {
            return;
        }
        let (until, mut buf) = (Instant::now() + LINGER, vec![0; 64 << 10]);
        while self.receive(&mut buf, until.min(Instant::now() + LINGER_QUIET)).is_ok() {}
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
    /// Waits at its idle place for another request. False: the connection ends here.
    fn rest(&mut self) -> bool {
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
    /// May another request follow the answer with this code? Then there is an idle place for it. `large`: the answer.
    fn idle_place(&self, code: &str, large: bool) -> Option<Place> {
        let good = self.site.service.rules().programs.is_some() || matches!(code, "200 OK" | "202 Accepted" | "304 Not Modified");
        let ok = !self.last && !self.unread && good && (!large || self.site.service.takes_files()) && self.quiet() && !self.site.quits();
        if ok { self.site.rest(&self.place) } else { None }
    }
    fn send(&mut self, a: Answer) -> io::Result<()> {
        (self.went, self.broken) = (0, false);
        let sent = self.send_all(a);
        if let Some(f) = self.hears.take() {
            f(self.went, if self.broken { Sent::Broken } else if sent.is_err() { Sent::Left } else { Sent::Whole });
        }
        sent
    }
    fn send_all(&mut self, a: Answer) -> io::Result<()> {
        let files = self.site.service.takes_files();
        let source = self.source.take();
        let len = source.as_ref().map_or(Some(a.body.len() as u64), |s| s.0);
        // (there the end of the connection is the end of the answer)
        self.last |= len.is_none() && self.old;
        let idle = self.idle_place(a.code, a.body.len() > LARGE || source.is_some());
        let stays = if idle.is_some() { format!("keep-alive\r\nKeep-Alive: timeout={}", self.site.service.rules().idle_time.as_secs() - 1) } else { "close".into() };
        let kind = if a.kind.is_empty() { String::new() } else { format!("Content-Type: {}\r\n", a.kind) };
        // (answers of these kinds have no body, and say so by their code alone)
        let empty = a.code.starts_with("204") || files && a.code.starts_with("304");
        let length = match len {
            _ if empty => String::new(),
            Some(len) => format!("Content-Length: {len}\r\n"),
            None if self.old => String::new(),
            None => "Transfer-Encoding: chunked\r\n".into(),
        };
        let mut o = format!("HTTP/1.1 {}\r\nConnection: {stays}\r\n{}{kind}{length}{}\r\n", a.code, self.site.service.headers(), a.more).into_bytes();
        let bare = std::mem::take(&mut self.bare) || empty;
        if let Some((len, from)) = source.filter(|_| !bare) {
            // (it keeps the place of a request as long as that takes)
            let sent = match len {
                Some(len) => self.pour(o, len, from),
                None => self.pour_open(o, from),
            };
            self.held = None;
            match idle {
                Some(p) if sent.is_ok() => _ = self.move_to(p),
                Some(p) => _ = self.site.leave(&p),
                None => {}
            }
            return sent;
        }
        if let Some(p) = idle {
            self.move_to(p);
        }
        if !bare {
            o.extend_from_slice(&a.body);
        }
        let len = if bare { 0 } else { a.body.len() as u64 };
        drop(a.body);
        let sent = self.put(&o);
        self.went = if sent.is_ok() { len } else { 0 };
        self.held = None;
        sent
    }
    /// Sends the head of an answer and so many bytes from elsewhere. The head goes with the first of them: two small writes could take a
    /// client 40 ms.
    fn pour(&mut self, head: Vec<u8>, len: u64, mut from: Box<dyn Read + Send>) -> io::Result<()> {
        let (mut left, mut pace) = (len, Pace::new(BODY_TIME, TAKE_TIME));
        let (mut at, mut b) = (head.len(), head);
        // (the first piece is shorter by the head, so that each goes out whole in one go)
        b.resize((at + len.min(PART as u64) as usize).min(PART.max(at + (4 << 10))), 0);
        while left > 0 {
            let most = ((b.len() - at) as u64).min(left) as usize;
            let n = match from.read(&mut b[at..at + most]) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Ok(n) if n > 0 => n,
                r => {
                    self.broken = true;
                    return Err(r.err().unwrap_or_else(|| ErrorKind::UnexpectedEof.into()));
                }
            };
            left -= n as u64;
            self.put_at_pace(&b[..at + n], &mut pace)?;
            self.went += n as u64;
            at = 0;
        }
        if at > 0 { self.put(&b) } else { Ok(()) } // (nothing has followed the head)
    }
    /// The same until `from` ends. Each piece has its length before it, so that whoever reads knows whether it was cut off.
    fn pour_open(&mut self, head: Vec<u8>, mut from: Box<dyn Read + Send>) -> io::Result<()> {
        let (mut o, mut pace) = (head, Pace::new(BODY_TIME, TAKE_TIME));
        loop {
            let at = o.len();
            // (room for the length, which is known afterwards)
            o.resize(at + 8 + PART, 0);
            let n = match from.read(&mut o[at + 8..]) {
                Err(e) if e.kind() == ErrorKind::Interrupted => 0,
                Err(e) => {
                    self.broken = true;
                    return Err(e);
                }
                Ok(0) => {
                    o.truncate(at);
                    if !self.old {
                        o.extend(b"0\r\n\r\n");
                    }
                    return if o.is_empty() { Ok(()) } else { self.put(&o) };
                }
                Ok(n) => n,
            };
            o.truncate(at + 8 + n);
            if n == 0 {
                o.truncate(at);
                continue;
            }
            if self.old {
                o.drain(at..at + 8);
            } else {
                o[at..at + 8].copy_from_slice(format!("{n:06x}\r\n").as_bytes());
                o.extend(b"\r\n");
            }
            self.put_at_pace(&o, &mut pace)?;
            self.went += n as u64;
            o.clear();
        }
    }
    /// Sends all of it, but not for ever to one who reads a little now and then.
    pub(super) fn put(&mut self, o: &[u8]) -> io::Result<()> {
        let until = Instant::now() + BODY_TIME + Duration::from_secs((o.len() / SLOWEST) as u64);
        let mut at = 0;
        while at < o.len() {
            at += self.put_some(&o[at..], until)?;
        }
        Ok(())
    }
    fn put_at_pace(&mut self, o: &[u8], pace: &mut Pace) -> io::Result<()> {
        let mut at = 0;
        while at < o.len() {
            let since = Instant::now();
            let n = self.put_some(&o[at..], pace.until()).inspect_err(|_| {
                // the goodbye must not wait as long again
                let _ = self.sock.set_write_timeout(Some(WASTE_TIME));
            })?;
            pace.moved(since, n as u64);
            at += n;
        }
        Ok(())
    }
    /// Sends the beginning of it, one byte at least.
    fn put_some(&mut self, o: &[u8], until: Instant) -> io::Result<usize> {
        let part = &o[..o.len().min(SLOWEST)];
        loop {
            self.sock.set_write_timeout(Some(time_left(until)?))?;
            self.flow.waits();
            let r = match &mut self.line {
                Line::Plain => (&*self.sock).write(part),
                Line::Tls(s) => s.send(&self.sock, part),
            };
            self.flow.moved(*r.as_ref().unwrap_or(&0));
            let n = match r {
                Err(e) if e.kind() == ErrorKind::Interrupted && matches!(self.line, Line::Plain) => continue,
                n => n?,
            };
            return if n == 0 { Err(ErrorKind::WriteZero.into()) } else { Ok(n) };
        }
    }
}

// ---- requests ----

impl Visit {
    /// Reads a request and has it answered.
    fn serve(&mut self) -> io::Result<Answer> {
        self.last = true;
        self.begun = false;
        self.unread = false;
        let time = self.site.service.rules().head_time;
        let until = Instant::now() + time;
        if std::mem::take(&mut self.new) {
            self.greet(time)?;
        }
        let r = match self.head(until)? {
            Ok(r) => r,
            Err(no) => {
                self.unread = true; // (whatever it is)
                return Ok(no);
            }
        };
        self.unread = r.chunked || r.len > 0;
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
        self.bare = bare;
        if self.site.service.rules().programs.is_none() {
            if r.chunked {
                return Ok(not_understood());
            }
            // (only now: a place costs a thread that works, and whoever sends half a head must not keep one)
            // (and whoever sends only a head, or the body bit by bit, still works for nobody)
            // (a page needs none, and a longer one is for those who have signed in: others are told so at once)
            if r.method == super::Method::Post && self.input.len() < r.len && r.len <= EARLY {
                if r.waits && !r.old {
                    self.put(b"HTTP/1.1 100 Continue\r\n\r\n")?;
                }
                let until = Instant::now() + BODY_TIME;
                while self.input.len() < r.len {
                    self.more(until)?;
                }
            }
            let who = self.site.asks(self.peer.client);
            if !self.known_as(who)? {
                return Ok(refuse("503 Service Unavailable", "The server has too many requests at the moment. Try again in a few seconds."));
            }
        }
        self.old = r.old;
        self.last = r.closes || !self.site.service.takes_files();
        let site = self.site.clone();
        match site.service.answer(self, &r) {
            // (its body was no body)
            Err(e) if e.kind() == ErrorKind::InvalidData => {
                self.unread = true;
                Ok(not_understood())
            }
            a => a,
        }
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
            let end = self.input.windows(4).position(|w| w == b"\r\n\r\n");
            if let Some(i) = end.filter(|i| *i <= MAX_HEAD) {
                break i;
            }
            if end.is_some() || self.input.len() > MAX_HEAD {
                return Ok(Err(refuse("431 Request Header Fields Too Large", "The request has too long a head.")));
            }
            self.more(until)?;
        };
        let Some(r) = std::str::from_utf8(&self.input[..end]).ok().and_then(|h| request::read(h, self.site.service.takes_files())) else { return Ok(Err(not_understood())) };
        self.input.skip(end + 4);
        Ok(Ok(r))
    }
}
