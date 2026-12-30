//! The body of a request with a file in it: taken out of the pieces that it may come in, and compared with all that the sender says of it.
use super::no::{No, no, not_here};
use super::sign::{Payload, Signed};
use crate::base::hash::hex;
use crate::doors::web_server::{Body, Request, Visit};
use aws_lc_rs::digest;
use std::io::{self, Read};

/// Gives the content of the file. Once it has ended, check() has to be asked before the content is used.
pub struct Incoming<'a> {
    body: Body<'a>,
    sum: Option<(digest::Context, String)>,
}
impl<'a> Incoming<'a> {
    pub fn new(v: &'a mut Visit, r: &Request, signed: &Signed) -> Result<Incoming<'a>, No> {
        let sum = match &signed.payload {
            Payload::Unsigned => None,
            Payload::Sum(s) => Some((digest::Context::new(&digest::SHA256), s.clone())),
            // piece 07
            Payload::Pieces { .. } => return Err(not_here("a body in signed pieces")),
        };
        Ok(Incoming { body: v.body_of(r), sum })
    }
    /// How long the content is, if the sender has said so.
    pub fn len(r: &Request) -> Option<u64> {
        // (the length of the whole body is larger when it comes in pieces)
        match r.header("x-amz-decoded-content-length") {
            Some(n) => n.parse().ok(),
            None => (!r.chunked).then_some(r.len as u64),
        }
    }
    /// Is the content what the sender says? Gives the checksums that were compared, for the card.
    pub fn check(self) -> Result<Vec<(String, String)>, No> {
        if !self.body.is_over() {
            return Err(no("400 Bad Request", "IncompleteBody", "The body is not as long as its headers say."));
        }
        if self.sum.is_some_and(|(c, s)| hex(c.finish().as_ref()) != s) {
            return Err(no("400 Bad Request", "XAmzContentSHA256Mismatch", "The content is not the one that was signed."));
        }
        Ok(vec![])
    }
}
impl Read for Incoming<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.body.read(b)?;
        if let Some((c, _)) = &mut self.sum {
            c.update(&b[..n]);
        }
        Ok(n)
    }
}
