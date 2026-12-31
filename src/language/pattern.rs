//! Operators that look for text and patterns: $regexMatch, $regexFind, $regexFindAll, $split, $replaceOne, $replaceAll.
//! Also the operators on encrypted text, which run nowhere but in a client that encrypts.
use crate::types::build::EMPTY_ARRAY;
use crate::types::show::computed;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ctx, Ex};
use crate::language::ops::{Call, Op, Read, Wrong, fault, named};
use crate::regexes::{Regex, endless};
use crate::language::string::{add, count, width};
use crate::types::search::find;
use crate::base::work;
use std::rc::Rc;

pub const OPS: &[Op] = &[
    Op::own("$regexMatch", read_regex, |c, a| regex(c, a, V::bool(false), |r, s| Ok(V::bool(r.is_match(s))))),
    Op::own("$regexFind", read_regex, |c, a| regex(c, a, V::null(), find_one)),
    Op::own("$regexFindAll", read_regex, |c, a| regex(c, a, EMPTY_ARRAY, find_all)),
    Op::list("$split", 2, 2, split),
    Op::text("$replaceOne", Read::Own(read_replace), |f, c, o| replace(f, c, o, false)),
    Op::text("$replaceAll", Read::Own(read_replace), |f, c, o| replace(f, c, o, true)),
    Op::own("$encStrStartsWith", |o, e| read_secret(o, e, "prefix"), |_, _| secret(10111803, "StartsWith")),
    Op::own("$encStrEndsWith", |o, e| read_secret(o, e, "suffix"), |_, _| secret(10120900, "EndsWith")),
    Op::own("$encStrContains", |o, e| read_secret(o, e, "substring"), |_, _| secret(10208800, "Contains")),
    Op::own("$encStrNormalizedEq", |o, e| read_secret(o, e, "string"), |_, _| secret(10255705, "NormalizedEq")),
];

// ---- patterns ----

/// The text of a pattern and its options, checked. None: there is no pattern.
fn parts<'x>(op: &str, re: &El<'x>, opts: &El<'x>) -> Res<Option<(&'x [u8], &'x [u8])>> {
    if !re.is_nullish() && !matches!(re.t, STR | REGEX) {
        return err(51105, format!("{op} needs 'regex' to be of type string or regex"));
    }
    if !opts.is_nullish() && opts.t != STR {
        return err(51106, format!("{op} needs 'options' to be of type string"));
    }
    let given = if opts.t == STR { opts.str_bytes() } else { b"" };
    let (pat, flags) = match re.t {
        STR => (re.str_bytes(), given),
        REGEX => {
            let i = nul(re.v).unwrap_or(0);
            let own = &re.v[i + 1..re.v.len() - 1];
            if !own.is_empty() && opts.t == STR {
                return err(51107, format!("{op}: found regex option(s) specified in both 'regex' and 'option' fields"));
            }
            (&re.v[..i], if own.is_empty() { given } else { own })
        }
        _ => return Ok(None),
    };
    if pat.contains(&0) {
        return err(51109, format!("{op}: regular expression cannot contain an embedded null byte"));
    }
    if flags.contains(&0) {
        return err(51110, format!("{op}: regular expression options cannot contain an embedded null byte"));
    }
    if let Some(&c) = flags.iter().find(|c| !b"imsxu".contains(c)) {
        return err(51108, format!("{op} invalid flag in regex options: {}", c as char));
    }
    Ok(Some((pat, flags)))
}
fn compile(op: &str, pat: &[u8], flags: &[u8]) -> Res<Regex> {
    let wrong = |m: String| fault(51111, format!("Invalid Regex in {op}: {m}"));
    let pat = std::str::from_utf8(pat).map_err(|e| wrong(not_text(pat, &e)))?;
    Regex::new(pat, std::str::from_utf8(flags).unwrap_or("")).map_err(wrong)
}
/// What PCRE2 says of bytes that are not UTF-8.
fn not_text(s: &[u8], e: &std::str::Utf8Error) -> String {
    let at = e.valid_up_to();
    let why = match (e.error_len(), s[at]) {
        (None, b) if width(b) + at == s.len() + 1 => "1 byte missing at end".into(),
        (None, b) => format!("{} bytes missing at end", width(b) + at - s.len()),
        (_, 0x80..0xC0) => "isolated byte with 0x80 bit set".into(),
        (_, 0xFE..) => "illegal byte (0xfe or 0xff)".to_string(),
        (n, _) => format!("byte {} top bits not 0x80", n.unwrap_or(1) + 1),
    };
    format!("UTF-8 error: {why}")
}
/// The last few patterns that came from documents, so that equal ones are read once. Each thread has its own, as a `Regex` here is not shared.
fn compiled(op: &str, pat: &[u8], flags: &[u8]) -> Res<Rc<Regex>> {
    type Kept = (Vec<u8>, Vec<u8>, Rc<Regex>);
    thread_local!(static LAST: std::cell::RefCell<Vec<Kept>> = const { std::cell::RefCell::new(vec![]) });
    LAST.with_borrow_mut(|l| {
        if let Some(x) = l.iter().find(|x| x.0 == pat && x.1 == flags) {
            return Ok(x.2.clone());
        }
        let r = Rc::new(compile(op, pat, flags)?);
        if l.len() >= 8 {
            l.remove(0);
        }
        l.push((pat.into(), flags.into(), r.clone()));
        Ok(r)
    })
}
/// A text that a pattern is to be tried on.
fn text<'x>(op: &str, s: &'x [u8]) -> Res<&'x str> {
    std::str::from_utf8(s).or_else(|e| err(REGEX_LIMIT, format!("Error occurred while executing the regular expression in {op}. Result code: {}", not_text(s, &e))))
}

