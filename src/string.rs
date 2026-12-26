//! Operators on text. MongoDB counts bytes in all of them, valid UTF-8 or not, except where a name says code points.
use crate::acc::{in_range, show};
use crate::bson::*;
use crate::date::{Local, civil};
use crate::date_format::{Format, WRITE, put_iso};
use crate::zone::Zone;
use crate::dec::Round;
use crate::err::*;
use crate::expr::{Ctx, Ex, general, to_string};
use crate::ops::{self, Call, MANY, Op, Read, Run, Wrong, fault, list, named};
use crate::work;
use std::borrow::Cow;

pub const OPS: &[Op] = &[
    Op::text("$concat", Read::Own(read_concat), concat),
    Op::text("$toLower", Read::List(1, 1), |f, c, o| cased(f, c, o, <[u8]>::make_ascii_lowercase)),
    Op::text("$toUpper", Read::List(1, 1), |f, c, o| cased(f, c, o, <[u8]>::make_ascii_uppercase)),
    Op::text("$substr", Read::Own(read_substr), substr_bytes),
    Op::text("$substrBytes", Read::List(3, 3), substr_bytes),
    Op::text("$substrCP", Read::List(3, 3), substr_cp),
    Op::list("$strLenCP", 1, 1, |c, a| Ok(V::i32(count(string(c, &a[0], 34471)?) as i32))),
    Op::list("$strLenBytes", 1, 1, |c, a| Ok(V::i32(string(c, &a[0], 34473)?.len() as i32))),
    Op::lazy("$indexOfCP", read_index, index_cp),
    Op::lazy("$indexOfBytes", read_index, index_bytes),
    Op::list("$strcasecmp", 2, 2, |_, a| {
        let (x, y) = (a[0].el(), a[1].el());
        let (x, y) = (as_text(&x)?, as_text(&y)?);
        let same = x.iter().zip(y.iter()).take_while(|(a, b)| a.eq_ignore_ascii_case(b)).count();
        let next = |s: &[u8]| s.get(same).map(u8::to_ascii_uppercase);
        Ok(V::i32(next(&x).cmp(&next(&y)) as i32))
    }),
    Op::text("$trim", Read::Own(read_trim), |f, c, o| trim(f, c, o, true, true)),
    Op::text("$ltrim", Read::Own(read_trim), |f, c, o| trim(f, c, o, true, false)),
    Op::text("$rtrim", Read::Own(read_trim), |f, c, o| trim(f, c, o, false, true)),
    Op::list("$binarySize", 1, 1, |_, a| match a[0].t {
        BIN => Ok(V::i32(rd32(&a[0].b) as i32)),
        STR => Ok(V::i32(a[0].b.len() as i32 - 5)),
        _ if a[0].is_nullish() => Ok(V::null()),
        t => err(51276, format!("$binarySize requires a string or BinData argument, found: {}", type_name(t))),
    }),
    Op::list("$bsonSize", 1, 1, |_, a| match a[0].t {
        DOC => Ok(V::i32(a[0].b.len() as i32)),
        _ if a[0].is_nullish() => Ok(V::null()),
        t => err(31393, format!("$bsonSize requires a document input, found: {}", type_name(t))),
    }),
];

// ---- bytes and characters ----

