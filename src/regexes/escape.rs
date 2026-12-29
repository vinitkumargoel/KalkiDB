//! Reads what a backslash starts.
use crate::regexes::parse::{BAD_G, DIGIT, Esc, LONG_NUMBER, NO_ESCAPE, NO_GROUP, P, R, SPACE, TOO_BIG, VERTICAL, blank, e};
use crate::regexes::tree::{At, N, Ref, Verb};
use crate::types::unicode::{self as uni, Points};

impl P {
    fn code(&mut self, n: Option<u32>) -> R<Esc> {
        match n {
            Some(0xD800..=0xDFFF) => e("disallowed Unicode code point (>= 0xd800 && <= 0xdfff)"),
            n => n.and_then(char::from_u32).map(Esc::Char).ok_or(TOO_BIG.into()),
        }
    }
    /// Digits up to a closing brace.
    fn braced(&mut self, base: u32, m: &str) -> R<Esc> {
        if self.peek().is_none_or(|c| c == '}') {
            return e("digits missing in \\x{} or \\o{} or \\N{U+}");
        }
        let mut n = 0u32;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(base)) {
            n = n * base + d;
            if n > 0x10FFFF {
                return e(TOO_BIG);
            }
            self.i += 1;
        }
        if self.eat('}') { self.code(Some(n)) } else { e(m) }
    }
    /// What a backslash starts.
    pub(super) fn escape(&mut self, class: bool) -> R<Esc> {
        let c = self.peek().ok_or("\\ at end of pattern")?;
        self.i += 1;
        let not = |s: Points| if c.is_ascii_uppercase() { uni::xor(&s, &[0]) } else { s };
        let is = |a: At| Ok(Esc::N(N::Is(a)));
        const BAD_CLASS: &str = "escape sequence is invalid in character class";
        Ok(match c {
            'a' => Esc::Char('\x07'),
            'e' => Esc::Char('\x1B'),
            'f' => Esc::Char('\x0C'),
            'n' => Esc::Char('\n'),
            'r' => Esc::Char('\r'),
            't' => Esc::Char('\t'),
            'b' if class => Esc::Char('\x08'),
            'd' | 'D' => Esc::Set(not(if self.ucp { uni::set(uni::DIGIT) } else { DIGIT.to_vec() })),
            'w' | 'W' => Esc::Set(not(self.word())),
            's' | 'S' => Esc::Set(not(if self.ucp { uni::property("xps").unwrap() } else { SPACE.to_vec() })),
            'h' | 'H' => Esc::Set(not(blank())),
            'v' | 'V' => Esc::Set(not(VERTICAL.to_vec())),
            'p' | 'P' => {
                const BAD: &str = "malformed \\P or \\p sequence";
                let mut neg = c == 'P';
                let mut name = String::new();
                if self.eat('{') {
                    neg ^= self.eat('^');
                    loop {
                        let c = self.peek().filter(|&c| c != '\0' && name.len() < 49).ok_or(BAD)?;
                        self.i += 1;
                        match c {
                            '}' => break,
                            '_' | '-' | ' ' | '\t'..='\r' => {}
                            c => name.push(c.to_ascii_lowercase()),
                        }
                    }
                } else {
                    name.push(self.peek().filter(|c| c.is_ascii_alphabetic()).ok_or(BAD)?.to_ascii_lowercase());
                    self.i += 1;
                }
                let s = uni::property(&name).ok_or("unknown property after \\P or \\p")?;
                Esc::Set(if neg { uni::xor(&s, &[0]) } else { s })
            }
            'N' => {
                if self.eat('{') {
                    self.i -= 1;
                    let was = self.i;
                    let count = self.braces()?.is_some();
                    self.i = was;
                    if !count {
                        return if self.take("{U+") { self.braced(16, "non-hex character in \\x{} (closing brace missing?)") } else { e(NO_ESCAPE) };
                    }
                }
                if class {
                    return e("\\N is not supported in a class");
                }
                Esc::N(N::Any(false))
            }
            'c' => match self.peek() {
                None => return e("\\c at end of pattern"),
                Some(c @ ' '..='~') => {
                    self.i += 1;
                    Esc::Char((c.to_ascii_uppercase() as u8 ^ 64) as char)
                }
                _ => return e("\\c must be followed by a printable ASCII character"),
            },
            'o' => {
                if !self.eat('{') {
                    return e("missing opening brace after \\o");
                }
                return self.braced(8, "non-octal character in \\o{} (closing brace missing?)");
            }
            'x' => {
                if self.eat('{') {
                    return self.braced(16, "non-hex character in \\x{} (closing brace missing?)");
                }
                let mut n = 0;
                for _ in 0..2 {
                    if let Some(d) = self.peek().and_then(|c| c.to_digit(16)) {
                        n = n * 16 + d;
                        self.i += 1;
                    }
                }
                return self.code(Some(n));
            }
            '0'..='9' => {
                let was = self.i;
                self.i -= 1;
                if c != '0' && !class {
                    let n = self.number(65535, LONG_NUMBER)?.unwrap();
                    if n < 10 || c >= '8' || n <= self.groups {
                        return Ok(Esc::N(N::Back(Ref::Num(n), self.o.i)));
                    }
                    self.i = was - 1;
                }
                if c >= '8' {
                    self.i = was;
                    return Ok(Esc::Char(c));
                }
                let mut n = 0;
                for _ in 0..3 {
                    if let Some(d) = self.peek().and_then(|c| c.to_digit(8)) {
                        n = n * 8 + d;
                        self.i += 1;
                    }
                }
                return self.code(Some(n));
            }
            'F' | 'L' | 'l' | 'U' | 'u' => return e(NO_ESCAPE),
            'g' if class => Esc::Char('g'),
            'g' => return self.g().map(Esc::N),
            'A' | 'B' | 'b' | 'C' | 'G' | 'K' | 'R' | 'X' | 'Z' | 'z' | 'k' | 'E' if class => return e(BAD_CLASS),
            'b' | 'B' => return is(At::Word(c == 'b')),
            'A' => return is(At::Start),
            'z' => return is(At::End(false)),
            'Z' => return is(At::End(true)),
            'G' => return is(At::From),
            'K' => Esc::N(N::Verb(Verb::Keep)),
            'R' => Esc::N(N::Newline),
            'X' => Esc::N(N::Cluster),
            'C' => Esc::N(N::Any(true)),
            'k' => {
                let end = match self.peek() {
                    Some('{') => '}',
                    Some('<') => '>',
                    Some('\'') => '\'',
                    _ => return e("\\k is not followed by a braced, angle-bracketed, or quoted name"),
                };
                self.i += 1;
                Esc::N(N::Back(Ref::Name(self.name(end)?), self.o.i))
            }
            c if c.is_ascii_alphanumeric() => return e("unrecognized character follows \\"),
            c => Esc::Char(c),
        })
    }
    /// \g: a reference, or with <> and '' a call.
    fn g(&mut self) -> R<N> {
        let back = |r, p: &P| Ok(N::Back(r, p.o.i));
        match self.peek() {
            Some(q @ ('<' | '\'')) => {
                let end = if q == '<' { '>' } else { q };
                self.i += 1;
                if let Some(n) = self.group_number()? {
                    return if self.eat(end) { Ok(N::Call(Ref::Num(n))) } else { e(BAD_G) };
                }
                Ok(N::Call(Ref::Name(self.name(end)?)))
            }
            Some('{') => {
                self.i += 1;
                if let Some(n) = self.group_number()? {
                    return if !self.eat('}') {
                        e(BAD_G)
                    } else if n == 0 {
                        e(NO_GROUP)
                    } else {
                        back(Ref::Num(n), self)
                    };
                }
                let r = Ref::Name(self.name('}')?);
                back(r, self)
            }
            _ => match self.group_number()? {
                Some(0) => e(NO_GROUP),
                Some(n) => back(Ref::Num(n), self),
                None => e(BAD_G),
            },
        }
    }
}
