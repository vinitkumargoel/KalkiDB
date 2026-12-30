//! The parts of a form (multipart/form-data, RFC 7578), read one after the other as they come. Only a little is in memory at a time. What
//! has been read of the body beyond the last thing asked for stays here, so that another reader of the same body can go on with it.
use super::super::no::{No, no};
use super::super::unescape;
use crate::types::search::find;
use std::io::Read;

/// All that a form has before its file can have so many bytes, as in S3, and so can all that follows the file.
const MOST: usize = 20 << 10;
/// So much is read at once.
const STEP: usize = 64 << 10;

pub fn malformed(why: &str) -> No {
    no("400 Bad Request", "MalformedPOSTRequest", format!("The form is not well-formed multipart/form-data: {why}."))
}
/// The name of a part, and that of the file it came from.
pub struct Head {
    pub name: String,
    pub file: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Parts {
    /// What stands between two parts: a line break, two dashes and the boundary.
    mark: Vec<u8>,
    /// What has come. It is used up to `at`, and up to `clear` it is content of this part.
    b: Vec<u8>,
    at: usize,
    clear: usize,
    /// The mark begins at `clear`.
    found: bool,
    /// So many bytes of the body have been read.
    pub came: usize,
    /// Of MOST.
    left: usize,
}
impl Parts {
    /// `kind`: the header Content-Type of the request.
    pub fn new(kind: &str) -> Result<Parts, No> {
        let boundary = param(kind, "boundary").filter(|b| (1..=70).contains(&b.len()) && b.bytes().all(|c| (b' '..=b'~').contains(&c)) && !b.ends_with(' '));
        let mark = format!("\r\n--{}", boundary.ok_or_else(|| malformed("the header Content-Type names no boundary"))?);
        // (the first mark has no line break before it)
        Ok(Parts { mark: mark.into(), b: b"\r\n".into(), at: 0, clear: 0, found: false, came: 0, left: MOST })
    }
    /// How many bytes have been read and not used.
    pub fn kept(&self) -> usize {
        self.b.len() - self.at
    }
    fn more(&mut self, from: &mut dyn Read) -> Result<(), No> {
        self.b.drain(..self.at);
        self.clear -= std::mem::take(&mut self.at);
        let was = self.b.len();
        self.b.resize(was + STEP, 0);
        let n = from.read(&mut self.b[was..]);
        self.b.truncate(was + n.as_ref().map_or(0, |n| *n));
        self.came += self.b.len() - was;
        if n? == 0 { Err(no("400 Bad Request", "IncompleteBody", "The form ends before its last boundary.")) } else { Ok(()) }
    }
    fn spend(&mut self, n: usize) -> Result<(), No> {
        let large = || no("400 Bad Request", "MaxPostPreDataLengthExceeded", "The fields of a form, all but the file, can have 20 KB.");
        self.left = self.left.checked_sub(n).ok_or_else(large)?;
        Ok(())
    }
    /// Some bytes of the content of this part. 0: it has ended.
    pub fn content(&mut self, from: &mut dyn Read, o: &mut [u8]) -> Result<usize, No> {
        loop {
            let n = (self.clear - self.at).min(o.len());
            if n > 0 {
                o[..n].copy_from_slice(&self.b[self.at..self.at + n]);
                self.at += n;
                return Ok(n);
            }
            if self.found {
                return Ok(0);
            }
            if self.b.len() - self.clear < self.mark.len() {
                self.more(from)?;
            }
            // (a mark may have begun in the last bytes that are here)
            match find(&self.b[self.clear..], &self.mark) {
                Some(i) => (self.clear, self.found) = (self.clear + i, true),
                None => self.clear = self.clear.max((self.b.len() + 1).saturating_sub(self.mark.len())),
            }
        }
    }
    /// The whole content of a part that is short.
    pub fn short(&mut self, from: &mut dyn Read) -> Result<Vec<u8>, No> {
        let (mut all, mut b) = (vec![], [0; 1 << 10]);
        loop {
            let n = self.content(from, &mut b)?;
            if n == 0 {
                return Ok(all);
            }
            self.spend(n)?;
            all.extend_from_slice(&b[..n]);
        }
    }
    /// Goes on to the next part, once the content of this one has ended. None: there is no other.
    pub fn next(&mut self, from: &mut dyn Read) -> Result<Option<Head>, No> {
        self.spend(self.mark.len())?;
        self.at += self.mark.len();
        self.found = false;
        self.clear = self.at;
        while self.kept() < 2 {
            self.more(from)?;
        }
        if self.b[self.at..].starts_with(b"--") {
            self.at += 2;
            self.clear = self.at;
            return Ok(None);
        }
        // (a boundary that goes on is another one, which must not stand in what lies between two of ours)
        if self.line(from)?.bytes().any(|c| c != b' ' && c != b'\t') {
            return Err(malformed("something follows a boundary on its line"));
        }
        let mut head = None;
        loop {
            let l = self.line(from)?;
            if l.is_empty() {
                break;
            }
            let (name, v) = l.split_once(':').ok_or_else(|| malformed("a header of a part has no colon"))?;
            match &name.trim_end().to_ascii_lowercase()[..] {
                "content-disposition" if head.is_some() => return Err(malformed("a part has two headers Content-Disposition")),
                "content-disposition" => head = Some(v.trim().to_string()),
                "content-transfer-encoding" if !["binary", "8bit", "7bit"].contains(&&v.trim().to_ascii_lowercase()[..]) => {
                    return Err(malformed("a part has a Content-Transfer-Encoding, and only binary is taken"));
                }
                _ => {}
            }
        }
        let head = head.filter(|h| h.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("form-data")).ok_or_else(|| malformed("a part has no header Content-Disposition: form-data"))?;
        let name = param(&head, "name").ok_or_else(|| malformed("a part has no name"))?;
        Ok(Some(Head { name: plain(&name), file: file_name(&head) }))
    }
    fn line(&mut self, from: &mut dyn Read) -> Result<String, No> {
        loop {
            if let Some(n) = find(&self.b[self.at..], b"\r\n") {
                let l = self.b[self.at..self.at + n].to_vec();
                self.spend(n + 2)?;
                self.at += n + 2;
                self.clear = self.at;
                return String::from_utf8(l).map_err(|_| malformed("the header of a part is not UTF-8"));
            }
            if self.kept() > self.left {
                self.spend(self.kept())?;
            }
            self.more(from)?;
        }
    }
    /// Reads all that follows the file, whose content has ended. It means nothing, as in S3: a form has its button there. But there may be
    /// no second file, which would be lost without a word.
    pub fn finish(&mut self, from: &mut dyn Read) -> Result<(), No> {
        self.left = MOST;
        while let Some(h) = self.next(from)? {
            if h.file.is_some() || h.name.eq_ignore_ascii_case("file") {
                return Err(one_file("This one has more. Send a form for each."));
            }
            self.short(from)?;
        }
        self.spend(self.kept())?;
        let mut b = [0; 1 << 10];
        loop {
            match from.read(&mut b)? {
                0 => return Ok(()),
                n => self.spend(n)?,
            }
        }
    }
}
pub fn one_file(why: &str) -> No {
    no("400 Bad Request", "IncorrectNumberOfFilesInPostRequest", format!("A form has exactly one file, in a field with the name \"file\" that comes after the others. {why}"))
}
/// The value of `name="value"` or `name=value` in a header, after its first semicolon.
fn param(s: &str, name: &str) -> Option<String> {
    let mut rest = s.split_once(';')?.1;
    loop {
        let (k, v) = rest.split_once('=')?;
        let v = v.trim_start();
        let (value, after) = match v.strip_prefix('"') {
            Some(v) => quoted(v)?,
            None => {
                let (v, _) = v.split_once(';').unwrap_or((v, ""));
                (v.trim_end().to_string(), &rest[k.len() + 1..])
            }
        };
        if k.trim().eq_ignore_ascii_case(name) {
            return Some(value);
        }
        rest = after.split_once(';')?.1;
    }
}
/// Text up to its closing quote, and what follows. A backslash is itself but before a quote: some browsers have sent whole paths.
fn quoted(s: &str) -> Option<(String, &str)> {
    let (mut o, mut all) = (String::new(), s.char_indices().peekable());
    while let Some((i, c)) = all.next() {
        match c {
            '"' => return Some((o, &s[i + 1..])),
            '\\' if all.next_if(|n| n.1 == '"').is_some() => o.push('"'),
            c => o.push(c),
        }
    }
    None
}
/// Browsers write these three characters in names so, and no others.
fn plain(s: &str) -> String {
    s.replace("%22", "\"").replace("%0D", "\r").replace("%0A", "\n")
}
fn file_name(head: &str) -> Option<String> {
    let utf8 = param(head, "filename*").and_then(|f| {
        let (kind, name) = f.split_once('\'')?;
        String::from_utf8(unescape(name.split_once('\'')?.1)).ok().filter(|_| kind.eq_ignore_ascii_case("utf-8"))
    });
    utf8.or_else(|| param(head, "filename").map(|f| plain(&f)))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Gives at most so many bytes at a time.
    struct Drip<'a>(&'a [u8], usize);
    impl Read for Drip<'_> {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(self.0.len()).min(b.len());
            b[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    type Found = Vec<(String, Option<String>, Vec<u8>)>;
    /// All parts of a body, the file with a buffer of `most` bytes.
    fn read(body: &[u8], step: usize, most: usize) -> Result<Found, No> {
        let (mut p, mut from, mut o) = (Parts::new("multipart/form-data; boundary=\"xY\"")?, Drip(body, step), vec![]);
        p.short(&mut from)?;
        while let Some(h) = p.next(&mut from)? {
            let (mut all, mut b) = (vec![], vec![0; most]);
            loop {
                let n = p.content(&mut from, &mut b)?;
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&b[..n]);
            }
            o.push((h.name, h.file, all));
        }
        Ok(o)
    }
    #[test]
    fn cuts_anywhere() {
        // content that nearly has the mark in it
        let near = b"\r\n--x\r\n--xy\r\r\n--\r\n-\r\n\r\n--x";
        let body = [
            b"--xY\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n\r\n--xY \t\r\ncontent-disposition:form-data;name=file; filename=\"C:\\d\\e \\\"1%22.txt\"\r\nContent-Type: a/b\r\n\r\n",
            &near[..],
            b"\r\n--xY--\r\n",
        ]
        .concat();
        let right: Found = vec![("a".into(), None, vec![]), ("file".into(), Some("C:\\d\\e \"1\".txt".into()), near.to_vec())];
        for step in (1..40).chain([body.len()]) {
            for most in [1, 7, 1000] {
                assert_eq!(read(&body, step, most).unwrap(), right, "{step} {most}");
            }
        }
        // whatever is missing at the end is noticed, up to the last dash
        for n in 0..body.len() - 2 {
            assert!(read(&body[..n], 9, 100).is_err(), "{n}");
        }
    }
    #[test]
    fn wrong() {
        let code = |body: &str| read(body.as_bytes(), 1000, 1000).unwrap_err().code;
        let head = "Content-Disposition: form-data; name=a\r\n\r\n";
        assert_eq!(code(&format!("--xYz\r\n{head}\r\n--xY--")), "MalformedPOSTRequest");
        assert_eq!(code("--xY\r\n\r\n\r\n--xY--"), "MalformedPOSTRequest");
        assert_eq!(code("--xY\r\nContent-Disposition: attachment; name=a\r\n\r\n\r\n--xY--"), "MalformedPOSTRequest");
        assert_eq!(code("--xY\r\nContent-Disposition: form-data\r\n\r\n\r\n--xY--"), "MalformedPOSTRequest");
        assert_eq!(code(&format!("--xY\r\nContent-Transfer-Encoding: base64\r\n{head}\r\n--xY--")), "MalformedPOSTRequest");
        assert_eq!(code(&format!("--xY\r\n{}", "a: b\r\n".repeat(MOST / 5))), "MaxPostPreDataLengthExceeded");
        assert_eq!(code(&format!("--xY\r\n{}", "a".repeat(MOST * 2))), "MaxPostPreDataLengthExceeded");
        assert_eq!(code(&"x".repeat(MOST + 100)), "MaxPostPreDataLengthExceeded");
        for kind in ["multipart/form-data", "multipart/form-data; boundary=", "multipart/form-data; boundary=\"a", "multipart/form-data; boundary=ü"] {
            assert!(Parts::new(kind).is_err(), "{kind}");
        }
        assert!(Parts::new(&format!("multipart/form-data; boundary={}", "a".repeat(71))).is_err());
    }
    #[test]
    fn names_of_files() {
        let name = |s: &str| file_name(&format!("form-data; name=file; {s}"));
        assert_eq!(name("filename=\"a;b=c.txt\"").unwrap(), "a;b=c.txt");
        assert_eq!(name("filename=\"x\"; filename*=UTF-8''%C3%BC%20.txt").unwrap(), "ü .txt");
        assert_eq!(name("filename=\"\"").unwrap(), "");
        assert_eq!(name("filename = a.b ; x=y").unwrap(), "a.b");
        assert_eq!(name("x=y"), None);
    }
}
