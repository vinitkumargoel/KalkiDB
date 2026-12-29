//! Binary data from and to text, numbers and arrays.
use crate::language::acc::show;
use crate::types::bson::*;
use crate::language::convert::{How, NO_ERROR, failed, unsupported};
use crate::base::err::*;
use crate::language::ops::array as list;
use crate::base::work;

/// How binary data is written as text.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    /// As a UUID if it is one, and in base64 otherwise.
    Auto,
    Base64,
    Base64Url,
    Hex,
    Utf8,
    Uuid,
}
impl Format {
    pub fn named(s: &str) -> Option<Format> {
        Some(match s {
            "auto" => Format::Auto,
            "base64" => Format::Base64,
            "base64url" => Format::Base64Url,
            "hex" => Format::Hex,
            "utf8" => Format::Utf8,
            "uuid" => Format::Uuid,
            _ => return None,
        })
    }
}
pub const UUID: u8 = 4;
/// The subtype of vectors, which are arrays of numbers without BSON around each.
const VECTOR: u8 = 9;

pub fn no_format<T>(from: u8, to: u8) -> Res<T> {
    // the typing error is MongoDB's
    err(4341115, format!("Format must be speficied when converting from '{}' to '{}'", type_name(from), type_name(to)))
}
/// Does it matter for this value which subtype is asked for? Arrays always become vectors, but MongoDB looks at it for some.
pub fn takes_subtype(e: &El) -> bool {
    matches!(e.t, STR | BIN | I32 | I64 | DOUBLE | DOC) || e.t == ARRAY && smallest(e).is_ok_and(|kind| kind == FLOAT32)
}
/// Subtypes that values cannot be converted to.
fn banned(sub: u8) -> Res<()> {
    let (code, name) = match sub {
        2 => (13016800, "ByteArrayDeprecated (2)"),
        6 => (13016801, "Encrypt (6)"),
        7 => (12910300, "Column (7)"),
        _ => return Ok(()),
    };
    err(code, format!("$convert to BinData subtype {name} is not allowed"))
}
/// Binary data of any value that can be it.
pub fn make(e: &El, how: &How) -> Res<V<'static>> {
    if e.t == STR && how.format.is_none() {
        return no_format(STR, BIN);
    }
    let picky = takes_subtype(e);
    if picky {
        banned(how.sub)?;
    }
    let mut o = Vec::with_capacity(e.v.len() + 8);
    o.extend_from_slice(&[0, 0, 0, 0, how.sub]);
    match e.t {
        STR => read_text(e.str_bytes(), how.format.unwrap_or(Format::Auto), how.sub, &mut o)?,
        BIN if e.v[4] != how.sub => return failed("Conversions between different BinData subtypes are not supported"),
        BIN => o.extend_from_slice(&e.v[5..]),
        I32 | I64 | DOUBLE => put_bytes(e.v, how.big, &mut o),
        DOC => o.extend_from_slice(e.v),
        ARRAY => {
            o[4] = VECTOR;
            vector(e, how.big, &mut o)?;
        }
        _ => return unsupported(e.t, BIN),
    }
    let n = o.len() - 5;
    if matches!(how.sub, 3 | 5) && n != 16 && picky && e.t != BIN {
        return err(13016802, format!("$convert to BinData subtype {} requires exactly 16 bytes", how.sub));
    }
    o[..4].copy_from_slice(&(n as u32).to_le_bytes());
    Ok(V::own(BIN, o))
}
fn put_bytes(b: &[u8], big: bool, o: &mut Vec<u8>) {
    if big { o.extend(b.iter().rev()) } else { o.extend_from_slice(b) }
}

// ---- numbers ----

fn wrong_length<T>(e: &El) -> Res<T> {
    failed(format!("Failed to convert '{}' to number in $convert because of invalid length: {}", show(e), e.v.len() - 5))
}
pub fn long(e: &El, how: &How) -> Res<i64> {
    let b = &e.v[5..];
    if !(matches!(b.len(), 1 | 2 | 4) || b.len() == 8 && how.to == I64) {
        return wrong_length(e);
    }
    let mut n = [0; 8];
    b.iter().enumerate().for_each(|(i, x)| n[if how.big { b.len() - 1 - i } else { i }] = *x);
    let unused = 64 - 8 * b.len();
    Ok(i64::from_le_bytes(n) << unused >> unused)
}
pub fn double(e: &El, big: bool) -> Res<f64> {
    let b = &e.v[5..];
    if let Ok(b) = b.try_into() {
        return Ok(if big { f64::from_be_bytes(b) } else { f64::from_le_bytes(b) });
    }
    b.try_into().map_or_else(|_| wrong_length(e), |b| Ok(float(b, big)))
}
fn float(b: [u8; 4], big: bool) -> f64 {
    (if big { f32::from_be_bytes(b) } else { f32::from_le_bytes(b) }) as f64
}

