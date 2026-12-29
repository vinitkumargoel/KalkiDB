//! The methods of strings that take a pattern.
use crate::regexes::Regex;
use crate::scripts::library::buffer::Buf;
use crate::scripts::library::pattern::groups;
use crate::scripts::library::regexp::{Found, Subject, exec, group_object, group_text, new_regex, re_of, result};
use crate::scripts::library::string::{find_text, text_of};
use crate::scripts::number_text;
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Id, Kind, Part};
use crate::scripts::vm::{Js, R, Stop};
use std::sync::Arc;

fn is_regex(js: &Js, v: Val) -> Option<(Arc<Regex>, String, String)> {
    let Obj(o) = v else { return None };
    let Kind::Regex(r) = &js.o(o).kind else { return None };
    Some((r.re.clone(), r.src.to_string(), r.flags.to_string()))
}
/// Every match, one after the other.
fn all(js: &mut Js, re: &Regex, s: Id, t: &Subject, sticky: bool) -> R<Vec<Found>> {
    let (mut v, mut at) = (vec![], 0);
    while at <= js.len(s)
        && let Some(m) = t.find(js, re, at)?
    {
        let (x, y) = m[0].unwrap();
        if sticky && x != at {
            break;
        }
        at = if x == y { y + 1 } else { y };
        js.grow(m.len() * 24)?;
        v.push(m);
    }
    Ok(v)
}
pub fn match_(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let s = text_of(js, this, "match")?;
    let mut re = a.at(js, 0);
    if is_regex(js, re).is_none() {
        let src = if re == Undef { "(?:)".into() } else { js.display(re)? };
        re = new_regex(js, &src, "")?;
    }
    let (r, src, flags) = is_regex(js, re).unwrap();
    if !flags.contains('g') {
        return match exec(js, re, s)? {
            Some(m) => result(js, &src, s, &m),
            None => Ok(Null),
        };
    }
    let t = Subject::new(js, s)?;
    let m = all(js, &r, s, &t, flags.contains('y'))?;
    re_of(js, re, "match")?.last = 0.0;
    if m.is_empty() {
        return Ok(Null);
    }
    let v = m.iter().map(|m| group_text(js, s, m[0])).collect::<R<Vec<_>>>()?;
    js.array(v)
}
pub fn match_all(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let s = text_of(js, this, "matchAll")?;
    let mut re = a.at(js, 0);
    if is_regex(js, re).is_none() {
        let src = if re == Undef { "(?:)".into() } else { js.display(re)? };
        re = new_regex(js, &src, "g")?;
    }
    let (r, src, flags) = is_regex(js, re).unwrap();
    if !flags.contains('g') {
        return js.type_error("String.prototype.matchAll must be called with a global RegExp");
    }
    let t = Subject::new(js, s)?;
    let m = all(js, &r, s, &t, flags.contains('y'))?;
    let v = m.iter().map(|m| result(js, &src, s, m)).collect::<R<Vec<_>>>()?;
    let v = js.array(v)?;
    js.new_iter(v, Part::Values).map(Obj)
}
pub fn search(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let s = text_of(js, this, "search")?;
    let mut re = a.at(js, 0);
    if is_regex(js, re).is_none() {
        let src = if re == Undef { "(?:)".into() } else { js.display(re)? };
        re = new_regex(js, &src, "")?;
    }
    let (r, ..) = is_regex(js, re).unwrap();
    let t = Subject::new(js, s)?;
    Ok(Num(t.find(js, &r, 0)?.map_or(-1.0, |m| m[0].unwrap().0 as f64)))
}
/// Writes a replacement, filling in $1, $& and their like.
fn expand(js: &mut Js, o: &mut Buf, by: &Text, s: Id, m: &Found, names: &[Option<String>]) -> R<()> {
    if !(0..by.len()).any(|i| by.at(i) == b'$' as u16) {
        o.text(by);
        return Ok(());
    }
    let mut put = |o: &mut Buf, g: Option<(usize, usize)>| {
        if let Some((x, y)) = g {
            let y = y.min(js.len(s));
            js.work((y - x) / 16 + 1)?;
            js.vm.fits(o.bytes() + 2 * (y - x))?;
            o.part(js.flat(s), x, y);
        }
        Ok::<(), Stop>(())
    };
    let (x, y) = m[0].unwrap();
    let mut i = 0;
    while i < by.len() {
        let c = by.at(i);
        let next = if i + 1 < by.len() { char::from_u32(by.at(i + 1) as u32).unwrap_or(' ') } else { ' ' };
        if c != b'$' as u16 {
            o.part(by, i, i + 1);
            i += 1;
            continue;
        }
        i += 2;
        match next {
            '$' => o.ascii(b"$"),
            '&' => put(o, Some((x, y)))?,
            '`' => put(o, Some((0, x)))?,
            '\'' => put(o, Some((y, usize::MAX)))?,
            '0'..='9' => {
                let one = next as usize - 48;
                let two = if i < by.len() && (48..58).contains(&by.at(i)) { one * 10 + by.at(i) as usize - 48 } else { 0 };
                if two > 0 && two < m.len() {
                    i += 1;
                    put(o, m[two])?;
                } else if one > 0 && one < m.len() {
                    put(o, m[one])?;
                } else {
                    o.part(by, i - 2, i);
                }
            }
            '<' if names.iter().any(Option::is_some) => {
                let end = (i..by.len()).find(|j| by.at(*j) == b'>' as u16);
                match end {
                    Some(e) => {
                        let n: Vec<u16> = (i..e).map(|j| by.at(j)).collect();
                        let n = String::from_utf16_lossy(&n);
                        put(o, names.iter().position(|x| x.as_ref() == Some(&n)).and_then(|j| m.get(j + 1).copied().flatten()))?;
                        i = e + 1;
                    }
                    None => o.ascii(b"$<"),
                }
            }
            _ => {
                o.ascii(b"$");
                i -= 1;
            }
        }
    }
    Ok(())
}
pub fn replace(js: &mut Js, this: Val, a: &Args, every: bool) -> R<Val> {
    let s = text_of(js, this, if every { "replaceAll" } else { "replace" })?;
    let (what, by) = (a.at(js, 0), a.at(js, 1));
    let call = js.callable(by);
    let by_text = if call {
        Text::new("")
    } else {
        let t = js.to_string(by)?;
        js.flat(t).clone()
    };
    let mut names = vec![];
    let found: Vec<Found> = if let Some((re, src, flags)) = is_regex(js, what) {
        names = groups(&src.chars().collect::<Vec<_>>());
        if flags.contains('g') {
            let t = Subject::new(js, s)?;
            let m = all(js, &re, s, &t, flags.contains('y'))?;
            re_of(js, what, "replace")?.last = 0.0;
            m
        } else if every {
            return js.type_error("String.prototype.replaceAll must be called with a global RegExp");
        } else {
            exec(js, what, s)?.into_iter().collect()
        }
    } else {
        let t = js.to_string(what)?;
        let n = js.len(t);
        let (mut v, mut at) = (vec![], 0);
        while let Some(i) = find_text(js, s, t, at, false)? {
            v.push(vec![Some((i, i + n))]);
            js.grow(48)?;
            js.work(2)?;
            at = i + n.max(1);
            if !every || at > js.len(s) {
                break;
            }
        }
        v
    };
    if found.is_empty() {
        return Ok(Str(s));
    }
    let (mut o, mut at) = (Buf::default(), 0);
    let mark = js.vm.temp.len();
    for m in &found {
        let (x, y) = m[0].unwrap();
        o.part(js.flat(s), at, x);
        if call {
            let mut args = m.iter().map(|g| group_text(js, s, *g)).collect::<R<Vec<_>>>()?;
            let g = if names.iter().any(Option::is_some) { Some(group_object(js, &names, &args)?) } else { None };
            args.extend([Num(x as f64), Str(s)]);
            args.extend(g);
            let r = js.holding(o.bytes(), |js| {
                let r = js.call(by, Undef, &args)?;
                js.to_string(r)
            })?;
            o.text(js.flat(r));
        } else {
            expand(js, &mut o, &by_text, s, m, &names)?;
        }
        at = y;
        o.check(js)?;
        js.vm.temp.truncate(mark);
        js.work(2)?;
    }
    let n = js.len(s);
    o.part(js.flat(s), at, n);
    js.text(o.done()).map(Str)
}
pub fn split(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let s = text_of(js, this, "split")?;
    let n = js.len(s);
    let limit = match a.at(js, 1) {
        Undef => u32::MAX as usize,
        v => number_text::int32(js.to_number(v)?) as u32 as usize,
    };
    let r = js.array(vec![])?;
    let Obj(to) = r else { unreachable!() };
    let sep = a.at(js, 0);
    if limit == 0 {
        return Ok(r);
    }
    if sep == Undef {
        js.append(to, Str(s))?;
        return Ok(r);
    }
    // where the parts are cut, and what goes between them
    let mark = js.vm.temp.len();
    let (mut count, mut at) = (0, 0);
    let mut add = |js: &mut Js, v: Val| {
        count += 1;
        js.append(to, v)?;
        js.vm.temp.truncate(mark);
        js.work(2)?;
        Ok::<bool, Stop>(count >= limit)
    };
    if let Some((re, ..)) = is_regex(js, sep) {
        let t = Subject::new(js, s)?;
        if n == 0 {
            if t.find(js, &re, 0)?.is_none() {
                add(js, Str(s))?;
            }
            return Ok(r);
        }
        let mut from = 0;
        while from < n
            && let Some(m) = t.find(js, &re, from)?
        {
            let (x, y) = m[0].unwrap();
            if x >= n {
                break;
            }
            if y == at && x == y || x == y && x == at {
                from = from.max(x) + 1;
                continue;
            }
            let p = js.slice(s, at, x)?;
            if add(js, p)? {
                return Ok(r);
            }
            for g in &m[1..] {
                let p = group_text(js, s, *g)?;
                if add(js, p)? {
                    return Ok(r);
                }
            }
            at = y;
            from = if x == y { y + 1 } else { y };
        }
    } else {
        let sep = js.to_string(sep)?;
        let m = js.len(sep);
        if m == 0 {
            for i in 0..n {
                let c = js.slice(s, i, i + 1)?;
                if add(js, c)? {
                    break;
                }
            }
            return Ok(r);
        }
        while let Some(i) = find_text(js, s, sep, at, false)? {
            let p = js.slice(s, at, i)?;
            if add(js, p)? {
                return Ok(r);
            }
            at = i + m;
        }
    }
    let p = js.slice(s, at, n)?;
    add(js, p)?;
    Ok(r)
}
