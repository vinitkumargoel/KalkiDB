//! Questions in SQL about one file, as S3 Select has them: CSV and JSON, also packed with gzip. The door for S3 (doors/s3/select.rs) and the
//! dashboard give what a query finds on, each in its own way.
//!
//! A file is read once from its beginning, and only one record of it is in memory at a time. What a query may take is limited: how long it
//! runs, how large a record is, and how many run at once, since each keeps a processor busy.
mod eval;
mod feed;
mod gunzip;
mod json;
mod parse;
mod time;
mod value;

pub use feed::{Csv, Head};
pub use gunzip::Gunzip;

use eval::{Adder, Clock, Eval, Row};
use feed::{Feed, Line};
use json::{Got, Walk};
use parse::Query;
use std::borrow::Cow;
use std::io::Read;
use crate::doors::web_server::lock;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use value::Val;

/// The largest record that is taken, as in S3, and the largest that is given out.
const MOST_RECORD: usize = 1 << 20;
const MOST_OUT: usize = 16 << 20;
/// So long a query may take, all in all.
pub const LONGEST: Duration = Duration::from_secs(30 * 60);

/// Why a query can't be done: one of S3's codes, and words for a person.
#[derive(Debug, PartialEq, Clone)]
pub struct Bad {
    pub code: &'static str,
    pub why: String,
}
impl Bad {
    fn new(code: &'static str, why: impl Into<String>) -> Bad {
        Bad { code, why: why.into() }
    }
}
type Done<T> = Result<T, Bad>;
fn bad<T>(code: &'static str, why: impl Into<String>) -> Done<T> {
    Err(Bad::new(code, why))
}

/// One of the places for queries.
pub struct Place(String);
/// Who has them.
static RUNNING: Mutex<Vec<String>> = Mutex::new(vec![]);
static MOST_RUNNING: LazyLock<usize> = LazyLock::new(|| std::thread::available_parallelism().map_or(4, |n| n.get()).max(2) * 2);
impl Place {
    /// None: too many queries run now, or too many of this key or user, who can have half of the places.
    pub fn take(who: &str) -> Option<Place> {
        let mut all = lock(&RUNNING);
        if all.len() >= *MOST_RUNNING || all.iter().filter(|w| *w == who).count() >= *MOST_RUNNING / 2 {
            return None;
        }
        all.push(who.into());
        Some(Place(who.into()))
    }
}
impl Drop for Place {
    fn drop(&mut self) {
        let mut all = lock(&RUNNING);
        if let Some(n) = all.iter().position(|w| *w == self.0) {
            all.swap_remove(n);
        }
    }
}

/// How the file is written.
#[derive(Clone, Debug)]
pub enum Input {
    Csv(Csv),
    /// `lines`: with a document on each line. They are read alike, but only of these a part can be looked at.
    Json {
        lines: bool,
    },
}
/// How the answer is.
#[derive(Clone, Debug)]
pub enum Output {
    /// Signs between lines and fields, for quotes and before those inside, and whether every field stands in quotes.
    Csv { line: String, field: String, quote: String, escape: String, always: bool },
    /// What follows each record.
    Json { line: String },
}
/// Which records of a file a query looks at: those that begin at these bytes, the last one included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub from: u64,
    pub to: u64,
}