/// Appends s[from..to]. Most pieces of texts are short, and 16 bytes at a time are copied without a call.
#[inline]
pub fn add(o: &mut Vec<u8>, s: &[u8], from: usize, to: usize) {
    match s[from..].first_chunk::<16>() {
        Some(w) if to <= from + 16 => {
            let end = o.len() + to - from;
            o.extend_from_slice(w);
            o.truncate(end);
        }
        _ => o.extend_from_slice(&s[from..to]),
    }
}
/// Where `s` is first found in `t`. Looks for the byte of `s` that is likely the rarest, which skips most of the text at
/// once; where that one turns out to be common, the system's search does the rest without ever becoming slow.
pub fn find(t: &[u8], s: &[u8]) -> Option<usize> {
    let common = |b: u8| match b {
        b' ' | b'a' | b'e' | b'i' | b'n' | b'o' | b'r' | b's' | b't' => 3,
        b'j' | b'k' | b'q' | b'v' | b'w' | b'x' | b'y' | b'z' | b'A'..=b'Z' => 0,
        b'a'..=b'z' | b'0'..=b'9' | 128.. => 2,
        _ => 1,
    };
    let at = match s.len() {
        0 => return Some(0),
        1 => return memchr(s[0], t),
        n => (0..n.min(16)).min_by_key(|&i| common(s[i]))?,
    };
    let (mut i, mut wrong) = (at, 0);
    while let Some(n) = memchr(s[at], t.get(i..)?) {
        let begin = i + n - at;
        if t[begin..].starts_with(s) {
            return Some(begin);
        }
        i += n + 1;
        wrong += 1;
        if wrong * 32 > i {
            let rest = &t[begin + 1..];
            // SAFETY: the pointers and lengths describe rest and s.
            let r = unsafe { libc::memmem(rest.as_ptr().cast(), rest.len(), s.as_ptr().cast(), s.len()) };
            return (!r.is_null()).then(|| r as usize - t.as_ptr() as usize);
        }
    }
    None
}
#[inline]
fn inner(b: u8) -> bool {
    b & 0xC0 == 0x80
}
/// How many characters there are.
pub fn count(s: &[u8]) -> usize {
    // sums that fit a byte are what the compiler can do many of at once
    s.chunks(255).map(|c| c.iter().fold(0u8, |n, &b| n + !inner(b) as u8) as usize).sum()
}
/// Bytes of the character that begins with this one.
#[inline]
pub fn width(b: u8) -> usize {
    match b {
        0xF0.. => 4,
        0xE0.. => 3,
        0xC0.. => 2,
        _ => 1,
    }
}
/// The position `n` characters after `i`, or the end. Bytes that begin no character give the first error, or the second.
fn skip(s: &[u8], mut i: usize, mut n: usize, wrong: [i32; 2]) -> Res<usize> {
    while n > 0 && i < s.len() {
        let some = n.min(64).min(s.len() - i);
        if s[i..i + some].is_ascii() {
            i += some;
            n -= some;
            continue;
        }
        for _ in 0..some {
            match s.get(i) {
                None => return Ok(s.len()),
                Some(&b) if inner(b) => return err(wrong[0], "$substrCP: invalid UTF-8 string"),
                Some(0xF8..) => return err(wrong[1], "$substrCP: invalid UTF-8 string"),
                Some(&b) => i += width(b),
            }
        }
        n -= some;
    }
    Ok(i.min(s.len()))
}

// ---- arguments ----

fn string<'x>(c: &Call, v: &'x V, code: i32) -> Res<&'x [u8]> {
    if v.t == STR { Ok(v.el().str_bytes()) } else { err(code, format!("{} requires a string argument, found: {}", c.name(), type_name(v.t))) }
}
/// Any value that MongoDB takes for a text, as one. Nothing is the empty text.
fn as_text<'x>(e: &El<'x>) -> Res<Cow<'x, [u8]>> {
    Ok(Cow::Owned(match e.t {
        STR | SYMBOL | CODE => return Ok(Cow::Borrowed(e.str_bytes())),
        MISSING | NULL | UNDEF => return Ok(Cow::Borrowed(b"")),
        DOUBLE => general(e.as_f64(), 6).into_bytes(),
        I32 | I64 | DEC => to_string(e).unwrap_or_default().into_bytes(),
        DATE => {
            let mut o = vec![];
            put_iso(e.millis(), &mut o).map_err(|e| e.inside("failed while coercing date to string"))?;
            o
        }
        TS => {
            let t = rd64(e.v);
            let at = Local::new((t >> 32) as i64 * 1000, &Zone::Utc);
            let mut o = vec![];
            Format::parse(&format!("%b {:2} %H:%M:%S:{}", civil(at.day).2, t as u32), WRITE)?.write(&at, &mut o)?;
            o
        }
        t => return err(16007, format!("can't convert from BSON type {} to String", type_name(t))),
    }))
}
/// A number without its fraction.
fn long(e: &El) -> Res<i64> {
    in_range(e)?;
    Ok(match e.t {
        DEC => e.as_dec().round(0, Round::Even).to_i64().map_or(i64::MAX, |x| x.0),
        DOUBLE => e.as_f64() as i64,
        _ => e.as_i64().unwrap_or(0),
    })
}
/// A whole number of 32 bits.
fn int(e: &El) -> Option<i64> {
    e.as_i64().filter(|i| i32::try_from(*i).is_ok())
}

// ---- joining and changing case ----

