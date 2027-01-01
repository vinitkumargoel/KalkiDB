//! POST /bucket/key?select&select-type=2: a question in SQL about one file (SelectObjectContent). doors/files/sql works it out; here is how
//! S3 writes the question, as XML, and the answer, as a stream of messages. Each says itself how long it is and has checksums, so that
//! records, counts and an error in the middle of it all can follow each other.
use super::no::{No, busy, no, no_bucket, not_here};
use super::sums::crc32;
use super::xml::{all, body, malformed, put, text};
use super::{Call, plain, versions};
use crate::doors::files::sql::{Bad, Csv, Gunzip, Head, Input, LONGEST, Output, Place, Range, Run, start};
use crate::doors::web_server::Answer;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// So much of the answer goes with one message.
const RECORDS: usize = 64 << 10;
/// Whoever waits hears so often that the server is still at it.
const QUIET: Duration = Duration::from_secs(1);
/// Before the answer begins: what goes wrong until then can still be told with a status.
const FIRST: Duration = Duration::from_millis(200);

impl From<Bad> for No {
    fn from(b: Bad) -> No {
        let status = match b.code {
            "InternalError" => "500 Internal Server Error",
            "Busy" => "503 Service Unavailable",
            _ => "400 Bad Request",
        };
        no(status, b.code, b.why)
    }
}
fn wrong(code: &'static str, why: &str) -> No {
    no("400 Bad Request", code, why)
}

// ---- the question ----

