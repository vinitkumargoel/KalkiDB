//! Translates the Snowball programs next to this file into the rules `stem.rs` runs. Only tests build it: one checks that
//! rules.bin is what the programs give, and writes it when WRITE_STEM_RULES is set.
use super::*;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
enum T {
    W(String),
    S(Vec<char>),
    N(u16),
}
/// Splits a program into words, numbers and strings, with its string definitions filled in.
fn tokens(src: &str) -> Vec<T> {
    let s: Vec<char> = src.chars().collect();
    let (mut defs, mut out, mut i) = (HashMap::<String, Vec<char>>::new(), vec![], 0);
    let word = |i: &mut usize, f: &dyn Fn(char) -> bool| {
        let from = *i;
        while *i < s.len() && f(s[*i]) {
            *i += 1;
        }
        s[from..*i].iter().collect::<String>()
    };
    let blank = |i: &mut usize| word(i, &char::is_whitespace);
    while i < s.len() {
        let two: String = s[i..s.len().min(i + 2)].iter().collect();
        match s[i] {
            c if c.is_whitespace() => i += 1,
            _ if two == "//" => drop(word(&mut i, &|c| c != '\n')),
            _ if two == "/*" => i += 2 + s[i + 2..].windows(2).position(|w| w == ['*', '/']).unwrap() + 2,
            '\'' => {
                i += 1;
                let mut v = vec![];
                while s[i] != '\'' {
                    if s[i] == '{' {
                        i += 1;
                        let name = word(&mut i, &|c| c != '}');
                        v.extend(defs.get(&name).cloned().unwrap_or_else(|| name.chars().collect()));
                    } else {
                        v.push(s[i]);
                    }
                    i += 1;
                }
                i += 1;
                out.push(T::S(v));
            }
            c if c.is_ascii_digit() => out.push(T::N(word(&mut i, &|c| c.is_ascii_digit()).parse().unwrap())),
            c if c.is_ascii_alphabetic() => match &word(&mut i, &|c| c.is_ascii_alphanumeric() || c == '_')[..] {
                "stringescapes" => {
                    word(&mut i, &|c| c != '}');
                    i += 1;
                }
                "stringdef" => {
                    blank(&mut i);
                    let name = word(&mut i, &|c| !c.is_whitespace());
                    blank(&mut i);
                    assert_eq!(word(&mut i, &char::is_alphabetic), "hex");
                    blank(&mut i);
                    i += 1;
                    let codes = word(&mut i, &|c| c != '\'');
                    i += 1;
                    defs.insert(name, codes.split_whitespace().map(|h| char::from_u32(u32::from_str_radix(h, 16).unwrap()).unwrap()).collect());
                }
                w => out.push(T::W(w.into())),
            },
            _ => {
                let n = if ["<=", ">=", "==", "<-", "<+", "->"].contains(&&two[..]) { 2 } else { 1 };
                out.push(T::W(s[i..i + n].iter().collect()));
                i += n;
            }
        }
    }
    out
}

