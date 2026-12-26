//! Talks to other members: one connection, one command at a time, always with a limit on how long that may take.
use crate::bson::*;
use crate::config::host_port;
use crate::err::*;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const UNREACHABLE: i32 = 6;
/// How often a wait looks whether it still makes sense.
const LOOK: Duration = Duration::from_millis(50);
/// The largest answer taken from another member.
const MOST: usize = 128 << 20;

pub struct Peer {
    line: Line,
}
enum Line {
    Plain(TcpStream),
    Tls(Box<crate::tls::Line>),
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
fn lost<T>(e: std::io::Error) -> Res<T> {
    err(UNREACHABLE, e.to_string())
}
impl Peer {
    pub fn dial(host: &str, most: Duration) -> Res<Peer> {
        let (h, p) = host_port(host)?;
        let mut last = None;
        for a in (&h[..], p).to_socket_addrs().or_else(lost)? {
            match TcpStream::connect_timeout(&a, most) {
                Ok(sock) => {
                    let _ = sock.set_nodelay(true);
                    let line = match crate::tls::dial(&h, sock).or_else(|e| err(UNREACHABLE, e))? {
                        Ok(t) => Line::Tls(Box::new(t)),
                        Err(sock) => Line::Plain(sock),
                    };
                    let mut p = Peer { line };
                    crate::auth::join(&mut |b| p.call(b, most))?;
                    return Ok(p);
                }
                Err(e) => last = Some(e),
            }
        }
        lost(last.unwrap_or(std::io::Error::other("no address for that name")))
    }
    /// Sends a command and waits for its answer. After an error other than the command's own, the connection is of no more use.
    pub fn call(&mut self, body: &[u8], most: Duration) -> Res<Vec<u8>> {
        self.call_while(body, most, &|| true)
    }
    /// The same, for as long as `go` says so.
    pub fn call_while(&mut self, body: &[u8], most: Duration, go: &dyn Fn() -> bool) -> Res<Vec<u8>> {
        let end = Instant::now() + most;
        let mut m = Vec::with_capacity(body.len() + 21);
        m.extend_from_slice(&(body.len() as u32 + 21).to_le_bytes());
        m.extend_from_slice(&1u32.to_le_bytes());
        m.extend_from_slice(&0u32.to_le_bytes());
        m.extend_from_slice(&2013u32.to_le_bytes());
        m.extend_from_slice(&[0; 5]);
        m.extend_from_slice(body);
        self.line.sock().set_write_timeout(Some(most)).or_else(lost)?;
        self.line.sock().set_read_timeout(Some(most)).or_else(lost)?; // a handshake reads as well
        self.line.write(&m).or_else(lost)?;
        let mut head = [0; 21];
        self.fill(&mut head, end, go)?;
        let len = rd32(&head) as usize;
        if !(26..=MOST).contains(&len) || rd32(&head[12..]) != 2013 {
            return err(UNREACHABLE, "the other side answered something else than a message");
        }
        let mut d = vec![0; len - 21];
        self.fill(&mut d, end, go)?;
        if validate(&d, 0).map_or(0, <[u8]>::len) != d.len() {
            return err(UNREACHABLE, "the answer is damaged");
        }
        if get(&d, b"ok").is_some_and(|k| k.truthy()) {
            return Ok(d);
        }
        err(opt_int(&d, "code", 8) as i32, opt_str(&d, "errmsg").unwrap_or("failed"))
    }
    fn fill(&mut self, mut b: &mut [u8], end: Instant, go: &dyn Fn() -> bool) -> Res<()> {
        while !b.is_empty() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return err(UNREACHABLE, "no answer in time");
            }
            if !go() {
                return err(UNREACHABLE, "no longer needed");
            }
            self.line.sock().set_read_timeout(Some(left.min(LOOK))).or_else(lost)?;
            match self.line.read(b) {
                Ok(0) => return err(UNREACHABLE, "connection closed"),
                Ok(n) => b = &mut b[n..],
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted | std::io::ErrorKind::TimedOut) => {}
                Err(e) => return lost(e),
            }
        }
        Ok(())
    }
}
