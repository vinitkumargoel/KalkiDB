//! What follows the head of a request: so many bytes, or pieces that each say how long they are.
use super::pace::Pace;
use super::request::Request;
use super::visit::{BODY_TIME, MAX_HEAD, Visit};
use std::io::{self, ErrorKind, Read};
use std::time::Instant;

fn broken() -> io::Error {
    ErrorKind::InvalidData.into()
}
/// Asks whether there is room for so many bytes more.
type Room<'a> = &'a mut dyn FnMut(usize) -> bool;

impl Visit {
    /// A body of this length.
    pub fn body(&mut self, len: usize) -> io::Result<Vec<u8>> {
        self.body_until(len, Instant::now() + BODY_TIME)
    }
    pub(super) fn body_until(&mut self, len: usize, until: Instant) -> io::Result<Vec<u8>> {
        while self.input.len() < len {
            self.more(until)?;
        }
        self.unread = false;
        Ok(self.input.split(len))
    }
    /// The body of a program's request, whichever way it comes. None: it has more than `most` bytes, or there is no room for it now.
    pub fn body_within(&mut self, r: &Request, most: usize, room: Room) -> io::Result<Option<Vec<u8>>> {
        if !r.chunked && r.len > most {
            return Ok(None);
        }
        let until = Instant::now() + BODY_TIME;
        if r.waits && self.input.is_empty() {
            self.put(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        if r.chunked {
            return self.pieces(most, until, room);
        }
        if !self.fill(r.len, until, room)? {
            return Ok(None);
        }
        self.body(r.len).map(Some)
    }
    /// Reads until there are so many bytes. False: there is no room for them. What was only announced takes none yet.
    fn fill(&mut self, len: usize, until: Instant, room: Room) -> io::Result<bool> {
        while self.input.len() < len {
            let was = self.input.len();
            self.more(until)?;
            if !room(self.input.len() - was) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn pieces(&mut self, most: usize, until: Instant, room: Room) -> io::Result<Option<Vec<u8>>> {
        let mut all = vec![];
        loop {
            let head = self.line_in(until)?;
            // what may follow the length means nothing to us
            let n = head.split(';').next().unwrap_or("").trim_end_matches([' ', '\t']);
            let n = Some(n).filter(|n| (1..=8).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|n| usize::from_str_radix(n, 16).ok()).ok_or_else(broken)?;
            if n == 0 {
                break;
            }
            if all.len() + n > most || !self.fill(n + 2, until, room)? {
                return Ok(None);
            }
            if self.input[n..n + 2] != *b"\r\n" {
                return Err(broken());
            }
            all.extend_from_slice(&self.input[..n]);
            self.input.skip(n + 2);
        }
        // more headers may follow, up to an empty line
        let mut left = MAX_HEAD;
        loop {
            let l = self.line_in(until)?;
            if l.is_empty() {
                self.unread = false;
                return Ok(Some(all));
            }
            left = left.checked_sub(l.len() + 2).ok_or_else(broken)?;
        }
    }
    /// A line of a body that comes in pieces.
    fn line_in(&mut self, until: Instant) -> io::Result<String> {
        loop {
            if let Some(i) = self.input.windows(2).take(MAX_HEAD).position(|w| w == b"\r\n") {
                let l = String::from_utf8(self.input[..i].to_vec()).map_err(|_| broken())?;
                self.input.skip(i + 2);
                // others might take a stray one of these for the end of the line
                if l.bytes().any(|c| c < b' ' && c != b'\t') {
                    return Err(broken());
                }
                return Ok(l);
            }
            if self.input.len() > MAX_HEAD {
                return Err(broken());
            }
            self.more(until)?;
        }
    }
}

/// What is taken from the socket at once when it has to be decrypted first.
const RAW: usize = 64 << 10;

/// The body of a request, read bit by bit, however long it is. What is left of it when this is dropped ends the connection, as the next
/// request can't be found then.
pub struct Body<'a> {
    v: &'a mut Visit,
    /// Bytes to come: of the whole body, or of the chunk that is being read.
    left: usize,
    chunked: bool,
    /// The sender waits for a word first.
    waits: bool,
    over: bool,
    pace: Pace,
    /// Room for what is still encrypted. Empty until it is needed.
    raw: Vec<u8>,
}
impl Visit {
    /// The body of a request for a service that takes files.
    pub fn body_of(&mut self, r: &Request) -> Body<'_> {
        self.begun = true;
        let left = if r.chunked { 0 } else { r.len };
        // (HTTP/1.0 doesn't know the word)
        let waits = r.waits && !r.old && self.input.is_empty();
        Body { waits, v: self, left, chunked: r.chunked, over: !r.chunked && left == 0, pace: Pace::new(BODY_TIME, BODY_TIME), raw: vec![] }
    }
}
impl Body<'_> {
    /// Has all of it been read? Then another request may follow.
    pub fn is_over(&self) -> bool {
        self.over
    }
    fn end(&mut self) {
        self.over = true;
        self.v.unread = false;
    }
    fn next_chunk(&mut self, until: Instant) -> io::Result<()> {
        let head = self.v.line_in(until)?;
        let n = head.split(';').next().unwrap_or("").trim_end_matches([' ', '\t']);
        let ok = (1..=8).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_hexdigit());
        self.left = usize::from_str_radix(n, 16).ok().filter(|_| ok).ok_or_else(broken)?;
        if self.left == 0 {
            let mut left = MAX_HEAD;
            loop {
                let l = self.v.line_in(until)?;
                if l.is_empty() {
                    break;
                }
                left = left.checked_sub(l.len() + 2).ok_or_else(broken)?;
            }
            self.end();
        }
        Ok(())
    }
    /// Some bytes of the content, straight into the caller's buffer if they need not be decrypted.
    fn some(&mut self, b: &mut [u8], until: Instant) -> io::Result<usize> {
        let most = b.len().min(self.left);
        if self.v.input.is_empty() {
            if !self.v.encrypted() {
                return self.v.receive(&mut b[..most], until);
            }
            self.raw.resize(RAW, 0);
            self.v.more_by(&mut self.raw, until)?;
        }
        let n = most.min(self.v.input.len());
        b[..n].copy_from_slice(&self.v.input[..n]);
        self.v.input.skip(n);
        Ok(n)
    }
    fn part(&mut self, b: &mut [u8], until: Instant) -> io::Result<usize> {
        if self.chunked && self.left == 0 && !self.over {
            self.next_chunk(until)?;
        }
        if self.over || b.is_empty() {
            return Ok(0);
        }
        let n = self.some(b, until)?;
        self.left -= n;
        if self.left == 0 {
            if !self.chunked {
                self.end();
            } else if self.v.line_in(until)? != "" {
                return Err(broken());
            }
        }
        Ok(n)
    }
}
impl Read for Body<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.waits) {
            self.v.put(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let (since, was) = (Instant::now(), self.v.came);
        let n = self.part(b, self.pace.until())?;
        self.pace.moved(since, self.v.came - was);
        Ok(n)
    }
}