/// $concat inside $concat is one long $concat, and neighbours that are constant are joined at once. That is how MongoDB
/// does it too, which shows in when it finds a constant that is no text.
fn read_concat(op: &'static Op, e: &El) -> Res<Ex> {
    let mut all = vec![];
    for x in list(op.name, e, 0, MANY)? {
        match x {
            Ex::Call(c) if c.name() == op.name => all.extend(c.args),
            x => all.push(x),
        }
    }
    let mut args: Vec<Ex> = vec![];
    let mut run = vec![];
    let join = |run: &mut Vec<Ex>, args: &mut Vec<Ex>| {
        if run.len() > 1 { args.push(Call::new(op, std::mem::take(run)).fold()) } else { args.append(run) }
    };
    for x in all {
        if x.constant().is_none() {
            join(&mut run, &mut args);
            args.push(x);
        } else {
            run.push(x);
        }
    }
    join(&mut run, &mut args);
    Ok(Call::new(op, args).fold())
}
fn concat<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>) -> Res<bool> {
    for x in &f.args {
        if let Ex::Call(f) = x
            && let Run::Text(w) = f.op.run
        {
            if !f.write(w, c, o)? {
                return Ok(false);
            }
        } else {
            let v = x.eval(c)?;
            if v.is_nullish() {
                return Ok(false);
            }
            if v.t != STR {
                return err(16702, format!("$concat only supports strings, not {}", type_name(v.t)));
            }
            work::spend(v.b.len() / 16 + 1)?;
            o.extend_from_slice(v.el().str_bytes());
        }
        work::room(o.len())?;
    }
    Ok(true)
}
fn cased<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>, change: fn(&mut [u8])) -> Res<bool> {
    let at = o.len();
    match &f.args[0] {
        Ex::Call(f) if let Run::Text(w) = f.op.run => {
            if !f.write(w, c, o)? {
                o.truncate(at);
            }
        }
        x => o.extend_from_slice(&as_text(&x.eval(c)?.el())?),
    }
    work::spend((o.len() - at) / 16 + 1)?;
    change(&mut o[at..]);
    Ok(true)
}

// ---- parts ----

/// $substr is another name for $substrBytes.
fn read_substr(op: &'static Op, e: &El) -> Res<Ex> {
    ops::find("$substrBytes").unwrap_or(op).parse(e)
}
/// Where the part begins and how long it is, if those are the same for all documents and nothing is wrong with them.
fn fixed(f: &Call) -> Option<(usize, usize)> {
    let n = |i| usize::try_from(int(&f.constant(i)?)?).ok();
    *f.keep(|| Some((n(1)?, n(2)?)))
}
fn substr_bytes<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>) -> Res<bool> {
    let v = f.args[0].eval(c)?;
    let e = v.el();
    let (s, (from, len)) = match fixed(f) {
        Some(b) => (as_text(&e)?, b),
        None => {
            let (from, len) = (f.args[1].eval(c)?, f.args[2].eval(c)?);
            (as_text(&e)?, byte_range(&from.el(), &len.el())?)
        }
    };
    let Some(&first) = s.get(from) else { return Ok(true) };
    if inner(first) {
        return err(28656, "$substrBytes:  Invalid range, starting index is a UTF-8 continuation byte.");
    }
    let end = from.saturating_add(len).min(s.len());
    if s.get(end).is_some_and(|&b| inner(b)) {
        return err(28657, "$substrBytes:  Invalid range, ending index is in the middle of a UTF-8 character.");
    }
    work::spend((end - from) / 16 + 1)?;
    add(o, &s, from, end);
    Ok(true)
}
/// A negative length means all of the rest.
fn byte_range(from: &El, len: &El) -> Res<(usize, usize)> {
    if !from.is_num() {
        return err(16034, format!("$substrBytes:  starting index must be a numeric type (is BSON type {})", type_name(from.t)));
    }
    if !len.is_num() {
        return err(16035, format!("$substrBytes:  length must be a numeric type (is BSON type {})", type_name(len.t)));
    }
    let from = long(from)?;
    if from < 0 {
        return err(50752, format!("$substrBytes:  starting index must be non-negative (got: {from})"));
    }
    Ok((from as usize, usize::try_from(long(len)?).unwrap_or(usize::MAX)))
}
fn substr_cp<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>) -> Res<bool> {
    let v = f.args[0].eval(c)?;
    let e = v.el();
    let (s, (from, len)) = match fixed(f) {
        Some(b) => (as_text(&e)?, b),
        None => {
            let (from, len) = (f.args[1].eval(c)?, f.args[2].eval(c)?);
            (as_text(&e)?, char_range(&from.el(), &len.el())?)
        }
    };
    let from = skip(&s, 0, from, [34456, 34457])?;
    let end = skip(&s, from, len, [34458, 34459])?;
    work::spend(end / 16 + 1)?;
    add(o, &s, from, end);
    Ok(true)
}
fn char_range(from: &El, len: &El) -> Res<(usize, usize)> {
    let whole = |e: &El, what: &str, code: i32| {
        if !e.is_num() {
            return err(code, format!("$substrCP: {what} must be a numeric type (is BSON type {})", type_name(e.t)));
        }
        int(e).map_or_else(|| err(code + 1, format!("$substrCP: {what} cannot be represented as a 32-bit integral value: {}", show(e))), Ok)
    };
    let from = whole(from, "starting index", 34450)?;
    let len = whole(len, "length", 34452)?;
    if len < 0 {
        return err(34454, "$substrCP: length must be a nonnegative integer.");
    }
    if from < 0 {
        return err(34455, "$substrCP: the starting index must be nonnegative integer.");
    }
    Ok((from as usize, len as usize))
}