/// What stands in an element that may be left out or empty.
fn given(x: &str, name: &str) -> Result<Option<String>, No> {
    match all(x, name).first() {
        None => Ok(None),
        Some(_) => text(x, name).map(|t| Some(t).filter(|t| !t.is_empty())).ok_or_else(malformed),
    }
}
/// The only element with this name, if there is one.
fn one<'a>(x: &'a str, name: &str) -> Option<&'a str> {
    all(x, name).first().copied()
}
fn yes(x: &str, name: &str) -> Result<bool, No> {
    match given(x, name)?.as_deref().map(str::trim) {
        None => Ok(false),
        Some(t) if t.eq_ignore_ascii_case("false") => Ok(false),
        Some(t) if t.eq_ignore_ascii_case("true") => Ok(true),
        _ => Err(malformed()),
    }
}
fn sign(x: &str, name: &str, usual: Option<u8>) -> Result<Option<u8>, No> {
    match given(x, name)? {
        None => Ok(usual),
        Some(t) if t.len() == 1 => Ok(Some(t.as_bytes()[0])),
        Some(_) => Err(wrong("InvalidRequestParameter", &format!("{name} has to be one sign of ASCII."))),
    }
}
fn short(x: &str, name: &str, usual: &str) -> Result<String, No> {
    let t = given(x, name)?.unwrap_or(usual.into());
    if t.chars().count() > 2 { Err(wrong("InvalidRequestParameter", &format!("{name} can have two signs."))) } else { Ok(t) }
}
struct Question {
    sql: String,
    input: Input,
    packed: bool,
    output: Output,
    range: Option<(Option<u64>, Option<u64>)>,
    progress: bool,
}
impl Question {
    fn read(x: &str) -> Result<Question, No> {
        let x = one(x, "SelectObjectContentRequest").or(one(x, "SelectRequest")).ok_or_else(malformed)?;
        let sql = given(x, "Expression")?.ok_or_else(|| wrong("MissingRequiredParameter", "The request has no Expression."))?;
        match given(x, "ExpressionType")? {
            None => return Err(wrong("MissingRequiredParameter", "The request has no ExpressionType.")),
            Some(t) if t.trim().eq_ignore_ascii_case("SQL") => {}
            _ => return Err(wrong("InvalidExpressionType", "The ExpressionType has to be SQL.")),
        }
        let (Some(i), Some(o)) = (one(x, "InputSerialization"), one(x, "OutputSerialization")) else {
            return Err(wrong("MissingRequiredParameter", "The request has to say how the file is written (InputSerialization) and how the answer is to be (OutputSerialization)."));
        };
        let packed = match given(i, "CompressionType")?.as_deref().map(str::trim) {
            None | Some("NONE") => false,
            Some("GZIP") => true,
            Some("BZIP2") => return Err(not_here("queries on files that are packed with BZIP2. GZIP works")),
            _ => return Err(wrong("InvalidCompressionFormat", "The CompressionType is NONE or GZIP.")),
        };
        if one(i, "Parquet").is_some() {
            return Err(not_here("queries on Parquet files. CSV and JSON work"));
        }
        let input = match (one(i, "CSV"), one(i, "JSON")) {
            (Some(c), None) => {
                let usual = Csv::default();
                Input::Csv(Csv {
                    line: short(c, "RecordDelimiter", "\n")?.into(),
                    field: short(c, "FieldDelimiter", ",")?.into(),
                    quote: sign(c, "QuoteCharacter", usual.quote)?,
                    escape: sign(c, "QuoteEscapeCharacter", usual.escape)?,
                    comment: sign(c, "Comments", None)?,
                    head: match given(c, "FileHeaderInfo")?.as_deref().map(str::trim) {
                        None => Head::None,
                        Some(h) if h.eq_ignore_ascii_case("NONE") => Head::None,
                        Some(h) if h.eq_ignore_ascii_case("USE") => Head::Use,
                        Some(h) if h.eq_ignore_ascii_case("IGNORE") => Head::Ignore,
                        _ => return Err(wrong("InvalidFileHeaderInfo", "FileHeaderInfo is NONE, USE or IGNORE.")),
                    },
                    wide: yes(c, "AllowQuotedRecordDelimiter")?,
                })
            }
            (None, Some(j)) => match given(j, "Type")?.as_deref().map(str::trim) {
                Some(t) if t.eq_ignore_ascii_case("LINES") || t.eq_ignore_ascii_case("DOCUMENT") => Input::Json { lines: t.eq_ignore_ascii_case("LINES") },
                _ => return Err(wrong("InvalidJsonType", "The Type of JSON is DOCUMENT or LINES.")),
            },
            (Some(_), Some(_)) => return Err(wrong("ObjectSerializationConflict", "InputSerialization has one of CSV and JSON.")),
            _ => return Err(wrong("InvalidDataSource", "InputSerialization has to have CSV or JSON.")),
        };
        if let Input::Csv(c) = &input
            && (c.line == c.field || c.quote.is_some_and(|q| c.line.contains(&q) || c.field.contains(&q)))
        {
            return Err(wrong("InvalidRequestParameter", "The signs between lines, between fields and for quotes have to be different ones."));
        }
        let output = match (one(o, "CSV"), one(o, "JSON")) {
            (Some(c), None) => Output::Csv {
                line: short(c, "RecordDelimiter", "\n")?,
                field: short(c, "FieldDelimiter", ",")?,
                quote: short(c, "QuoteCharacter", "\"")?,
                escape: short(c, "QuoteEscapeCharacter", "\"")?,
                always: match given(c, "QuoteFields")?.as_deref().map(str::trim) {
                    None => false,
                    Some(q) if q.eq_ignore_ascii_case("ASNEEDED") => false,
                    Some(q) if q.eq_ignore_ascii_case("ALWAYS") => true,
                    _ => return Err(wrong("InvalidQuoteFields", "QuoteFields is ALWAYS or ASNEEDED.")),
                },
            },
            (None, Some(j)) => Output::Json { line: short(j, "RecordDelimiter", "\n")? },
            (Some(_), Some(_)) => return Err(wrong("ObjectSerializationConflict", "OutputSerialization has one of CSV and JSON.")),
            _ => return Err(wrong("MissingRequiredParameter", "OutputSerialization has to have CSV or JSON.")),
        };
        let range = match one(x, "ScanRange") {
            None => None,
            Some(r) => {
                let n = |name| given(r, name)?.map(|n| n.trim().parse::<u64>().map_err(|_| wrong("InvalidScanRange", "A scan range has whole numbers."))).transpose();
                let r = (n("Start")?, n("End")?);
                let fits = !packed && !matches!(&input, Input::Csv(c) if c.wide) && !matches!(input, Input::Json { lines: false });
                if !fits {
                    return Err(wrong("UnsupportedScanRangeInput", "A scan range is for files that are not packed, and of JSON files for those with a document on each line. Lines can't end within quotes then."));
                }
                Some(r)
            }
        };
        let progress = one(x, "RequestProgress").map_or(Ok(false), |p| yes(p, "Enabled"))?;
        Ok(Question { sql, input, packed, output, range: range.filter(|r| *r != (None, None)), progress })
    }
    /// The range in a file of this size.
    fn range_in(&self, size: u64) -> Result<Option<Range>, No> {
        let r = match self.range {
            None => return Ok(None),
            // (an end alone means so many bytes at the end)
            Some((None, Some(n))) => Range { from: size.saturating_sub(n), to: u64::MAX },
            Some((from, to)) => Range { from: from.unwrap_or(0), to: to.unwrap_or(u64::MAX) },
        };
        if r.from > r.to || r.from >= size.max(1) { Err(wrong("InvalidScanRange", "The file has no such bytes.")) } else { Ok(Some(r)) }
    }
}
/// Counts what is read of a file.
struct Counted(Box<dyn Read + Send>, Arc<AtomicU64>);
impl Read for Counted {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(b)?;
        self.1.fetch_add(n as u64, Relaxed);
        Ok(n)
    }
}

