//! $serializeEJSON and $deserializeEJSON: values as extended JSON, where {$oid: ".."} stands for an ObjectId, and back.
use crate::base::base64::read_base64;
use crate::base::base64::put_base64;
use crate::language::acc::show;
use crate::types::bson::*;
use crate::language::convert::{failed, read_dec, read_f64};
use crate::types::convert_bin::{UUID, put_hex, put_uuid, read_uuid, unhex};
use crate::types::date::{DAY, days};
use crate::types::date_format::iso;
use crate::types::dec::Dec;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex};
use crate::language::ops::{Call, Op, Wrong, fault, named};
use crate::types::show::{dec_string, fmt_f64};
use crate::base::work;

pub const OPS: &[Op] = &[
    // these are never worked out in advance
    Op::lazy("$serializeEJSON", |o, e| read(o, e, &["input", "|", "relaxed", "onError"]), serialize),
    Op::lazy("$deserializeEJSON", |o, e| read(o, e, &["input", "|", "onError"]), deserialize),
];
fn read(op: &'static Op, e: &El, names: &[&'static str]) -> Res<Ex> {
    Ok(Ex::Call(Box::new(named(op, e, names, wrong)?)))
}
pub fn wrong(op: &'static str, w: Wrong) -> Err {
    fault(
        PARSE,
        match w {
            Wrong::Shape(e) => format!("{op} expects an object of named arguments but found: {}", type_name(e.t)),
            Wrong::Unknown(k) => format!("{op} found an unknown argument: {k}"),
            Wrong::Missing(k) => format!("Missing '{k}' parameter to {op}"),
        },
    )
}
fn serialize<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    let relaxed = if f.has(1) { f.args[1].eval(c)? } else { V::bool(true) };
    if relaxed.t != BOOL {
        return bad(format!("Unexpected value for relaxed: {}", show(&relaxed.el())));
    }
    finish(f, c, 2, v, |e, o| put(e, relaxed.el().truthy(), o))
}
fn deserialize<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    finish(f, c, 1, f.args[0].eval(c)?, take)
}
/// What `change` writes for the value, or the argument at `on_error` if it has no other form.
fn finish<'a>(f: &'a Call, c: &Ctx<'a>, on_error: usize, v: V<'a>, change: impl FnOnce(&El, &mut Vec<u8>) -> Res<()>) -> Res<V<'a>> {
    if v.is_nullish() {
        return Ok(V::null());
    }
    let mut o = Vec::with_capacity(v.b.len() + 64);
    match change(&v.el(), &mut o) {
        Err(e) if e.code == CONVERSION_FAILURE && f.has(on_error) => return f.args[on_error].eval(c),
        r => r?,
    }
    // its type and an empty name stand before the value
    let t = o[0];
    o.drain(..2);
    Ok(V::own(t, o))
}
/// A document from its text, for applications that have no BSON at hand.
pub fn read_document(text: &[u8]) -> Res<Vec<u8>> {
    work::begin(false, None, vec![]);
    let plain = crate::types::json_text::read(text, DOC)?;
    let mut o = Vec::with_capacity(plain.b.len());
    take(&plain.el(), &mut o)?;
    o.drain(..2);
    Ok(o)
}
/// The same for what a program sent over HTTP. It is less strict where languages write things in ways that MongoDB doesn't take, and refuses what
/// becomes too large before it is.
pub fn read_sent(text: &[u8]) -> Res<Vec<u8>> {
    struct Strict;
    impl Drop for Strict {
        fn drop(&mut self) {
            LOOSE.set(false);
        }
    }
    work::begin(false, None, vec![]);
    if text.contains(&0) {
        return failed("a NUL is no part of JSON");
    }
    let plain = crate::types::json_text::read_most(text, DOC, crate::types::bson::MAX_MSG)?;
    let _strict = Strict;
    LOOSE.set(true);
    let mut o = Vec::with_capacity(plain.b.len());
    take(&plain.el(), &mut o)?;
    o.drain(..2);
    Ok(o)
}
thread_local! {
    static LOOSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// A document as relaxed extended JSON.
pub fn write_document(d: &[u8], o: &mut Vec<u8>) -> Res<()> {
    write_text(d, false, o)
}
/// The same as canonical extended JSON, which says the type of every number.
pub fn write_canonical(d: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let mut b = vec![];
    let at = b.begin();
    for e in iter(d) {
        put(&e, false, &mut b)?;
    }
    b.end(at);
    crate::types::json_text::write(&El { t: DOC, key: b"", v: &b }, o)
}
/// The same for the reply of a command or of a batch: whole numbers that JavaScript would round, as the ids of cursors, are written as
/// {"$numberLong": ".."}, and 5.0 stays 5.0. Only "ok" of the replies themselves is 1 or 0, which languages with types can read as a whole number.
pub fn write_exact(d: &[u8], o: &mut Vec<u8>) -> Res<()> {
    write_text(d, true, o)
}
/// The same as plain JSON: ids, dates and other values that JSON has no type for become text, and nothing says what they were.
pub fn write_plain(d: &[u8], o: &mut Vec<u8>) -> Res<()> {
    fn plain(e: &El, o: &mut Vec<u8>) -> Res<()> {
        within(o)?;
        let key = std::str::from_utf8(e.key).unwrap_or("");
        match e.t {
            DOC | ARRAY => {
                let at = o.begin_el(e.t, e.key);
                for x in iter(e.v) {
                    plain(&x, o)?;
                }
                o.end(at);
            }
            OID => o.str(key, &ascii(|o| put_hex(e.v, b"0123456789abcdef", o))),
            DEC => o.str(key, &dec_string(e.v)),
            DOUBLE if !e.as_f64().is_finite() => o.str(key, &fmt_f64(e.as_f64())),
            DATE => match iso(e.millis(), "Z") {
                Some(s) => o.str(key, &s),
                None => o.i64(key, e.millis()),
            },
            BIN if e.v[4] != UUID || e.v.len() != 21 => o.str(key, &ascii(|o| put_base64(&e.v[5..], false, o))),
            BIN => o.str(key, &ascii(|o| e.v[5..].try_into().map(|u| put_uuid(u, o)).unwrap_or(()))),
            _ => return put(e, true, o),
        }
        Ok(())
    }
    work::begin(false, None, vec![]);
    let mut v = Vec::with_capacity(d.len() + d.len() / 2);
    plain(&El { t: DOC, key: b"", v: d }, &mut v)?;
    write_text(&v[2..], false, o)
}
fn write_text(d: &[u8], exact: bool, o: &mut Vec<u8>) -> Res<()> {
    // `at` is 0 for the reply, 1 for the list of a batch, 2 for a reply in it, and 3 for all else
    fn text(e: &El, exact: bool, at: u8, o: &mut Vec<u8>) -> Res<()> {
        let (a, z) = match e.t {
            DOC => (b'{', b'}'),
            ARRAY => (b'[', b']'),
            STR => {
                crate::types::json_text::quote(e.str_bytes(), o);
                return Ok(());
            }
            NULL => {
                o.extend_from_slice(b"null");
                return Ok(());
            }
            I64 if exact && e.as_i64().is_some_and(|n| n.unsigned_abs() >= 1 << 53) => {
                o.extend_from_slice(format!("{{\"$numberLong\":\"{}\"}}", e.whole()).as_bytes());
                return Ok(());
            }
            // 5.0 is no 5
            DOUBLE if exact => {
                let at = o.len();
                crate::language::convert::put_text(e, o)?;
                if o[at..].iter().all(|c| c.is_ascii_digit() || *c == b'-') {
                    o.extend_from_slice(b".0");
                }
                return Ok(());
            }
            _ => return crate::language::convert::put_text(e, o),
        };
        o.push(a);
        for (i, x) in iter(e.v).enumerate() {
            if i > 0 {
                o.push(b',');
            }
            if e.t == DOC {
                crate::types::json_text::quote(x.key, o);
                o.push(b':');
            }
            let inner = match (at, x.key) {
                (0 | 2, b"ok") if exact && x.t == DOUBLE => {
                    o.push(b'0' + x.truthy() as u8);
                    continue;
                }
                (0, b"results") if x.t == ARRAY => 1,
                (1, _) => 2,
                _ => 3,
            };
            text(&x, exact, inner, o)?;
        }
        o.push(z);
        Ok(())
    }
    work::begin(false, None, vec![]);
    let mut v = Vec::with_capacity(d.len() + d.len() / 2);
    put(&El { t: DOC, key: b"", v: d }, true, &mut v)?;
    text(&El { t: DOC, key: b"", v: &v[2..] }, exact, 0, o)
}
fn within(o: &[u8]) -> Res<()> {
    work::spend(1)?;
    work::room(o.len())
}

// ---- to extended JSON ----

/// The last date that relaxed JSON writes as text: the end of the year 3000.
const LAST_TEXT: i64 = 32_535_215_999_000;

/// Writes a value with its name.
fn put(e: &El, relaxed: bool, o: &mut Vec<u8>) -> Res<()> {
    within(o)?;
    let one = |name: &str, text: &str, o: &mut Vec<u8>| {
        let at = o.begin_el(DOC, e.key);
        o.str(name, text);
        o.end(at);
    };
    match e.t {
        DOC | ARRAY => {
            let at = o.begin_el(e.t, e.key);
            for x in iter(e.v) {
                put(&x, relaxed, o)?;
            }
            o.end(at);
        }
        I32 | I64 if relaxed => o.el(e),
        DOUBLE if relaxed && e.as_f64().is_finite() => o.el(e),
        I32 | I64 => one(if e.t == I32 { "$numberInt" } else { "$numberLong" }, &e.as_i64().unwrap_or(0).to_string(), o),
        DOUBLE => one("$numberDouble", &fmt_f64(e.as_f64()), o),
        DEC => one("$numberDecimal", &dec_string(e.v), o),
        SYMBOL => one("$symbol", &e.text(), o),
        OID => one("$oid", &ascii(|o| put_hex(e.v, b"0123456789abcdef", o)), o),
        BIN => match e.v[5..].try_into() {
            Ok(u) if e.v[4] == UUID => one("$uuid", &ascii(|o| put_uuid(u, o)), o),
            _ => {
                let (outer, inner) = (o.begin_el(DOC, e.key), o.begin_el(DOC, b"$binary"));
                o.str("base64", &ascii(|o| put_base64(&e.v[5..], false, o)));
                o.str("subType", &format!("{:x}", e.v[4]));
                o.end(inner);
                o.end(outer);
            }
        },
        DATE => match iso(e.millis(), "Z").filter(|_| relaxed && (0..LAST_TEXT).contains(&e.millis())) {
            Some(s) => one("$date", &s, o),
            None => {
                let (outer, inner) = (o.begin_el(DOC, e.key), o.begin_el(DOC, b"$date"));
                o.str("$numberLong", &e.millis().to_string());
                o.end(inner);
                o.end(outer);
            }
        },
        REGEX | TS | DBPTR | CODE | CODEWS | MINKEY | MAXKEY | UNDEF => {
            let at = o.begin_el(DOC, e.key);
            rare(e, o)?;
            o.end(at);
        }
        _ => o.el(e),
    }
    Ok(())
}
fn rare(e: &El, o: &mut Vec<u8>) -> Res<()> {
    match e.t {
        REGEX => {
            let i = nul(e.v).unwrap_or(0);
            let at = o.begin_el(DOC, b"$regularExpression");
            o.str("pattern", &String::from_utf8_lossy(&e.v[..i]));
            o.str("options", &String::from_utf8_lossy(&e.v[i + 1..e.v.len() - 1]));
            o.end(at);
        }
        TS => {
            let at = o.begin_el(DOC, b"$timestamp");
            o.i64("t", (rd64(e.v) >> 32) as i64);
            o.i64("i", rd64(e.v) as u32 as i64);
            o.end(at);
        }
        DBPTR => {
            let at = o.begin_el(DOC, b"$dbPointer");
            let n = e.v.len() - 12;
            o.str("$ref", &String::from_utf8_lossy(&e.v[4..n - 1]));
            o.str("$id", &ascii(|o| put_hex(&e.v[n..], b"0123456789abcdef", o)));
            o.end(at);
        }
        CODE => o.raw(STR, b"$code", e.v),
        CODEWS => {
            let n = 8 + rd32(&e.v[4..]) as usize;
            o.raw(STR, b"$code", &e.v[4..n]);
            // MongoDB forgets here that it should be relaxed
            put(&El { t: DOC, key: b"$scope", v: &e.v[n..] }, false, o)?;
        }
        UNDEF => o.bool("$undefined", true),
        _ => o.i32(if e.t == MINKEY { "$minKey" } else { "$maxKey" }, 1),
    }
    Ok(())
}
fn ascii(write: impl FnOnce(&mut Vec<u8>)) -> String {
    let mut o = Vec::new();
    write(&mut o);
    String::from_utf8(o).unwrap_or_default()
}

// ---- from extended JSON ----

/// Names that only stand for a value together with what is under them.
const NAMES: &[&str] = &[
    "$oid",
    "$symbol",
    "$numberInt",
    "$numberLong",
    "$numberDouble",
    "$numberDecimal",
    "$binary",
    "$uuid",
    "$code",
    "$scope",
    "$timestamp",
    "$regularExpression",
    "$dbPointer",
    "$date",
    "$ref",
    "$id",
    "$minKey",
    "$maxKey",
    "$undefined",
];
/// Writes the value that extended JSON stands for, with its name.
pub fn take(e: &El, o: &mut Vec<u8>) -> Res<()> {
    within(o)?;
    match e.t {
        NULL | BOOL | I32 | I64 | DOUBLE | STR => o.el(e),
        ARRAY => list(e, o)?,
        DOC => match iter(e.v).next() {
            Some(first) if first.key.starts_with(b"$") => {
                let (v, name, max) = match (first.key, iter(e.v).nth(1)) {
                    (b"$code", Some(scope)) if scope.key == b"$scope" => (Some(code_with_scope(&first, &scope)?), "$code", 2),
                    (b"$scope", Some(code)) if code.key == b"$code" => (Some(code_with_scope(&code, &first)?), "$code", 2),
                    (b"$code", None) => (Some(V::new(CODE, must("$code", &first, STR)?.v)), "$code", 1),
                    _ => (single(&first)?, std::str::from_utf8(first.key).unwrap_or(""), 1),
                };
                let Some(v) = v else { return list(e, o) };
                if iter(e.v).nth(max).is_some() {
                    return failed(format!("{name} object contains additional fields"));
                }
                o.raw(v.t, e.key, &v.b);
            }
            _ => list(e, o)?,
        },
        t => return failed(format!("Extended JSON cannot contain BSON-only types: {} is not available in JSON", type_name(t))),
    }
    Ok(())
}
fn list(e: &El, o: &mut Vec<u8>) -> Res<()> {
    let at = o.begin_el(e.t, e.key);
    // a reference to another document: {$ref, $id, $db}
    let link = LOOSE.get() && iter(e.v).next().is_some_and(|x| x.key == b"$ref");
    for x in iter(e.v) {
        if e.t == DOC && !(link && matches!(x.key, b"$ref" | b"$id")) && x.key.starts_with(b"$") && NAMES.iter().any(|n| n.as_bytes() == x.key) {
            return failed(format!("{} must be the first field in the object", String::from_utf8_lossy(x.key)));
        }
        take(&x, o)?;
    }
    o.end(at);
    Ok(())
}
fn must<'a>(name: &str, e: &El<'a>, t: u8) -> Res<El<'a>> {
    if e.t == t { Ok(*e) } else { failed(format!("{name} value must be of type {}", type_name(t))) }
}
fn must_text<'a>(name: &str, e: &El<'a>) -> Res<&'a [u8]> {
    Ok(must(name, e, STR)?.str_bytes())
}
/// Two fields of an object.
fn pair<'a>(name: &str, e: &El<'a>, fields: [&str; 2], ok: fn(u8) -> bool, types: &str) -> Res<[El<'a>; 2]> {
    let d = must(name, e, DOC)?;
    let mut o = [El::MISSING; 2];
    for (f, o) in fields.iter().zip(&mut o) {
        *o = get(d.v, f.as_bytes()).unwrap_or(El::MISSING);
        if !ok(o.t) {
            return failed(format!("{name}.{f} value must be of type {types}"));
        }
    }
    Ok(o)
}
/// Refuses an object with more than these two fields.
fn no_more(name: &str, e: &El, fields: [&str; 2]) -> Res<()> {
    if iter(e.v).nth(2).is_none() { Ok(()) } else { failed(format!("{name} object contains additional fields, expected {} and {} only", fields[0], fields[1])) }
}
fn code_with_scope(code: &El, scope: &El) -> Res<V<'static>> {
    let code = must("$code", code, STR)?;
    let mut s = Vec::new();
    take(scope, &mut s)?;
    if s[0] != DOC {
        return failed("$scope value must be of type object");
    }
    // the name of the scope and the NUL after it stand before its value
    let s = &s[scope.key.len() + 2..];
    let mut o = ((4 + code.v.len() + s.len()) as u32).to_le_bytes().to_vec();
    o.extend_from_slice(code.v);
    o.extend_from_slice(s);
    Ok(V::own(CODEWS, o))
}
/// The value that an object with this field as its first stands for, if it is one of those.
fn single(e: &El) -> Res<Option<V<'static>>> {
    let name = std::str::from_utf8(e.key).unwrap_or("");
    let text = || must_text(name, e);
    let need = |what: &str| failed(format!("{name} {what}"));
    const NUMBER: &str = "value must be a string specifying a number, NaN, Infinity or -Infinity";
    Ok(Some(match name {
        "$oid" => match object_id(name, text()?)? {
            Some(id) => V::new(OID, &id),
            None => return need("value must be a valid objectId"),
        },
        "$symbol" => V::new(SYMBOL, must(name, e, STR)?.v),
        "$numberInt" => match whole(text()?).and_then(|i| i32::try_from(i).ok()) {
            Some(i) => V::i32(i),
            None => return need("value must be a string specifying an integer"),
        },
        "$numberLong" => match whole(text()?) {
            Some(i) => V::i64(i),
            None => return need("value must be a string specifying an integer"),
        },
        "$numberDouble" => match (text()?, read_f64(text()?)) {
            (b"NaN" | b"Infinity" | b"-Infinity", Ok(d)) => V::f64(d),
            (_, Ok(d)) if d.is_finite() => V::f64(d),
            _ => return need(NUMBER),
        },
        "$numberDecimal" => match (text()?, read_dec(text()?)) {
            (b"NaN" | b"Infinity" | b"-Infinity", Ok(d)) => V::dec(d),
            (_, Ok(d @ Dec::Num { .. })) => V::dec(d),
            _ => return need(NUMBER),
        },
        "$uuid" => match read_uuid(text()?) {
            Some(u) => binary(UUID, &u),
            None => return need("value must be a valid UUID string"),
        },
        "$binary" => {
            let [data, sub] = pair(name, e, ["base64", "subType"], |t| t == STR, "string")?;
            no_more(name, e, ["base64", "subType"])?;
            let s = sub.as_str().filter(|s| (1..=2).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_hexdigit()));
            let Some(sub) = s.and_then(|s| u8::from_str_radix(s, 16).ok()) else { return failed("$binary.subType must be a hex representation of a single byte") };
            let mut b = Vec::new();
            read_base64(data.str_bytes(), false, &mut b).or_else(|_| failed("$binary.base64 must be a valid base64 encoded string"))?;
            binary(sub, &b)
        }
        "$timestamp" => {
            let [t, i] = pair(name, e, ["t", "i"], |t| t == I32 || t == I64, "int or long")?.map(|x| x.as_i64().unwrap_or(0) as u32 as u64);
            no_more(name, e, ["t", "i"])?;
            V::new(TS, &(t << 32 | i).to_le_bytes())
        }
        "$regularExpression" => {
            let [pattern, options] = pair(name, e, ["pattern", "options"], |t| t == STR, "string")?;
            no_more(name, e, ["pattern", "options"])?;
            regex(pattern.str_bytes(), options.str_bytes())?
        }
        "$dbPointer" => {
            let [to, id] = pair(name, e, ["$ref", "$id"], |t| t == STR, "string")?;
            let id = object_id("$id", id.str_bytes())?;
            no_more(name, e, ["$ref", "$id"])?;
            let Some(id) = id else { return need("value must contain a valid $ref and $id") };
            let mut o = to.v.to_vec();
            o.extend_from_slice(&id);
            V::own(DBPTR, o)
        }
        "$date" => match e.t {
            STR if LOOSE.get() => match loose_date(e.str_bytes()) {
                Some(ms) => V::date(ms),
                None => return need("must be a valid ISO-8601 string"),
            },
            I32 | I64 | DOUBLE if LOOSE.get() && e.as_f64().fract() == 0.0 && (e.t != DOUBLE || e.as_f64().abs() < 9.2e18) => V::date(e.as_i64().unwrap_or(0)),
            STR => match date(e.str_bytes()) {
                Some(ms) => V::date(ms),
                None => return need("must be a valid ISO-8601 string"),
            },
            DOC => match iter(e.v).next().filter(|x| x.key == b"$numberLong" && x.t == STR && iter(e.v).nth(1).is_none()) {
                Some(x) => V { t: DATE, b: single(&x)?.unwrap_or(V::i64(0)).b },
                None => return need("must be a 64-bit signed integer as a string"),
            },
            _ => return need("value must be of type object or string"),
        },
        "$minKey" | "$maxKey" => match must(name, e, I32)?.as_i64() {
            Some(1) => V::new(if name == "$minKey" { MINKEY } else { MAXKEY }, &[]),
            _ => return need("value must be the integer 1"),
        },
        "$undefined" if must(name, e, BOOL)?.truthy() => V::new(UNDEF, &[]),
        "$undefined" => return need("value must be true"),
        _ => return Ok(None),
    }))
}
fn binary(sub: u8, b: &[u8]) -> V<'static> {
    let mut o = (b.len() as u32).to_le_bytes().to_vec();
    o.push(sub);
    o.extend_from_slice(b);
    V::own(BIN, o)
}
fn object_id(name: &str, s: &[u8]) -> Res<Option<[u8; 12]>> {
    let mut o = [0; 12];
    if s.len() != 24 {
        return failed(format!("{name} must be a 24 character hexadecimal string"));
    }
    Ok(unhex(s, &mut o).ok().map(|()| o))
}
/// An integer the way C reads it: 0x and hexadecimal digits, or 0 and octal ones.
fn whole(s: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(s).ok()?;
    let (sign, d) = s.strip_prefix('-').map_or(("", s.strip_prefix('+').unwrap_or(s)), |d| ("-", d));
    let (digits, base) = match d.strip_prefix("0x").or(d.strip_prefix("0X")) {
        Some(h) => (h, 16),
        None if d.len() > 1 && d.starts_with('0') => (d, 8),
        None => (d, 10),
    };
    if digits.starts_with(['+', '-']) { None } else { i64::from_str_radix(&format!("{sign}{digits}"), base).ok() }
}
fn regex(pattern: &[u8], options: &[u8]) -> Res<V<'static>> {
    if pattern.contains(&0) {
        return err(9527900, "illegal embedded NUL byte");
    }
    let mut o = pattern.to_vec();
    o.push(0);
    o.extend_from_slice(&options[..nul(options).unwrap_or(options.len())]);
    o.push(0);
    Ok(V::own(REGEX, o))
}
/// The same, but also a date alone, any number of digits of a second, no time zone, which means UTC, a space for the T, and years before 1970.
fn loose_date(s: &[u8]) -> Option<i64> {
    let mut t = s.to_vec();
    if t.len() == 10 {
        t.extend_from_slice(b"T00:00");
    }
    if t.get(10) == Some(&b' ') {
        t[10] = b'T';
    }
    if t.get(19) == Some(&b'.') {
        let n = t[20..].iter().take_while(|c| c.is_ascii_digit()).count();
        t.drain(20 + n.min(3)..20 + n);
    }
    if !t.get(16..)?.iter().any(|c| matches!(c, b'Z' | b'+' | b'-')) {
        t.push(b'Z');
    }
    any_date(&t)
}
/// Reads 2024-01-31T13:45[:30[.123]] and Z or an offset, from 1970 on.
fn date(s: &[u8]) -> Option<i64> {
    any_date(s).filter(|ms| *ms >= 0 && !s.starts_with(b"196"))
}
fn any_date(s: &[u8]) -> Option<i64> {
    let two = |s: &[u8], max: i64| match s {
        [a @ b'0'..=b'9', b @ b'0'..=b'9'] => Some(((a - b'0') * 10 + b - b'0') as i64).filter(|n| *n <= max),
        _ => None,
    };
    if s.len() < 17 || s[4] != b'-' || s[7] != b'-' || s[10] != b'T' || s[13] != b':' {
        return None;
    }
    let year = two(&s[..2], 99)? * 100 + two(&s[2..4], 99)?;
    let (month, day) = (two(&s[5..7], 12).filter(|m| *m > 0)?, two(&s[8..10], 31).filter(|d| *d > 0)?);
    let mut secs = two(&s[11..13], 23)? * 3600 + two(&s[14..16], 59)? * 60;
    let (mut rest, mut ms) = (&s[16..], 0);
    if let [b':', a, b, r @ ..] = rest {
        secs += two(&[*a, *b], 59)?;
        rest = r;
        if let [b'.', r @ ..] = rest {
            let n = r.iter().take_while(|c| c.is_ascii_digit()).count();
            if !(1..=3).contains(&n) {
                return None;
            }
            ms = r[..n].iter().fold(0, |ms, c| ms * 10 + (c - b'0') as i64) * [100, 10, 1][n - 1];
            rest = &r[n..];
        }
    }
    let offset = match rest {
        b"Z" => 0,
        [sign @ (b'+' | b'-'), h, h1, m @ ..] => {
            let secs = two(&[*h, *h1], 23)? * 3600 + two(m.strip_prefix(b":").unwrap_or(m), 59)? * 60;
            if *sign == b'-' { -secs } else { secs }
        }
        _ => return None,
    };
    let local = days(year, month, day) * DAY + secs * 1000 + ms;
    Some(local - offset * 1000)
}
