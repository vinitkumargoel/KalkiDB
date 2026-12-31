//! The bytes of a file on their way through a query, and how CSV files are taken apart into lines and fields.
use super::{Bad, Done, MOST_RECORD, bad};
use std::io::{ErrorKind, Read};
use std::time::Instant;

/// A file is read in parts of this size.
const PART: usize = 128 << 10;

/// What has come of a file and was not used yet.
pub struct Feed {
    from: Box<dyn Read + Send>,
    buf: Vec<u8>,
    /// Up to where it has been used.
    at: usize,
    /// Where the buffer begins in the file.
    base: u64,
    over: bool,
    /// Until when the whole query has to be done.
    until: Instant,
}
impl Feed {
    /// `base`: where in the file `from` begins.
    pub fn new(from: Box<dyn Read + Send>, base: u64, until: Instant) -> Feed {
        Feed { from, buf: vec![], at: 0, base, over: false, until }
    }
    pub fn rest(&self) -> &[u8] {
        &self.buf[self.at..]
    }
    pub fn skip(&mut self, n: usize) {
        self.at += n;
    }
    /// Where in the file the next byte stands.
    pub fn place(&self) -> u64 {
        self.base + self.at as u64
    }
    /// Reads more. False: there is no more.
    pub fn more(&mut self) -> Done<bool> {
        if self.over {
            return Ok(false);
        }
        self.buf.drain(..self.at);
        self.base += self.at as u64;
        self.at = 0;
        let was = self.buf.len();
        self.buf.resize(was + PART, 0);
        let n = loop {
            if Instant::now() > self.until {
                return bad("Busy", "The query took too long and was stopped. Look at less with a scan range, or at a smaller file.");
            }
            match self.from.read(&mut self.buf[was..]) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                r => break r,
            }
        };
        self.buf.truncate(was + *n.as_ref().unwrap_or(&0));
        let n = n.map_err(|e| {
            // (what unpacks the file says so with this kind)
            if e.kind() == ErrorKind::InvalidData {
                Bad::new("TruncatedInput", "The file is not packed with GZIP, or it is cut short or damaged.")
            } else {
                Bad::new("InternalError", "The content of this file can't be read on the server.")
            }
        })?;
        self.over = n == 0;
        Ok(n > 0)
    }
    /// Sees to it that so many bytes are there, if the file has them.
    pub fn want(&mut self, n: usize) -> Done<()> {
        while self.rest().len() < n && self.more()? {}
        Ok(())
    }
    /// Passes over all up to the end of this mark.
    pub fn pass(&mut self, mark: &[u8]) -> Done<()> {
        loop {
            if let Some(i) = find(self.rest(), mark) {
                self.skip(i + mark.len());
                return Ok(());
            }
            let n = self.rest().len();
            // (the beginning of the mark may have come already)
            self.skip(n.saturating_sub(mark.len() - 1));
            if !self.more()? {
                self.at = self.buf.len();
                return Ok(());
            }
        }
    }
    /// Passes over the mark that many editors of Windows put before text.
    pub fn bom(&mut self) -> Done<()> {
        self.want(3)?;
        if self.rest().starts_with(b"\xEF\xBB\xBF") {
            self.skip(3);
        }
        Ok(())
    }
}
fn find(b: &[u8], mark: &[u8]) -> Option<usize> {
    if let [one] = mark { b.iter().position(|c| c == one) } else { b.windows(mark.len()).position(|w| w == mark) }
}
pub fn text(b: &[u8]) -> Done<&str> {
    std::str::from_utf8(b).map_err(|_| Bad::new("InvalidTextEncoding", "The file has something that is no text in UTF-8."))
}

