//! JSON files on their way through a query. Only one record is in memory at a time: what a path passes over is read and forgotten, so a file
//! with one large list in it takes no more room than one with many lines.
use super::feed::{Feed, text};
use super::parse::Step;
use super::value::Val;
use super::{Bad, Done, MOST_RECORD, bad};
use std::borrow::Cow;

const DEEPEST: usize = 200;

fn wrong<T>(why: &str) -> Done<T> {
    bad("JSONParsingError", format!("The file is not right as JSON: {why}."))
}
/// Inside of what the way to the next record leads.
enum In {
    /// A list, at this entry. The step may want only one of them.
    List {
        step: usize,
        n: usize,
        found: bool,
    },
    Object {
        step: usize,
        n: usize,
        found: bool,
    },
}
pub struct Walk {
    path: Vec<Step>,
    stack: Vec<In>,
    /// The record that was given out last, which goes when the next is asked for.
    used: usize,
}
pub enum Got {
    /// So many bytes are a record.
    Value(usize),
    /// The path leads to nothing here.
    Missing,
    End,
}
impl Walk {
    pub fn new(path: Vec<Step>) -> Walk {
        Walk { path, stack: vec![], used: 0 }
    }
    /// Is the way at the beginning of a document?
    pub fn between(&self) -> bool {
        self.stack.is_empty()
    }
    fn space(from: &mut Feed) -> Done<Option<u8>> {
        loop {
            let n = from.rest().iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')).count();
            from.skip(n);
            if let Some(c) = from.rest().first() {
                return Ok(Some(*c));
            }
            if !from.more()? {
                return Ok(None);
            }
        }
    }
    /// Passes over what is given out already, and over the space before the next. None: the file ends there.
    pub fn ready(&mut self, from: &mut Feed) -> Done<bool> {
        from.skip(std::mem::take(&mut self.used));
        Ok(Self::space(from)?.is_some())
    }
    pub fn next(&mut self, from: &mut Feed) -> Done<Got> {
        from.skip(std::mem::take(&mut self.used));
        loop {
            let c = Self::space(from)?;
            let Some(c) = c else { return if self.stack.is_empty() { Ok(Got::End) } else { wrong("it ends too early") } };
            let got = match self.stack.last_mut() {
                None => self.enter(from, 0, c)?,
                Some(In::List { step, n, found }) => {
                    if c == b']' {
                        let nothing = !*found;
                        from.skip(1);
                        self.stack.pop();
                        if nothing {
                            return Ok(Got::Missing);
                        }
                        continue;
                    }
                    if *n > 0 {
                        if c != b',' {
                            return wrong("a comma is missing in a list");
                        }
                        from.skip(1);
                    }
                    let wanted = !matches!(self.path[*step], Step::Index(i) if i != *n);
                    *n += 1;
                    *found |= wanted;
                    let step = *step + 1;
                    let Some(c) = Self::space(from)? else { return wrong("it ends too early") };
                    if wanted {
                        self.enter(from, step, c)?
                    } else {
                        let n = Self::span(from, false)?;
                        from.skip(n);
                        None
                    }
                }
                Some(In::Object { step, n, found }) => {
                    if c == b'}' {
                        let nothing = !*found;
                        from.skip(1);
                        self.stack.pop();
                        if nothing {
                            return Ok(Got::Missing);
                        }
                        continue;
                    }
                    if *n > 0 {
                        if c != b',' {
                            return wrong("a comma is missing in an object");
                        }
                        from.skip(1);
                    }
                    *n += 1;
                    if Self::space(from)? != Some(b'"') {
                        return wrong("a name in an object has to stand in double quotes");
                    }
                    let k = Self::span(from, true)?;
                    let wanted = match &self.path[*step] {
                        Step::Key(name, just) => {
                            let Val::Str(k) = read(&from.rest()[..k])? else { return wrong("a name in an object is no text") };
                            !*found && (k == name.as_str() || !just && k.to_lowercase() == name.to_lowercase())
                        }
                        _ => true,
                    };
                    from.skip(k);
                    if Self::space(from)? != Some(b':') {
                        return wrong("a : is missing in an object");
                    }
                    from.skip(1);
                    *found |= wanted;
                    let step = *step + 1;
                    let Some(c) = Self::space(from)? else { return wrong("it ends too early") };
                    if wanted {
                        self.enter(from, step, c)?
                    } else {
                        let n = Self::span(from, false)?;
                        from.skip(n);
                        None
                    }
                }
            };
            if let Some(got) = got {
                return Ok(got);
            }
        }
    }
    /// Goes into the value that begins here, or gives it out if the path ends at it.
    fn enter(&mut self, from: &mut Feed, step: usize, c: u8) -> Done<Option<Got>> {
        let Some(s) = self.path.get(step) else {
            self.used = Self::span(from, true)?;
            if self.used > MOST_RECORD {
                return Self::large();
            }
            return Ok(Some(Got::Value(self.used)));
        };
        match (s, c) {
            (Step::Each | Step::Index(_), b'[') => self.stack.push(In::List { step, n: 0, found: false }),
            (Step::Key(..) | Step::Fields, b'{') => self.stack.push(In::Object { step, n: 0, found: false }),
            _ => {
                let n = Self::span(from, false)?;
                from.skip(n);
                return Ok(Some(Got::Missing));
            }
        }
        from.skip(1);
        Ok(None)
    }
    fn large<T>() -> Done<T> {
        bad("OverMaxRecordSize", "The file has a record of more than 1 MB. If it is one large list, name that in the query: FROM S3Object[*].list[*].")
    }
    /// How long the value is that begins here. `keep`: all of it is to be in memory. Otherwise what has been seen of it may be gone, and only
    /// the rest of it counts.
    fn span(from: &mut Feed, keep: bool) -> Done<usize> {
        let (mut i, mut deep, mut quoted, mut plain) = (0, 0usize, false, false);
        loop {
            let b = from.rest();
            while i < b.len() {
                let c = b[i];
                if quoted {
                    match c {
                        b'\\' if i + 1 == b.len() => break,
                        b'\\' => i += 1,
                        b'"' => {
                            quoted = false;
                            if deep == 0 {
                                return Ok(i + 1);
                            }
                        }
                        _ => {}
                    }
                } else if plain {
                    if matches!(c, b',' | b']' | b'}' | b':' | b' ' | b'\t' | b'\n' | b'\r' | b'[' | b'{' | b'"') {
                        return Ok(i);
                    }
                } else {
                    match c {
                        b'"' => quoted = true,
                        b'[' | b'{' => deep += 1,
                        b']' | b'}' => {
                            if deep == 0 {
                                return wrong("a value is missing");
                            }
                            deep -= 1;
                            if deep == 0 {
                                return Ok(i + 1);
                            }
                        }
                        b',' | b':' if deep == 0 => return wrong("a value is missing"),
                        _ => plain = deep == 0,
                    }
                }
                i += 1;
            }
            if i > MOST_RECORD {
                if keep {
                    return Self::large();
                }
                from.skip(i);
                i = 0;
            }
            if !from.more()? {
                return if plain { Ok(i) } else { wrong("it ends too early") };
            }
        }
    }
}

