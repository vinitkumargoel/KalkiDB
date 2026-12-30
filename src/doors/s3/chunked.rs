//! A body in S3's own pieces (`aws-chunked`): each says how long it is, may have a signature, and headers may follow the last one. HTTP's
//! own chunks, which the web server has taken off already, are something else.
use super::no::{No, no};
use super::sign::{mac, sha};
use crate::base::hash::hex;
use aws_lc_rs::{constant_time, digest};
use std::io::Read;

/// The longest line. A signature has 64 letters.
const LINE: usize = 1024;
/// How long all lines after the last piece can be.
const MOST_TRAILERS: usize = 8 << 10;

fn broken(why: &str) -> No {
    no("400 Bad Request", "IncompleteBody", format!("The body is not in the pieces that its headers say: {why}."))
}
/// The signatures of pieces: each one is made with the one before it.
#[derive(Clone)]
pub struct Chain {
    key: [u8; 32],
    /// The time and the scope, as the text that is signed has them.
    head: String,
    last: String,
    /// The piece that is being read, and the signature it should have.
    sum: digest::Context,
    said: String,
}
impl Chain {
    /// `key`: made from the secret for this day. `first`: the signature of the request's head.
    pub fn new(key: [u8; 32], time: &str, scope: &str, first: &str) -> Chain {
        Chain { key, head: format!("{time}\n{scope}"), last: first.into(), sum: digest::Context::new(&digest::SHA256), said: String::new() }
    }
    fn check(&mut self, kind: &str, sums: &str, said: &str) -> Result<(), No> {
        let text = format!("AWS4-HMAC-SHA256-{kind}\n{}\n{}\n{sums}", self.head, self.last);
        let is = hex(&mac(&self.key, text.as_bytes()));
        if constant_time::verify_slices_are_equal(is.as_bytes(), said.as_bytes()).is_err() {
            return Err(no("403 Forbidden", "SignatureDoesNotMatch", "The signature of a piece of the body is not right."));
        }
        self.last = is;
        Ok(())
    }
    fn end_piece(&mut self) -> Result<(), No> {
        let sum = std::mem::replace(&mut self.sum, digest::Context::new(&digest::SHA256)).finish();
        let said = std::mem::take(&mut self.said);
        self.check("PAYLOAD", &format!("{}\n{}", sha(b""), hex(sum.as_ref())), &said)
    }
}
pub struct Pieces {
    chain: Option<Chain>,
    trailer: bool,
    /// What has been read beyond the last line, from `at` on.
    held: Vec<u8>,
    at: usize,
    /// Bytes to come of this piece, and of all of them.
    left: u64,
    all: u64,
    over: bool,
    /// What followed the last piece, names in small letters.
    pub trailers: Vec<(String, String)>,
}
impl Pieces {
    /// `chain`: None if they have no signatures. `len`: how long the content is without what is around the pieces.
    pub fn new(chain: Option<Chain>, trailer: bool, len: u64) -> Pieces {
        Pieces { chain, trailer, held: vec![], at: 0, left: 0, all: len, over: false, trailers: vec![] }
    }
    /// Reads some of the content. 0: it is over, and all signatures were right.
    pub fn read(&mut self, from: &mut impl Read, b: &mut [u8]) -> Result<usize, No> {
        if self.over || b.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            self.next(from)?;
            if self.left == 0 {
                self.end(from)?;
                self.over = true;
                return Ok(0);
            }
        }
        let most = b.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let held = &self.held[self.at..];
        // (what is not held goes straight to where it is wanted)
        let n = if held.is_empty() { from.read(&mut b[..most])? } else { most.min(held.len()) };
        if n == 0 {
            return Err(broken("it ends within one"));
        }
        if !held.is_empty() {
            b[..n].copy_from_slice(&held[..n]);
            self.at += n;
        }
        self.left -= n as u64;
        if let Some(c) = &mut self.chain {
            c.sum.update(&b[..n]);
        }
        if self.left == 0 {
            if self.line(from)?.as_deref() != Some("") {
                return Err(broken("one is longer than it says"));
            }
            if let Some(c) = &mut self.chain {
                c.end_piece()?;
            }
        }
        Ok(n)
    }
    /// The line before a piece: `10000;chunk-signature=...`.
    fn next(&mut self, from: &mut impl Read) -> Result<(), No> {
        let l = self.line(from)?.ok_or_else(|| broken("the last one is missing"))?;
        let (n, more) = l.split_once(';').unwrap_or((&l, ""));
        let ok = (1..=16).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_hexdigit());
        self.left = u64::from_str_radix(n, 16).ok().filter(|_| ok).ok_or_else(|| broken("the length of one can't be read"))?;
        self.all = self.all.checked_sub(self.left).ok_or_else(|| broken("they are longer than x-amz-decoded-content-length"))?;
        if let Some(c) = &mut self.chain {
            c.said = more.strip_prefix("chunk-signature=").ok_or_else(|| broken("one has no signature"))?.into();
        }
        Ok(())
    }
    /// What follows the last piece, up to the end of the body.
    fn end(&mut self, from: &mut impl Read) -> Result<(), No> {
        if self.all > 0 {
            return Err(broken("they are shorter than x-amz-decoded-content-length"));
        }
        if let Some(c) = &mut self.chain {
            c.end_piece()?;
        }
        let mut signature = None;
        let mut left = MOST_TRAILERS;
        // (some programs leave out the empty line at the very end)
        while let Some(l) = self.line(from)? {
            left = left.checked_sub(l.len() + 1).ok_or_else(|| broken("too much follows the last one"))?;
            if l.is_empty() {
                // MinIO's programs have an empty line before the signature too
                if self.trailer && self.chain.is_some() && signature.is_none() {
                    continue;
                }
                break;
            }
            let (k, v) = l.split_once(':').filter(|_| self.trailer && signature.is_none()).ok_or_else(|| broken("something else follows the last one"))?;
            match (k.trim().to_ascii_lowercase(), v.trim_matches([' ', '\t']).to_string()) {
                (k, v) if k == "x-amz-trailer-signature" => signature = Some(v),
                header => self.trailers.push(header),
            }
        }
        if let Some(c) = self.chain.as_mut().filter(|_| self.trailer) {
            let text: String = self.trailers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
            c.check("TRAILER", &sha(text.as_bytes()), &signature.ok_or_else(|| broken("what follows the last one has no signature"))?)?;
        }
        // this also reads the end of HTTP's chunks
        if self.at < self.held.len() || from.read(&mut [0])? > 0 {
            return Err(broken("something follows their end"));
        }
        Ok(())
    }
    /// The next line without its end. None: there is nothing more.
    fn line(&mut self, from: &mut impl Read) -> Result<Option<String>, No> {
        let mut seen = 0;
        loop {
            let held = &self.held[self.at..];
            if let Some(n) = held[seen..].iter().position(|c| *c == b'\n').map(|n| n + seen) {
                let l = held[..n].strip_suffix(b"\r").unwrap_or(&held[..n]);
                let l = std::str::from_utf8(l).map_err(|_| broken("a line is not text"))?.to_string();
                self.at += n + 1;
                return Ok(Some(l));
            }
            if held.len() > LINE {
                return Err(broken("a line is too long"));
            }
            seen = held.len();
            self.held.drain(..self.at);
            self.at = 0;
            self.held.resize(seen + LINE, 0);
            let n = from.read(&mut self.held[seen..]);
            self.held.truncate(seen + *n.as_ref().unwrap_or(&0));
            if n? == 0 {
                return if seen == 0 { Ok(None) } else { Err(broken("it ends within a line")) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::sign::tests::example;
    use super::*;

    /// Gives a few bytes at a time, as a network does.
    struct Slow<'a>(&'a [u8], usize);
    impl Read for Slow<'_> {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = b.len().min(self.1).min(self.0.len());
            b[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    fn all(mut p: Pieces, body: &[u8], step: usize) -> Result<(Vec<u8>, Vec<(String, String)>), No> {
        let (mut from, mut o, mut b) = (Slow(body, step), vec![], vec![0; 700]);
        loop {
            match p.read(&mut from, &mut b)? {
                0 => return Ok((o, p.trailers)),
                n => o.extend_from_slice(&b[..n]),
            }
        }
    }
    /// The two uploads in pieces of Amazon's documentation: 65 KB of the letter a.
    fn documented(trailer: bool) -> (Chain, Vec<u8>) {
        let (first, s) = match trailer {
            false => (
                "4f232c4386841ef735655705268965c44a0e4690baa4adea153f7db9fa80a0a9",
                [
                    "ad80c730a21e5b8d04586a2213dd63b9a0e99e0e2307b0ade35a65485a288648",
                    "0055627c9e194cb4542bae2aa5492e3c1575bbb81b612b7d234b86a503ef5497",
                    "b6c6ea8a5354eaf15b3cb7646744f4275b71ea724fed81ceb9323e279d449df9",
                ],
            ),
            true => (
                "106e2a8a18243abcf37539882f36619c00e2dfc72633413f02d3b74544bfeb8e",
                [
                    "b474d8862b1487a5145d686f57f013e54db672cee1c953b3010fb58501ef5aa2",
                    "1c1344b170168f8e65b41376b44b20fe354e373826ccbbe2c1d40a8cae51e5c7",
                    "2ca2aba2005185cf7159c6277faf83795951dd77a3a99e6e65d5c9f85863f992",
                ],
            ),
        };
        let end = if trailer { "x-amz-checksum-crc32c:sOO8/Q==\r\nx-amz-trailer-signature:d81f82fc3505edab99d459891051a732e8730629a2e4a59689829ca17fe2e435\r\n" } else { "" };
        let a = |n| "a".repeat(n);
        let body = format!("10000;chunk-signature={}\r\n{}\r\n400;chunk-signature={}\r\n{}\r\n0;chunk-signature={}\r\n{end}\r\n", s[0], a(65536), s[1], a(1024), s[2]);
        (example(first), body.into())
    }
    #[test]
    fn signed() {
        for trailer in [false, true] {
            let (s, body) = documented(trailer);
            let p = |len| Pieces::new(Some(s.clone()), trailer, len);
            for step in [1, 7, 1000, 1 << 20] {
                let (o, t) = all(p(66560), &body, step).unwrap();
                assert!(o.len() == 66560 && o.iter().all(|c| *c == b'a'));
                assert_eq!(t.first().map(|t| &t.1[..]), trailer.then_some("sOO8/Q=="));
            }
            // every changed byte is found, wherever it is, and no part passes for the whole
            for at in (0..200).chain((200..65000).step_by(5000)).chain(65600..body.len() - 2) {
                let mut b = body.clone();
                b[at] ^= 1;
                assert!(all(p(66560), &b, 1 << 20).is_err(), "{at}: {:?}", String::from_utf8_lossy(&b[at.saturating_sub(20)..(at + 20).min(b.len())]));
                assert!(all(p(66560), &body[..at], 1 << 20).is_err(), "{at}");
            }
            assert!(all(p(66559), &body, 1 << 20).is_err() && all(p(66561), &body, 1 << 20).is_err());
            // a body with signatures doesn't pass where they are not looked at in the way that was announced
            assert!(all(Pieces::new(Some(s.clone()), !trailer, 66560), &body, 1 << 20).is_err());
        }
        // as MinIO's programs write the end
        let (s, body) = documented(true);
        let b = String::from_utf8(body).unwrap().replace("sOO8/Q==\r\n", "sOO8/Q==\n\r\n");
        assert!(all(Pieces::new(Some(s.clone()), true, 66560), b.as_bytes(), 100).is_ok());
    }
    #[test]
    fn unsigned() {
        let of = |body: &str, len| all(Pieces::new(None, true, len), body.as_bytes(), 3);
        let sum = vec![("x-amz-checksum-crc32".to_string(), "AAAAAA==".to_string())];
        assert_eq!(of("3\r\nabc\r\n0A\r\n0123456789\r\n0\r\nX-Amz-Checksum-Crc32: AAAAAA==\r\n\r\n", 13).unwrap(), (b"abc0123456789".to_vec(), sum.clone()));
        assert_eq!(of("0\r\nx-amz-checksum-crc32:AAAAAA==\r\n", 0).unwrap(), (vec![], sum));
        assert!(of("0\r\n\r\n", 0).is_ok());
        let long = format!("0\r\n{}\r\n", "a:b\r\n".repeat(3000));
        let line = "a".repeat(5000);
        for bad in [
            "",
            "\r\n",
            "x\r\n",
            "-1\r\n",
            "+3\r\nabc\r\n0\r\n\r\n",
            "3\r\nabcd\r\n0\r\n\r\n",
            "3\r\nab",
            "3\r\nabc",
            "3\r\nabc\r\n",
            "4\r\nabcd\r\n0\r\n\r\n",
            "2\r\nab\r\n0\r\n\r\n",
            "ffffffffffffffff\r\nabc",
            "10000000000000003\r\nabc",
            "3\r\nabc\r\n0\r\n\r\nmore",
            "3\r\nabc\r\n0\r\nno header\r\n\r\n",
            &long,
            &line,
        ] {
            assert!(of(bad, 3).is_err(), "{bad:?}");
        }
        assert!(of(&long, 0).is_err());
    }
    /// Bytes thrown together from what bodies are made of: nothing may panic or never end.
    #[test]
    fn noise() {
        let bits: [&[u8]; 14] = [b"\r\n", b"\n", b"\r", b"0", b"3", b"abc", b";", b"chunk-signature=", b":", b"x-amz-trailer-signature:", b"ffffffffffffffff", b"\0", b"\xFF", b"0\r\n\r\n"];
        let s = example("x");
        let mut x = 1u64;
        for i in 0..20_000 {
            let mut body = if i % 2 == 0 { b"3\r\nabc\r\n".to_vec() } else { vec![] };
            for _ in 0..i % 12 {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                body.extend_from_slice(bits[(x >> 40) as usize % bits.len()]);
            }
            let _ = all(Pieces::new((i % 3 == 0).then(|| s.clone()), i % 5 < 3, (x >> 50) % 7), &body, 1 + i % 9);
        }
    }
}
