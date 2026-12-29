//! Regular expressions for scripts.
use crate::base::work;
use crate::regexes::Regex;
use crate::scripts::library::pattern::{Bad, Translator, groups};
use crate::scripts::library::{Class, Spec, f, getter, js};
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::name::key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, DATA, Id, Kind, Re};
use crate::scripts::vm::{Js, R};
use std::sync::Arc;

/// Compiles a pattern, or says what is wrong with it.
pub fn regex(body: &str, flags: &str) -> Bad<Regex> {
    let mut seen = String::new();
    for c in flags.chars() {
        if !"dgimsuvy".contains(c) || seen.contains(c) {
            return Err(format!("invalid regular expression flag {c}"));
        }
        seen.push(c);
    }
    if body.len() > 30_000 {
        return Err("regular expression too large".into());
    }
    let s: Vec<char> = body.chars().collect();
    let total = groups(&s).len();
    let mut t = Translator { s, i: 0, o: String::new(), groups: 0, unicode: flags.contains(['u', 'v']), flags };
    t.run(total)?;
    let own: String = flags.chars().filter(|c| "im".contains(*c)).collect();
    Regex::new(&t.o, &own)
}
pub fn new_regex(js: &mut Js, src: &str, flags: &str) -> R<Val> {
    let k = (src.into(), flags.into());
    let re = match js.vm.regexes.get(&k) {
        Some(r) => r.clone(),
        None => match regex(src, flags) {
            Ok(r) => {
                js.work(src.len())?;
                let r = Arc::new(r);
                if js.vm.regexes.len() > 200 {
                    js.vm.regexes.clear();
                }
                js.vm.regexes.insert(k, r.clone());
                r
            }
            Err(m) => return js.throw(Class::SyntaxError, m),
        },
    };
    let p = js.proto(Class::RegExp)?;
    js.grow(src.len() + 200)?;
    let mut f: Vec<char> = flags.chars().collect();
    f.sort();
    Ok(Obj(js.make(Kind::Regex(Box::new(Re { re, src: src.into(), flags: f.into_iter().collect::<String>().into(), last: 0.0 })), p)?))
}
pub fn regexp(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let (p, f) = (a.at(js, 0), a.at(js, 1));
    let given = if let Obj(o) = p
        && let Kind::Regex(r) = &js.o(o).kind
    {
        if this != Hole && f == Undef {
            return Ok(p);
        }
        Some((r.src.to_string(), r.flags.to_string()))
    } else {
        None
    };
    let (src, old) = match given {
        Some(x) => x,
        None => (if p == Undef { "(?:)".into() } else { js.display(p)? }, String::new()),
    };
    let flags = if f == Undef { old } else { js.display(f)? };
    new_regex(js, &src, &flags)
}
pub(super) fn re_of<'j>(js: &'j mut Js, this: Val, name: &str) -> R<&'j mut Re> {
    if !matches!(this, Obj(o) if matches!(js.o(o).kind, Kind::Regex(_))) {
        return js.type_error(format!("RegExp.prototype.{name} called on incompatible receiver"));
    }
    let Obj(o) = this else { unreachable!() };
    let Kind::Regex(r) = &mut js.o_mut(o).kind else { unreachable!() };
    Ok(r)
}