// ---- one record ----

struct Reader<'a> {
    s: &'a str,
    i: usize,
}
/// Reads a value that these bytes are, no more and no less.
pub fn read(b: &[u8]) -> Done<Val<'_>> {
    let mut r = Reader { s: text(b)?, i: 0 };
    let v = r.value(0)?;
    r.space();
    if r.i < r.s.len() { wrong("something stands behind a value") } else { Ok(v) }
}
impl<'a> Reader<'a> {
    fn space(&mut self) -> Option<u8> {
        let b = self.s.as_bytes();
        while matches!(b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
        b.get(self.i).copied()
    }
    fn value(&mut self, deep: usize) -> Done<Val<'a>> {
        if deep > DEEPEST {
            return wrong("its lists and objects are too deep inside each other");
        }
        match self.space() {
            Some(b'"') => self.string().map(Val::Str),
            Some(b'[') => {
                self.i += 1;
                let mut all = vec![];
                if self.space() == Some(b']') {
                    self.i += 1;
                    return Ok(Val::List(all));
                }
                loop {
                    all.push(self.value(deep + 1)?);
                    match self.space() {
                        Some(b',') => self.i += 1,
                        Some(b']') => break,
                        _ => return wrong("a comma is missing in a list"),
                    }
                }
                self.i += 1;
                Ok(Val::List(all))
            }
            Some(b'{') => {
                self.i += 1;
                let mut all = vec![];
                if self.space() == Some(b'}') {
                    self.i += 1;
                    return Ok(Val::Obj(all));
                }
                loop {
                    if self.space() != Some(b'"') {
                        return wrong("a name in an object has to stand in double quotes");
                    }
                    let k = self.string()?;
                    if self.space() != Some(b':') {
                        return wrong("a : is missing in an object");
                    }
                    self.i += 1;
                    all.push((k, self.value(deep + 1)?));
                    match self.space() {
                        Some(b',') => self.i += 1,
                        Some(b'}') => break,
                        _ => return wrong("a comma is missing in an object"),
                    }
                }
                self.i += 1;
                Ok(Val::Obj(all))
            }
            _ => {
                let rest = &self.s[self.i..];
                let n = rest.bytes().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')).count();
                self.i += n;
                match &rest[..n] {
                    "true" => Ok(Val::Bool(true)),
                    "false" => Ok(Val::Bool(false)),
                    "null" => Ok(Val::Null),
                    w if is_number(w) => Ok(Val::Num(w)),
                    _ => wrong(&format!("\"{}\" is no value", rest.chars().take(20).collect::<String>().escape_debug())),
                }
            }
        }
    }
    /// The text that begins at this quote.
    fn string(&mut self) -> Done<Cow<'a, str>> {
        let from = self.i + 1;
        let end =
            |i: usize| self.s.as_bytes()[i..].iter().position(|c| matches!(c, b'"' | b'\\') || *c < 0x20).map(|n| i + n).ok_or_else(|| Bad::new("JSONParsingError", "The file is not right as JSON: a text has no end."));
        let mut i = end(from)?;
        if self.s.as_bytes()[i] == b'"' {
            self.i = i + 1;
            return Ok(self.s[from..i].into());
        }
        let mut o = self.s[from..i].to_string();
        loop {
            match self.s.as_bytes()[i] {
                b'"' => {
                    self.i = i + 1;
                    return Ok(o.into());
                }
                b'\\' => {}
                _ => return wrong("a text has a line break or another sign that has to be escaped"),
            }
            let hex = |i: usize| self.s.get(i..i + 4).filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|h| u32::from_str_radix(h, 16).ok());
            let c = self.s.as_bytes().get(i + 1).copied().unwrap_or(0);
            i += 2;
            o.push(match c {
                b'"' | b'\\' | b'/' => c as char,
                b'n' => '\n',
                b't' => '\t',
                b'r' => '\r',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'u' => {
                    let Some(a) = hex(i) else { return wrong("\\u needs four digits") };
                    i += 4;
                    let low = if (0xD800..0xDC00).contains(&a) && self.s[i..].starts_with("\\u") { hex(i + 2).filter(|b| (0xDC00..0xE000).contains(b)) } else { None };
                    i += if low.is_some() { 6 } else { 0 };
                    let code = low.map_or(a, |b| 0x10000 + ((a - 0xD800) << 10) + (b - 0xDC00));
                    char::from_u32(code).unwrap_or('\u{fffd}')
                }
                _ => return wrong("a \\ stands before a sign that it can't stand before"),
            });
            let next = end(i)?;
            o.push_str(&self.s[i..next]);
            i = next;
        }
    }
}
fn is_number(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    let run = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let n = run(s);
    if n == 0 || n > 1 && s.starts_with('0') {
        return false;
    }
    let mut s = &s[n..];
    if let Some(r) = s.strip_prefix('.') {
        let n = run(r);
        if n == 0 {
            return false;
        }
        s = &r[n..];
    }
    if let Some(r) = s.strip_prefix(['e', 'E']) {
        let r = r.strip_prefix(['+', '-']).unwrap_or(r);
        return !r.is_empty() && run(r) == r.len();
    }
    s.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn values() {
        let same = |s: &str| {
            let mut o = vec![];
            read(s.as_bytes()).unwrap().json(&mut o);
            String::from_utf8(o).unwrap()
        };
        for s in ["{\"a\":[1,-2.50,1e5,{}],\"b\":{\"c\":null,\"d\":true},\"e\":\"é\\n\\\"\\\\\"}", "[]", "12345678901234567890", "\"\\u0001\""] {
            assert_eq!(same(s), s);
        }
        assert_eq!(same(" [ \"\\ud83d\\ude00\\/\\ud83d\" , 0 ] "), "[\"😀/\u{fffd}\",0]");
        for s in ["", "[1,]", "[1 2]", "{\"a\"}", "{a:1}", "{\"a\":1,}", "01", "1.", "-", "+1", "nul", "\"a", "\"\\x\"", "\"\\u12\"", "\"\n\"", "1 2", "[", "NaN", "é"] {
            assert!(read(s.as_bytes()).is_err(), "{s}");
        }
        assert!(read(&b"[".repeat(5000)).is_err());
    }
}