// ---- $regexMatch, $regexFind and $regexFindAll ----

/// The pattern of a call, made when it was read.
enum Made {
    Null,
    Ready(Regex),
    /// It depends on the document, or is wrong.
    Later,
}
/// A constant pattern is made at once, and what is wrong with it is an error even if it is never used. A constant text to
/// look in is checked only when the pipeline runs.
fn read_regex(op: &'static Op, e: &El) -> Res<Ex> {
    let mut c = named(op, e, &["input", "regex", "|", "options"], |op, w| match w {
        Wrong::Shape(e) => fault(51103, format!("{op} expects an object of named arguments but found: {}", type_name(e.t))),
        Wrong::Unknown(k) => fault(31024, format!("{op} found an unknown argument: {k}")),
        Wrong::Missing(k) => fault(if k == "input" { 31022 } else { 31023 }, format!("{op} requires '{k}' parameter")),
    })?;
    let made = match (c.constant(1), c.constant(2)) {
        (Some(re), Some(opts)) => match parts(op.name, &re, &opts).and_then(|p| p.map(|(p, f)| compile(op.name, p, f)).transpose()) {
            Ok(r) => r.map_or(Made::Null, Made::Ready),
            Err(e) => {
                expr::failed(e);
                Made::Later
            }
        },
        _ => Made::Later,
    };
    c = Call::with(op, c.args, made);
    Ok(expr::ignored(|| c.fold()))
}
fn regex<'a>(c: &Call, a: &mut [V<'a>], none: V<'a>, f: impl Fn(&Regex, &str) -> Res<V<'static>>) -> Res<V<'a>> {
    let op = c.name();
    let (re, opts) = (a[1].el(), a[2].el());
    let made;
    let r = match c.keep(|| Made::Later) {
        Made::Null => None,
        Made::Ready(r) => Some(r),
        Made::Later => match parts(op, &re, &opts)? {
            None => None,
            Some((p, f)) => {
                made = compiled(op, p, f)?;
                Some(&*made)
            }
        },
    };
    if a[0].is_nullish() {
        return Ok(none);
    }
    if a[0].t != STR {
        return err(51104, format!("{op} needs 'input' to be of type string"));
    }
    let Some(r) = r else { return Ok(none) };
    endless();
    let v = f(r, text(op, a[0].el().str_bytes())?)?;
    work::check()?;
    // a query takes this for no match
    if endless() {
        return err(REGEX_LIMIT, format!("Error occurred while executing the regular expression in {op}. Result code: nested recursion at the same subject position"));
    }
    Ok(v)
}
type Groups = Vec<Option<(usize, usize)>>;
fn put_text(o: &mut Vec<u8>, key: &[u8], s: &[u8]) {
    o.raw(STR, key, &(s.len() as u32 + 1).to_le_bytes());
    o.extend_from_slice(s);
    o.push(0);
}
/// Writes the fields of a match. `seen`: bytes before it whose characters are counted, and how many those are.
fn put_match(o: &mut Vec<u8>, s: &[u8], m: &Groups, seen: &mut (usize, usize)) {
    let (from, to) = m[0].unwrap_or_default();
    *seen = (from, seen.1 + count(&s[seen.0.min(from)..from]));
    put_text(o, b"match", &s[from..to]);
    o.i32("idx", seen.1 as i32);
    let at = o.begin_el(ARRAY, b"captures");
    for (i, g) in m[1..].iter().enumerate() {
        match g {
            Some((x, y)) => put_text(o, &idx(i), &s[*x..*y]),
            None => o.raw(NULL, &idx(i), &[]),
        }
    }
    o.end(at);
}
fn find_one(r: &Regex, s: &str) -> Res<V<'static>> {
    let mut m = vec![];
    if !r.search(s, 0, &mut m) {
        return Ok(V::null());
    }
    let mut o = Vec::with_capacity(96);
    let at = o.begin();
    put_match(&mut o, s.as_bytes(), &m, &mut (0, 0));
    o.end(at);
    Ok(V::own(DOC, o))
}
fn find_all(r: &Regex, s: &str) -> Res<V<'static>> {
    let mut o = vec![];
    let all = o.begin();
    let (mut n, mut seen) = (0, (0, 0));
    each(r, s, false, |m| {
        let at = o.begin_el(DOC, &idx(n));
        put_match(&mut o, s.as_bytes(), m, &mut seen);
        o.end(at);
        n += 1;
        work::large(o.len())?;
        Ok(true)
    })?;
    o.end(all);
    Ok(V::own(ARRAY, o))
}
/// Calls `f` with each match, one after the other, as long as it wants more. `last`: also look once more at the very end.
fn each(r: &Regex, s: &str, last: bool, mut f: impl FnMut(&Groups) -> Res<bool>) -> Res<()> {
    let (mut m, mut at) = (vec![], 0);
    while at <= s.len() && r.search(s, at, &mut m) {
        if !f(&m)? {
            break;
        }
        let (from, to) = m[0].unwrap_or_default();
        // after an empty match one character is passed over
        at = if to > from { to } else { to + s.as_bytes().get(to).map_or(1, |b| width(*b)) };
        if at == s.len() && !last {
            break;
        }
    }
    work::check()
}

