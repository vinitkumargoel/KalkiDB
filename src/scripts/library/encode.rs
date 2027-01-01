//! Text for addresses: encodeURIComponent, escape and their opposites.
use crate::scripts::library::Class;
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::value::{Args, Val};
use crate::scripts::vm::{Js, R};

pub fn encode(js: &mut Js, a: &Args, but: &str) -> R<Val> {
    let s = js.to_string(a.at(js, 0))?;
    if let Text::W(b) = js.flat(s)
        && char::decode_utf16(b.iter().copied()).any(|c| c.is_err())
    {
        return js.throw(Class::URIError, "malformed URI sequence");
    }
    let t = js.string(s)?;
    js.work(t.len() / 4)?;
    js.grow(t.len() * 3)?;
    let mut o = String::new();
    for b in t.bytes() {
        if b.is_ascii_alphanumeric() || but.as_bytes().contains(&b) { o.push(b as char) } else { o.push_str(&format!("%{b:02X}")) }
    }
    js.str(&o)
}
pub fn decode(js: &mut Js, a: &Args, but: &str) -> R<Val> {
    let t = js.display(a.at(js, 0))?;
    js.work(t.len() / 4)?;
    let b = t.as_bytes();
    let (mut o, mut i) = (vec![], 0);
    while i < b.len() {
        if b[i] != b'%' {
            o.push(b[i]);
            i += 1;
            continue;
        }
        let Some(c) = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).filter(|h| h.bytes().all(|d| d.is_ascii_hexdigit())).and_then(|h| u8::from_str_radix(h, 16).ok()) else {
            return js.throw(Class::URIError, "malformed URI sequence");
        };
        if but.as_bytes().contains(&c) {
            o.extend_from_slice(&b[i..i + 3])
        } else {
            o.push(c)
        }
        i += 3;
    }
    match String::from_utf8(o) {
        Ok(s) => js.str(&s),
        Err(_) => js.throw(Class::URIError, "malformed URI sequence"),
    }
}
pub fn escape(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let s = js.to_string(a.at(js, 0))?;
    let n = js.len(s);
    js.grow(n * 6)?;
    let t = js.flat(s);
    let mut o = String::new();
    for i in 0..n {
        match t.at(i) {
            c if c < 128 && ((c as u8).is_ascii_alphanumeric() || b"@*_+-./".contains(&(c as u8))) => o.push(c as u8 as char),
            c if c < 256 => o.push_str(&format!("%{c:02X}")),
            c => o.push_str(&format!("%u{c:04X}")),
        }
    }
    js.str(&o)
}
pub fn unescape(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let s = js.to_string(a.at(js, 0))?;
    let n = js.len(s);
    let t = js.flat(s);
    let hex = |i: usize, l: usize| (i..i + l).try_fold(0u32, |h, j| Some(h * 16 + if j < n { char::from_u32(t.at(j) as u32)?.to_digit(16)? } else { return None }));
    let (mut o, mut i) = (vec![], 0);
    while i < n {
        if t.at(i) == b'%' as u16 {
            if i + 1 < n
                && t.at(i + 1) == b'u' as u16
                && let Some(h) = hex(i + 2, 4)
            {
                o.push(h as u16);
                i += 6;
                continue;
            }
            if let Some(h) = hex(i + 1, 2) {
                o.push(h as u16);
                i += 3;
                continue;
            }
        }
        o.push(t.at(i));
        i += 1;
    }
    js.new_text(o)
}
