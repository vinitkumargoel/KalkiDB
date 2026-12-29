//! JSON for scripts.
use crate::scripts::library::array::items;
use crate::scripts::library::buffer::Buf;
use crate::scripts::library::{Class, Spec, What, f, w};
use crate::scripts::number_text;
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::name::{Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, DATA, Id, Kind};
use crate::scripts::vm::{Js, R};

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
            Num(d) => self.o.str(&if d.is_finite() { number_text::show(d) } else { "null".into() }),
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
                // a getter or toJSON may take the object out of what holds it while its parts are read
                js.vm.temp.push(v);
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