// ---- $split ----

/// The pattern of $split or $replace: kept if it is constant.
fn pattern<'x>(c: &'x Call, i: usize, v: &El, made: &'x mut Option<Rc<Regex>>) -> Res<&'x Regex> {
    let op = c.name();
    if c.constant(i).is_some() {
        let r = c.keep(|| parts(op, v, &El::MISSING).and_then(|p| p.map_or_else(|| err(51105, "no pattern"), |(p, f)| compile(op, p, f))));
        return r.as_ref().map_err(Err::clone);
    }
    let (p, f) = parts(op, v, &El::MISSING)?.unwrap_or_default();
    Ok(&**made.insert(compiled(op, p, f)?))
}
fn split<'a>(c: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    if a.iter().any(V::is_nullish) {
        return Ok(V::null());
    }
    if a[0].t != STR {
        return err(40085, format!("$split requires an expression that evaluates to a string as a first argument, found: {}", type_name(a[0].t)));
    }
    let (e, by) = (a[0].el(), a[1].el());
    let s = e.str_bytes();
    let mut o = Vec::with_capacity(s.len() + s.len() / 2 + 64);
    let at = o.begin();
    let mut n = 0;
    let mut put = |o: &mut Vec<u8>, from: usize, to: usize| {
        let [a, b, c, d] = ((to - from) as u32 + 1).to_le_bytes();
        match n {
            0..10 => o.extend_from_slice(&[STR, b'0' + n as u8, 0, a, b, c, d]),
            _ => o.raw(STR, &idx(n), &[a, b, c, d]),
        }
        add(o, s, from, to);
        o.push(0);
        n += 1;
    };
    match by.t {
        STR => {
            let by = by.str_bytes();
            if by.is_empty() {
                return err(40087, "$split requires a non-empty separator");
            }
            let mut last = 0;
            while let Some(i) = find(&s[last..], by) {
                put(&mut o, last, last + i);
                last += i + by.len();
            }
            put(&mut o, last, s.len());
        }
        REGEX => {
            let mut made = None;
            let r = pattern(c, 1, &by, &mut made)?;
            let mut last = 0;
            each(r, text(c.name(), s)?, true, |m| {
                let (from, to) = m[0].unwrap_or_default();
                put(&mut o, last.min(from), from);
                // groups count as pieces too
                m[1..].iter().map(|g| g.unwrap_or((0, 0))).for_each(|(x, y)| put(&mut o, x, y));
                last = to;
                work::large(o.len())?;
                Ok(true)
            })?;
            put(&mut o, last, s.len());
        }
        t => return err(40086, format!("$split requires an expression that evaluates to a string or regular expression as a second argument, found: {}", type_name(t))),
    }
    o.end(at);
    work::spend(o.len() / 16)?;
    work::large(o.len())?;
    Ok(V::own(ARRAY, o))
}

