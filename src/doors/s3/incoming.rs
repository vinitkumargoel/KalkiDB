//! The body of a request with a file in it: taken out of the pieces that it may come in, and compared with all that the sender says of it.
use super::chunked::{Chain, Pieces};
use super::form::Rest;
use super::no::{No, invalid, no};
use super::sign::{Payload, Signed};
use super::sums::{Kind, Sums};
use crate::doors::web_server::{Body, Method, Request, Visit};
use std::io::{self, ErrorKind, Read};

const DECODED: &str = "x-amz-decoded-content-length";
fn too_short() -> No {
    no("400 Bad Request", "IncompleteBody", "The body is not as long as its headers say.")
}
/// The body as it comes. A sender who hangs up has sent too little: that is no fault of the server.
pub struct Sent<'a>(pub Body<'a>);
impl Read for Sent<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.read(b).map_err(|e| if e.kind() == ErrorKind::UnexpectedEof { ErrorKind::InvalidData.into() } else { e })
    }
}
/// Gives the content of the file. Once it has ended, check() has to be asked before the content is used: it also ends early where something
/// is wrong, and check() says what.
pub struct Incoming<'a> {
    body: Sent<'a>,
    pieces: Option<Pieces>,
    /// The content is the file in a form.
    form: Option<Rest>,
    sums: Sums,
    /// The checksums that come after the body, by their headers.
    promised: Vec<(String, Kind)>,
    /// How long the content should be, and has been so far.
    len: Option<u64>,
    seen: u64,
    wrong: Option<No>,
}
impl<'a> Incoming<'a> {
    pub fn new(v: &'a mut Visit, r: &Request, signed: &Signed) -> Result<Incoming<'a>, No> {
        let len = Self::len(r, signed);
        // (a plain body has the length that it was sent with)
        if !r.chunked && len != Some(r.len as u64) && matches!(signed.payload, Payload::Unsigned | Payload::Sum(_)) {
            return Err(too_short());
        }
        if r.header(DECODED).is_some_and(|n| n.parse::<u64>().is_err()) {
            return Err(invalid("The header x-amz-decoded-content-length has to be a number."));
        }
        let mut sums = Sums::default();
        let mut expect = |k: Kind, value: Vec<u8>| {
            sums.begin(k);
            sums.expect(k, value);
        };
        // (who puts an upload together sends the checksum of the whole file, not of this body)
        let of_file = r.method == Method::Post && r.query.split('&').any(|p| p.starts_with("uploadId="));
        for (h, v) in r.headers.iter().filter(|(h, _)| !of_file || h == "content-md5") {
            if let Some(k) = Kind::of(h)? {
                expect(k, k.read(v)?);
            }
        }
        let (mut pieces, mut form, mut promised) = (None, None, vec![]);
        match &signed.payload {
            Payload::Unsigned => {}
            // (only its end tells how long the file is)
            Payload::Form(f) => form = Some(f.clone()),
            Payload::Sum(s) => sums.signed(s),
            Payload::Pieces { signed: s, trailer } => {
                let len: u64 =
                    r.header(DECODED).and(len).ok_or_else(|| no("411 Length Required", "MissingContentLength", "The header x-amz-decoded-content-length has to say how long the content is."))?;
                pieces = Some(Pieces::new(s.then(|| Chain::new(signed.made, &signed.time, &signed.scope, &signed.first)), *trailer, len));
                let names = r.headers.iter().filter(|h| *trailer && h.0 == "x-amz-trailer").flat_map(|h| h.1.split(','));
                for h in names.map(|h| h.trim().to_ascii_lowercase()) {
                    let k = Kind::of(&h)?.ok_or_else(|| invalid("The header x-amz-trailer can only announce checksums."))?;
                    sums.begin(k);
                    promised.push((h, k));
                }
            }
        }
        Ok(Incoming { body: Sent(v.body_of(r)), pieces, form, sums, promised, len, seen: 0, wrong: None })
    }
    /// How long the content is, if the sender has said so.
    pub fn len(r: &Request, signed: &Signed) -> Option<u64> {
        let said = r.header(DECODED).map(|n| n.parse().ok());
        match &signed.payload {
            // (only its end tells how long the file is)
            Payload::Form(_) => None,
            // (the length of the whole body is larger when it comes in pieces)
            Payload::Pieces { .. } => said.flatten(),
            _ if r.chunked => said.flatten(),
            _ => said.unwrap_or(Some(r.len as u64)),
        }
    }
    /// Is the content what the sender says? Gives the checksums that were compared, for the card.
    pub fn check(mut self) -> Result<Vec<(String, String)>, No> {
        if let Some(no) = self.wrong {
            return Err(no);
        }
        if !self.body.0.is_over() || self.len.is_some_and(|n| n != self.seen) {
            return Err(too_short());
        }
        let malformed = |why: &str| no("400 Bad Request", "MalformedTrailerError", why);
        for (h, v) in self.pieces.map_or(vec![], |p| p.trailers) {
            let at = self.promised.iter().position(|p| p.0 == h).ok_or_else(|| malformed("The header x-amz-trailer has to announce what follows the body."))?;
            let k = self.promised.swap_remove(at).1;
            self.sums.expect(k, k.read(&v)?);
        }
        if !self.promised.is_empty() {
            return Err(malformed("A checksum that x-amz-trailer announces does not follow the body."));
        }
        self.sums.check()
    }
}
impl Read for Incoming<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.wrong.is_some() {
            return Ok(0);
        }
        let n = match (&mut self.pieces, &mut self.form) {
            (Some(p), _) => p.read(&mut self.body, b),
            (_, Some(f)) => f.read(&mut self.body, b),
            _ => Ok(self.body.read(b)?),
        };
        let n = n.unwrap_or_else(|no| {
            self.wrong = Some(no);
            0
        });
        self.sums.add(&b[..n]);
        self.seen += n as u64;
        Ok(n)
    }
}