// ---- vectors ----

pub const BITS: u8 = 0x10;
pub const INT8: u8 = 0x03;
pub const FLOAT32: u8 = 0x27;

/// The kind, the unused bits and the numbers of a vector's binary data; None when there is nothing in it.
pub fn vector_parts(b: &[u8]) -> Res<Option<(u8, usize, &[u8])>> {
    let (kind, unused, b) = match b {
        [] => return Ok(None),
        [_] => return err(10506601, "binData length invalid"),
        [kind, unused, b @ ..] => (*kind, *unused as usize, b),
    };
    if !matches!(kind, BITS | INT8 | FLOAT32) {
        return err(10506600, "Invalid dType for provided BinData vector. Valid options are 0x10 for PACKED_BIT, 0x03 for INT8, or 0x27 for FLOAT32.");
    }
    if unused > 7 || unused > 0 && kind != BITS {
        return err(10506606, "Padding must be between 0 and 7 for PACKED_BIT vectors, or 0 otherwise");
    }
    if kind == FLOAT32 && b.len() % 4 != 0 {
        return err(10506602, "BinData vector of type FLOAT32 has a length that is not a multiple of 4");
    }
    Ok(Some((kind, unused, b)))
}

/// The smallest of bits, bytes and floats that holds the numbers of an array.
fn smallest(e: &El) -> Res<u8> {
    let mut kind = BITS;
    for x in e.items() {
        work::spend(1)?;
        let d = x.as_f64();
        let small = d == d.trunc() && (-128.0..=127.0).contains(&d);
        kind = match x.t {
            BOOL => kind,
            I32 if !small => return failed("Converting a BSON array with integers larger than INT8 is not supported."),
            I32 if d == 0.0 || d == 1.0 => kind,
            I32 | DOUBLE if small && kind != FLOAT32 => INT8,
            I32 => kind,
            DOUBLE => FLOAT32,
            _ => return failed("Converting array to BinData requires an array with numeric or bool content"),
        };
    }
    Ok(kind)
}
fn vector(e: &El, big: bool, o: &mut Vec<u8>) -> Res<()> {
    let (kind, n) = (smallest(e)?, e.items().count());
    o.push(kind);
    o.push(if kind == BITS { (n.wrapping_neg() % 8) as u8 } else { 0 });
    let start = o.len();
    for (i, x) in e.items().enumerate() {
        match kind {
            BITS => {
                if i % 8 == 0 {
                    o.push(0);
                }
                o[start + i / 8] |= (x.truthy() as u8) << (7 - i % 8);
            }
            _ if x.t == BOOL && kind == INT8 => return err(16003, "can't convert from BSON type bool to int"),
            _ if x.t == BOOL => return err(16005, "can't convert from BSON type bool to double"),
            INT8 => o.push(x.as_f64() as i8 as u8),
            _ => put_bytes(&(x.as_f64() as f32).to_le_bytes(), big, o),
        }
    }
    Ok(())
}
pub fn array(e: &El, big: bool) -> Res<V<'static>> {
    if e.v[4] != VECTOR {
        return failed("Conversion from binData to array is only supported for bindata with the vector subtype");
    }
    let Some((kind, padding, b)) = vector_parts(&e.v[5..])? else { return list([]) };
    match kind {
        BITS => list((0..(b.len() * 8).saturating_sub(padding)).map(|i| V::bool(b[i / 8] >> (7 - i % 8) & 1 == 1))),
        INT8 => list(b.iter().map(|x| V::i32(*x as i8 as i32))),
        _ => list(b.chunks_exact(4).map(|x| V::f64(float([x[0], x[1], x[2], x[3]], big)))),
    }
}

// ---- text ----

