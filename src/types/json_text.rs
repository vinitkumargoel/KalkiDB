//! JSON as text: written for $toString, and read for $toObject and $toArray.
use crate::types::bson::*;
use crate::language::convert::{failed, put_text};
use crate::base::err::*;
use crate::types::show::put_int;
use crate::base::work;
use std::collections::HashMap;

// ---- writing ----

/// Writes an object or array. What JSON has no form for is written as a string.
pub fn write(e: &El, o: &mut Vec<u8>) -> Res<()> {
    let names = e.t == DOC;
    o.push(if names { b'{' } else { b'[' });
    for (i, x) in e.items().enumerate() {
        work::spend(1)?;
        work::room(o.len())?;
        if i > 0 {
            o.push(b',');
        }
        if names {
            // MongoDB leaves names as they are
            o.push(b'"');
            o.extend_from_slice(x.key);
            o.extend_from_slice(b"\":");
        }
        value(&x, o)?;
    }
    o.push(if names { b'}' } else { b']' });
    Ok(())
}
fn value(e: &El, o: &mut Vec<u8>) -> Res<()> {
    let plain = match e.t {
        DOUBLE => e.as_f64().is_finite(),
        DEC => matches!(e.as_dec(), crate::types::dec::Dec::Num { .. }),
        t => matches!(t, I32 | I64 | BOOL | ARRAY | DOC),
    };
    match e.t {
        NULL | UNDEF => o.extend_from_slice(b"null"),
        STR | SYMBOL => quote(e.str_bytes(), o),
        _ if plain => put_text(e, o)?,
        _ => {
            let mut s = Vec::new();
            put_text(e, &mut s)?;
            quote(&s, o);
        }
    }
    Ok(())
}
/// Writes text between quotes.
pub fn quote(s: &[u8], o: &mut Vec<u8>) {
    o.reserve(s.len() + 2);
    o.push(b'"');
    let mut from = 0;
    for (i, &c) in s.iter().enumerate() {
        let short = match c {
            b'"' | b'\\' => c,
            0x08 => b'b',
            0x0C => b'f',
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            0..0x20 | 0x7F => b'u',
            // the second byte of a control character after ASCII, which is also its number
            0x80..0xA0 if i > 0 && s[i - 1] == 0xC2 => b'u',
            _ => continue,
        };
        o.extend_from_slice(&s[from..i - (c >= 0x80) as usize]);
        from = i + 1;
        o.extend_from_slice(&[b'\\', short]);
        if short == b'u' {
            o.extend_from_slice(b"00");
            crate::types::convert_bin::put_hex(&[c], b"0123456789abcdef", o);
        }
    }
    o.extend_from_slice(&s[from..]);
    o.push(b'"');
}

// ---- reading ----

/// How deep MongoDB lets values be in each other here.
const DEPTH: usize = 200;
/// What is wrong, to stand after the general message.
type Read<T> = Result<T, &'static str>;
const WRONG: &str = "";