// ---- looking for text ----

fn read_index(op: &'static Op, e: &El) -> Res<Ex> {
    Ok(Call::new(op, list(op.name, e, 2, 4)?).fold())
}
/// Gives `find` the text, what to look for in it, and from where to where. It gives the place, if there is one.
#[inline]
fn search<'a>(f: &'a Call, c: &Ctx<'a>, code: i32, find: impl FnOnce(&[u8], &[u8], usize, Option<usize>) -> Res<Option<usize>>) -> Res<V<'a>> {
    let s = f.args[0].eval(c)?;
    if s.t != STR {
        return if s.is_nullish() { Ok(V::null()) } else { no_text(f, code, "first", s.t) };
    }
    let what = f.args[1].eval(c)?;
    if what.t != STR {
        return no_text(f, code + 1, "second", what.t);
    }
    let from = if f.args.len() > 2 { place(f, 2, c, "starting")? } else { 0 };
    let to = if f.args.len() > 3 { Some(place(f, 3, c, "ending")?) } else { None };
    work::spend(s.b.len() / 16 + 1)?;
    Ok(V::i32(find(s.el().str_bytes(), what.el().str_bytes(), from, to)?.map_or(-1, |i| i as i32)))
}
#[cold]
fn no_text<T>(f: &Call, code: i32, what: &str, t: u8) -> Res<T> {
    err(code, format!("{} requires a string as the {what} argument, found: {}", f.name(), type_name(t)))
}
fn place<'a>(f: &'a Call, i: usize, c: &Ctx<'a>, what: &str) -> Res<usize> {
    let (v, op) = (f.args[i].eval(c)?, f.name());
    let e = v.el();
    // the missing space is MongoDB's
    let Some(n) = int(&e) else { return err(40096, format!("{op}requires an integral {what} index, found a value of type: {}, with value: {}", type_name(e.t), show(&e))) };
    usize::try_from(n).or_else(|_| err(40097, format!("{op} requires a nonnegative {what} index, found: {n}")))
}
fn index_bytes<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    search(f, c, 40091, |s, what, from, to| {
        let part = s.get(from..to.map_or(s.len(), |t| t.min(s.len())));
        Ok(part.and_then(|t| find(t, what)).map(|i| from + i))
    })
}
fn index_cp<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    search(f, c, 40093, |s, what, from, to| {
        if s.is_empty() && what.is_empty() && from == 0 {
            return Ok(Some(0));
        }
        let begin = skip(s, 0, from, [40095; 2]).map_err(|e| fault(e.code, "$indexOfCP found bad UTF-8 in the input"))?;
        // only where the text begins counts, not where it ends
        let hit = find(&s[begin..], what).filter(|i| begin + i < s.len()).map(|i| from + count(&s[begin..begin + i]));
        Ok(hit.filter(|i| to.is_none_or(|t| *i < t)))
    })
}

// ---- trimming ----

