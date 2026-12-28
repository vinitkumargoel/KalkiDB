//! Regular expressions, JSON and the encodings of text for scripts. Patterns run on the engine of $regex; what
//! JavaScript means by them is spelled out for it first.
use crate::js_lib::*;
use crate::js_num;
use crate::js_parse::{Text, space};
use crate::js_vm::{Val::*, *};
use crate::regex::Regex;
use crate::work;
use std::sync::Arc;

/// Text being put together, as bytes for as long as it is ASCII.
#[derive(Default)]
pub struct Buf {
    a: Vec<u8>,
    w: Vec<u16>,
}
impl Buf {
    pub fn len(&self) -> usize {
        self.a.len().max(self.w.len())
    }
    pub fn units(&mut self, u: &[u16]) {
        if self.w.is_empty() {
            self.w = self.a.drain(..).map(|c| c as u16).collect();
        }
        self.w.extend_from_slice(u);
    }
    pub fn ascii(&mut self, b: &[u8]) {
        if self.w.is_empty() { self.a.extend_from_slice(b) } else { self.w.extend(b.iter().map(|&c| c as u16)) }
    }
    pub fn str(&mut self, s: &str) {
        if s.is_ascii() { self.ascii(s.as_bytes()) } else { self.units(&s.encode_utf16().collect::<Vec<_>>()) }
    }
    pub fn text(&mut self, t: &Text) {
        match t {
            Text::A(b) => self.ascii(b),
            Text::W(b) => self.units(b),
        }
    }
    pub fn part(&mut self, t: &Text, from: usize, to: usize) {
        match t {
            Text::A(b) => self.ascii(&b[from..to]),
            Text::W(b) => self.units(&b[from..to]),
        }
    }
    /// What the text takes so far.
    pub fn bytes(&self) -> usize {
        self.a.len() + self.w.len() * 2
    }
    pub fn check(&self, js: &mut Js) -> R<()> {
        js.vm.fits(self.bytes())
    }
    pub fn done(self) -> Text {
        if self.w.is_empty() { Text::A(self.a.into()) } else { Text::wide(self.w) }
    }
}

// ---- patterns ----