/// Writes binary data as text.
pub fn put_text(e: &El, f: Format, o: &mut Vec<u8>) -> Res<()> {
    let b = &e.v[5..];
    work::room(b.len() * 2)?;
    let wrong = |what: &str| failed(format!("Failed to convert '{}' to string {NO_ERROR}: BinData does not represent a valid {what}", show(e)));
    let uuid: Option<&[u8; 16]> = b.try_into().ok().filter(|_| e.v[4] == UUID);
    match (f, uuid) {
        (Format::Auto | Format::Uuid, Some(u)) => put_uuid(u, o),
        (Format::Uuid, None) => return wrong("UUID"),
        (Format::Auto | Format::Base64, _) => put_base64(b, false, o),
        (Format::Base64Url, _) => put_base64(b, true, o),
        (Format::Hex, _) => put_hex(b, b"0123456789ABCDEF", o),
        (Format::Utf8, _) if std::str::from_utf8(b).is_err() => return wrong("UTF-8 string"),
        (Format::Utf8, _) => o.extend_from_slice(b),
    }
    Ok(())
}
/// Reads text as binary data with this subtype.
fn read_text(s: &[u8], f: Format, sub: u8, o: &mut Vec<u8>) -> Res<()> {
    let wrong = |why: &str| failed(format!("Failed to parse BinData '{}' {NO_ERROR}: {why}", String::from_utf8_lossy(s)));
    if (f == Format::Uuid) != (sub == UUID) {
        return wrong("Only the 'uuid' format is allowed with the UUID subtype");
    }
    match f {
        Format::Auto => return wrong("Invalid format 'auto'"),
        Format::Utf8 => o.extend_from_slice(s),
        Format::Uuid => match read_uuid(s) {
            Some(u) => o.extend_from_slice(&u),
            None => return wrong(&format!("Invalid UUID string: {}", String::from_utf8_lossy(s))),
        },
        Format::Hex if s.len() % 2 > 0 => return wrong("Hex blob with odd digit count"),
        Format::Hex => {
            let at = o.len();
            o.resize(at + s.len() / 2, 0);
            unhex(s, &mut o[at..]).or_else(|c| wrong(&format!("The character \\x{c:02x} failed to parse from hex.")))?;
        }
        Format::Base64 | Format::Base64Url => read_base64(s, f == Format::Base64Url, o).or_else(wrong)?,
    }
    Ok(())
}
pub fn put_hex(b: &[u8], digits: &[u8; 16], o: &mut Vec<u8>) {
    o.reserve(b.len() * 2);
    for x in b {
        o.extend_from_slice(&[digits[(x >> 4) as usize], digits[(x & 15) as usize]]);
    }
}
/// Reads two digits for each byte, or gives the first character that is none.
pub fn unhex(s: &[u8], o: &mut [u8]) -> Result<(), u8> {
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8).ok_or(c);
    for (c, o) in s.chunks_exact(2).zip(o) {
        *o = digit(c[0])? << 4 | digit(c[1])?;
    }
    Ok(())
}
const DASHES: [usize; 4] = [8, 13, 18, 23];
pub fn put_uuid(u: &[u8; 16], o: &mut Vec<u8>) {
    for (i, part) in [&u[..4], &u[4..6], &u[6..8], &u[8..10], &u[10..]].into_iter().enumerate() {
        if i > 0 {
            o.push(b'-');
        }
        put_hex(part, b"0123456789abcdef", o);
    }
}
pub fn read_uuid(s: &[u8]) -> Option<[u8; 16]> {
    if s.len() != 36 || DASHES.iter().any(|i| s[*i] != b'-') {
        return None;
    }
    let mut digits = [0; 32];
    s.iter().enumerate().filter(|(i, _)| !DASHES.contains(i)).zip(&mut digits).for_each(|((_, c), d)| *d = *c);
    let mut o = [0; 16];
    unhex(&digits, &mut o).ok().map(|()| o)
}
const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
/// The form for URLs has two other characters, and nothing to fill the last group.
pub fn put_base64(b: &[u8], url: bool, o: &mut Vec<u8>) {
    let letter = |x: u32| match LETTERS[(x & 63) as usize] {
        b'+' if url => b'-',
        b'/' if url => b'_',
        c => c,
    };
    o.reserve(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let x = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let mut four = [letter(x >> 18), letter(x >> 12), letter(x >> 6), letter(x)];
        four[c.len() + 1..].fill(b'=');
        o.extend_from_slice(if url { &four[..c.len() + 1] } else { &four });
    }
}
pub fn read_base64(s: &[u8], url: bool, o: &mut Vec<u8>) -> Result<(), &'static str> {
    const WRONG: &str = "Invalid base64 character";
    // only the form for URLs may leave out what fills the last group
    if s.len() % 4 == 1 || !url && s.len() % 4 > 0 {
        return Err("invalid base64");
    }
    let value = |c: u8| match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'+' if !url => Ok(62),
        b'/' if !url => Ok(63),
        b'-' if url => Ok(62),
        b'_' if url => Ok(63),
        _ => Err(WRONG),
    };
    let fill = s.iter().rev().take(2).take_while(|c| **c == b'=').count();
    let s = &s[..s.len() - fill];
    if s.len() % 4 == 1 || fill > 0 && s.len() % 4 == 0 {
        return Err(WRONG);
    }
    o.reserve(s.len() / 4 * 3 + 2);
    for c in s.chunks(4) {
        let mut x = 0;
        for i in 0..4 {
            x = x << 6 | c.get(i).map_or(Ok(0), |c| value(*c))? as u32;
        }
        o.extend_from_slice(&x.to_be_bytes()[1..c.len()]);
    }
    Ok(())
}