pub fn select(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    if c.q.get("select-type") != Some("2") {
        return Err(wrong("InvalidRequestParameter", "The query has to have select-type=2."));
    }
    if c.r.header("range").is_some() {
        return Err(wrong("UnsupportedRangeHeader", "A query has a ScanRange in its body, and no header Range."));
    }
    let q = Question::read(&body(c)?)?;
    let place = Place::take(&c.signed.key.behind()).ok_or_else(busy)?;
    let mut place = Some(place);
    for _ in 0..5 {
        let card = versions::find(&mut c.files, &c.bucket, &c.key, c.q.get("versionId"))?;
        let range = q.range_in(card.size)?;
        // (without its content if it has been replaced meanwhile: then there is a new card)
        let from = start(&q.input, range);
        let Some(content) = c.files.read(&card, from, card.size) else { continue };
        let head = match range.filter(|r| r.from > 0) {
            None => None,
            Some(_) => match c.files.read(&card, 0, card.size) {
                None => continue,
                h => h,
            },
        };
        let (scanned, unpacked) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let mut content: Box<dyn Read + Send> = Box::new(Counted(content, scanned.clone()));
        if q.packed {
            content = Box::new(Gunzip::new(content));
        }
        let content = Box::new(Counted(content, unpacked.clone()));
        let Some(place) = place.take() else { break };
        let run = Run::new(&q.sql, q.input, q.output, range, content, head, place, LONGEST)?;
        let mut m = Messages { run, scanned, unpacked, records: vec![], out: vec![], at: 0, returned: 0, progress: q.progress, told: Instant::now(), ends: false };
        // the first records, or what is wrong with them
        m.run.go_on(&mut m.records, RECORDS, Instant::now() + FIRST)?;
        c.v.stream_open(Box::new(m));
        return Ok(Answer { kind: "application/octet-stream", ..plain("200 OK", String::new()) });
    }
    Err(no("500 Internal Server Error", "InternalError", "The content of this file is not here."))
}

// ---- the answer ----

