//! Values as text, the way mongosh writes them. The layout is that of util.inspect in Node.js, which mongosh uses: what fits stays
//! on one line, lists of short values stand in columns.
use crate::base::hash::hex;
use crate::scripts::library::Class;
use crate::scripts::library::date::iso_text;
use crate::scripts::vm::name::{Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, DBREF, Id, Kind};
use crate::scripts::vm::{Js, R};
use crate::types::bson::*;

/// The width that lines are made for.
const WIDTH: usize = 80;
/// Objects deeper than this are only named. No document is as deep.
const DEEPEST: usize = 180;

/// A piece of text, and how wide it is without its colours.
struct Piece {
    s: String,
    len: usize,
}
impl Piece {
    fn plain(s: impl Into<String>) -> Piece {
        let s = s.into();
        Piece { len: s.chars().count(), s }
    }
}
pub struct Look {
    pub colors: bool,
    /// Values with so many levels in them may stand on one line; 0 for none.
    pub compact: usize,
}
struct Show {
    look: Look,
    indent: usize,
    /// How deep the object was that was written last.
    deepest: usize,
    /// The objects around this one
    around: Vec<Id>,
}
pub fn inspect(js: &mut Js, v: Val, look: Look) -> R<String> {
    let mut s = Show { look, indent: 0, deepest: 0, around: vec![] };
    s.value(js, v, 0).map(|p| p.s)
}
/// Text in quotes. Nothing in it can reach the terminal as a command.
pub fn quote(s: &str) -> String {
    let q = if !s.contains('\'') {
        '\''
    } else if !s.contains('"') {
        '"'
    } else if !s.contains('`') && !s.contains("${") {
        '`'
    } else {
        '\''
    };
    let mut o = String::from(q);
    for c in s.chars() {
        match c {
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\x08' => o.push_str("\\b"),
            '\x0C' => o.push_str("\\f"),
            '\x0B' => o.push_str("\\v"),
            '\\' => o.push_str("\\\\"),
            c if c == q => o.extend(['\\', c]),
            c if c.is_control() => o.push_str(&format!("\\x{:02X}", c as u32)),
            c => o.push(c),
        }
    }
    o.push(q);
    o
}
/// A value of a type that JavaScript doesn't have.
fn mongo(t: u8, b: &[u8]) -> String {
    match t {
        I32 => format!("Int32({})", rd32(b) as i32),
        DOUBLE => format!("Double({})", crate::scripts::number_text::show(f64::from_bits(rd64(b)))),
        I64 => format!("Long('{}')", rd64(b) as i64),
        DEC => format!("Decimal128('{}')", crate::types::show::dec_string(b)),
        OID => format!("ObjectId('{}')", hex(b)),
        TS => format!("Timestamp({{ t: {}, i: {} }})", rd64(b) >> 32, rd32(b)),
        BIN if b[4] == 4 && b.len() == 21 => {
            let h = hex(&b[5..]);
            format!("UUID('{}-{}-{}-{}-{}')", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
        }
        BIN if b[4] == 5 => format!("MD5('{}')", hex(&b[5..])),
        BIN => format!("Binary.createFromBase64('{}', {})", crate::base::base64::base64(&b[5..]), b[4]),
        DBPTR => format!("DBPointer({}, ObjectId('{}'))", quote(&String::from_utf8_lossy(&b[4..b.len() - 13])), hex(&b[b.len() - 12..])),
        t => format!("[{}]", type_name(t)),
    }
}
fn id_like(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
impl Show {
    fn paint(&self, code: &str, s: String) -> Piece {
        let len = s.chars().count();
        Piece { s: if self.look.colors { format!("\x1b[{code}m{s}\x1b[39m") } else { s }, len }
    }
    fn text(&self, s: &str) -> Piece {
        // long text is written line by line
        if self.look.compact > 0 && s.len() > 16 && s.chars().count() + self.indent + 4 > WIDTH && s.trim_end_matches('\n').contains('\n') {
            let lines: Vec<String> = s.split_inclusive('\n').map(|l| self.paint("32", quote(l)).s).collect();
            return Piece::plain(lines.join(&format!(" +\n{}", " ".repeat(self.indent + 2))));
        }
        self.paint("32", quote(s))
    }
    fn value(&mut self, js: &mut Js, v: Val, depth: usize) -> R<Piece> {
        js.work(1)?;
        let o = match v {
            Str(s) => {
                let s = js.string(s)?;
                return Ok(self.text(&s));
            }
            Num(d) => return Ok(self.paint("33", if d == 0.0 && d.is_sign_negative() { "-0".into() } else { crate::scripts::number_text::show(d) })),
            Big(b) => return Ok(self.paint("33", format!("{}n", js.big(b)))),
            Bool(b) => return Ok(self.paint("33", b.to_string())),
            Undef | Hole | Cell(_) => return Ok(self.paint("90", "undefined".into())),
            Null => {
                let p = Piece::plain("null");
                return Ok(if self.look.colors { Piece { s: "\x1b[1mnull\x1b[22m".into(), ..p } } else { p });
            }
            Sym(k) => return Ok(self.paint("32", format!("Symbol({})", js.key_str(k)))),
            Obj(o) => o,
        };
        if self.around.contains(&o) {
            return Ok(self.paint("36", "[Circular *1]".into()));
        }
        // db and its collections are called by their names
        let mut up = js.o(o).proto;
        while up != 0 && !js.vm.open.0.is_empty() {
            if js.vm.open.0.contains(&up) {
                return js.display(v).map(Piece::plain);
            }
            up = js.o(up).proto;
        }
        match &js.o(o).kind {
            Kind::Mongo(t, b) => {
                let (t, s) = (*t, mongo(*t, b));
                return Ok(self.paint(if matches!(t, OID | BIN) { "32" } else { "33" }, s));
            }
            Kind::Native(_, Some(c @ (Class::MinKey | Class::MaxKey))) => {
                let s = if *c == Class::MinKey { "MinKey()" } else { "MaxKey()" };
                return Ok(self.paint("36", s.into()));
            }
            Kind::Func(_) | Kind::Native(..) | Kind::Bound(_) => {
                let n = js.get(v, key::NAME)?;
                let n = if let Str(s) = n { js.string(s)? } else { String::new() };
                let what = if js.fn_text(o).starts_with("class") { "class" } else { "Function" };
                return Ok(self.paint(
                    "36",
                    match (&n[..], what) {
                        ("", _) => format!("[{what} (anonymous)]"),
                        (n, "class") => format!("[class {n}]"),
                        (n, _) => format!("[Function: {n}]"),
                    },
                ));
            }
            Kind::Date(d) => {
                let s = if d.is_nan() { "Invalid Date".into() } else { format!("ISODate('{}')", iso_text(*d)) };
                return Ok(self.paint("35", s));
            }
            Kind::Regex(r) => {
                let s = format!("/{}/{}", r.src, r.flags);
                return Ok(self.paint("31", s));
            }
            Kind::Boxed(p) => {
                let p = *p;
                let t = js.class_name(o);
                let s = self.value(js, p, depth)?.s;
                return Ok(Piece::plain(format!("[{t}: {s}]")));
            }
            Kind::Error(_) => {
                let s = js.display(v)?;
                return Ok(Piece::plain(format!("[{s}]")));
            }
            _ => {}
        }
        if js.o(o).flags & DBREF != 0 || js.o(o).proto == js.vm.protos[Class::Code as usize] && js.o(o).proto != 0 {
            let is_ref = js.o(o).flags & DBREF != 0;
            let mut parts = vec![];
            for k in if is_ref { [key::REF, key::ID, key::DB] } else { [key::CODE, key::SCOPE, key::EMPTY] } {
                let x = js.get(v, k)?;
                if x != Undef {
                    self.around.push(o);
                    parts.push(self.value(js, x, depth + 1)?.s);
                    self.around.pop();
                }
            }
            return Ok(Piece::plain(format!("{}({})", if is_ref { "DBRef" } else { "Code" }, parts.join(", "))));
        }
        self.object(js, o, depth)
    }
    /// The name of the class an object is of, if that is not plain Object.
    fn class(&self, js: &mut Js, o: Id) -> R<String> {
        let p = js.o(o).proto;
        if p == 0 {
            return Ok("[Object: null prototype] ".into());
        }
        if [Class::Object, Class::Array, Class::Bson, Class::Map, Class::Set].iter().any(|c| js.vm.protos[*c as usize] == p) {
            return Ok(String::new());
        }
        let c = js.get(Obj(p), key::CONSTRUCTOR)?;
        let n = if js.callable(c) { js.get(c, key::NAME)? } else { Undef };
        Ok(match n {
            Str(s) => format!("{} ", js.string(s)?),
            _ => String::new(),
        })
    }
    fn object(&mut self, js: &mut Js, o: Id, depth: usize) -> R<Piece> {
        let class = self.class(js, o)?;
        let list = match &js.o(o).kind {
            Kind::Array(a) => Some(a.clone()),
            _ => None,
        };
        let table = match &js.o(o).kind {
            Kind::Map(t) => Some((true, t.list.iter().filter(|e| e.0 != Hole).copied().collect::<Vec<_>>())),
            Kind::Set(t) => Some((false, t.list.iter().filter(|e| e.0 != Hole).copied().collect())),
            _ => None,
        };
        let keys: Vec<Key> = js.keys(o, false, false)?.into_iter().filter(|k| list.is_none() || k.as_index().is_none()).collect();
        let (mut open, close) = if list.is_some() { (format!("{class}["), "]") } else { (format!("{class}{{"), "}") };
        if let Some((map, t)) = &table {
            open = format!("{class}{}({}) {{", if *map { "Map" } else { "Set" }, t.len());
        }
        if keys.is_empty() && list.as_ref().is_none_or(Vec::is_empty) && table.as_ref().is_none_or(|t| t.1.is_empty()) {
            return Ok(Piece::plain(open + close));
        }
        if depth > DEEPEST {
            return Ok(self.paint("36", if list.is_some() { "[Array]" } else { "[Object]" }.into()));
        }
        self.deepest = depth;
        self.around.push(o);
        self.indent += 2;
        let (mut out, mut numbers) = (vec![], true);
        let mut gap = 0;
        for x in list.iter().flatten().chain(&[Undef]).take(list.as_ref().map_or(0, |l| l.len() + 1)).enumerate() {
            let end = x.0 == list.as_ref().unwrap().len();
            if *x.1 == Hole {
                gap += 1;
                continue;
            }
            if gap > 0 {
                out.push(self.paint("90", format!("<{gap} empty item{}>", if gap > 1 { "s" } else { "" })));
                (gap, numbers) = (0, false);
            }
            if !end {
                numbers &= matches!(x.1, Num(_) | Big(_));
                out.push(self.value(js, *x.1, depth + 1)?);
            }
        }
        if let Some((map, t)) = table {
            for (k, v) in t {
                let mut p = self.value(js, k, depth + 1)?;
                if map {
                    let v = self.value(js, v, depth + 1)?;
                    p = Piece { len: p.len + v.len + 4, s: format!("{} => {}", p.s, v.s) };
                }
                out.push(p);
            }
        }
        for k in keys {
            let p = js.own(o, k)?;
            let v = match p {
                Some(p) if p.flags & ACC != 0 => self.paint("36", "[Getter]".into()),
                _ => {
                    let x = js.get(Obj(o), k)?;
                    self.value(js, x, depth + 1)?
                }
            };
            let n = js.key_str(k);
            let n = if id_like(&n) { Piece::plain(n) } else { self.paint("32", quote(&n)) };
            out.push(Piece { len: n.len + v.len + 2, s: format!("{}: {}", n.s, v.s) });
        }
        self.indent -= 2;
        self.around.pop();
        Ok(self.join(out, &open, close, list.is_some(), numbers, depth))
    }
    /// Puts the parts of an object on one line, if they fit and are simple enough, or on a line each.
    fn join(&self, mut out: Vec<Piece>, open: &str, close: &str, list: bool, numbers: bool, depth: usize) -> Piece {
        let n = out.len();
        if self.look.compact > 0 {
            if list && n > 6 {
                out = self.columns(out, numbers);
            }
            if self.deepest.saturating_sub(depth) < self.look.compact && n == out.len() {
                let len = out.iter().map(|p| p.len).sum::<usize>();
                let start = n + self.indent + open.chars().count() + 10;
                if len + n + start <= WIDTH && !out.iter().any(|p| p.s.contains('\n')) {
                    let all: Vec<String> = out.into_iter().map(|p| p.s).collect();
                    return Piece { s: format!("{open} {} {close}", all.join(", ")), len: len + 2 * (n - 1) + open.len() + close.len() + 2 };
                }
            }
        }
        let line = format!("\n{}", " ".repeat(self.indent));
        let all: Vec<String> = out.into_iter().map(|p| p.s).collect();
        Piece::plain(format!("{open}{line}  {}{line}{close}", all.join(&format!(",{line}  "))))
    }
    /// Sets many short values in columns.
    fn columns(&self, out: Vec<Piece>, numbers: bool) -> Vec<Piece> {
        let n = out.len() as f64;
        let total: usize = out.iter().map(|p| p.len + 2).sum();
        let widest = out.iter().map(|p| p.len).max().unwrap_or(0);
        let wide = widest + 2;
        if wide * 3 + self.indent >= WIDTH || !(total as f64 / wide as f64 > 5.0 || widest <= 6) || out.iter().any(|p| p.s.contains('\n')) {
            return out;
        }
        let bias = (wide as f64 - total as f64 / n).sqrt();
        let biased = (wide as f64 - 3.0 - bias).max(1.0);
        let columns = ((2.5 * biased * n).sqrt() / biased).round().min(((WIDTH - self.indent) / wide) as f64).min(4.0 * self.look.compact as f64).min(15.0) as usize;
        if columns <= 1 {
            return out;
        }
        let widths: Vec<usize> = (0..columns).map(|i| out.iter().skip(i).step_by(columns).map(|p| p.len).max().unwrap_or(0) + 2).collect();
        out.chunks(columns)
            .map(|row| {
                let mut p = Piece { s: String::new(), len: 0 };
                for (i, x) in row.iter().enumerate() {
                    let last = i + 1 == row.len();
                    let pad = " ".repeat(widths[i] - x.len - 2);
                    let sep = if last { "" } else { ", " };
                    match (numbers, last) {
                        (true, _) => p.s.extend([&pad[..], &x.s, sep]),
                        (false, true) => p.s.push_str(&x.s),
                        (false, false) => p.s.extend([&x.s[..], sep, &pad]),
                    }
                    p.len += x.len + sep.len() + if last && !numbers { 0 } else { pad.len() };
                }
                p
            })
            .collect()
    }
}
/// JSON text over several lines, as JSON.stringify writes it with an indent.
pub fn spread(s: &str, by: &str) -> String {
    let (mut o, mut depth, mut text, mut skip) = (String::new(), 0, false, false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if text {
            o.push(c);
            text = skip || c != '"';
            skip = !skip && c == '\\';
            continue;
        }
        match c {
            '{' | '[' => {
                o.push(c);
                if it.peek().is_some_and(|n| matches!(n, '}' | ']')) {
                    o.extend(it.next());
                } else {
                    depth += 1;
                    o.extend(["\n", &by.repeat(depth)]);
                }
            }
            '}' | ']' => {
                depth -= 1;
                o.extend(["\n", &by.repeat(depth)]);
                o.push(c);
            }
            ',' => o.extend([",\n", &by.repeat(depth)]),
            ':' => o.push_str(": "),
            '"' => {
                o.push(c);
                text = true;
            }
            c if c.is_whitespace() => {}
            c => o.push(c),
        }
    }
    o
}