#[derive(Default)]
struct C {
    t: Vec<T>,
    i: usize,
    back: bool,
    code: Vec<u8>,
    ints: Vec<String>,
    bools: Vec<String>,
    strings: Vec<String>,
    groups: HashMap<String, Vec<char>>,
    /// Names whose address goes into the code at a place, once all is laid out.
    calls: Vec<(usize, String)>,
    places: HashMap<String, usize>,
    /// The next among has been searched already.
    found: bool,
}
impl C {
    fn next(&mut self) -> T {
        self.i += 1;
        self.t[self.i - 1].clone()
    }
    fn word(&mut self) -> String {
        let T::W(w) = self.next() else { panic!("a word expected at {:?}", &self.t[self.i - 1..]) };
        w
    }
    fn is(&self, w: &str) -> bool {
        matches!(self.t.get(self.i), Some(T::W(x)) if x == w)
    }
    fn eat(&mut self, w: &str) -> bool {
        let y = self.is(w);
        self.i += y as usize;
        y
    }
    fn op(&mut self, op: u8) {
        self.code.push(op | if self.back { BACK } else { 0 });
    }
    /// Writes what f does behind its length.
    fn sized(&mut self, f: impl FnOnce(&mut C)) {
        let at = self.code.len();
        self.code.extend([0, 0]);
        f(self);
        let n = (self.code.len() - at - 2) as u16;
        self.code[at..at + 2].copy_from_slice(&n.to_le_bytes());
    }
    fn text(&mut self, op: u8, s: &[char]) {
        let s: String = s.iter().collect();
        self.op(op);
        self.code.push(s.len() as u8);
        self.code.extend(s.bytes());
    }
    fn index(&self, list: &[String], w: &str) -> u8 {
        list.iter().position(|x| x == w).unwrap_or_else(|| panic!("{w} is not known")) as u8
    }
    fn refer(&mut self, name: &str) {
        self.calls.push((self.code.len(), name.into()));
        self.code.extend([0, 0]);
    }
    fn program(&mut self) {
        while self.i < self.t.len() {
            match &self.word()[..] {
                "routines" | "externals" => drop(self.names()),
                "groupings" => drop(self.names()),
                "integers" => self.ints = self.names(),
                "booleans" => self.bools = self.names(),
                "strings" => self.strings = self.names(),
                "backwardmode" => {
                    self.back = true;
                    self.i += 1;
                }
                ")" => self.back = false,
                "define" => self.define(),
                w => panic!("unexpected {w}"),
            }
        }
    }
    fn names(&mut self) -> Vec<String> {
        self.i += 1;
        let mut v = vec![];
        while !self.eat(")") {
            v.push(self.word());
        }
        v
    }
    fn define(&mut self) {
        let name = self.word();
        if self.eat("as") {
            self.places.insert(name, self.code.len());
            return self.sized(C::single);
        }
        let mut set: Vec<char> = vec![];
        loop {
            let v = match self.next() {
                T::S(v) => v,
                T::W(w) => self.groups[&w].clone(),
                t => panic!("unexpected {t:?}"),
            };
            match self.t[self.i - 2] {
                T::W(ref w) if w == "-" => set.retain(|c| !v.contains(c)),
                _ => set.extend(v),
            }
            if !self.eat("+") && !self.eat("-") {
                break;
            }
        }
        self.groups.insert(name, set);
    }
    /// One command with the `and`s and `or`s that follow it.
    fn unit(&mut self) {
        let (at, calls) = (self.code.len(), self.calls.len());
        self.single();
        while self.is("or") || self.is("and") {
            let w = self.word();
            // the first part moves behind the command that holds it
            let n = (self.code.len() - at) as u16;
            let dir = if self.back { BACK } else { 0 };
            self.code.splice(at..at, [dir | if w == "or" { OR } else { AND }, 0, 0, n as u8, (n >> 8) as u8]);
            self.calls[calls..].iter_mut().for_each(|x| x.0 += 5);
            self.sized(C::single);
            while self.eat(&w) {
                self.sized(C::single);
            }
            let n = (self.code.len() - at - 3) as u16;
            self.code[at + 1..at + 3].copy_from_slice(&n.to_le_bytes());
        }
    }
    fn body(&mut self, op: u8) {
        self.op(op);
        self.sized(C::single);
    }
    fn single(&mut self) {
        let w = match self.next() {
            T::S(s) => return self.text(LIT, &s),
            T::W(w) => w,
            t => panic!("unexpected {t:?}"),
        };
        match &w[..] {
            "(" => {
                while !self.eat(")") {
                    self.unit();
                }
            }
            "do" => self.body(DO),
            "try" => self.body(TRY),
            "test" => self.body(TEST),
            "not" => self.body(NOT),
            "fail" => self.body(FAIL),
            "repeat" => {
                self.op(REPEAT);
                self.code.push(0);
                self.sized(C::single);
            }
            "atleast" => {
                let T::N(n) = self.next() else { panic!() };
                self.op(REPEAT);
                self.code.push(n as u8);
                self.sized(C::single);
            }
            "goto" | "gopast" => self.go(&w),
            "backwards" => {
                self.op(BACKWARDS);
                self.back = true;
                self.sized(C::single);
                self.back = false;
            }
            "setlimit" => {
                self.op(SETLIMIT);
                self.sized(|c| {
                    c.sized(C::single);
                    assert!(c.eat("for"));
                    c.sized(C::single);
                });
            }
            "next" => self.op(NEXT),
            "hop" => {
                let T::N(n) = self.next() else { panic!() };
                (0..n).for_each(|_| self.op(NEXT));
                assert!(n < 4);
            }
            "[" => self.op(if self.back { KET } else { BRA }),
            "]" => self.op(if self.back { BRA } else { KET }),
            "delete" => self.text(SLICE, &[]),
            "<-" | "<+" => match self.next() {
                T::S(s) => self.text(if w == "<-" { SLICE } else { INSERT }, &s),
                T::W(_) => self.op(INSERT_VAR),
                t => panic!("unexpected {t:?}"),
            },
            "->" => {
                self.i += 1;
                self.op(KEEP);
            }
            "set" | "unset" => {
                let b = self.word();
                let b = self.index(&self.bools, &b);
                self.op(if w == "set" { SET } else { UNSET });
                self.code.push(b);
            }
            "setmark" | "tomark" | "atmark" => {
                let v = self.word();
                let v = self.index(&self.ints, &v);
                self.op(match &w[..] {
                    "setmark" => SETMARK,
                    "tomark" => TOMARK,
                    _ => ATMARK,
                });
                self.code.push(v);
            }
            "true" => {}
            "atlimit" => self.op(ATLIMIT),
            "tolimit" => self.op(TOLIMIT),
            "$" => self.number(),
            "substring" => self.substring(),
            "among" => self.among(),
            "non" => {
                self.i += 1;
                let g = self.word();
                self.op(NON);
                self.refer(&g);
            }
            _ if self.bools.contains(&w) => {
                self.op(IS);
                self.code.push(self.index(&self.bools, &w));
            }
            _ if self.strings.contains(&w) => self.op(VAR),
            _ => {
                self.op(if self.groups.contains_key(&w) { GROUP } else { CALL });
                self.refer(&w);
            }
        }
    }
    fn go(&mut self, w: &str) {
        let non = self.is("non");
        let name = if let Some(T::W(w)) = self.t.get(self.i + if non { 2 } else { 0 }) { w.clone() } else { String::new() };
        if !self.groups.contains_key(&name) {
            return self.body(if w == "goto" { GOTO } else { GOPAST });
        }
        self.i += if non { 3 } else { 1 };
        // the last bit asks for a letter outside the group
        self.op(if w == "goto" { GOTO_GROUP } else { GOPAST_GROUP });
        self.code.push(non as u8);
        self.refer(&name);
    }
    /// `$x = ...` and the comparisons.
    fn number(&mut self) {
        let x = self.word();
        let how = self.word();
        self.op(NUM);
        self.code.push(["=", "==", "<", "<="].iter().position(|h| *h == how).unwrap() as u8);
        self.code.push(self.index(&self.ints, &x));
        let v = match self.next() {
            T::N(n) => [0, n as u8],
            T::W(w) if w == "limit" => [1, 0],
            T::W(w) if w == "cursor" => [2, 0],
            T::W(w) => [3, self.index(&self.ints, &w)],
            t => panic!("unexpected {t:?}"),
        };
        self.code.extend(v);
    }
    /// The search of the next among, which may stand some way behind.
    fn substring(&mut self) {
        let at = self.i;
        while !self.eat("among") {
            self.i += 1;
        }
        let list = self.list();
        self.find(list.0);
        self.i = at;
        self.found = true;
    }
    fn among(&mut self) {
        let (strings, first, actions) = self.list();
        let end = self.i;
        if !std::mem::take(&mut self.found) {
            self.find(strings);
        }
        if let Some(i) = first {
            self.i = i;
            self.single();
        }
        if !actions.is_empty() {
            self.op(ACT);
            self.sized(|c| {
                for a in actions {
                    c.i = a;
                    c.sized(C::single);
                }
            });
        }
        self.i = end;
    }
    /// Reads an among: its strings with the number of their action and the name of their condition, the place of what
    /// all have in common and those of the actions.
    fn list(&mut self) -> (Vec<(Vec<u8>, u8, String)>, Option<usize>, Vec<usize>) {
        assert!(self.eat("("));
        let (mut v, mut open, mut first, mut acts) = (vec![], 0, None, vec![]);
        loop {
            match self.next() {
                T::S(s) => v.push((s.iter().collect::<String>().into_bytes(), 0, String::new())),
                T::W(w) if w == ")" => return (v, first, acts),
                T::W(w) if w == "(" => {
                    if v.is_empty() {
                        first = Some(self.i - 1);
                    } else {
                        acts.push(self.i - 1);
                        v[open..].iter_mut().for_each(|x| x.1 = acts.len() as u8);
                        open = v.len();
                    }
                    let mut n = 1;
                    while n > 0 {
                        n += self.is("(") as i32 - self.is(")") as i32;
                        self.i += 1;
                    }
                }
                T::W(w) => v.last_mut().unwrap().2 = w,
                t => panic!("unexpected {t:?}"),
            }
        }
    }
    fn find(&mut self, mut v: Vec<(Vec<u8>, u8, String)>) {
        if self.back {
            v.iter_mut().for_each(|x| x.0.reverse());
        }
        v.sort();
        self.op(FIND);
        self.sized(|c| {
            c.code.extend(v.iter().fold(0u32, |m, x| m | x.0.first().map_or(u32::MAX, |b| 1 << (b & 31))).to_le_bytes());
            c.code.push(v.len() as u8);
            let mut pos = 0u16;
            for (s, act, cond) in &v {
                c.code.extend(pos.to_le_bytes());
                c.code.extend([s.len() as u8, *act]);
                if cond.is_empty() {
                    c.code.extend([0, 0])
                } else {
                    c.refer(cond)
                }
                pos += s.len() as u16;
            }
            v.iter().for_each(|x| c.code.extend(&x.0));
        });
    }
}
fn group(set: &[char]) -> Vec<u8> {
    let (lo, hi) = (*set.iter().min().unwrap() as usize & !7, *set.iter().max().unwrap() as usize);
    let mut v = vec![0; 3 + (hi - lo) / 8 + 1];
    v[..2].copy_from_slice(&(lo as u16).to_le_bytes());
    v[2] = (v.len() - 3) as u8;
    for &c in set {
        v[3 + (c as usize - lo) / 8] |= 1 << (c as usize % 8);
    }
    v
}
/// One language's rules: two bytes with the place of `stem`, then routines, sizes in front, and groupings.
pub fn compile(src: &str) -> Vec<u8> {
    let mut c = C { t: tokens(src), code: vec![0, 0], ..Default::default() };
    c.program();
    let mut groups: Vec<_> = std::mem::take(&mut c.groups).into_iter().collect();
    groups.sort();
    for (name, set) in groups {
        c.places.insert(name, c.code.len());
        c.code.extend(group(&set));
    }
    c.calls.push((0, "stem".into()));
    for (at, name) in &c.calls {
        c.code[*at..at + 2].copy_from_slice(&(*c.places.get(name).unwrap_or_else(|| panic!("{name} is not defined")) as u16).to_le_bytes());
    }
    c.code
}