/// A message: how long it and its headers are, the headers, the content, and checksums (Amazon's event stream).
fn message(o: &mut Vec<u8>, headers: &[(&str, &str)], content: &[u8]) {
    let mut h = vec![];
    for (k, v) in headers {
        let v = &v.as_bytes()[..v.len().min(u16::MAX as usize)];
        h.push(k.len() as u8);
        h.extend(k.as_bytes());
        // (7: a text)
        h.push(7);
        h.extend((v.len() as u16).to_be_bytes());
        h.extend(v);
    }
    let at = o.len();
    o.extend((16 + h.len() as u32 + content.len() as u32).to_be_bytes());
    o.extend((h.len() as u32).to_be_bytes());
    let sum = crc32(0, &o[at..]);
    o.extend(sum.to_be_bytes());
    o.extend(h);
    o.extend(content);
    let sum = crc32(0, &o[at..]);
    o.extend(sum.to_be_bytes());
}
fn event(o: &mut Vec<u8>, name: &str, kind: Option<&str>, content: &[u8]) {
    let mut h = vec![(":message-type", "event"), (":event-type", name)];
    h.extend(kind.map(|k| (":content-type", k)));
    message(o, &h, content);
}
/// The answer to a question, worked out as fast as somebody reads it.
struct Messages {
    run: Run,
    scanned: Arc<AtomicU64>,
    unpacked: Arc<AtomicU64>,
    records: Vec<u8>,
    out: Vec<u8>,
    at: usize,
    returned: u64,
    progress: bool,
    told: Instant,
    ends: bool,
}
impl Messages {
    fn counts(&self, name: &str) -> String {
        let mut o = String::new();
        for (k, n) in [("BytesScanned", self.scanned.load(Relaxed)), ("BytesProcessed", self.unpacked.load(Relaxed)), ("BytesReturned", self.returned)] {
            put(&mut o, k, &n.to_string());
        }
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><{name}>{o}</{name}>")
    }
    fn give(&mut self) {
        for part in self.records.chunks(2 * RECORDS) {
            event(&mut self.out, "Records", Some("application/octet-stream"), part);
        }
        self.returned += self.records.len() as u64;
        self.records.clear();
    }
    /// Makes the next messages.
    fn more(&mut self) {
        self.out.clear();
        self.at = 0;
        let done = if self.records.is_empty() && !self.run.is_over() { self.run.go_on(&mut self.records, RECORDS, self.told + QUIET) } else { Ok(()) };
        self.give();
        if let Err(b) = done {
            // (the status has gone out long ago)
            message(&mut self.out, &[(":message-type", "error"), (":error-code", b.code), (":error-message", &b.why)], b"");
            self.ends = true;
            return;
        }
        if self.run.is_over() {
            // (once at least, however fast it was: some programs wait for it)
            if self.progress {
                let s = self.counts("Progress");
                event(&mut self.out, "Progress", Some("text/xml"), s.as_bytes());
            }
            let s = self.counts("Stats");
            event(&mut self.out, "Stats", Some("text/xml"), s.as_bytes());
            event(&mut self.out, "End", None, b"");
            self.ends = true;
        } else if self.told.elapsed() >= QUIET {
            self.told = Instant::now();
            if self.progress {
                let s = self.counts("Progress");
                event(&mut self.out, "Progress", Some("text/xml"), s.as_bytes());
            } else {
                event(&mut self.out, "Cont", None, b"");
            }
        }
    }
}
impl Read for Messages {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.at == self.out.len() {
            if self.ends {
                return Ok(0);
            }
            self.more();
        }
        let n = (&self.out[self.at..]).read(b)?;
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_message() {
        // the one of the manual that has no headers and no content
        let mut o = vec![];
        message(&mut o, &[], b"");
        assert_eq!(o, [0, 0, 0, 0x10, 0, 0, 0, 0, 5, 0xc2, 0x48, 0xeb, 0x7d, 0x98, 0xc8, 0xff]);
        o.clear();
        event(&mut o, "End", None, b"");
        assert_eq!((o.len(), &o[12..28]), (56, &b"\x0d:message-type\x07\x00"[..]));
    }
    #[test]
    fn questions() {
        let ask = |i: &str, more: &str| {
            Question::read(&format!(
                "<SelectObjectContentRequest xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Expression>SELECT * FROM S3Object WHERE _1 &lt; 3</Expression><ExpressionType>SQL</ExpressionType>\
                <InputSerialization>{i}</InputSerialization><OutputSerialization><JSON/></OutputSerialization>{more}</SelectObjectContentRequest>"
            ))
            .map_err(|n| n.code)
        };
        let q = ask("<CSV><FieldDelimiter>;</FieldDelimiter><RecordDelimiter>\n</RecordDelimiter><FileHeaderInfo>USE</FileHeaderInfo></CSV>", "<ScanRange><Start>5</Start><End>9</End></ScanRange>").unwrap();
        assert!(matches!(&q.input, Input::Csv(c) if c.field == b";" && c.line == b"\n" && c.head == Head::Use) && q.sql.ends_with("_1 < 3") && !q.packed);
        assert_eq!((q.range_in(100).unwrap(), q.range_in(5).map_err(|n| n.code)), (Some(Range { from: 5, to: 9 }), Err("InvalidScanRange")));
        let end = ask("<JSON><Type>LINES</Type></JSON>", "<ScanRange><End>9</End></ScanRange>").unwrap();
        assert_eq!(end.range_in(100).unwrap().map(|r| r.from), Some(91));
        for (i, more, why) in [
            ("", "", "InvalidDataSource"),
            ("<Parquet/>", "", "NotImplemented"),
            ("<CSV/><JSON/>", "", "ObjectSerializationConflict"),
            ("<JSON/>", "", "InvalidJsonType"),
            ("<CSV/><CompressionType>LZ4</CompressionType>", "", "InvalidCompressionFormat"),
            ("<CSV/><CompressionType>GZIP</CompressionType>", "<ScanRange><Start>1</Start></ScanRange>", "UnsupportedScanRangeInput"),
            ("<CSV><QuoteCharacter>,</QuoteCharacter></CSV>", "", "InvalidRequestParameter"),
        ] {
            assert_eq!(ask(i, more).err(), Some(why), "{i}");
        }
    }
}