/// Characters to cut off.
struct Chars {
    ascii: u128,
    more: Vec<Box<[u8]>>,
}
impl Chars {
    fn new(s: &[u8]) -> Res<Chars> {
        let mut c = Chars { ascii: 0, more: vec![] };
        let mut i = 0;
        while let Some(&b) = s.get(i) {
            if inner(b) {
                return err(5156305, "Failed to parse \"chars\" argument to $trim/$ltrim/$rtrim: Detected invalid UTF-8. Got continuation byte when expecting the start of a new code point.");
            }
            let Some(one) = s.get(i..i + width(b)) else {
                return err(5156304, "Failed to parse \"chars\" argument to $trim/$ltrim/$rtrim: Detected invalid UTF-8. Missing expected continuation byte at end of string.");
            };
            if b < 128 { c.ascii |= 1 << b } else { c.more.push(one.into()) }
            i += one.len();
        }
        Ok(c)
    }
    fn space() -> &'static Chars {
        static SPACE: std::sync::OnceLock<Chars> = std::sync::OnceLock::new();
        const ALL: &str = "\0\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}";
        SPACE.get_or_init(|| Chars::new(ALL.as_bytes()).unwrap_or(Chars { ascii: 0, more: vec![] }))
    }
    fn has(&self, c: &[u8]) -> bool {
        match c {
            [b] if *b < 128 => self.ascii >> b & 1 == 1,
            c => self.more.iter().any(|m| **m == *c),
        }
    }
    fn cut<'x>(&self, mut s: &'x [u8], left: bool, right: bool) -> Res<&'x [u8]> {
        let size = s.len();
        while left && let Some(&b) = s.first() {
            let (c, rest) = s.split_at(width(b).min(s.len()));
            if !self.has(c) {
                break;
            }
            s = rest;
        }
        while right && !s.is_empty() {
            let at = (s.len().saturating_sub(4)..s.len()).rev().find(|&i| !inner(s[i])).unwrap_or(s.len() - 1);
            let (rest, c) = s.split_at(at);
            if !self.has(c) {
                break;
            }
            s = rest;
        }
        work::spend((size - s.len()) * (self.more.len() / 8 + 1) / 8 + 1)?;
        Ok(s)
    }
}
fn read_trim(op: &'static Op, e: &El) -> Res<Ex> {
    let c = named(op, e, &["input", "|", "chars"], |op, w| match w {
        Wrong::Shape(e) => fault(50696, format!("{op} only supports an object as an argument, found {}", type_name(e.t))),
        Wrong::Unknown(k) => fault(50694, format!("{op} found an unknown argument: {k}")),
        Wrong::Missing(_) => fault(50695, format!("{op} requires an 'input' field")),
    })?;
    Ok(c.fold())
}
fn trim<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>, left: bool, right: bool) -> Res<bool> {
    let wrong = |code: i32, what: &str, v: &V| err(code, format!("{} requires {what} to be a string, got {} (of type {}) instead.", f.name(), show(&v.el()), type_name(v.t)));
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(false);
    }
    if v.t != STR {
        return wrong(50699, "its input", &v);
    }
    let e = v.el();
    let mut own = None;
    let chars = if f.has(1) {
        let chars = f.args[1].eval(c)?;
        if chars.is_nullish() {
            return Ok(false);
        }
        if chars.t != STR {
            return wrong(50700, "'chars'", &chars);
        }
        const MOST: usize = 4096;
        if chars.el().str_bytes().len() > MOST {
            return err(12066800, format!("{} requires 'chars' to be not greater than {MOST} bytes, got {} bytes instead.", f.name(), chars.el().str_bytes().len()));
        }
        if f.constant(1).is_some() {
            f.keep(|| Chars::new(chars.el().str_bytes())).as_ref().map_err(Err::clone)?
        } else {
            own.insert(Chars::new(chars.el().str_bytes())?)
        }
    } else {
        Chars::space()
    };
    let s = chars.cut(e.str_bytes(), left, right)?;
    work::spend(s.len() / 16 + 1)?;
    o.extend_from_slice(s);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search() {
        let t = "the quick brown fox jumps over the lazy dog, aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab é日本";
        for i in 0..t.len() {
            for j in i + 1..=t.len() {
                let (Some(rest), Some(s)) = (t.get(i..), t.get(i..j)) else { continue };
                assert_eq!(super::find(t.as_bytes(), s.as_bytes()), t.find(s), "{s}");
                assert_eq!(super::find(rest.as_bytes(), b"zz"), None);
            }
        }
        assert_eq!(count(t.repeat(9).as_bytes()), t.chars().count() * 9);
        let s = "aé日😀".repeat(50);
        for n in 0..201 {
            assert_eq!(skip(s.as_bytes(), 0, n, [0; 2]).unwrap(), s.char_indices().nth(n).map_or(s.len(), |c| c.0));
        }
    }
}
