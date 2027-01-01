//! A question in SQL about one file, as programs ask it over S3 (s3/select.rs). Here it is for a person who looks: the first rows, within
//! some seconds.
use crate::base::err::*;
use crate::doors::files::sql::{Csv, Gunzip, Head, Input, Output, Place, Run};
use crate::doors::files::{Card, Files};
use crate::types::bson::*;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const ROWS: u64 = 200;
const BYTES: usize = 1 << 20;
const TIME: Duration = Duration::from_secs(20);

/// Counts the bytes that are read of the file.
struct Counted(Box<dyn Read + Send>, Arc<AtomicU64>);
impl Read for Counted {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.read(b).inspect(|n| _ = self.1.fetch_add(*n as u64, Relaxed))
    }
}
/// `body.format`: "csv", "lines" or "document". With CSV `head` says whether the first line has the names, and `by` what is between fields.
pub(super) fn query(files: &mut Files, card: &Card, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let input = match opt_str(body, "format") {
        Some("csv") => {
            let by = opt_str(body, "by").unwrap_or(",").as_bytes().to_vec();
            if by.len() != 1 || matches!(by[0], b'"' | b'\n' | b'\r') {
                return bad("What stands between the fields has to be one sign, and no quote.");
            }
            // (people have files with line ends within quotes, and see no ranges here for which that matters)
            Input::Csv(Csv { field: by, head: if opt_bool(body, "head", true) { Head::Use } else { Head::None }, wide: true, ..Csv::default() })
        }
        Some(f @ ("lines" | "document")) => Input::Json { lines: f == "lines" },
        _ => return bad("The file is read as CSV or as JSON."),
    };
    let Some(place) = Place::take(by) else { return bad("The server answers as many questions about files as it can at a time. Try again in a moment.") };
    let Some(mut content) = files.read(card, 0, card.size) else { return bad("This file is not there any more.") };
    let mut first = vec![];
    let unreadable = |_| fault(BAD_VALUE, "The content of this file can't be read.");
    content.by_ref().take(2).read_to_end(&mut first).map_err(unreadable)?;
    let packed = first == [0x1f, 0x8b];
    let read = Arc::new(AtomicU64::new(0));
    let whole: Box<dyn Read + Send> = Box::new(Counted(Box::new(io::Cursor::new(first).chain(content)), read.clone()));
    let content = if packed { Box::new(Gunzip::new(whole)) } else { whole };
    let wrong = |b: crate::doors::files::sql::Bad| fault(BAD_VALUE, b.why);
    let start = Instant::now();
    let mut run = Run::new(opt_str(body, "sql").unwrap_or(""), input, Output::Json { line: "\n".into() }, None, content, None, place, TIME + Duration::from_secs(1)).map_err(wrong)?;
    let mut out = vec![];
    // (one row more than is shown, which tells whether there are more)
    while !run.is_over() && run.given() <= ROWS && out.len() < BYTES && start.elapsed() < TIME {
        let enough = out.len() + 1;
        run.go_on(&mut out, enough, start + TIME).map_err(wrong)?;
    }
    let text = String::from_utf8_lossy(&out);
    let all: Vec<&str> = text.lines().take(ROWS as usize).collect();
    let more = run.given() > all.len() as u64;
    o.raw(ARRAY, b"rows", &V::array(all.iter().map(|r| V::str(r))).b);
    o.bool("more", more || !run.is_over());
    o.bool("late", !run.is_over() && start.elapsed() >= TIME);
    o.i64("read", read.load(Relaxed) as i64);
    o.i64("size", card.size as i64);
    Ok(())
}