const SPACES: &str = r"\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";
const NOT_SPACES: &str = r"\x{0}-\x08\x0E-\x1F!-\x{9F}\x{A1}-\x{167F}\x{1681}-\x{1FFF}\x{200B}-\x{2027}\x{202A}-\x{202E}\x{2030}-\x{205E}\x{2060}-\x{2FFF}\x{3001}-\x{FEFE}\x{FF00}-\x{10FFFF}";
struct Tr<'a> {
    s: Vec<char>,
    i: usize,
    o: String,
    groups: usize,
    unicode: bool,
    flags: &'a str,
}
type Bad<T> = Result<T, String>;
impl Tr<'_> {
    fn has(&self, k: usize, c: char) -> bool {
        self.s.get(self.i + k) == Some(&c)
    }
    fn put(&mut self, c: char) {
        if c.is_ascii_alphanumeric() { self.o.push(c) } else { self.o.push_str(&format!("\\x{{{:X}}}", c as u32)) }
    }
    fn hex(&mut self, n: usize) -> Option<u32> {
        let t: String = self.s.get(self.i..self.i + n)?.iter().collect();
        // from_str_radix takes a sign too
        if !t.bytes().all(|d| d.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(&t, 16).ok()?;
        self.i += n;
        Some(v)
    }
    /// What an escape stands for, when that is one character. The backslash and c have been read.
    fn char(&mut self, c: char, class: bool) -> Bad<char> {
        Ok(match c {
            't' => '\t',
            'n' => '\n',
            'r' => '\r',
            'f' => '\x0C',
            'v' => '\x0B',
            'b' if class => '\x08',
            'c' if self.s.get(self.i).is_some_and(|c| c.is_ascii_alphabetic()) => {
                self.i += 1;
                (self.s[self.i - 1] as u8 & 31) as char
            }
            'x' => self.hex(2).and_then(char::from_u32).unwrap_or('x'),
            'u' if self.unicode && self.has(0, '{') => {
                let t: String = self.s[self.i + 1..].iter().take_while(|c| **c != '}').collect();
                self.i += t.len() + 2;
                u32::from_str_radix(&t, 16).ok().and_then(char::from_u32).ok_or("invalid Unicode escape")?
            }
            'u' => match self.hex(4) {
                None => 'u',
                Some(h) if (0xD800..0xDC00).contains(&h) && self.has(0, '\\') && self.has(1, 'u') => {
                    self.i += 2;
                    match self.hex(4) {
                        Some(l) if (0xDC00..0xE000).contains(&l) => char::from_u32(0x10000 + ((h - 0xD800) << 10) + (l - 0xDC00)).unwrap(),
                        _ => '\u{FFFD}',
                    }
                }
                Some(h) => char::from_u32(h).unwrap_or('\u{FFFD}'),
            },
            '0'..='7' => {
                // octal, as old scripts write it
                let mut n = c as u32 - 48;
                while let Some(d) = self.s.get(self.i).and_then(|c| c.to_digit(8))
                    && n * 8 + d < 256
                {
                    n = n * 8 + d;
                    self.i += 1;
                }
                char::from_u32(n).unwrap()
            }
            c if self.unicode && c.is_ascii_alphanumeric() => return Err("invalid identity escape in regular expression".into()),
            c => c,
        })
    }
    fn class(&mut self) -> Bad<()> {
        let neg = self.has(0, '^');
        self.i += neg as usize;
        if self.has(0, ']') {
            self.i += 1;
            self.o.push_str(if neg { r"[\x{0}-\x{10FFFF}]" } else { "(?!)" });
            return Ok(());
        }
        self.o.push_str(if neg { "[^" } else { "[" });
        // the last single character, which may start a range
        let mut from: Option<char> = None;
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err("unterminated character class".into()) };
            self.i += 1;
            let mut one = None;
            match c {
                ']' => break,
                '\\' => {
                    let Some(&e) = self.s.get(self.i) else { return Err("\\ at end of pattern".into()) };
                    self.i += 1;
                    match e {
                        'd' | 'D' | 'w' | 'W' => self.o.push_str(&format!("\\{e}")),
                        's' => self.o.push_str(SPACES),
                        'S' => self.o.push_str(NOT_SPACES),
                        'p' | 'P' if self.unicode => self.property(e),
                        e => one = Some(self.char(e, true)?),
                    }
                }
                '-' if from.is_some() && !self.has(0, ']') && self.i < self.s.len() => {
                    let mut to = self.s[self.i];
                    self.i += 1;
                    if to == '\\' && self.i < self.s.len() {
                        let e = self.s[self.i];
                        self.i += 1;
                        if matches!(e, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                            // no range after all
                            self.put('-');
                            self.i -= 2;
                            from = None;
                            continue;
                        }
                        to = self.char(e, true)?;
                    }
                    if to < from.unwrap() {
                        return Err("invalid range in character class".into());
                    }
                    self.o.push('-');
                    self.put(to);
                    from = None;
                    continue;
                }
                c => one = Some(c),
            }
            if let Some(c) = one {
                self.put(c);
            }
            from = one;
        }
        self.o.push(']');
        Ok(())
    }
    fn property(&mut self, e: char) {
        self.o.push('\\');
        self.o.push(e);
        while let Some(&c) = self.s.get(self.i) {
            self.i += 1;
            self.o.push(c);
            if c == '}' {
                break;
            }
        }
    }
    fn quantifier(&self) -> bool {
        match self.s.get(self.i) {
            Some('*' | '+' | '?') => true,
            Some('{') => {
                let t: String = self.s[self.i + 1..].iter().take(24).take_while(|c| **c != '}').collect();
                let num = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
                self.s.get(self.i + 1 + t.chars().count()) == Some(&'}') && t.split_once(',').map_or(num(&t), |(a, b)| num(a) && (b.is_empty() || num(b)))
            }
            _ => false,
        }
    }
    fn run(&mut self, total: usize) -> Bad<()> {
        let mut depth = 0;
        while let Some(&c) = self.s.get(self.i) {
            if self.quantifier() {
                return Err("nothing to repeat".into());
            }
            self.i += 1;
            let mut item = true;
            match c {
                '\\' => {
                    let Some(&e) = self.s.get(self.i) else { return Err("\\ at end of pattern".into()) };
                    self.i += 1;
                    match e {
                        'd' | 'D' | 'w' | 'W' => self.o.push_str(&format!("\\{e}")),
                        'b' | 'B' => {
                            self.o.push_str(&format!("\\{e}"));
                            item = false;
                        }
                        's' => self.o.push_str(&format!("[{SPACES}]")),
                        'S' => self.o.push_str(&format!("[^{SPACES}]")),
                        'p' | 'P' if self.unicode => self.property(e),
                        'k' if self.has(0, '<') => {
                            let name: String = self.s[self.i + 1..].iter().take_while(|c| **c != '>').collect();
                            self.i += name.chars().count() + 2;
                            match self.names().iter().position(|n| *n == Some(name.clone())) {
                                Some(n) => self.back(n + 1),
                                None => return Err("invalid capture group name in regular expression".into()),
                            }
                        }
                        '1'..='9' => {
                            let digits: String = std::iter::once(e).chain(self.s[self.i..].iter().copied().take_while(char::is_ascii_digit)).take(4).collect();
                            let n = (1..=digits.len()).rev().filter_map(|l| digits[..l].parse::<usize>().ok().filter(|n| *n <= total).map(|n| (l, n))).next();
                            match n {
                                Some((l, n)) => {
                                    self.i += l - 1;
                                    self.back(n);
                                }
                                None => {
                                    let c = self.char(e, false)?;
                                    self.put(c);
                                }
                            }
                        }
                        e => {
                            let c = self.char(e, false)?;
                            self.put(c);
                        }
                    }
                }
                '[' => self.class()?,
                '.' => self.o.push_str(if self.flags.contains('s') { r"[\x{0}-\x{10FFFF}]" } else { r"[^\n\r\x{2028}\x{2029}]" }),
                '^' => {
                    self.o.push('^');
                    item = false;
                }
                '$' => {
                    self.o.push_str(if self.flags.contains('m') { "$" } else { "\\z" });
                    item = false;
                }
                '|' => {
                    self.o.push('|');
                    item = false;
                }
                '(' => {
                    depth += 1;
                    self.o.push('(');
                    if self.has(0, '?') {
                        let t: String = self.s[self.i + 1..].iter().take(2).collect();
                        let n = match &t[..] {
                            "<=" | "<!" => 3,
                            _ if t.starts_with([':', '=', '!']) => 2,
                            _ if t.starts_with('<') => {
                                self.groups += 1;
                                // its number is enough for the engine
                                self.i += self.s[self.i..].iter().take_while(|c| **c != '>').count() + 1;
                                continue;
                            }
                            _ => return Err("invalid regexp group".into()),
                        };
                        self.o.extend(&self.s[self.i..self.i + n]);
                        self.i += n;
                    } else {
                        self.groups += 1;
                    }
                    continue;
                }
                ')' => {
                    if depth == 0 {
                        return Err("unmatched ) in regular expression".into());
                    }
                    depth -= 1;
                    self.o.push(')');
                }
                c => self.put(c),
            }
            if item && self.quantifier() {
                let from = self.i;
                self.i += 1;
                if self.s[from] == '{' {
                    self.i += self.s[self.i..].iter().take_while(|c| **c != '}').count() + 1;
                }
                let q: String = self.s[from..self.i].iter().collect();
                if let Some((a, b)) = q[1..].trim_end_matches('}').split_once(',')
                    && let (Ok(a), Ok(b)) = (a.parse::<f64>(), b.parse::<f64>())
                    && a > b
                {
                    return Err("numbers out of order in {} quantifier.".into());
                }
                // more than the engine can count is as good as no end
                self.o.push_str(&q);
                if self.has(0, '?') {
                    self.i += 1;
                    self.o.push('?');
                }
            }
        }
        if depth > 0 { Err("unterminated parenthetical".into()) } else { Ok(()) }
    }
    fn back(&mut self, n: usize) {
        self.o.push_str(&format!("(?:\\{n})"));
    }
    /// The groups of the whole pattern with their names.
    fn names(&self) -> Vec<Option<String>> {
        groups(&self.s)
    }
}
fn groups(s: &[char]) -> Vec<Option<String>> {
    let (mut v, mut i, mut class) = (vec![], 0, false);
    while i < s.len() {
        match s[i] {
            '\\' => i += 1,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => {
                if s.get(i + 1) != Some(&'?') {
                    v.push(None);
                } else if s.get(i + 2) == Some(&'<') && !matches!(s.get(i + 3), Some('=' | '!')) {
                    v.push(Some(s[i + 3..].iter().take_while(|c| **c != '>').collect()));
                }
            }
            _ => {}
        }
        i += 1;
    }
    v
}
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
    let mut t = Tr { s, i: 0, o: String::new(), groups: 0, unicode: flags.contains(['u', 'v']), flags };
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
fn re_of<'j>(js: &'j mut Js, this: Val, name: &str) -> R<&'j mut Re> {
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
type Found = Vec<Option<(usize, usize)>>;
impl Subject {
    fn new(js: &mut Js, s: Id) -> R<Subject> {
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
    fn find(&self, js: &mut Js, re: &Regex, from: usize) -> R<Option<Found>> {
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
fn group_text(js: &mut Js, s: Id, g: Option<(usize, usize)>) -> R<Val> {
    match g {
        Some((x, y)) => js.slice(s, x, y),
        None => Ok(Undef),
    }
}
fn named(js: &mut Js, src: &str, v: &[Val]) -> R<Val> {
    let names = groups(&src.chars().collect::<Vec<_>>());
    if names.iter().all(Option::is_none) {
        return Ok(Undef);
    }
    let o = js.make(Kind::Plain, 0)?;
    for (i, n) in names.iter().enumerate() {
        if let Some(n) = n {
            let k = js.key_from(n);
            js.define(o, k, v.get(i + 1).copied().unwrap_or(Undef), DATA)?;
        }
    }
    Ok(Obj(o))
}
fn result(js: &mut Js, src: &str, s: Id, m: &Found) -> R<Val> {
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
fn exec(js: &mut Js, this: Val, s: Id) -> R<Option<Found>> {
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
    f("toString", 0, |js, this, _| {
        let r = re_of(js, this, "toString")?;
        let t = format!("/{}/{}", slashes(&r.src), r.flags);
        js.str(&t)
    }),
    f("tojson", 0, |js, this, _| {
        let r = re_of(js, this, "toString")?;
        let t = format!("/{}/{}", slashes(&r.src), r.flags);
        js.str(&t)
    }),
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

// ---- methods of strings ----

fn this_text(js: &mut Js, this: Val, name: &str) -> R<Id> {
    if matches!(this, Undef | Null) {
        return js.type_error(format!("String.prototype.{name} called on null or undefined"));
    }
    js.to_string(this)
}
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
    let s = this_text(js, this, "match")?;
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
    let s = this_text(js, this, "matchAll")?;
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
    let s = this_text(js, this, "search")?;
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
    let s = this_text(js, this, if every { "replaceAll" } else { "replace" })?;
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
            let g = if names.iter().any(Option::is_some) {
                let mut o = vec![];
                for (i, n) in names.iter().enumerate() {
                    if let Some(n) = n {
                        o.push((n.clone(), args.get(i + 1).copied().unwrap_or(Undef)));
                    }
                }
                let g = js.make(Kind::Plain, 0)?;
                for (n, v) in o {
                    let k = js.key_from(&n);
                    js.define(g, k, v, DATA)?;
                }
                Some(Obj(g))
            } else {
                None
            };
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
    let s = this_text(js, this, "split")?;
    let n = js.len(s);
    let limit = match a.at(js, 1) {
        Undef => u32::MAX as usize,
        v => js_num::int32(js.to_number(v)?) as u32 as usize,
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

// ---- encodings ----

pub fn encode(js: &mut Js, a: &Args, but: &str) -> R<Val> {
    let s = js.to_string(a.at(js, 0))?;
    if let Text::W(b) = js.flat(s)
        && char::decode_utf16(b.iter().copied()).any(|c| c.is_err())
    {
        return js.throw(Class::URIError, "malformed URI sequence");
    }
    let t = js.string(s);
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

// ---- JSON ----

/// Text in quotes, the way JSON writes it.
pub fn quote(t: &Text, o: &mut Buf) {
    o.ascii(b"\"");
    let n = t.len();
    let mut from = 0;
    for i in 0..n {
        let c = t.at(i);
        let lone = match c {
            0xD800..0xDC00 => i + 1 >= n || !(0xDC00..0xE000).contains(&t.at(i + 1)),
            0xDC00..0xE000 => i == 0 || !(0xD800..0xDC00).contains(&t.at(i - 1)),
            _ => false,
        };
        if c >= 32 && c != 34 && c != 92 && !lone {
            continue;
        }
        o.part(t, from, i);
        from = i + 1;
        match c {
            34 => o.ascii(b"\\\""),
            92 => o.ascii(b"\\\\"),
            8 => o.ascii(b"\\b"),
            9 => o.ascii(b"\\t"),
            10 => o.ascii(b"\\n"),
            12 => o.ascii(b"\\f"),
            13 => o.ascii(b"\\r"),
            c => o.ascii(format!("\\u{c:04x}").as_bytes()),
        }
    }
    o.part(t, from, n);
    o.ascii(b"\"");
}
struct Writer {
    o: Buf,
    replacer: Val,
    only: Option<Vec<Key>>,
    gap: String,
    pad: String,
    open: Vec<Id>,
}
impl Writer {
    /// Writes a value. False: it has no place in JSON.
    fn value(&mut self, js: &mut Js, holder: Val, k: Key, v: Val) -> R<bool> {
        let mut v = v;
        js.work(2)?;
        self.o.check(js)?;
        if matches!(v, Obj(_) | Big(_)) {
            let f = js.get(v, key::TO_JSON)?;
            if js.callable(f) {
                let name = js.key_val(k)?;
                v = js.holding(self.o.bytes(), |js| js.call(f, v, &[name]))?;
            }
        }
        if self.replacer != Undef {
            let (name, h) = (
                js.key_val(k)?,
                if holder == Undef {
                    let o = js.plain()?;
                    js.define(o, key::EMPTY, v, DATA)?;
                    Obj(o)
                } else {
                    holder
                },
            );
            v = js.holding(self.o.bytes(), |js| js.call(self.replacer, h, &[name, v]))?;
        }
        if let Obj(o) = v
            && let Kind::Boxed(p) = js.o(o).kind
        {
            v = match p {
                Num(_) => Num(js.to_number(v)?),
                Str(_) => Str(js.to_string(v)?),
                p => p,
            };
        }
        match v {
            Null => self.o.ascii(b"null"),
            Bool(b) => self.o.str(if b { "true" } else { "false" }),
            Str(s) => {
                quote(js.flat(s), &mut self.o);
                self.o.check(js)?;
            }
            Num(d) => self.o.str(&if d.is_finite() { js_num::show(d) } else { "null".into() }),
            Big(_) => return js.type_error("BigInt value can't be serialized in JSON"),
            Obj(_) if js.callable(v) => return Ok(false),
            Obj(o) => {
                if self.open.contains(&o) {
                    return js.type_error("cyclic object value");
                }
                if self.open.len() > 1000 {
                    return js.throw(Class::InternalError, "too much recursion");
                }
                self.open.push(o);
                let pad = self.pad.len();
                self.pad.push_str(&self.gap);
                let mark = js.vm.temp.len();
                let list = js.is_array(v);
                self.o.ascii(if list { b"[" } else { b"{" });
                let mut any = false;
                if list {
                    let n = js.get(v, key::LENGTH)?;
                    for i in 0..js.to_int(n)? as u32 {
                        self.next(any);
                        any = true;
                        let k = Key::index(i);
                        let x = js.get(v, k)?;
                        if !self.value(js, v, k, x)? {
                            self.o.ascii(b"null");
                        }
                        js.vm.temp.truncate(mark);
                    }
                } else {
                    let keys = match &self.only {
                        Some(k) => k.clone(),
                        None => js.keys(o, false, false)?,
                    };
                    for k in keys {
                        let x = js.get(v, k)?;
                        // what is written has to be taken back when the value turns out to have no form
                        let (a, w) = (self.o.a.len(), self.o.w.len());
                        self.next(any);
                        quote(&js.name_of(k), &mut self.o);
                        self.o.ascii(if self.gap.is_empty() { b":" } else { b": " });
                        if self.value(js, v, k, x)? {
                            any = true;
                        } else {
                            if w == 0 && !self.o.w.is_empty() {
                                self.o.a = std::mem::take(&mut self.o.w).iter().take(a).map(|c| *c as u8).collect();
                            }
                            self.o.a.truncate(a);
                            self.o.w.truncate(w);
                        }
                        js.vm.temp.truncate(mark);
                    }
                }
                self.pad.truncate(pad);
                if any && !self.gap.is_empty() {
                    self.o.ascii(b"\n");
                    self.o.str(&self.pad);
                }
                self.o.ascii(if list { b"]" } else { b"}" });
                self.open.pop();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn next(&mut self, any: bool) {
        if any {
            self.o.ascii(b",");
        }
        if !self.gap.is_empty() {
            self.o.ascii(b"\n");
            self.o.str(&self.pad);
        }
    }
}
fn stringify(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let r = a.at(js, 1);
    let mut w = Writer { o: Buf::default(), replacer: if js.callable(r) { r } else { Undef }, only: None, gap: String::new(), pad: String::new(), open: vec![] };
    if let Obj(o) = r
        && js.is_array(r)
    {
        let mut only: Vec<Key> = vec![];
        for v in items(js, o)? {
            if matches!(v, Str(_) | Num(_)) {
                let k = js.to_key(v)?;
                if !only.contains(&k) {
                    only.push(k);
                }
            }
        }
        w.only = Some(only);
    }
    w.gap = match a.at(js, 2) {
        Num(d) => " ".repeat(d.clamp(0.0, 10.0) as usize),
        Str(s) => js.string(s).chars().take(10).collect(),
        _ => String::new(),
    };
    if !w.value(js, Undef, key::EMPTY, a.at(js, 0))? {
        return Ok(Undef);
    }
    js.text(w.o.done()).map(Str)
}
struct Reader {
    s: Text,
    i: usize,
}
impl Reader {
    fn fail<T>(&self, js: &mut Js, what: &str) -> R<T> {
        let at = self.i.min(self.s.len());
        let line = (0..at).filter(|i| self.s.at(*i) == 10).count() + 1;
        let col = (0..at).rev().take_while(|i| self.s.at(*i) != 10).count() + 1;
        js.throw(Class::SyntaxError, format!("JSON.parse: {what} at line {line} column {col} of the JSON data"))
    }
    fn peek(&mut self) -> u16 {
        while self.i < self.s.len() && matches!(self.s.at(self.i), 32 | 9 | 10 | 13) {
            self.i += 1;
        }
        if self.i < self.s.len() { self.s.at(self.i) } else { 0 }
    }
    fn string(&mut self, js: &mut Js) -> R<Text> {
        self.i += 1;
        let (from, n) = (self.i, self.s.len());
        while self.i < n && !matches!(self.s.at(self.i), 34 | 92) && self.s.at(self.i) >= 32 {
            self.i += 1;
        }
        let mut b = Buf::default();
        b.part(&self.s, from, self.i);
        loop {
            if self.i >= n {
                return self.fail(js, "unterminated string");
            }
            let c = self.s.at(self.i);
            self.i += 1;
            match c {
                34 => return Ok(b.done()),
                0..32 => {
                    self.i -= 1;
                    return self.fail(js, "bad control character in string literal");
                }
                92 => {
                    let e = if self.i < n { self.s.at(self.i) } else { 0 };
                    self.i += 1;
                    // a unit above 255 must not be cut down to a letter that means something
                    match u8::try_from(e).unwrap_or(0) {
                        c @ (b'"' | b'\\' | b'/') => b.ascii(&[c]),
                        b'b' => b.ascii(b"\x08"),
                        b'f' => b.ascii(b"\x0C"),
                        b'n' => b.ascii(b"\n"),
                        b'r' => b.ascii(b"\r"),
                        b't' => b.ascii(b"\t"),
                        b'u' => {
                            let h: String = (self.i..(self.i + 4).min(n)).filter_map(|i| char::from_u32(self.s.at(i) as u32)).collect();
                            match u16::from_str_radix(&h, 16) {
                                Ok(u) if h.len() == 4 && h.bytes().all(|d| d.is_ascii_hexdigit()) => {
                                    if u < 128 {
                                        b.ascii(&[u as u8])
                                    } else {
                                        b.units(&[u])
                                    }
                                    self.i += 4;
                                }
                                _ => return self.fail(js, "bad Unicode escape"),
                            }
                        }
                        _ => {
                            self.i -= 1;
                            return self.fail(js, "bad escaped character");
                        }
                    }
                }
                _ => {
                    self.i -= 1;
                    let from = self.i;
                    while self.i < n && !matches!(self.s.at(self.i), 34 | 92) && self.s.at(self.i) >= 32 {
                        self.i += 1;
                    }
                    b.part(&self.s, from, self.i);
                }
            }
        }
    }
    fn value(&mut self, js: &mut Js, depth: u32) -> R<Val> {
        js.work(2)?;
        if depth > 1000 {
            return js.throw(Class::InternalError, "too much recursion");
        }
        match self.peek() {
            0 if self.i >= self.s.len() => self.fail(js, "unexpected end of data"),
            123 => {
                let o = js.plain()?;
                self.i += 1;
                if self.peek() == 125 {
                    self.i += 1;
                    return Ok(Obj(o));
                }
                let mut first = true;
                loop {
                    match self.peek() {
                        34 => {}
                        0 if self.i >= self.s.len() => return self.fail(js, if first { "end of data while reading object contents" } else { "end of data when property name was expected" }),
                        _ => return self.fail(js, if first { "expected property name or '}'" } else { "expected double-quoted property name" }),
                    }
                    first = false;
                    let k = self.string(js)?;
                    if self.peek() != 58 {
                        return self.fail(js, if self.i >= self.s.len() { "end of data after property name when ':' was expected" } else { "expected ':' after property name in object" });
                    }
                    self.i += 1;
                    let v = self.value(js, depth + 1)?;
                    let k = js.key(&k);
                    js.define(o, k, v, DATA)?;
                    match self.peek() {
                        44 => self.i += 1,
                        125 => {
                            self.i += 1;
                            return Ok(Obj(o));
                        }
                        _ => return self.fail(js, if self.i >= self.s.len() { "end of data after property value in object" } else { "expected ',' or '}' after property value in object" }),
                    }
                }
            }
            91 => {
                let r = js.array(vec![])?;
                let Obj(o) = r else { unreachable!() };
                self.i += 1;
                if self.peek() == 93 {
                    self.i += 1;
                    return Ok(r);
                }
                loop {
                    let v = self.value(js, depth + 1)?;
                    js.append(o, v)?;
                    match self.peek() {
                        44 => self.i += 1,
                        93 => {
                            self.i += 1;
                            return Ok(r);
                        }
                        _ => return self.fail(js, if self.i >= self.s.len() { "end of data when ',' or ']' was expected" } else { "expected ',' or ']' after array element" }),
                    }
                }
            }
            34 => {
                let t = self.string(js)?;
                js.text(t).map(Str)
            }
            45 | 48..58 => {
                let from = self.i;
                let digit = |r: &Reader| r.i < r.s.len() && (48..58).contains(&r.s.at(r.i));
                if self.s.at(self.i) == 45 {
                    self.i += 1;
                    if !digit(self) {
                        return self.fail(js, "no number after minus sign");
                    }
                }
                let zero = self.s.at(self.i) == 48;
                self.i += 1;
                while !zero && digit(self) {
                    self.i += 1;
                }
                if self.i < self.s.len() && self.s.at(self.i) == 46 {
                    self.i += 1;
                    if !digit(self) {
                        return self.fail(js, "missing digits after decimal point");
                    }
                    while digit(self) {
                        self.i += 1;
                    }
                }
                if self.i < self.s.len() && matches!(self.s.at(self.i), 69 | 101) {
                    self.i += 1;
                    if self.i < self.s.len() && matches!(self.s.at(self.i), 43 | 45) {
                        self.i += 1;
                    }
                    if !digit(self) {
                        return self.fail(js, "missing digits after exponent indicator");
                    }
                    while digit(self) {
                        self.i += 1;
                    }
                }
                let t: String = (from..self.i).map(|i| self.s.at(i) as u8 as char).collect();
                Ok(Num(t.parse().unwrap_or(f64::NAN)))
            }
            c @ (116 | 102 | 110) => {
                let (w, v) = match c {
                    116 => ("true", Bool(true)),
                    102 => ("false", Bool(false)),
                    _ => ("null", Null),
                };
                if (0..w.len()).all(|j| self.i + j < self.s.len() && self.s.at(self.i + j) == w.as_bytes()[j] as u16) {
                    self.i += w.len();
                    return Ok(v);
                }
                self.fail(js, "unexpected keyword")
            }
            _ => self.fail(js, "unexpected character"),
        }
    }
}
/// Lets a function change every value that was read, from the inside out.
fn revive(js: &mut Js, holder: Val, k: Key, f: Val, depth: u32) -> R<Val> {
    if depth > 1000 {
        return js.throw(Class::InternalError, "too much recursion");
    }
    let v = js.get(holder, k)?;
    if let Obj(o) = v {
        // the function may have put this object there itself and may take it out again, while its parts are read
        js.vm.temp.push(v);
        let mark = js.vm.temp.len();
        for k in js.keys(o, false, false)? {
            let x = revive(js, v, k, f, depth + 1)?;
            if x == Undef {
                js.delete(o, k)?;
            } else {
                js.define(o, k, x, DATA)?;
            }
            js.vm.temp.truncate(mark);
        }
    }
    let name = js.key_val(k)?;
    js.call(f, holder, &[name, v])
}
pub static JSON: &[Spec] = &[
    f("parse", 2, |js, _, a| {
        let s = js.to_string(a.at(js, 0))?;
        let mut r = Reader { s: js.flat(s).clone(), i: 0 };
        let v = r.value(js, 0)?;
        r.peek();
        if r.i < r.s.len() {
            return r.fail(js, "unexpected non-whitespace character after JSON data");
        }
        let f = a.at(js, 1);
        if !js.callable(f) {
            return Ok(v);
        }
        let o = js.plain()?;
        js.define(o, key::EMPTY, v, DATA)?;
        revive(js, Obj(o), key::EMPTY, f, 0)
    }),
    f("stringify", 3, stringify),
    w("@@toStringTag", What::Str("JSON")),
];
/// Text without the white space around it.
pub fn trimmed(s: &str) -> &str {
    s.trim_matches(space)
}