/// Text as the engine wants it, and where each of JavaScript's units is in it when those differ.
pub struct Subject {
    s: String,
    at: Option<Vec<u32>>,
}
/// Most bytes kept for the next search, as nothing counts them.
const KEPT: usize = 4 << 20;
pub(super) type Found = Vec<Option<(usize, usize)>>;
impl Subject {
    pub(super) fn new(js: &mut Js, s: Id) -> R<Subject> {
        js.work(js.len(s) / 16 + 1)?;
        Ok(match js.flat(s) {
            Text::A(b) => Subject { s: String::from_utf8_lossy(b).into_owned(), at: None },
            Text::W(b) => {
                let (mut s, mut at) = (String::with_capacity(b.len() * 2), Vec::with_capacity(b.len() + 1));
                for c in char::decode_utf16(b.iter().copied()) {
                    at.push(s.len() as u32);
                    let c = c.unwrap_or('\u{FFFD}');
                    s.push(c);
                    if c as u32 > 0xFFFF {
                        at.push(s.len() as u32); // the second half counts as after it
                    }
                }
                at.push(s.len() as u32);
                Subject { s, at: Some(at) }
            }
        })
    }
    pub(super) fn find(&self, js: &mut Js, re: &Regex, from: usize) -> R<Option<Found>> {
        let start = match &self.at {
            None => from,
            Some(a) => a[from] as usize,
        };
        let r = re.find(&self.s, start);
        work::check()?;
        js.work(4)?;
        let unit = |b: usize| match &self.at {
            None => b,
            Some(a) => a.partition_point(|x| *x as usize <= b) - 1, // after both halves of a character, not between them
        };
        Ok(r.map(|v| v.into_iter().map(|g| g.map(|(x, y)| (unit(x), unit(y)))).collect()))
    }
}
pub(super) fn group_text(js: &mut Js, s: Id, g: Option<(usize, usize)>) -> R<Val> {
    match g {
        Some((x, y)) => js.slice(s, x, y),
        None => Ok(Undef),
    }
}
fn pattern_text(js: &mut Js, this: Val, _: &Args) -> R<Val> {
    let r = re_of(js, this, "toString")?;
    let t = format!("/{}/{}", slashes(&r.src), r.flags);
    js.str(&t)
}
fn named(js: &mut Js, src: &str, v: &[Val]) -> R<Val> {
    let names = groups(&src.chars().collect::<Vec<_>>());
    if names.iter().all(Option::is_none) {
        return Ok(Undef);
    }
    group_object(js, &names, v)
}
/// The object of the named groups; `v` holds the whole match and then the groups.
pub(super) fn group_object(js: &mut Js, names: &[Option<String>], v: &[Val]) -> R<Val> {
    let o = js.make(Kind::Plain, 0)?;
    for (i, n) in names.iter().enumerate() {
        if let Some(n) = n {
            let k = js.key_from(n);
            js.define(o, k, v.get(i + 1).copied().unwrap_or(Undef), DATA)?;
        }
    }
    Ok(Obj(o))
}
pub(super) fn result(js: &mut Js, src: &str, s: Id, m: &Found) -> R<Val> {
    let v = m.iter().map(|g| group_text(js, s, *g)).collect::<R<Vec<_>>>()?;
    let g = named(js, src, &v)?;
    let r = js.array(v)?;
    let Obj(o) = r else { unreachable!() };
    js.define(o, key::INDEX, Num(m[0].unwrap().0 as f64), DATA)?;
    js.define(o, key::INPUT, Str(s), DATA)?;
    js.define(o, key::GROUPS, g, DATA)?;
    Ok(r)
}
/// One search, minding where the last one ended.
pub(super) fn exec(js: &mut Js, this: Val, s: Id) -> R<Option<Found>> {
    let r = re_of(js, this, "exec")?;
    let (re, sticky) = (r.re.clone(), r.flags.contains('y'));
    let moves = sticky || r.flags.contains('g');
    let from = if moves { r.last } else { 0.0 };
    let m = if from > js.len(s) as f64 || from < 0.0 {
        None
    } else {
        // a loop looks for one match after the other in the same text
        let t = match js.vm.subject.take() {
            Some((i, t)) if i == s => t,
            _ => Subject::new(js, s)?,
        };
        let m = t.find(js, &re, from as usize)?.filter(|m| !sticky || m[0].unwrap().0 == from as usize);
        if t.s.capacity() + t.at.as_ref().map_or(0, |a| 4 * a.capacity()) <= KEPT {
            js.vm.subject = Some((s, t));
        }
        m
    };
    if moves {
        re_of(js, this, "exec")?.last = m.as_ref().map_or(0.0, |m| m[0].unwrap().1 as f64);
    }
    Ok(m)
}
pub static REGEX_PROTO: &[Spec] = &[
    f("exec", 1, |js, this, a| {
        let s = js.to_string(a.at(js, 0))?;
        match exec(js, this, s)? {
            Some(m) => {
                let src = re_of(js, this, "exec")?.src.clone();
                result(js, &src, s, &m)
            }
            None => Ok(Null),
        }
    }),
    f("test", 1, |js, this, a| {
        let s = js.to_string(a.at(js, 0))?;
        Ok(Bool(exec(js, this, s)?.is_some()))
    }),
    f("toString", 0, pattern_text),
    f("tojson", 0, pattern_text),
    f("toJSON", 0, |js, this, _| {
        let r = re_of(js, this, "toJSON")?;
        let (s, g) = (slashes(&r.src).to_string(), r.flags.to_string());
        let o = js.plain()?;
        for (k, v) in [("$regex", s), ("$options", g)] {
            let (k, v) = (js.key_from(k), js.str(&v)?);
            js.define(o, k, v, DATA)?;
        }
        Ok(Obj(o))
    }),
    f("compile", 2, |js, this, a| {
        let n = regexp(js, Hole, a)?;
        let r = re_of(js, n, "compile")?;
        let (re, src, flags) = (r.re.clone(), r.src.clone(), r.flags.clone());
        *re_of(js, this, "compile")? = Re { re, src, flags, last: 0.0 };
        Ok(this)
    }),
    getter("source", |js, this, _| {
        let t = slashes(&re_of(js, this, "source")?.src);
        js.str(&t)
    }),
    getter("flags", |js, this, _| {
        let t = re_of(js, this, "flags")?.flags.to_string();
        js.str(&t)
    }),
    getter("global", |js, this, _| flag(js, this, 'g')),
    getter("ignoreCase", |js, this, _| flag(js, this, 'i')),
    getter("multiline", |js, this, _| flag(js, this, 'm')),
    getter("dotAll", |js, this, _| flag(js, this, 's')),
    getter("sticky", |js, this, _| flag(js, this, 'y')),
    getter("unicode", |js, this, _| flag(js, this, 'u')),
    getter("unicodeSets", |js, this, _| flag(js, this, 'v')),
    getter("hasIndices", |js, this, _| flag(js, this, 'd')),
];
pub static REGEX_STATICS: &[Spec] = &[js("escape", "function(s){return s.replace(/[-[\\]{}()*+?.,\\\\^$|#\\s]/g,'\\\\$&')}")];
fn flag(js: &mut Js, this: Val, c: char) -> R<Val> {
    Ok(Bool(re_of(js, this, "flags")?.flags.contains(c)))
}
/// A pattern as it has to stand between slashes.
pub fn slashes(s: &str) -> String {
    let (mut o, mut class, mut escaped) = (String::new(), false, false);
    for c in s.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => class = true,
            ']' => class = false,
            '/' if !class => o.push('\\'),
            '\n' => {
                o.push_str("\\n");
                continue;
            }
            _ => {}
        }
        o.push(c);
    }
    if o.is_empty() { "(?:)".into() } else { o }
}
