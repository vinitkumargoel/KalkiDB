//! What the languages of all targets need: a connection with an end, and numbers and texts in it.
use super::Trouble;
use crate::backups::vault::s3::{Conn, Host};
use crate::doors::files::events::post::{self, AWAY, NO_TLS, Until};
use crate::network::proxies::Proxies;
use std::io::{Read, Write};

/// The longest answer that is read.
const MOST: usize = 4 << 20;

/// A connection. What is sent and heard between two calls of `begin` has ten seconds.
pub(super) struct Pipe {
    c: Conn,
    until: Until,
    /// A password may go over it as it is.
    pub(super) safe: bool,
}
pub(super) fn down(why: impl Into<String>) -> Trouble {
    Trouble::Down(why.into())
}
/// What the other side says, for people to read: it can be anything.
pub(super) fn said(b: &[u8]) -> String {
    let s: String = String::from_utf8_lossy(b).chars().filter(|c| !c.is_control()).take(300).collect();
    let s = s.trim();
    if s.ends_with(['.', '!', '?']) || s.is_empty() { s.into() } else { format!("{s}.") }
}
pub(super) const UNSAFE: &str = "A password is sent without encryption only to an address that --fileEventsTo names. Switch TLS on.";
pub(super) const ODD: &str = "What it answers makes no sense. Is it the right port, and does it want TLS?";

impl Pipe {
    /// `before`: what has to be said before the encryption begins.
    pub(super) fn open(host: &(String, u16), tls: bool, allowed: &Proxies, before: impl FnOnce(&mut post::Timed) -> Result<(), Trouble>) -> Result<Pipe, Trouble> {
        let mut s = post::open(&host.0, host.1, allowed).map_err(down)?;
        let (until, safe) = (s.until(), s.named || tls);
        before(&mut s)?;
        let to = Host::of(&host.0, host.1, tls);
        let mut p = Pipe { c: to.over(s).map_err(|_| down(NO_TLS))?, until, safe };
        if tls {
            // (the first byte would fail later, and look like a server that is away)
            p.c.get_mut().flush().map_err(|_| down(NO_TLS))?;
        }
        Ok(p)
    }
    pub(super) fn begin(&self) {
        self.until.renew();
    }
    pub(super) fn say(&mut self, b: &[u8]) -> Result<(), Trouble> {
        let w = self.c.get_mut();
        w.write_all(b).and_then(|()| w.flush()).map_err(gone)
    }
    pub(super) fn hear(&mut self, n: usize) -> Result<Vec<u8>, Trouble> {
        if n > MOST {
            return Err(down(ODD));
        }
        let mut b = vec![0; n];
        self.c.read_exact(&mut b).map_err(gone)?;
        Ok(b)
    }
    pub(super) fn number(&mut self) -> Result<usize, Trouble> {
        Ok(u32::from_be_bytes(self.hear(4)?.try_into().unwrap()) as usize)
    }
    /// Up to the end of a line, without it.
    pub(super) fn line(&mut self) -> Result<Vec<u8>, Trouble> {
        let mut b = vec![];
        while !b.ends_with(b"\r\n") {
            if b.len() > 4096 {
                return Err(down(ODD));
            }
            b.extend(self.hear(1)?);
        }
        b.truncate(b.len() - 2);
        Ok(b)
    }
}
fn gone(e: std::io::Error) -> Trouble {
    // (rustls says so when a certificate doesn't hold)
    down(if e.kind() == std::io::ErrorKind::InvalidData { NO_TLS } else { AWAY })
}

/// Reads an answer that has come as a whole. What is missing reads as nothing.
pub(super) struct Reader<'a>(pub(super) &'a [u8]);
impl<'a> Reader<'a> {
    pub(super) fn take(&mut self, n: usize) -> &'a [u8] {
        let (a, b) = self.0.split_at(n.min(self.0.len()));
        self.0 = b;
        a
    }
    pub(super) fn uint(&mut self, bytes: usize) -> u64 {
        self.take(bytes).iter().fold(0, |n, b| n << 8 | *b as u64)
    }
    pub(super) fn i16(&mut self) -> i16 {
        self.uint(2) as i16
    }
    pub(super) fn i32(&mut self) -> i32 {
        self.uint(4) as i32
    }
}