// ---- $replaceOne and $replaceAll ----

fn read_replace(op: &'static Op, e: &El) -> Res<Ex> {
    let c = named(op, e, &["input", "find", "replacement"], |op, w| match w {
        Wrong::Shape(e) => fault(51751, format!("{op} requires an object as an argument, found: {}", type_name(e.t))),
        Wrong::Unknown(k) => fault(51750, format!("{op} found an unknown argument: {k}")),
        Wrong::Missing(k) => {
            let code = match k {
                "input" => 51749,
                "find" => 51748,
                _ => 51747,
            };
            fault(code, format!("{op} requires '{k}' to be specified"))
        }
    })?;
    Ok(expr::ignored(|| c.fold()))
}
fn replace<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>, all: bool) -> Res<bool> {
    let v = [f.args[0].eval(c)?, f.args[1].eval(c)?, f.args[2].eval(c)?];
    for (i, code, what) in [(0, 10503904, "'input' be a string"), (1, 10503903, "'find' be a string or regular expression"), (2, 10503902, "'replacement' be a string")] {
        if !v[i].is_nullish() && v[i].t != STR && !(i == 1 && v[i].t == REGEX) {
            return err(code, format!("{} requires that {what}, found: {}", f.name(), computed(&v[i].el())));
        }
    }
    if v.iter().any(V::is_nullish) {
        return Ok(false);
    }
    let (s, by, with) = (v[0].el(), v[1].el(), v[2].el());
    let (s, with) = (s.str_bytes(), with.str_bytes());
    work::spend(s.len() / 16 + 1)?;
    let (begin, mut last) = (o.len(), 0);
    let mut put = |from: usize, to: usize| {
        work::room(o.len() - begin + from - last + with.len())?;
        work::spend(with.len() / 16 + 1)?;
        add(o, s, last, from);
        match with {
            [b] => o.push(*b),
            _ => o.extend_from_slice(with),
        }
        last = to;
        Ok(all)
    };
    if by.t == REGEX {
        let mut made = None;
        let r = pattern(f, 1, &by, &mut made)?;
        each(r, text(f.name(), s)?, true, |m| {
            let (from, to) = m[0].unwrap_or_default();
            put(from, to)
        })?;
    } else {
        let by = by.str_bytes();
        let mut at = 0;
        while let Some(i) = s.get(at..).and_then(|t| find(t, by)) {
            let from = at + i;
            if !put(from, from + by.len())? {
                break;
            }
            // nothing is found before every byte
            at = from + by.len().max(1);
        }
    }
    work::room(o.len() - begin + s.len() - last)?;
    o.extend_from_slice(&s[last..]);
    Ok(true)
}

// ---- encrypted text ----

fn read_secret(op: &'static Op, e: &El, what: &'static str) -> Res<Ex> {
    let name = op.name;
    if !matches!(e.t, DOC | ARRAY) {
        return err(10065, format!("invalid parameter: expected an object ({name})"));
    }
    let mut args = [None, None];
    for x in e.items() {
        let k = crate::types::bson::key_str(x.key)?;
        if k == "input" {
            if x.t != STR {
                return err(TYPE, format!("BSON field '{name}.input' is the wrong type '{}', expected type 'string'", type_name(x.t)));
            }
            args[0] = Some(x);
        } else if k == what {
            args[1] = Some(x);
        } else {
            return err(IDL_UNKNOWN_FIELD, format!("BSON field '{name}.{k}' is an unknown field."));
        }
    }
    let need = |i: usize, k: &str| args[i].map_or_else(|| err(IDL_FAILED_TO_PARSE, format!("BSON field '{name}.{k}' is missing but a required field")), Ok);
    let (input, value) = (need(0, "input")?, need(1, what)?);
    let field = input.as_str().unwrap_or("").trim_start_matches('$');
    let input = expr::parse(&input)?;
    let value = expr::parse(&value)?;
    let Some(v) = value.constant() else { return err(10111801, "ExpressionEncTextSearch expects a constant literal.") };
    match v.t {
        STR => {}
        BIN if v.v[4] == 6 => return err(10112803, format!("Unexpected encrypted bindata type found on encrypted text search on field '{field}'.")),
        _ => return err(10111802, format!("Unexpected value type found on encrypted text search on field '{field}'.")),
    }
    Ok(Ex::Call(Box::new(Call::new(op, vec![input, value]))))
}
fn secret<'a>(code: i32, name: &str) -> Res<V<'a>> {
    err(code, format!("ExpressionEncStr{name} can't be evaluated without binary payload"))
}
