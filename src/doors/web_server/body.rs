//! What follows the head of a request: so many bytes, or pieces that each say how long they are.
use super::request::Request;
use super::visit::{BODY_TIME, MAX_HEAD, Visit};
use std::io::{self, ErrorKind};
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
        let more = self.input.split_off(len);
        Ok(std::mem::replace(&mut self.input, more))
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
                let l = String::from_utf8(self.input[..i].to_vec()).map_err(|_| broken())?;
                self.input.drain(..i + 2);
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
