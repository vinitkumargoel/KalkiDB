//! Talks to other members: one connection, one command at a time, always with a limit on how long that may take.
use crate::types::bson::*;
use crate::commands::cmd::{EXHAUST, MORE_TO_COME};
use crate::base::err::*;
use crate::base::sys;
use std::io::{Read, Write as _};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// How often a wait looks whether it still makes sense.
const LOOK: Duration = Duration::from_millis(50);
/// The longest silence in the middle of an answer that is waited for patiently.
const SILENT: Duration = Duration::from_secs(10);
/// A connection that nothing has come over for so long is not used again. Something in between may have forgotten it without a word, as
/// firewalls do, and then a question to it waits for nothing.
const STALE: Duration = Duration::from_secs(4);
/// When the other side confirms nothing for so long, be it only that it is still there, the connection is over. Answers may take longer
/// than that, and who waits for one would not find out that the other machine has lost its power.
const DEAF: Duration = Duration::from_secs(20);
/// An answer that has begun goes on within this time.
const BROKEN: Duration = Duration::from_secs(30);
/// The largest answer taken from a program that has yet to show that it is another member, or is none. Members may send more: all users come in
/// one answer, to a new member and to routers.
const MOST: usize = 128 << 20;

pub struct Peer {
    line: Line,
    /// The other side sends another answer without being asked, once it has one.
    pub more: bool,
    /// An answer that has begun may take as long as it likes, so long as more of it comes: it can be large, and the line slow.
    pub patient: bool,
    /// The largest answer that is taken.
    largest: usize,
    /// When something last came over it.
    used: Instant,
}
enum Line {
    Plain(TcpStream),
    Tls(Box<crate::network::tls::Line>),
}
impl Line {
    fn sock(&self) -> &TcpStream {
        match self {
            Line::Plain(s) => s,
            Line::Tls(s) => &s.sock,
        }
    }
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Line::Plain(s) => s.read(b),
            Line::Tls(s) => s.read(b),
        }
    }
    fn write(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Line::Plain(s) => s.write_all(b),
            Line::Tls(s) => s.write_all(b).and_then(|_| s.flush()),
        }
    }
}
/// Does this error say that the machine is there, but no server at that port?
pub fn refused(e: &Err) -> bool {
    e.code == HOST_UNREACHABLE && e.msg == std::io::Error::from_raw_os_error(sys::REFUSED).to_string()
}
fn lost<T>(e: std::io::Error) -> Res<T> {
    err(HOST_UNREACHABLE, e.to_string())
}
/// Splits "host:port"; the port may be left out.
pub fn host_port(h: &str) -> Res<(String, u16)> {
    if h.is_empty() {
        return err(INVALID_REPLICA_SET_CONFIG, "Cannot parse HostAndPort from empty string");
    }
    let (host, port) = match h.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((a, rest)) => (a, rest.strip_prefix(':')),
        None => h.rsplit_once(':').map_or((h, None), |(a, b)| (a, Some(b))),
    };
    let port = match port {
        None => 27017,
        Some(p) => match p.parse::<i64>() {
            Ok(n) if (1..=65535).contains(&n) => n as u16,
            Ok(n) => return err(INVALID_REPLICA_SET_CONFIG, format!("Port number {n} out of range parsing HostAndPort from {h}")),
            Err(_) => return err(INVALID_REPLICA_SET_CONFIG, format!("Bad digit \"{}\" while parsing {p}", p.chars().find(|c| !c.is_ascii_digit()).unwrap_or(' '))),
        },
    };
    if host.is_empty() {
        return err(INVALID_REPLICA_SET_CONFIG, format!("Empty host component parsing HostAndPort from \"{h}\""));
    }
    Ok((host.into(), port))
}
/// Splits what names a replica set and where it is: "set/host:port,host:port".
pub fn set_address(at: &str) -> Res<(&str, Vec<String>)> {
    let Some((name, hosts)) = at.split_once('/').filter(|(n, h)| !n.is_empty() && !h.is_empty()) else { return bad(format!("{at}: this has to be the name of a replica set, a slash and its members")) };
    let hosts = hosts.split(',').map(|h| host_port(h).map(|_| h.to_string())).collect::<Res<Vec<_>>>()?;
    Ok((name, hosts))
}
/// An answer that says it failed, as an error with all it says.
pub fn failure(d: &[u8]) -> Option<Err> {
    if get(d, b"ok").is_some_and(|k| k.truthy()) {
        return None;
    }
    let mut extra = vec![];
    for e in iter(d) {
        if !matches!(e.key, b"ok" | b"errmsg" | b"code" | b"codeName" | b"$clusterTime" | b"operationTime" | b"topologyVersion" | b"$configTime" | b"$topologyTime") {
            extra.el(&e);
        }
    }
    Some(Err { code: opt_int(d, "code", 0) as i32, msg: opt_str(d, "errmsg").unwrap_or("failed").into(), extra })
}
pub fn good(d: Vec<u8>) -> Res<Vec<u8>> {
    if let Some(e) = failure(&d) {
        return Err(e);
    }
    // whoever goes through a batch takes each item for a document
    let c = opt_doc(&d, "cursor");
    if [&b"firstBatch"[..], b"nextBatch"].iter().filter_map(|k| get(c, k)).any(|b| b.items().any(|e| e.t != DOC)) {
        return err(INVALID_BSON, "another server sent a damaged answer: there is something else than documents in a batch");
    }
    Ok(d)
}
impl Peer {
    pub fn dial(host: &str, most: Duration) -> Res<Peer> {
        let (h, p) = host_port(host)?;
        let mut last = None;
        for a in (&h[..], p).to_socket_addrs().or_else(lost)? {
            match TcpStream::connect_timeout(&a, most) {
                Ok(sock) => {
                    let _ = sock.set_nodelay(true);
                    sys::give_up_after(&sock, DEAF);
                    let line = match crate::network::tls::dial(&h, sock).or_else(|e| err(HOST_UNREACHABLE, e))? {
                        Ok(t) => Line::Tls(Box::new(t)),
                        Err(sock) => Line::Plain(sock),
                    };
                    let mut p = Peer { line, more: false, patient: false, largest: MOST, used: Instant::now() };
                    let own = if let Line::Tls(t) = &mut p.line { Some(crate::network::tls::bound_out(t).or_else(lost)?) } else { None };
                    crate::commands::auth::join(own, &mut |b| p.call(b, most))?;
                    p.largest = i32::MAX as usize;
                    return Ok(p);
                }
                // one address may refuse because the server listens on another, so any other error says more
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused && last.is_some() => {}
                Err(e) => last = Some(e),
            }
        }
        lost(last.unwrap_or(std::io::Error::other("no address for that name")))
    }
    /// The connection of a program to a server, which has nothing to do with the members of a set.
    pub fn over(sock: TcpStream, tls: Option<(std::sync::Arc<rustls::ClientConfig>, &str)>) -> Res<Peer> {
        sys::give_up_after(&sock, DEAF);
        let line = match tls {
            Some((c, host)) => Line::Tls(Box::new(crate::network::tls::line(c, host, sock).or_else(|e| err(HOST_UNREACHABLE, e))?)),
            None => Line::Plain(sock),
        };
        Ok(Peer { line, more: false, patient: false, largest: MOST, used: Instant::now() })
    }
    /// Sends a command and waits for its answer. After an error other than the command's own, the connection is of no more use.
    pub fn call(&mut self, body: &[u8], most: Duration) -> Res<Vec<u8>> {
        self.call_while(body, most, &|| true)
    }
    /// The same, for as long as `go` says so.
    pub fn call_while(&mut self, body: &[u8], most: Duration, go: &dyn Fn() -> bool) -> Res<Vec<u8>> {
        self.call_on(body, 0, most, go)
    }
    /// The same for a command that may get several answers: after one that said that more come, this only waits for the next.
    pub fn call_more(&mut self, body: &[u8], most: Duration, go: &dyn Fn() -> bool) -> Res<Vec<u8>> {
        self.call_on(body, EXHAUST, most, go)
    }
    fn call_on(&mut self, body: &[u8], flags: u32, most: Duration, go: &dyn Fn() -> bool) -> Res<Vec<u8>> {
        let end = Instant::now() + most;
        if !self.more {
            self.send_as(body, &[], flags, most)?;
        } else if flags & EXHAUST == 0 {
            return err(HOST_UNREACHABLE, "an answer to an earlier command is still on its way");
        }
        let d = self.recv(end, go)?;
        if get(&d, b"ok").is_some_and(|k| k.truthy()) {
            return Ok(d);
        }
        err(opt_int(&d, "code", 0) as i32, opt_str(&d, "errmsg").unwrap_or("failed"))
    }
    /// Sends a command, with lists of documents beside it.
    pub fn send(&mut self, body: &[u8], seqs: &[(&str, &[u8])], most: Duration) -> Res<()> {
        self.send_as(body, seqs, 0, most)
    }
    fn send_as(&mut self, body: &[u8], seqs: &[(&str, &[u8])], flags: u32, most: Duration) -> Res<()> {
        let more: usize = seqs.iter().map(|(k, d)| k.len() + d.len() + 6).sum();
        let mut m = Vec::with_capacity(body.len() + 21 + more);
        m.extend_from_slice(&((body.len() + 21 + more) as u32).to_le_bytes());
        m.extend_from_slice(&1u32.to_le_bytes());
        m.extend_from_slice(&0u32.to_le_bytes());
        m.extend_from_slice(&2013u32.to_le_bytes());
        m.extend_from_slice(&flags.to_le_bytes());
        m.push(0);
        m.extend_from_slice(body);
        for (k, d) in seqs {
            m.push(1);
            m.extend_from_slice(&((k.len() + d.len() + 5) as u32).to_le_bytes());
            m.extend_from_slice(k.as_bytes());
            m.push(0);
            m.extend_from_slice(d);
        }
        self.line.sock().set_write_timeout(Some(most)).or_else(lost)?;
        self.line.sock().set_read_timeout(Some(most)).or_else(lost)?; // a handshake reads as well
        self.line.write(&m).or_else(lost)
    }
    /// Waits for the answer to what was sent, whatever it says.
    pub fn recv(&mut self, end: Instant, go: &dyn Fn() -> bool) -> Res<Vec<u8>> {
        let mut head = [0; 21];
        self.fill(&mut head, end, go, None)?;
        let end = if self.patient { end.max(Instant::now() + SILENT) } else { end };
        let len = rd32(&head) as usize;
        if !(26..=self.largest).contains(&len) || rd32(&head[12..]) != 2013 {
            return err(HOST_UNREACHABLE, "the other side answered something else than a message");
        }
        self.more = rd32(&head[16..]) & MORE_TO_COME != 0;
        let mut d = vec![0; len - 21];
        self.fill(&mut d, end, go, Some(BROKEN))?;
        if validate(&d).map_or(0, <[u8]>::len) != d.len() {
            return err(HOST_UNREACHABLE, "the answer is damaged");
        }
        Ok(d)
    }
    pub fn fd(&self) -> sys::Sock {
        sys::sock(self.line.sock())
    }
    /// Can one that was kept for the next time be used for it?
    pub fn fresh(&mut self) -> bool {
        !self.old() && self.quiet()
    }
    pub fn old(&self) -> bool {
        self.used.elapsed() >= STALE
    }
    /// Is an idle connection still open, with nothing in it?
    pub fn quiet(&mut self) -> bool {
        // TLS may have read a second answer along with the first
        if let Line::Tls(s) = &mut self.line
            && s.conn.process_new_packets().is_ok_and(|n| n.plaintext_bytes_to_read() > 0)
        {
            return false;
        }
        let s = self.line.sock();
        let _ = s.set_nonblocking(true);
        let r = s.peek(&mut [0]);
        let _ = s.set_nonblocking(false);
        matches!(r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    }
    /// `silent`: how long nothing at all may come.
    fn fill(&mut self, mut b: &mut [u8], mut end: Instant, go: &dyn Fn() -> bool, silent: Option<Duration>) -> Res<()> {
        while !b.is_empty() {
            if silent.is_some_and(|s| self.used.elapsed() > s) {
                return err(HOST_UNREACHABLE, "the answer broke off");
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return err(HOST_UNREACHABLE, "no answer in time");
            }
            if !go() {
                return err(HOST_UNREACHABLE, "no longer needed");
            }
            self.line.sock().set_read_timeout(Some(left.min(LOOK))).or_else(lost)?;
            match self.line.read(b) {
                Ok(0) => return err(HOST_UNREACHABLE, "connection closed"),
                Ok(n) => {
                    b = &mut b[n..];
                    self.used = Instant::now();
                    if self.patient {
                        end = end.max(self.used + SILENT);
                    }
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted | std::io::ErrorKind::TimedOut) => {}
                Err(e) => return lost(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A slow line makes an answer late, and only silence says that none will come.
    #[test]
    fn a_slow_answer_is_waited_for() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut s, _) = l.accept().unwrap();
                let d = doc(|o| o.f64("ok", 1.0));
                let mut m = vec![];
                for n in [d.len() as u32 + 21, 1, 1, 2013, 0] {
                    m.extend_from_slice(&n.to_le_bytes());
                }
                m.push(0);
                m.extend_from_slice(&d);
                for b in m.chunks(8) {
                    std::thread::sleep(Duration::from_millis(60));
                    let _ = s.write_all(b);
                }
            }
        });
        let ask = |patient| {
            let mut p = Peer::over(TcpStream::connect(at).unwrap(), None).unwrap();
            p.patient = patient;
            p.recv(Instant::now() + Duration::from_millis(150), &|| true).is_ok()
        };
        assert_eq!((ask(true), ask(false)), (true, false));
        t.join().unwrap();
    }
    /// The number for this is another one on each system, and libc's for Windows is not what its sockets give.
    #[test]
    fn a_machine_without_a_server_refuses() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        drop(l);
        let e = TcpStream::connect_timeout(&at, Duration::from_secs(5)).unwrap_err();
        assert!(refused(&lost::<()>(e).unwrap_err()));
        assert!(!refused(&lost::<()>(std::io::ErrorKind::TimedOut.into()).unwrap_err()));
    }
}