/// The value of a text, which must be of this type: an object or an array.
pub fn read(s: &[u8], to: u8) -> Res<V<'static>> {
    // MongoDB stops at a NUL as at the end
    read_most(&s[..nul(s).unwrap_or(s.len())], to, usize::MAX)
}
/// The same, but gives up once the value has more than `most` bytes.
pub fn read_most(s: &[u8], to: u8, most: usize) -> Res<V<'static>> {
    work::spend(s.len() / 16)?;
    let mut r = Reader { s: s.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(s), at: 0, o: Vec::with_capacity(s.len() + 16), most };
    match r.all() {
        Ok(t) if t == to => {
            work::room(r.o.len())?;
            Ok(V::own(t, r.o))
        }
        Ok(_) => failed(format!("Input doesn't match expected type '{}'", type_name(to))),
        Err(why) => failed(format!("Input doesn't represent valid JSON{why}")),
    }
}
struct Reader<'a> {
    s: &'a [u8],
    at: usize,
    o: Vec<u8>,
    most: usize,
}
impl Reader<'_> {
    fn all(&mut self) -> Read<u8> {
        if std::str::from_utf8(self.s).is_err() {
            return Err(WRONG);
        }
        let t = match self.next() {
            Some(b'{') => DOC,
            Some(b'[') => ARRAY,
            _ => return self.scalar(b"").and(Err(": Unexpected standalone value")),
        };
        self.list(t, 1)?;
        if self.next().is_some() { Err(WRONG) } else { Ok(t) }
    }
    /// The next character that is no space.
    fn next(&mut self) -> Option<u8> {
        self.at += self.s[self.at..].iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')).count();
        self.s.get(self.at).copied()
    }
    /// Goes past this character, if it is the next one.
    fn take(&mut self, c: u8) -> bool {
        let yes = self.next() == Some(c);
        self.at += yes as usize;
        yes
    }
    fn list(&mut self, t: u8, depth: usize) -> Read<()> {
        if depth > DEPTH {
            return Err(": Result exceeds maximum depth limit of 200 levels of nesting");
        }
        let end = if t == DOC { b'}' } else { b']' };
        self.at += 1;
        let start = self.o.begin();
        let (mut key, mut n, mut names) = (vec![], 0, vec![]);
        while !self.take(end) {
            if n > 0 && !self.take(b',') {
                return Err(WRONG);
            }
            if self.o.len() > self.most {
                return Err(": It is too large");
            }
            key.clear();
            if t == DOC {
                if self.next() != Some(b'"') {
                    return Err(WRONG);
                }
                self.string(&mut key)?;
                if key.contains(&0) {
                    return Err(": Illegal embedded null byte");
                }
                if !self.take(b':') {
                    return Err(WRONG);
                }
                names.push(hash_bytes(0, &key));
            } else {
                put_int(n, 10, &mut key);
            }
            n += 1;
            match self.next() {
                Some(c @ (b'{' | b'[')) => {
                    let t = if c == b'{' { DOC } else { ARRAY };
                    self.o.raw(t, &key, &[]);
                    self.list(t, depth + 1)?;
                }
                _ => self.scalar(&key)?,
            }
        }
        self.o.end(start);
        names.sort_unstable();
        if names.windows(2).any(|w| w[0] == w[1]) {
            let once = last_ones(&self.o[start..]);
            self.o.truncate(start);
            self.o.extend_from_slice(&once);
        }
        Ok(())
    }
    /// Writes a value that has no others in it.
    fn scalar(&mut self, key: &[u8]) -> Read<()> {
        let word = |s: &[u8]| self.s[self.at..].starts_with(s);
        let (t, v, n): (u8, &[u8], usize) = match self.s.get(self.at) {
            Some(b'"') => {
                let mut v = vec![0; 4];
                self.string(&mut v)?;
                v.push(0);
                let n = v.len() as u32 - 4;
                v[..4].copy_from_slice(&n.to_le_bytes());
                self.o.raw(STR, key, &v);
                return Ok(());
            }
            Some(b'n') if word(b"null") => (NULL, &[], 4),
            Some(b't') if word(b"true") => (BOOL, &[1], 4),
            Some(b'f') if word(b"false") => (BOOL, &[0], 5),
            _ => return self.number(key),
        };
        self.at += n;
        self.o.raw(t, key, v);
        Ok(())
    }
    fn number(&mut self, key: &[u8]) -> Read<()> {
        let s = &self.s[self.at..];
        let digits = |from: usize| s.get(from..).map_or(0, |s| s.iter().take_while(|c| c.is_ascii_digit()).count());
        let minus = s.starts_with(b"-") as usize;
        // nothing may follow a zero, so what does is not part of the number
        let whole = if s.get(minus) == Some(&b'0') { 1 } else { digits(minus) };
        if whole == 0 {
            return Err(WRONG);
        }
        let mut n = minus + whole;
        let mut int = true;
        if s.get(n) == Some(&b'.') {
            (int, n) = (false, n + 1 + digits(n + 1));
            if s[n - 1] == b'.' {
                return Err(WRONG);
            }
        }
        if matches!(s.get(n), Some(b'e' | b'E')) {
            let sign = matches!(s.get(n + 1), Some(b'+' | b'-')) as usize;
            let e = digits(n + 1 + sign);
            if e == 0 {
                return Err(WRONG);
            }
            (int, n) = (false, n + 1 + sign + e);
        }
        self.at += n;
        let text = std::str::from_utf8(&s[..n]).map_err(|_| WRONG)?;
        let v = match text.parse::<i64>() {
            Ok(i) if int => V::int(i),
            _ => V::f64(text.parse().ok().filter(|d: &f64| d.is_finite()).ok_or(WRONG)?),
        };
        self.o.raw(v.t, key, &v.b);
        Ok(())
    }
    /// Adds what stands between quotes.
    fn string(&mut self, o: &mut Vec<u8>) -> Read<()> {
        self.at += 1;
        loop {
            let s = &self.s[self.at..];
            let n = s.iter().position(|c| matches!(c, b'"' | b'\\' | 0..0x20)).ok_or(WRONG)?;
            o.extend_from_slice(&s[..n]);
            self.at += n + 2;
            let c = match (s[n], s.get(n + 1)) {
                (b'"', _) => {
                    self.at -= 1;
                    return Ok(());
                }
                (b'\\', Some(c)) => *c,
                _ => return Err(WRONG),
            };
            o.push(match c {
                b'"' | b'\\' | b'/' => c,
                b'b' => 0x08,
                b'f' => 0x0C,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'u' => {
                    let mut u = self.hex()? as u32;
                    if (0xD800..0xDC00).contains(&u) && self.s[self.at..].starts_with(b"\\u") {
                        self.at += 2;
                        let low = (self.hex()? as u32).wrapping_sub(0xDC00);
                        u = if low < 0x400 { 0x10000 + ((u - 0xD800) << 10) + low } else { u };
                    }
                    // halves of a character that stand alone are none
                    o.extend_from_slice(char::from_u32(u).ok_or(WRONG)?.encode_utf8(&mut [0; 4]).as_bytes());
                    continue;
                }
                _ => return Err(WRONG),
            });
        }
    }
    fn hex(&mut self) -> Read<u16> {
        let mut b = [0; 2];
        let s = self.s.get(self.at..self.at + 4).ok_or(WRONG)?;
        crate::types::convert_bin::unhex(s, &mut b).map_err(|_| WRONG)?;
        self.at += 4;
        Ok(u16::from_be_bytes(b))
    }
}
/// The document with every name once: where it first was, with its last value.
fn last_ones(doc: &[u8]) -> Vec<u8> {
    let mut last: HashMap<&[u8], El> = iter(doc).map(|x| (x.key, x)).collect();
    let mut o = Vec::with_capacity(doc.len());
    let at = o.begin();
    iter(doc).filter_map(|x| last.remove(x.key)).for_each(|x| o.el(&x));
    o.end(at);
    o
}
