//! Strings for scripts.
use crate::scripts::library::array::found;
use crate::scripts::library::{Class, Spec, c, f, js, matching, unbox};
use crate::scripts::number_text;
use crate::scripts::parse::lex::{self, space};
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Id, Kind, Part};
use crate::scripts::vm::{Js, MAX_STR, R};

pub(crate) fn text_of(js: &mut Js, this: Val, name: &str) -> R<Id> {
    if matches!(this, Undef | Null) {
        return js.type_error(format!("String.prototype.{name} called on null or undefined"));
    }
    js.to_string(this)
}
pub fn find_text(js: &mut Js, s: Id, t: Id, from: usize, back: bool) -> R<Option<usize>> {
    let (n, m) = (js.len(s), js.len(t));
    if m > n {
        return Ok(None);
    }
    js.work((n - from.min(n)) / 16)?;
    js.flat(t);
    js.flat(s);
    let t = js.flat(t).clone();
    match (js.flat(s), &t) {
        _ if from > n - m && !back => return Ok(None),
        (Text::A(_), Text::W(_)) => return Ok(None),
        (Text::A(a), Text::A(b)) if !back => {
            // both are ASCII, so searching as text is safe
            let (a, b) = (std::str::from_utf8(&a[from..]).unwrap_or(""), std::str::from_utf8(b).unwrap_or(""));
            return Ok(a.find(b).map(|i| i + from));
        }
        _ => {}
    }
    // place by place, telling of the work on the way
    let (mut i, last) = if back { (from.min(n - m), 0) } else { (from, n - m) };
    loop {
        let (text, mut units) = (js.flat(s), 0);
        while units < 1 << 16 {
            let same = (0..m).take_while(|j| text.at(i + j) == t.at(*j)).count();
            if same == m {
                return Ok(Some(i));
            }
            if i == last {
                return Ok(None);
            }
            units += same + 1;
            i = if back { i - 1 } else { i + 1 };
        }
        js.work(units / 8)?;
    }
}
pub(super) fn part(js: &mut Js, this: Val, a: &Args, name: &str) -> R<(Id, usize, usize)> {
    let s = text_of(js, this, name)?;
    let n = js.len(s) as f64;
    let from = js.to_int(a.at(js, 0))?;
    let to = if a.at(js, 1) == Undef { n } else { js.to_int(a.at(js, 1))? };
    let (from, to) = match name {
        "substring" => {
            let (x, y) = (from.clamp(0.0, n), to.clamp(0.0, n));
            (x.min(y), x.max(y))
        }
        "substr" => {
            let from = if from < 0.0 { (n + from).max(0.0) } else { from.min(n) };
            let len = if a.at(js, 1) == Undef { n } else { to };
            (from, (from + len.max(0.0)).min(n))
        }
        _ => {
            let r = |d: f64| if d < 0.0 { (n + d).max(0.0) } else { d.min(n) };
            (r(from), r(to).max(r(from)))
        }
    };
    Ok((s, from as usize, to as usize))
}
pub(super) fn trim(js: &mut Js, this: Val, name: &str, start: bool, end: bool) -> R<Val> {
    let s = text_of(js, this, name)?;
    let n = js.len(s);
    js.work(n / 16)?;
    let t = js.flat(s);
    let blank = |i: usize| char::from_u32(t.at(i) as u32).is_some_and(lex::space);
    let (mut from, mut to) = (0, n);
    while start && from < to && blank(from) {
        from += 1;
    }
    while end && to > from && blank(to - 1) {
        to -= 1;
    }
    js.slice(s, from, to)
}
pub(super) fn case(js: &mut Js, this: Val, name: &str, up: bool) -> R<Val> {
    let s = text_of(js, this, name)?;
    js.work(js.len(s) / 8)?;
    let t = match js.flat(s) {
        Text::A(b) => Text::A(if up { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() }.into()),
        Text::W(b) => {
            let mut o = vec![];
            for c in char::decode_utf16(b.iter().copied()) {
                match c {
                    Ok(c) if up => c.to_uppercase().for_each(|c| o.extend_from_slice(c.encode_utf16(&mut [0; 2]))),
                    // a sigma that ends a word has a form of its own
                    Ok('Σ') => {
                        let i = o.len();
                        let letter = |i: Option<usize>| i.and_then(|i| b.get(i)).and_then(|c| char::from_u32(*c as u32)).is_some_and(char::is_alphabetic);
                        o.push(if letter(i.checked_sub(1)) && !letter(Some(i + 1)) { 'ς' } else { 'σ' } as u16);
                    }
                    Ok(c) => c.to_lowercase().for_each(|c| o.extend_from_slice(c.encode_utf16(&mut [0; 2]))),
                    Err(e) => o.push(e.unpaired_surrogate()),
                }
            }
            Text::wide(o)
        }
    };
    js.text(t).map(Str)
}
pub(super) fn repeat(js: &mut Js, t: &Text, n: usize) -> R<Text> {
    if t.len().saturating_mul(n) > MAX_STR {
        return js.range_error("repeat count must be less than infinity and not overflow maximum string size");
    }
    js.grow(t.len() * n)?;
    js.work(t.len() * n / 16)?;
    Ok(match t {
        Text::A(b) => Text::A(b.repeat(n).into()),
        Text::W(b) => Text::W(b.repeat(n).into()),
    })
}
pub(super) fn pad(js: &mut Js, this: Val, a: &Args, start: bool) -> R<Val> {
    let s = text_of(js, this, if start { "padStart" } else { "padEnd" })?;
    let n = js.to_int(a.at(js, 0))?;
    let fill = match a.at(js, 1) {
        Undef => Text::new(" "),
        v => {
            let f = js.to_string(v)?;
            js.flat(f).clone()
        }
    };
    let len = js.len(s);
    if n <= len as f64 || fill.len() == 0 {
        return Ok(Str(s));
    }
    if n > MAX_STR as f64 {
        return js.range_error("repeat count must be less than infinity and not overflow maximum string size");
    }
    let more = n as usize - len;
    let p = repeat(js, &fill, more / fill.len() + 1)?;
    let p = js.text(p)?;
    let Str(p) = js.slice(p, 0, more)? else { unreachable!() };
    if start { js.concat(p, s) } else { js.concat(s, p) }.map(Str)
}
pub(super) fn no_regex(js: &mut Js, v: Val, name: &str) -> R<Id> {
    if let Obj(o) = v
        && matches!(js.o(o).kind, Kind::Regex(_))
    {
        return js.type_error(format!("First argument to String.prototype.{name} must not be a regular expression"));
    }
    js.to_string(v)
}
pub(super) fn html(js: &mut Js, this: Val, tag: &str) -> R<Val> {
    let s = js.display(this)?;
    js.str(&format!("<{tag}>{s}</{tag}>"))
}
pub(super) static STRING_PROTO: &[Spec] = &[
    c("constructor", Class::String),
    f("toString", 0, |js, this, _| unbox(js, this, "String", "toString")),
    f("valueOf", 0, |js, this, _| unbox(js, this, "String", "valueOf")),
    f("charAt", 1, |js, this, a| {
        let (s, i) = (text_of(js, this, "charAt")?, js.to_int(a.at(js, 0))?);
        if i < 0.0 || i >= js.len(s) as f64 { js.str("") } else { js.slice(s, i as usize, i as usize + 1) }
    }),
    f("charCodeAt", 1, |js, this, a| {
        let (s, i) = (text_of(js, this, "charCodeAt")?, js.to_int(a.at(js, 0))?);
        Ok(Num(if i < 0.0 || i >= js.len(s) as f64 { f64::NAN } else { js.flat(s).at(i as usize) as f64 }))
    }),
    f("codePointAt", 1, |js, this, a| {
        let (s, i) = (text_of(js, this, "codePointAt")?, js.to_int(a.at(js, 0))?);
        let n = js.len(s);
        if i < 0.0 || i >= n as f64 {
            return Ok(Undef);
        }
        let i = i as usize;
        let t = js.flat(s);
        let (c, d) = (t.at(i) as u32, if i + 1 < n { t.at(i + 1) as u32 } else { 0 });
        Ok(Num(if (0xD800..0xDC00).contains(&c) && (0xDC00..0xE000).contains(&d) { 0x10000 + ((c - 0xD800) << 10) + (d - 0xDC00) } else { c } as f64))
    }),
    f("at", 1, |js, this, a| {
        let (s, i) = (text_of(js, this, "at")?, js.to_int(a.at(js, 0))?);
        let n = js.len(s) as f64;
        let i = if i < 0.0 { n + i } else { i };
        if i < 0.0 || i >= n { Ok(Undef) } else { js.slice(s, i as usize, i as usize + 1) }
    }),
    f("indexOf", 1, |js, this, a| {
        let (s, t) = (text_of(js, this, "indexOf")?, js.to_string(a.at(js, 0))?);
        let from = js.to_int(a.at(js, 1))?.clamp(0.0, js.len(s) as f64) as usize;
        find_text(js, s, t, from, false).map(found)
    }),
    f("lastIndexOf", 1, |js, this, a| {
        let (s, t) = (text_of(js, this, "lastIndexOf")?, js.to_string(a.at(js, 0))?);
        let d = js.to_number(a.at(js, 1))?;
        let from = if d.is_nan() { js.len(s) } else { d.clamp(0.0, js.len(s) as f64) as usize };
        find_text(js, s, t, from, true).map(found)
    }),
    f("includes", 1, |js, this, a| {
        let (s, t) = (text_of(js, this, "includes")?, no_regex(js, a.at(js, 0), "includes")?);
        let from = js.to_int(a.at(js, 1))?.clamp(0.0, js.len(s) as f64) as usize;
        Ok(Bool(find_text(js, s, t, from, false)?.is_some()))
    }),
    f("startsWith", 1, |js, this, a| {
        let (s, t) = (text_of(js, this, "startsWith")?, no_regex(js, a.at(js, 0), "startsWith")?);
        let from = js.to_int(a.at(js, 1))?.clamp(0.0, js.len(s) as f64) as usize;
        matches_at(js, s, t, from)
    }),
    f("endsWith", 1, |js, this, a| {
        let (s, t) = (text_of(js, this, "endsWith")?, no_regex(js, a.at(js, 0), "endsWith")?);
        let end = if a.at(js, 1) == Undef { js.len(s) } else { js.to_int(a.at(js, 1))?.clamp(0.0, js.len(s) as f64) as usize };
        if js.len(t) > end { Ok(Bool(false)) } else { matches_at(js, s, t, end - js.len(t)) }
    }),
    f("slice", 2, |js, this, a| part(js, this, a, "slice").and_then(|(s, x, y)| js.slice(s, x, y))),
    f("substring", 2, |js, this, a| part(js, this, a, "substring").and_then(|(s, x, y)| js.slice(s, x, y))),
    f("substr", 2, |js, this, a| part(js, this, a, "substr").and_then(|(s, x, y)| js.slice(s, x, y))),
    f("toUpperCase", 0, |js, this, _| case(js, this, "toUpperCase", true)),
    f("toLowerCase", 0, |js, this, _| case(js, this, "toLowerCase", false)),
    f("toLocaleUpperCase", 0, |js, this, _| case(js, this, "toLocaleUpperCase", true)),
    f("toLocaleLowerCase", 0, |js, this, _| case(js, this, "toLocaleLowerCase", false)),
    f("trim", 0, |js, this, _| trim(js, this, "trim", true, true)),
    f("trimStart", 0, |js, this, _| trim(js, this, "trimStart", true, false)),
    f("trimEnd", 0, |js, this, _| trim(js, this, "trimEnd", false, true)),
    f("trimLeft", 0, |js, this, _| trim(js, this, "trimStart", true, false)),
    f("trimRight", 0, |js, this, _| trim(js, this, "trimEnd", false, true)),
    f("ltrim", 0, |js, this, _| trim(js, this, "trimStart", true, false)),
    f("rtrim", 0, |js, this, _| trim(js, this, "trimEnd", false, true)),
    f("padStart", 2, |js, this, a| pad(js, this, a, true)),
    f("padEnd", 2, |js, this, a| pad(js, this, a, false)),
    js("pad", "function(n,right,c){return right?this.padEnd(n,c):this.padStart(n,c)}"),
    f("repeat", 1, |js, this, a| {
        let (s, n) = (text_of(js, this, "repeat")?, js.to_int(a.at(js, 0))?);
        if n < 0.0 {
            return js.range_error("repeat count must be non-negative");
        }
        let t = js.flat(s).clone();
        let t = repeat(js, &t, if t.len() == 0 { 0 } else { n.min(4e18) as usize })?;
        js.text(t).map(Str)
    }),
    f("concat", 1, |js, this, a| {
        let mut s = text_of(js, this, "concat")?;
        for i in 0..a.1 {
            let t = js.to_string(a.at(js, i))?;
            s = js.concat(s, t)?;
        }
        Ok(Str(s))
    }),
    f("localeCompare", 1, |js, this, a| {
        let (s, t) = (text_of(js, this, "localeCompare")?, js.to_string(a.at(js, 0))?);
        let (s, t) = (js.flat(s).clone(), js.flat(t).clone());
        // the distance of the first letters that differ, or of the lengths
        let i = (0..s.len().min(t.len())).find(|i| s.at(*i) != t.at(*i));
        Ok(Num(i.map_or(s.len() as f64 - t.len() as f64, |i| s.at(i) as f64 - t.at(i) as f64)))
    }),
    f("isWellFormed", 0, |js, this, _| {
        let s = text_of(js, this, "isWellFormed")?;
        Ok(Bool(match js.flat(s) {
            Text::A(_) => true,
            Text::W(b) => char::decode_utf16(b.iter().copied()).all(|c| c.is_ok()),
        }))
    }),
    f("toWellFormed", 0, |js, this, _| {
        let s = text_of(js, this, "toWellFormed")?;
        let t = js.string(s);
        js.str(&t)
    }),
    f("split", 2, matching::split),
    f("match", 1, matching::match_),
    f("matchAll", 1, matching::match_all),
    f("replace", 2, |js, this, a| matching::replace(js, this, a, false)),
    f("replaceAll", 2, |js, this, a| matching::replace(js, this, a, true)),
    f("search", 1, matching::search),
    f("bold", 0, |js, this, _| html(js, this, "b")),
    f("italics", 0, |js, this, _| html(js, this, "i")),
    f("@@iterator", 0, |js, this, _| {
        let s = text_of(js, this, "[Symbol.iterator]")?;
        js.new_iter(Str(s), Part::Values).map(Obj)
    }),
];
pub(super) fn matches_at(js: &mut Js, s: Id, t: Id, from: usize) -> R<Val> {
    let m = js.len(t);
    if from + m > js.len(s) {
        return Ok(Bool(false));
    }
    let t = js.flat(t).clone();
    let s = js.flat(s);
    Ok(Bool((0..m).all(|j| s.at(from + j) == t.at(j))))
}
pub(super) static STRING_STATICS: &[Spec] = &[
    f("fromCharCode", 1, |js, _, a| {
        let v = (0..a.1).map(|i| Ok(number_text::int32(js.to_number(a.at(js, i))?) as u16)).collect::<R<Vec<_>>>()?;
        js.new_text(v)
    }),
    f("fromCodePoint", 1, |js, _, a| {
        let mut o = vec![];
        for i in 0..a.1 {
            let d = js.to_number(a.at(js, i))?;
            if !(0.0..1114112.0).contains(&d) || d.fract() != 0.0 {
                return js.range_error(format!("{} is not a valid code point", number_text::show(d)));
            }
            match char::from_u32(d as u32) {
                Some(c) => o.extend_from_slice(c.encode_utf16(&mut [0; 2])),
                None => o.push(d as u16),
            }
        }
        js.new_text(o)
    }),
    js("raw", "function raw(t,...v){let s='';for(let i=0;i<t.raw.length;i++)s+=t.raw[i]+(i<v.length&&i<t.raw.length-1?v[i]:'');return s}"),
];
/// Text without the white space around it.
pub fn trimmed(s: &str) -> &str {
    s.trim_matches(space)
}