/// How a CSV file is written.
#[derive(Clone, Debug)]
pub struct Csv {
    /// Between lines, and between fields.
    pub line: Vec<u8>,
    pub field: Vec<u8>,
    pub quote: Option<u8>,
    /// What stands before a quote that is part of a field: another quote, mostly.
    pub escape: Option<u8>,
    /// A line that begins so is no record.
    pub comment: Option<u8>,
    pub head: Head,
    /// Lines may end within quotes.
    pub wide: bool,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Head {
    None,
    Use,
    Ignore,
}
impl Default for Csv {
    fn default() -> Csv {
        Csv { line: b"\n".into(), field: b",".into(), quote: Some(b'"'), escape: Some(b'"'), comment: None, head: Head::None, wide: false }
    }
}
/// A line of a CSV file: its fields one after the other, with a line break between them, and where each ends.
#[derive(Default)]
pub struct Line {
    text: Vec<u8>,
    ends: Vec<usize>,
}
impl Line {
    pub fn fields(&self) -> Done<Vec<&str>> {
        let t = text(&self.text)?;
        let mut from = 0;
        Ok(self
            .ends
            .iter()
            .map(|e| {
                let f = &t[from..*e];
                from = e + 1;
                f
            })
            .collect())
    }
    fn end(&mut self) {
        self.ends.push(self.text.len());
        self.text.push(b'\n');
    }
}
impl Csv {
    /// Reads the next line that has something in it. False: there is none.
    pub fn next(&self, from: &mut Feed, o: &mut Line) -> Done<bool> {
        loop {
            if from.rest().is_empty() && !from.more()? {
                return Ok(false);
            }
            if self.comment.is_some_and(|c| from.rest()[0] == c) {
                from.pass(&self.line)?;
                continue;
            }
            let n = loop {
                let n = self.line(from.rest(), from.over, o)?;
                if n.unwrap_or(from.rest().len()) > MOST_RECORD {
                    return bad("OverMaxRecordSize", "The file has a line of more than 1 MB. Is the sign between lines right?");
                }
                if let Some(n) = n {
                    break n;
                }
                from.more()?;
            };
            from.skip(n);
            if o.ends.len() > 1 || o.ends.first().is_some_and(|e| *e > 0) {
                return Ok(true);
            }
        }
    }
    /// Takes a line apart, and says how long it is with its end. None: more has to come. `over`: nothing comes any more.
    fn line(&self, b: &[u8], over: bool, o: &mut Line) -> Done<Option<usize>> {
        o.text.clear();
        o.ends.clear();
        // (files of Windows have two signs at the end of a line)
        let windows = self.line == b"\n";
        let (l0, f0) = (self.line[0], self.field[0]);
        // Is this mark here? None: only more bytes tell.
        let here = |i: usize, mark: &[u8]| {
            if b[i..].starts_with(mark) {
                Some(true)
            } else if !over && mark.starts_with(&b[i..]) {
                None
            } else {
                Some(false)
            }
        };
        let mut i = 0;
        loop {
            let (mut quoted, begin) = (0, o.text.len());
            if self.quote.is_some() && b.get(i).copied() == self.quote {
                let q = b[i];
                i += 1;
                loop {
                    let from = i;
                    while i < b.len() && b[i] != q && Some(b[i]) != self.escape && (self.wide || b[i] != l0) {
                        i += 1;
                    }
                    o.text.extend(&b[from..i]);
                    if i == b.len() {
                        return if over { bad("CSVParsingError", "The file ends within quotes.") } else { Ok(None) };
                    }
                    let c = b[i];
                    if c != q && Some(c) != self.escape {
                        match here(i, &self.line) {
                            None => return Ok(None),
                            Some(true) => return bad("CSVEscapingRecordDelimiter", "The file has a line that ends within quotes. AllowQuotedRecordDelimiter allows that."),
                            Some(false) => o.text.push(c),
                        }
                        i += 1;
                        continue;
                    }
                    if i + 1 == b.len() && !over {
                        return Ok(None);
                    }
                    match b.get(i + 1) {
                        Some(n) if Some(c) == self.escape && (*n == q || Some(*n) == self.escape) => {
                            o.text.push(*n);
                            i += 2;
                        }
                        _ if c == q => {
                            i += 1;
                            break;
                        }
                        // (an escape before something else is a sign like any other)
                        _ => {
                            o.text.push(c);
                            i += 1;
                        }
                    }
                }
                quoted = o.text.len();
            }
            loop {
                let from = i;
                while i < b.len() && b[i] != f0 && b[i] != l0 {
                    i += 1;
                }
                o.text.extend(&b[from..i]);
                let last = if i == b.len() {
                    if !over {
                        return Ok(None);
                    }
                    Some(i)
                } else {
                    match (here(i, &self.line), here(i, &self.field)) {
                        (Some(true), _) => Some(i + self.line.len()),
                        (None, _) | (_, None) => return Ok(None),
                        (_, Some(true)) => {
                            i += self.field.len();
                            o.end();
                            break;
                        }
                        _ => {
                            o.text.push(b[i]);
                            i += 1;
                            continue;
                        }
                    }
                };
                if let Some(n) = last {
                    if windows && o.text.len() > quoted.max(begin) && o.text.last() == Some(&b'\r') {
                        o.text.pop();
                    }
                    o.end();
                    return Ok(Some(n));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Gives a file in pieces of so many bytes.
    struct Drops(Vec<u8>, usize);
    impl Read for Drops {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(self.0.len()).min(b.len());
            b[..n].copy_from_slice(&self.0[..n]);
            self.0.drain(..n);
            Ok(n)
        }
    }
    fn all(c: &Csv, s: &str) -> Result<Vec<Vec<String>>, &'static str> {
        let one = |n: usize| {
            let mut f = Feed::new(Box::new(Drops(s.as_bytes().to_vec(), n)), 0, Instant::now() + std::time::Duration::from_secs(9));
            let (mut l, mut o) = (Line::default(), vec![]);
            while c.next(&mut f, &mut l).map_err(|e| e.code)? {
                o.push(l.fields().map_err(|e| e.code)?.iter().map(|f| f.to_string()).collect());
            }
            Ok(o)
        };
        let whole = one(1 << 20);
        // (however it comes, it is the same)
        assert!(s.len() > 1000 || (1..5).all(|n| one(n) == whole), "{s}");
        whole
    }
    #[test]
    fn lines() {
        let c = Csv::default();
        let is = |c: &Csv, s: &str, o: &[&[&str]]| assert_eq!(all(c, s).unwrap(), o, "{s}");
        is(&c, "a,b\n1,\"x, \"\"y\"\"\"\n\n,\n", &[&["a", "b"], &["1", "x, \"y\""], &["", ""]]);
        is(&c, "a,b\r\n\"c\",\"d\r\"\r\n\r\ne", &[&["a", "b"], &["c", "d\r"], &["e"]]);
        is(&c, "a\"b,\"c\"d\n", &[&["a\"b", "cd"]]);
        assert_eq!(all(&c, "\"a\nb\",1\n"), Err("CSVEscapingRecordDelimiter"));
        assert_eq!(all(&c, "\"a"), Err("CSVParsingError"));
        let wide = Csv { wide: true, comment: Some(b'#'), escape: Some(b'\\'), ..Csv::default() };
        is(&wide, "# no\n\"a\nb\",\"\\\"\\\\\\n\"\n#", &[&["a\nb", "\"\\\\n"]]);
        let odd = Csv { line: b"\r\n".into(), field: "é".into(), quote: None, escape: None, ..Csv::default() };
        is(&odd, "a\néè\r\"\r\n\r\nbé", &[&["a\n", "è\r\""], &["b", ""]]);
        assert_eq!(all(&c, &"x".repeat(MOST_RECORD + 200_000)), Err("OverMaxRecordSize"));
    }
}
