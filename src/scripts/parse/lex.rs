//! Reads the text of scripts as tokens.
use crate::scripts::parse::tree::{Name, Text};
use crate::scripts::parse::{MOST_TOKENS, Parser, R, TOO_LONG};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Token {
    Eof,
    /// Also keywords; true when written without escapes.
    Id(Name, bool),
    Private(Name),
    P(&'static str),
    Num(f64),
    Big(Box<str>),
    Str(Text),
    /// The start or the middle of a template: text as meant, as written, and whether it ends here.
    Tpl(Option<Text>, Text, bool),
    Regex(Box<str>, Box<str>),
}
const PUNCT: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "**", "{",
    "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", "=", ".", "@",
];

pub(super) fn id_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$' || !c.is_ascii() && c.is_alphabetic()
}
pub(super) fn id_part(c: char) -> bool {
    id_start(c) || c.is_ascii_digit() || !c.is_ascii() && (c.is_alphanumeric() || c == '\u{200C}' || c == '\u{200D}')
}
/// White space as JavaScript counts it.
pub fn space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0B' | '\x0C' | '\r' | ' ' | '\u{A0}' | '\u{FEFF}' | '\u{2028}' | '\u{2029}') || !c.is_ascii() && c.is_whitespace() && c != '\u{85}'
}
impl Parser<'_> {
    pub(super) fn ch(&self) -> Option<char> {
        let b = *self.s.get(self.i)?;
        if b < 128 { Some(b as char) } else { self.src[self.i..].chars().next() }
    }
    pub(super) fn blank(&mut self) -> R<()> {
        loop {
            let Some(c) = self.ch() else { return Ok(()) };
            if space(c) {
                self.nl |= matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
                self.i += c.len_utf8();
            } else if self.s[self.i..].starts_with(b"//") || self.s[self.i..].starts_with(b"<!--") {
                while self.ch().is_some_and(|c| !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')) {
                    self.i += self.ch().unwrap().len_utf8();
                }
            } else if self.s[self.i..].starts_with(b"/*") {
                let Some(n) = self.src[self.i + 2..].find("*/") else {
                    self.at = self.i as u32;
                    return self.fail("unterminated comment");
                };
                self.nl |= self.src[self.i..self.i + 2 + n].contains(['\n', '\r']);
                self.i += n + 4;
            } else {
                return Ok(());
            }
        }
    }
    /// The text after the current token, past blanks and comments: what a look-ahead has to see. With `one_line` it stops
    /// at a line break, also one inside a comment.
    pub(super) fn ahead(&self, one_line: bool) -> &str {
        let mut s = &self.src[self.i..];
        loop {
            s = s.trim_start_matches(|c: char| space(c) && !(one_line && matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')));
            let n = comment(s);
            if n == 0 || one_line && s[..n].contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                return s;
            }
            s = &s[n..];
        }
    }
    /// Reads the next token. A slash is taken for a division; who wants a value there reads it again.
    pub(super) fn next(&mut self) -> R<Token> {
        self.end = self.i as u32;
        if !matches!(self.t, Token::P(";")) {
            self.solid = self.i;
        }
        self.nl = false;
        self.blank()?;
        self.at = self.i as u32;
        // a long script takes a while: who reads one looks at why it was refused before telling of a mistake in it
        if !self.hidden && !crate::base::work::more(8 + (self.i - self.end as usize) / 8) {
            return self.fail("interrupted");
        }
        if self.i >= self.far {
            (self.far, self.count) = (self.i + 1, self.count + 1);
            if self.count > MOST_TOKENS && !self.hidden {
                return self.fail(TOO_LONG);
            }
        }
        let t = self.token()?;
        Ok(std::mem::replace(&mut self.t, t))
    }
    pub(super) fn token(&mut self) -> R<Token> {
        let Some(c) = self.ch() else { return Ok(Token::Eof) };
        if id_start(c) || c == '\\' {
            let (n, plain) = self.ident()?;
            return Ok(Token::Id(n, plain));
        }
        if c == '#' {
            self.i += 1;
            if !self.ch().is_some_and(id_start) {
                return self.fail("illegal character U+0023");
            }
            let n = self.ident()?.0;
            let n = format!("\0#{}", self.text(n)); // no other name starts like this
            return Ok(Token::Private(self.name(&n)));
        }
        if c.is_ascii_digit() || c == '.' && self.s.get(self.i + 1).is_some_and(u8::is_ascii_digit) {
            return self.number();
        }
        if c == '"' || c == '\'' {
            self.i += 1;
            return self.string(c).map(Token::Str);
        }
        if c == '`' {
            self.i += 1;
            return self.template();
        }
        match PUNCT.iter().find(|p| self.s[self.i..].starts_with(p.as_bytes())) {
            // a?.5:1 is no chain
            Some(&"?.") if self.s.get(self.i + 2).is_some_and(u8::is_ascii_digit) => {
                self.i += 1;
                Ok(Token::P("?"))
            }
            Some(p) => {
                self.i += p.len();
                Ok(Token::P(p))
            }
            None => self.fail(format!("illegal character U+{:04X}", c as u32)),
        }
    }
    pub(super) fn ident(&mut self) -> R<(Name, bool)> {
        let from = self.i;
        while self.s.get(self.i).is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$') {
            self.i += 1;
        }
        if !self.ch().is_some_and(|c| c == '\\' || id_part(c)) {
            let s = self.src;
            return Ok((self.name(&s[from..self.i]), true));
        }
        let (mut s, mut plain) = (self.src[from..self.i].to_string(), true);
        while let Some(c) = self.ch() {
            if c == '\\' {
                plain = false;
                self.i += 1;
                if self.ch() != Some('u') {
                    return self.fail("invalid Unicode escape sequence");
                }
                self.i += 1;
                match self.hex_escape().and_then(char::from_u32) {
                    Some(c) if id_part(c) => s.push(c),
                    _ => return self.fail("invalid Unicode escape sequence"),
                }
            } else if id_part(c) {
                s.push(c);
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
        Ok((self.name(&s), plain))
    }
    /// What follows \u: four digits, or any number in braces.
    pub(super) fn hex_escape(&mut self) -> Option<u32> {
        if self.ch() == Some('{') {
            let n = self.src[self.i..].find('}')?;
            let v = u32::from_str_radix(&self.src[self.i + 1..self.i + n], 16).ok().filter(|v| *v <= 0x10FFFF)?;
            self.i += n + 1;
            return Some(v);
        }
        self.hex(4)
    }
    pub(super) fn hex(&mut self, n: usize) -> Option<u32> {
        let h = self.src.get(self.i..self.i + n).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        self.i += n;
        u32::from_str_radix(h, 16).ok()
    }
    pub(super) fn number(&mut self) -> R<Token> {
        let from = self.i;
        let base = match self.s.get(self.i + 1) {
            _ if self.s[from] != b'0' => 10,
            Some(b'x' | b'X') => 16,
            Some(b'o' | b'O') => 8,
            Some(b'b' | b'B') => 2,
            _ => 10,
        };
        let digits = |p: &mut Self, base: u32| {
            while p.s.get(p.i).is_some_and(|&b| (b as char).is_digit(base) || b == b'_') {
                p.i += 1;
            }
        };
        let out;
        if base != 10 {
            self.i += 2;
            digits(self, base);
            let t = self.src[from + 2..self.i].replace('_', "");
            if t.is_empty() {
                return self.fail("missing digits after a number's base");
            }
            if self.ch() == Some('n') {
                self.i += 1;
                out = Token::Big(self.src[from..self.i - 1].replace('_', "").into());
            } else {
                out = Token::Num(radix(&t, base));
            }
        } else {
            digits(self, 10);
            let whole = &self.s[from..self.i];
            if whole.len() > 1 && whole[0] == b'0' && whole.iter().all(|b| (b'0'..b'8').contains(b)) {
                if self.strict() {
                    return self.fail("\"0\"-prefixed octal literals are deprecated; use the \"0o\" prefix instead");
                }
                out = Token::Num(radix(&self.src[from + 1..self.i], 8));
            } else if self.ch() == Some('n') {
                self.i += 1;
                out = Token::Big(self.src[from..self.i - 1].replace('_', "").into());
            } else {
                if self.ch() == Some('.') {
                    self.i += 1;
                    digits(self, 10);
                }
                if matches!(self.ch(), Some('e' | 'E')) {
                    self.i += 1;
                    if matches!(self.ch(), Some('+' | '-')) {
                        self.i += 1;
                    }
                    if !self.ch().is_some_and(|c| c.is_ascii_digit()) {
                        return self.fail("missing exponent");
                    }
                    digits(self, 10);
                }
                out = Token::Num(self.src[from..self.i].replace('_', "").parse().unwrap_or(f64::NAN));
            }
        }
        if self.ch().is_some_and(id_part) {
            return self.fail("identifier starts immediately after numeric literal");
        }
        Ok(out)
    }
    /// Reads one character of a string or template after a backslash. None: it cannot be read.
    pub(super) fn escape(&mut self, u: &mut Vec<u16>, tpl: bool) -> Option<()> {
        let c = self.ch()?;
        self.i += c.len_utf8();
        let c = match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'b' => '\x08',
            'f' => '\x0C',
            'v' => '\x0B',
            '\r' => {
                if self.ch() == Some('\n') {
                    self.i += 1;
                }
                return Some(());
            }
            '\n' | '\u{2028}' | '\u{2029}' => return Some(()),
            'x' => char::from_u32(self.hex(2)?)?,
            'u' => {
                let v = self.hex_escape()?;
                match char::from_u32(v) {
                    Some(c) => u.extend_from_slice(c.encode_utf16(&mut [0; 2])),
                    None => u.push(v as u16),
                }
                return Some(());
            }
            '0'..='7' => {
                let mut v = c as u32 - 48;
                let more = self.ch().is_some_and(|c| c.is_ascii_digit());
                if (tpl || self.strict()) && (more || v > 0) {
                    return None;
                }
                while v < 32 && self.ch().is_some_and(|c| c.is_digit(8)) {
                    v = v * 8 + self.ch()? as u32 - 48;
                    self.i += 1;
                }
                char::from_u32(v)?
            }
            c => c,
        };
        u.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        Some(())
    }
    pub(super) fn string(&mut self, q: char) -> R<Text> {
        let from = self.i;
        while self.s.get(self.i).is_some_and(|&b| b != q as u8 && b != b'\\' && b != b'\n' && b != b'\r' && b < 128) {
            self.i += 1;
        }
        if self.ch() == Some(q) {
            self.i += 1;
            return Ok(Text::A(self.s[from..self.i - 1].into()));
        }
        let mut u: Vec<u16> = self.s[from..self.i].iter().map(|&b| b as u16).collect();
        loop {
            let Some(c) = self.ch() else { return self.fail(format!("{q}{q} literal not terminated before end of script")) };
            if matches!(c, '\n' | '\r') {
                return self.fail(format!("{q}{q} string literal contains an unescaped line break"));
            }
            self.i += c.len_utf8();
            if c == q {
                return Ok(Text::wide(u));
            }
            if c == '\\' {
                if self.escape(&mut u, false).is_none() {
                    return self.fail("malformed escape sequence in a string");
                }
            } else {
                u.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
    }
    pub(super) fn template(&mut self) -> R<Token> {
        let (mut u, mut raw, mut good) = (vec![], String::new(), true);
        loop {
            let Some(c) = self.ch() else { return self.fail("`` literal not terminated before end of script") };
            self.i += c.len_utf8();
            match c {
                '`' => return Ok(Token::Tpl(good.then(|| Text::wide(u)), Text::new(&raw), true)),
                '$' if self.ch() == Some('{') => {
                    self.i += 1;
                    return Ok(Token::Tpl(good.then(|| Text::wide(u)), Text::new(&raw), false));
                }
                '\\' => {
                    let from = self.i - 1;
                    good &= self.escape(&mut u, true).is_some();
                    raw.push_str(&self.src[from..self.i]);
                }
                '\r' => {
                    if self.ch() == Some('\n') {
                        self.i += 1;
                    }
                    u.push(10);
                    raw.push('\n');
                }
                c => {
                    u.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                    raw.push(c);
                }
            }
        }
    }
    pub(super) fn regex(&mut self) -> R<Token> {
        self.i += 1;
        let from = self.i;
        let mut set = false;
        loop {
            match self.ch() {
                None | Some('\n' | '\r') => return self.fail("unterminated regular expression literal"),
                Some('/') if !set => break,
                Some(c) => {
                    match c {
                        '[' => set = true,
                        ']' => set = false,
                        '\\' => self.i += 1,
                        _ => {}
                    }
                    self.i += self.ch().map_or(1, char::len_utf8);
                }
            }
        }
        let body = &self.src[from..self.i];
        self.i += 1;
        let f = self.i;
        while self.ch().is_some_and(id_part) {
            self.i += self.ch().unwrap().len_utf8();
        }
        Ok(Token::Regex(body.into(), self.src[f..self.i].into()))
    }
}
/// How long the comment is that `s` starts with: 0 when it starts with none, or with one that never ends.
pub(super) fn comment(s: &str) -> usize {
    if s.starts_with("//") || s.starts_with("<!--") {
        s.find(['\n', '\r', '\u{2028}', '\u{2029}']).unwrap_or(s.len())
    } else if let Some(rest) = s.strip_prefix("/*") {
        rest.find("*/").map_or(0, |n| n + 4)
    } else {
        0
    }
}
/// Digits in a base as a number.
pub fn radix(s: &str, base: u32) -> f64 {
    if let Ok(n) = u64::from_str_radix(s, base) {
        return n as f64;
    }
    s.chars().fold(0.0, |n, c| n * base as f64 + c.to_digit(base).unwrap_or(0) as f64)
}