enum Source {
    Csv(Csv, Line, Vec<String>),
    Json(Walk),
}
pub struct Run {
    query: Query,
    adders: Vec<Adder>,
    from: Feed,
    source: Source,
    output: Output,
    clock: Clock,
    /// Where the last record begins that counts.
    last: u64,
    given: u64,
    over: bool,
    _place: Place,
}
/// The byte from which a file has to be read for this range: a little before it, so that it shows whether a record begins just there.
pub fn start(input: &Input, range: Option<Range>) -> u64 {
    range.map_or(0, |r| r.from.saturating_sub(mark(input).len() as u64))
}
fn mark(input: &Input) -> &[u8] {
    match input {
        Input::Csv(c) => &c.line,
        Input::Json { .. } => b"\n",
    }
}
impl Run {
    /// `from`: the content of the file from `start` on. `head`: its beginning, if the range begins later and the names of the columns are in
    /// its first line.
    #[allow(clippy::too_many_arguments)]
    pub fn new(sql: &str, input: Input, output: Output, range: Option<Range>, from: Box<dyn Read + Send>, head: Option<Box<dyn Read + Send>>, place: Place, longest: Duration) -> Done<Run> {
        let mut query = parse::read(sql)?;
        let until = Instant::now() + longest;
        let mut from = Feed::new(from, start(&input, range), until);
        let later = range.is_some_and(|r| r.from > 0);
        if later {
            from.pass(mark(&input))?;
        } else {
            from.bom()?;
        }
        let source = match input {
            Input::Json { .. } => Source::Json(Walk::new(std::mem::take(&mut query.path))),
            Input::Csv(c) => {
                if !query.path.is_empty() {
                    return bad("InvalidKeyPath", "A path behind S3Object is for JSON files.");
                }
                let (mut line, mut names) = (Line::default(), vec![]);
                if c.head != Head::None {
                    let first = match (later, head) {
                        (true, Some(h)) => {
                            let mut h = Feed::new(h, 0, until);
                            h.bom()?;
                            c.next(&mut h, &mut line)?
                        }
                        (true, None) => false,
                        _ => c.next(&mut from, &mut line)?,
                    };
                    if first && c.head == Head::Use {
                        names = line.fields()?.iter().map(|f| f.to_string()).collect();
                    }
                }
                let all = query.filter.iter_mut().chain(query.items.iter_mut().flatten().map(|i| &mut i.what)).chain(query.sums.iter_mut().filter_map(|s| s.1.as_mut()));
                { all }.try_for_each(|e| eval::resolve(e, &names))?;
                Source::Csv(c, line, names)
            }
        };
        let adders = query.sums.iter().map(|s| Adder::new(s.0)).collect();
        Ok(Run { query, adders, from, source, output, clock: Clock::new(until), last: range.map_or(u64::MAX, |r| r.to), given: 0, over: false, _place: place })
    }
    pub fn is_over(&self) -> bool {
        self.over
    }
    /// How many records it has given out.
    pub fn given(&self) -> u64 {
        self.given
    }
    /// Looks at records until `o` has so many bytes, this moment comes, or there are no more.
    pub fn go_on(&mut self, o: &mut Vec<u8>, enough: usize, until: Instant) -> Result<(), Bad> {
        let mut n = 0u32;
        while !self.over && o.len() < enough {
            if self.query.limit.is_some_and(|l| self.given >= l) {
                self.over = true;
                break;
            }
            let at = o.len();
            self.clock.next();
            // (nothing of a record is given out if something is wrong in it)
            let more = self.step(o).inspect_err(|_| o.truncate(at))?;
            if !more {
                self.over = true;
                if !self.query.sums.is_empty() {
                    let sums = std::mem::take(&mut self.adders).into_iter().map(Adder::done).collect::<Done<Vec<_>>>()?;
                    let row = Row::Json(Val::Missing);
                    let e = Eval { row: &row, sums: &sums, clock: &self.clock };
                    write(&self.query, &e, &self.output, o)?;
                    self.given += 1;
                }
                break;
            }
            n += 1;
            if n.is_multiple_of(16) && Instant::now() >= until {
                self.clock.look()?;
                break;
            }
        }
        Ok(())
    }
    /// Looks at one record. False: there is none.
    fn step(&mut self, o: &mut Vec<u8>) -> Done<bool> {
        let (fields, row);
        match &mut self.source {
            Source::Csv(c, line, head) => {
                // (lines that are passed over in there begin before the one that is found)
                if self.from.rest().is_empty() {
                    self.from.more()?;
                }
                if self.from.place() > self.last || !c.next(&mut self.from, line)? {
                    return Ok(false);
                }
                fields = line.fields()?;
                row = Row::Csv(&fields, head);
            }
            Source::Json(w) => {
                if w.between() && (!w.ready(&mut self.from)? || self.from.place() > self.last) {
                    return Ok(false);
                }
                row = match w.next(&mut self.from)? {
                    Got::End => return Ok(false),
                    Got::Missing => Row::Json(Val::Missing),
                    Got::Value(n) => Row::Json(json::read(&self.from.rest()[..n])?),
                };
            }
        }
        let e = Eval { row: &row, sums: &[], clock: &self.clock };
        if let Some(f) = &self.query.filter
            && !e.holds(f)?
        {
            return Ok(true);
        }
        if !self.adders.is_empty() {
            for (a, (_, of)) in self.adders.iter_mut().zip(&self.query.sums) {
                a.add(of.as_ref().map(|x| e.of(x)).transpose()?)?;
            }
            return Ok(true);
        }
        write(&self.query, &e, &self.output, o)?;
        self.given += 1;
        Ok(true)
    }
}
/// Writes what a query wants of a record.
fn write(q: &Query, e: &Eval, output: &Output, o: &mut Vec<u8>) -> Done<()> {
    let at = o.len();
    let mut first = true;
    let mut one = |name: Cow<str>, v: &Val, o: &mut Vec<u8>| -> Done<()> {
        match output {
            Output::Json { .. } => {
                if matches!(v, Val::Missing) {
                    return Ok(());
                }
                if !std::mem::take(&mut first) {
                    o.push(b',');
                }
                value::quote(&name, o);
                o.push(b':');
                v.json(o);
            }
            Output::Csv { line, field, quote, escape, always } => {
                if !std::mem::take(&mut first) {
                    o.extend(field.as_bytes());
                }
                let t = v.text();
                let needs = *always || t.contains(['\n', '\r']) || [line, field, quote].iter().any(|s| !s.is_empty() && t.contains(s.as_str()));
                if needs && !quote.is_empty() {
                    o.extend(quote.as_bytes());
                    o.extend(t.replace(quote.as_str(), &format!("{escape}{quote}")).as_bytes());
                    o.extend(quote.as_bytes());
                } else {
                    o.extend(t.as_bytes());
                }
            }
        }
        if o.len() - at > MOST_OUT { bad("OverMaxRecordSize", "A record of the answer has more than 16 MB.") } else { Ok(()) }
    };
    let json = matches!(output, Output::Json { .. });
    if json {
        o.push(b'{');
    }
    match (&q.items, e.row) {
        (Some(all), _) => {
            for i in all {
                one((&*i.name).into(), &e.of(&i.what)?, o)?;
            }
        }
        (None, Row::Csv(fields, names)) => {
            for (i, f) in fields.iter().enumerate() {
                one(names.get(i).filter(|_| json).map_or_else(|| format!("_{}", i + 1).into(), |n| (&**n).into()), &Val::str(*f), o)?;
            }
        }
        (None, Row::Json(Val::Obj(all))) => {
            for (k, v) in all {
                one((&**k).into(), v, o)?;
            }
        }
        // (a record that is no object has no names in it)
        (None, Row::Json(Val::List(all))) if !json => {
            for v in all {
                one("".into(), v, o)?;
            }
        }
        (None, Row::Json(v)) => one(if q.alias == "S3Object" { "_1".into() } else { (&*q.alias).into() }, v, o)?,
    }
    if json {
        o.push(b'}');
    }
    let (Output::Json { line } | Output::Csv { line, .. }) = output;
    o.extend(line.as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests;
