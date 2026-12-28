//! The parser: from the text of a pattern to its tree.
use super::*;

pub(super) type R<T> = Result<T, String>;
pub(super) const DIGIT: [u32; 2] = [48, 58];
pub(super) const WORD: [u32; 8] = [48, 58, 65, 91, 95, 96, 97, 123];
pub(super) const SPACE: [u32; 4] = [9, 14, 32, 33];
pub(super) const BLANK: [u32; 14] = [9, 10, 32, 33, 0xA0, 0xA1, 0x1680, 0x1681, 0x180E, 0x180F, 0x2000, 0x200B, 0x202F, 0x2030];
pub(super) const BLANK2: [u32; 4] = [0x205F, 0x2060, 0x3000, 0x3001];
pub(super) const VERTICAL: [u32; 6] = [10, 14, 0x85, 0x86, 0x2028, 0x202A];
pub(super) const EXPECT_NAME: &str = "subpattern name expected";
pub(super) const NO_GROUP: &str = "reference to non-existent subpattern";
pub(super) const NO_CLOSE: &str = "missing closing parenthesis";
pub(super) const NO_QUANT: &str = "quantifier does not follow a repeatable item";
pub(super) const NO_ESCAPE: &str = "PCRE2 does not support \\F, \\L, \\l, \\N{name}, \\U, or \\u";
pub(super) const TOO_BIG: &str = "character code point value in \\x{} or \\o{} is too large";
pub(super) const NOT_FIXED: &str = "lookbehind assertion is not fixed length";
pub(super) const LONG_NUMBER: &str = "subpattern number is too big";
pub(super) const BAD_RANGE: &str = "invalid range in character class";
pub(super) const BAD_G: &str = "\\g is not followed by a braced, angle-bracketed, or quoted name/number or by a plain number";
pub(super) const BAD_COND: &str = "assertion expected after (?( or (?(?C)";

pub(super) fn e<T>(m: &str) -> R<T> {
    Err(m.into())
}
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Opts {
    pub(super) i: bool,
    pub(super) m: bool,
    pub(super) s: bool,
    pub(super) x: bool,
    pub(super) xx: bool,
    pub(super) no_groups: bool,
    pub(super) dup_names: bool,
    pub(super) ungreedy: bool,
}
pub(super) struct P {
    pub(super) s: Vec<char>,
    pub(super) i: usize,
    pub(super) o: Opts,
    pub(super) groups: usize,
    pub(super) names: Vec<(String, usize)>,
    pub(super) sets: Vec<Points>,
    pub(super) depth: usize,
    pub(super) ucp: bool,
    pub(super) nl: Nl,
    pub(super) accepts: bool,
    /// A complaint that waits until the whole pattern is read.
    pub(super) late: Option<&'static str>,
}
pub(super) enum Esc {
    Char(char),
    Set(Points),
    N(N),
    /// A reference by number to a group that may come later.
    Nothing,
}

impl P {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn at(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        let y = self.peek() == Some(c);
        self.i += y as usize;
        y
    }
    fn looking(&self, t: &str) -> bool {
        t.chars().enumerate().all(|(k, c)| self.at(k) == Some(c))
    }
    fn take(&mut self, t: &str) -> bool {
        let y = self.looking(t);
        self.i += if y { t.chars().count() } else { 0 };
        y
    }
    /// Verbs at the very start that set options.
    pub(super) fn leading(&mut self) -> R<bool> {
        let mut not_empty = false;
        'more: while self.looking("(*") {
            for (t, nl) in [("CR", Nl::Cr), ("LF", Nl::Lf), ("CRLF", Nl::CrLf), ("ANY", Nl::Any), ("NUL", Nl::Nul), ("ANYCRLF", Nl::AnyCrLf)] {
                if self.take(&format!("(*{t})")) {
                    self.nl = nl;
                    continue 'more;
                }
            }
            for t in ["UTF", "UTF8", "NO_AUTO_POSSESS", "NO_START_OPT", "NO_JIT", "NO_DOTSTAR_ANCHOR", "BSR_UNICODE"] {
                if self.take(&format!("(*{t})")) {
                    continue 'more;
                }
            }
            for t in ["NOTEMPTY", "NOTEMPTY_ATSTART"] {
                if self.take(&format!("(*{t})")) {
                    not_empty = true;
                    continue 'more;
                }
            }
            for t in ["LIMIT_MATCH=", "LIMIT_DEPTH=", "LIMIT_HEAP=", "LIMIT_RECURSION="] {
                let was = self.i;
                if self.take("(*") && self.take(t) && matches!(self.number(u32::MAX as usize, "")?, Some(_)) && self.eat(')') {
                    continue 'more;
                }
                self.i = was;
            }
            if !self.take("(*UCP)") {
                break;
            }
            self.ucp = true;
        }
        Ok(not_empty)
    }
    fn number(&mut self, max: usize, m: &str) -> R<Option<usize>> {
        let mut n = None;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
            n = Some(n.unwrap_or(0) * 10 + d as usize);
            if n > Some(max) {
                return e(m);
            }
            self.i += 1;
        }
        Ok(n)
    }
    /// A group's number, which a sign makes relative to here.
    fn group_number(&mut self) -> R<Option<usize>> {
        let was = self.i;
        let sign = self.peek().filter(|c| matches!(c, '+' | '-'));
        self.i += sign.is_some() as usize;
        let Some(n) = self.number(65535, LONG_NUMBER)? else {
            self.i = was;
            return Ok(None);
        };
        Ok(Some(match sign {
            Some(_) if n == 0 => return e("a relative value of zero is not allowed"),
            Some('+') => self.groups + n,
            Some(_) if n > self.groups => return e(NO_GROUP),
            Some(_) => self.groups - n + 1,
            None => n,
        }))
    }
    fn name(&mut self, end: char) -> R<String> {
        let name = self.bare_name()?;
        if self.eat(end) { Ok(name) } else { e("syntax error in subpattern name (missing terminator?)") }
    }
    fn bare_name(&mut self) -> R<String> {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            let digit = if c.is_ascii() { c.is_ascii_digit() } else { uni::has(&uni::set(uni::DIGIT), c as u32) };
            if digit && name.is_empty() {
                return e("subpattern name must start with a non-digit");
            }
            if !(digit || c == '_' || if c.is_ascii() { c.is_ascii_alphabetic() } else { uni::has(&uni::set(uni::LETTER), c as u32) }) {
                break;
            }
            name.push(c);
            self.i += 1;
            if name.len() > 32 {
                return e("subpattern name is too long (maximum 32 code units)");
            }
        }
        if name.is_empty() { e(EXPECT_NAME) } else { Ok(name) }
    }
    fn set(&mut self, s: Points) -> N {
        N::Set(self.sets.iter().position(|x| *x == s).unwrap_or_else(|| {
            self.sets.push(s);
            self.sets.len() - 1
        }) as u32)
    }
    pub(super) fn alt(&mut self) -> R<N> {
        let mut alts = vec![self.seq()?];
        while self.eat('|') {
            alts.push(self.seq()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { N::Alt(alts) })
    }
    /// What is between here and the closing parenthesis.
    fn deeper(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > 250 { e("parentheses are too deeply nested") } else { Ok(()) }
    }
    fn inside(&mut self) -> R<N> {
        self.deeper()?;
        let o = self.o;
        let n = self.alt()?;
        self.o = o;
        self.depth -= 1;
        if self.eat(')') { Ok(n) } else { e(NO_CLOSE) }
    }
    fn is_space(c: char) -> bool {
        matches!(c, '\t'..='\r' | ' ' | '\u{85}' | '\u{200E}' | '\u{200F}' | '\u{2028}' | '\u{2029}')
    }
    /// Skips what stands between an item and its quantifier without being an item.
    fn skip(&mut self) -> R<()> {
        loop {
            match self.peek() {
                Some(c) if self.o.x && Self::is_space(c) => self.i += 1,
                Some('#') if self.o.x => {
                    while let Some(c) = self.peek() {
                        self.i += 1;
                        if match self.nl {
                            Nl::Lf => c == '\n',
                            Nl::Cr => c == '\r',
                            Nl::Nul => c == '\0',
                            Nl::CrLf => c == '\r' && self.eat('\n'),
                            Nl::AnyCrLf => c == '\n' || c == '\r',
                            Nl::Any => uni::has(&VERTICAL, c as u32),
                        } {
                            break;
                        }
                    }
                }
                Some('\\') if self.at(1) == Some('E') => self.i += 2,
                Some('\\') if self.looking("\\Q\\E") => self.i += 4,
                Some('(') if self.looking("(?#") => {
                    self.i += 3;
                    while !self.eat(')') {
                        if self.peek().is_none() {
                            return e("missing ) after (?# comment");
                        }
                        self.i += 1;
                    }
                }
                _ => return Ok(()),
            }
        }
    }
    fn seq(&mut self) -> R<N> {
        let mut v = vec![];
        loop {
            self.skip()?;
            let Some(c) = self.peek() else { break };
            if c == '|' || c == ')' {
                break;
            }
            if self.take("\\Q") {
                while self.peek().is_some() && !self.looking("\\E") {
                    v.push(N::Char(self.s[self.i], self.o.i));
                    self.i += 1;
                }
                if let Some(n) = v.pop() {
                    let n = self.quant(n)?;
                    v.push(n);
                }
                continue;
            }
            let Some(a) = self.atom()? else { continue };
            v.push(self.quant(a)?);
        }
        Ok(N::Seq(v))
    }
    fn quant(&mut self, a: N) -> R<N> {
        self.skip()?;
        let (min, max) = match self.peek() {
            Some('*') => (0, u32::MAX),
            Some('+') => (1, u32::MAX),
            Some('?') => (0, 1),
            Some('{') => match self.braces()? {
                Some(r) => r,
                None => return Ok(a), // a literal brace
            },
            _ => return Ok(a),
        };
        if matches!(a, N::Is(_)) || matches!(a, N::Verb(v) if v != Verb::Accept) {
            return e(NO_QUANT);
        }
        self.i += 1;
        let how = if self.eat('+') {
            How::Possessive
        } else if self.eat('?') != self.o.ungreedy {
            How::Lazy
        } else {
            How::Greedy
        };
        // a look says the same each time
        let max = if matches!(a, N::Look(..)) { max.min(1) } else { max };
        Ok(N::Rep { n: Box::new(a), min: min.min(max), max, how })
    }
    /// {n}, {n,} or {n,m}. Leaves the position on the closing brace.
    fn braces(&mut self) -> R<Option<(u32, u32)>> {
        let digits = |mut k: usize| {
            while self.at(k).is_some_and(|c| c.is_ascii_digit()) {
                k += 1;
            }
            k
        };
        let a = digits(1);
        let b = if self.at(a) == Some(',') { digits(a + 1) } else { a };
        if a == 1 || self.at(b) != Some('}') {
            return Ok(None);
        }
        let mut num = || {
            self.i += 1;
            self.number(65535, "number too big in {} quantifier").map(|n| n.map(|n| n as u32))
        };
        let min = num()?.unwrap();
        let max = if a == b { min } else { num()?.unwrap_or(u32::MAX) };
        if max < min { e("numbers out of order in {} quantifier") } else { Ok(Some((min, max))) }
    }
    fn atom(&mut self) -> R<Option<N>> {
        let c = self.peek().unwrap();
        self.i += 1;
        Ok(Some(match c {
            '.' => N::Any(self.o.s),
            '^' => N::Is(if self.o.m { At::LineStart } else { At::Start }),
            '$' => N::Is(if self.o.m { At::LineEnd } else { At::End(true) }),
            '*' | '+' | '?' => return e(NO_QUANT),
            '{' => {
                self.i -= 1;
                if self.braces()?.is_some() {
                    return e(NO_QUANT);
                }
                self.i += 1;
                N::Char(c, false)
            }
            '[' => return self.class().map(Some),
            '(' => return self.group(),
            '\\' => match self.escape(false)? {
                Esc::Char(c) => N::Char(c, self.o.i),
                Esc::Set(s) => self.set(s),
                Esc::N(n) => n,
                Esc::Nothing => return Ok(None),
            },
            c => N::Char(c, self.o.i),
        }))
    }
    /// The parts of [ after the bracket: `[:`, `[.` or `[=` up to the same sign and `]`.
    fn posix(&self) -> Option<usize> {
        let t = self.peek().filter(|c| matches!(c, ':' | '.' | '='))?;
        let mut k = self.i + 1;
        while k + 1 < self.s.len() {
            match (self.s[k], self.s[k + 1]) {
                ('\\', ']' | '\\') => k += 1,
                (c, ']') if c == t => return Some(k),
                ('[', c) if c == t => return None,
                (']', _) => return None,
                _ => {}
            }
            k += 1;
        }
        None
    }
    fn class(&mut self) -> R<N> {
        if self.take("[:<:]]") {
            let w = self.word();
            let w = self.set(w);
            return Ok(N::Seq(vec![N::Is(At::Word(true)), N::Look(Look { ahead: true, neg: false, atomic: true }, Box::new(w))]));
        }
        if self.take("[:>:]]") {
            let w = self.word();
            let w = self.set(w);
            return Ok(N::Seq(vec![N::Is(At::Word(true)), N::Look(Look { ahead: false, neg: false, atomic: true }, Box::new(w))]));
        }
        if self.posix().is_some() {
            return e(if self.peek() == Some(':') { "POSIX named classes are supported only within a class" } else { "POSIX collating elements are not supported" });
        }
        const OPEN: &str = "missing terminating ] for character class";
        let gap = |p: &mut P| while p.take("\\E") || p.take("\\Q\\E") || p.o.xx && (p.eat(' ') || p.eat('\t')) {};
        gap(self);
        let neg = self.eat('^');
        gap(self);
        let (mut plain, mut sets): (Points, Points) = (vec![], vec![]);
        let (mut first, mut quoted) = (true, false);
        // the last single character, and whether a hyphen after it is waiting for the end of a range
        let (mut last, mut open): (Option<char>, bool) = (None, false);
        let mut singles: Vec<(u32, u32)> = vec![];
        loop {
            let c = self.peek().ok_or(OPEN)?;
            self.i += 1;
            if quoted {
                if c == '\\' && self.eat('E') {
                    quoted = false;
                    continue;
                }
            } else if c == ']' && !first {
                if open {
                    singles.push(('-' as u32, '-' as u32));
                }
                break;
            } else if self.o.xx && matches!(c, ' ' | '\t') {
                continue;
            } else if c == '\\' && self.eat('Q') {
                quoted = true;
                continue;
            } else if c == '\\' && self.eat('E') {
                continue;
            }
            let start = std::mem::replace(&mut first, false);
            let mut found = Esc::Char(c);
            if !quoted {
                if c == '-' && last.is_some() && !open && !start {
                    open = true;
                    continue;
                }
                if c == '['
                    && let Some(end) = self.posix()
                {
                    if self.peek() != Some(':') {
                        return e("POSIX collating elements are not supported");
                    }
                    self.i += 1;
                    let not = self.eat('^');
                    let name: String = self.s[self.i..end].iter().collect();
                    let s = self.posix_class(&name)?;
                    self.i = end + 2;
                    found = Esc::Set(if not { uni::xor(&s, &[0]) } else { s });
                } else if c == '\\' {
                    found = self.escape(true)?;
                }
            }
            match found {
                Esc::Char(c) => {
                    if open {
                        let lo = last.take().unwrap();
                        if lo > c {
                            return e("range out of order in character class");
                        }
                        singles.push((lo as u32, c as u32));
                        open = false;
                    } else {
                        singles.push((c as u32, c as u32));
                        last = Some(c);
                    }
                }
                Esc::Set(s) => {
                    if open || self.peek() == Some('-') && self.at(1).is_some_and(|c| c != ']') {
                        return e(BAD_RANGE);
                    }
                    sets = uni::or(&sets, &s);
                    last = None;
                }
                _ => {}
            }
        }
        singles.sort_unstable();
        for (a, b) in singles {
            match plain.last_mut() {
                Some(end) if *end >= a => *end = (*end).max(b + 1),
                _ => plain.extend([a, b + 1]),
            }
        }
        if self.o.i {
            plain = uni::caseless(&plain);
        }
        let s = if sets.is_empty() { plain } else { uni::or(&plain, &sets) };
        Ok(self.set(if neg { uni::xor(&s, &[0]) } else { s }))
    }
    fn posix_class(&self, name: &str) -> R<Points> {
        let mut name = name;
        if self.o.i && matches!(name, "lower" | "upper") {
            name = if self.ucp { "cased" } else { "alpha" };
        }
        if self.ucp {
            let marks = || [0x61C, 0x180E].into_iter().chain(0x2066..=0x2069).fold(vec![], |s: Points, c| uni::or(&s, &[c, c + 1]));
            let hidden = |p: &[&str]| p.iter().fold(vec![], |s: Points, p| uni::or(&s, &uni::property(p).unwrap()));
            let without = |s: Points, x: Points| uni::xor(&uni::or(&s, &x), &x);
            return Ok(match name {
                "alpha" => uni::set(uni::LETTER),
                "lower" => uni::set(uni::LOWER),
                "upper" => uni::set(uni::UPPER),
                "cased" => uni::property("lc").unwrap(),
                "alnum" => uni::word(false),
                "space" => uni::property("xps").unwrap(),
                "blank" => blank(),
                "cntrl" => uni::set(uni::CONTROL),
                "digit" => uni::set(uni::DIGIT),
                "word" => uni::word(true),
                "graph" => uni::xor(&uni::or(&hidden(&["z", "cc", "co", "cs", "cn"]), &marks()), &[0]),
                "print" => uni::xor(&uni::or(&hidden(&["zl", "zp", "cc", "co", "cs", "cn"]), &without(marks(), vec![0x180E, 0x180F])), &[0]),
                "punct" => uni::or(&hidden(&["p"]), &without(uni::set(35), vec![128, 0x110000])),
                "ascii" => vec![0, 128],
                "xdigit" => vec![48, 58, 65, 71, 97, 103],
                _ => return e("unknown POSIX class name"),
            });
        }
        Ok(match name {
            "alpha" => vec![65, 91, 97, 123],
            "lower" => vec![97, 123],
            "upper" => vec![65, 91],
            "alnum" => vec![48, 58, 65, 91, 97, 123],
            "ascii" => vec![0, 128],
            "blank" => vec![9, 10, 32, 33],
            "cntrl" => vec![0, 32, 127, 128],
            "digit" => DIGIT.to_vec(),
            "graph" => vec![33, 127],
            "print" => vec![32, 127],
            "punct" => vec![33, 48, 58, 65, 91, 97, 123, 127],
            "space" => SPACE.to_vec(),
            "word" => WORD.to_vec(),
            "xdigit" => vec![48, 58, 65, 71, 97, 103],
            _ => return e("unknown POSIX class name"),
        })
    }
    fn word(&self) -> Points {
        if self.ucp { uni::word(true) } else { WORD.to_vec() }
    }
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
    fn escape(&mut self, class: bool) -> R<Esc> {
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
    fn capture(&mut self, name: Option<String>) -> R<N> {
        if self.groups >= 65535 {
            return e("too many capturing groups (maximum 65535)");
        }
        self.groups += 1;
        let c = self.groups;
        if let Some(name) = name {
            if self.names.iter().any(|x| x.1 == c && x.0 != name) {
                return e("different names for subpatterns of the same number are not allowed");
            }
            match self.names.iter().find(|x| x.0 == name) {
                Some(x) if x.1 != c && !self.o.dup_names => return e("two named subpatterns have the same name (PCRE2_DUPNAMES not set)"),
                Some(x) if x.1 == c => {}
                _ => self.names.push((name, c)),
            }
        }
        Ok(N::Group(Box::new(self.inside()?), Some(c)))
    }
    fn look(&mut self, l: Look) -> R<N> {
        let n = self.inside()?;
        Ok(N::Look(l, Box::new(n)))
    }
    fn group(&mut self) -> R<Option<N>> {
        const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz_";
        if self.peek() == Some('*') && self.at(1).is_some_and(|c| LETTERS.contains(c)) {
            self.i += 1;
            return self.alpha().map(Some);
        }
        if self.peek() == Some('*') && self.at(1).is_some_and(|c| c != ')') {
            self.i += 1;
            return self.verb().map(Some);
        }
        if !self.eat('?') {
            return Ok(Some(if self.o.no_groups { N::Group(Box::new(self.inside()?), None) } else { self.capture(None)? }));
        }
        let look = |ahead, neg, atomic| Look { ahead, neg, atomic };
        let Some(c) = self.peek() else { return e(NO_CLOSE) };
        self.i += 1;
        Ok(Some(match c {
            ':' => N::Group(Box::new(self.inside()?), None),
            '|' => {
                // each alternative counts its groups from the same number
                self.deeper()?;
                let (o, from) = (self.o, self.groups);
                let (mut most, mut alts) = (from, vec![]);
                loop {
                    self.groups = from;
                    alts.push(self.seq()?);
                    most = most.max(self.groups);
                    if !self.eat('|') {
                        break;
                    }
                }
                (self.o, self.groups) = (o, most);
                self.depth -= 1;
                if !self.eat(')') {
                    return e(NO_CLOSE);
                }
                N::Group(Box::new(if alts.len() == 1 { alts.pop().unwrap() } else { N::Alt(alts) }), None)
            }
            '>' => N::Atomic(Box::new(self.inside()?)),
            '=' => self.look(look(true, false, true))?,
            '!' => self.look(look(true, true, true))?,
            '*' => self.look(look(true, false, false))?,
            '<' if self.eat('=') => self.look(look(false, false, true))?,
            '<' if self.eat('!') => self.look(look(false, true, true))?,
            '<' if self.eat('*') => self.look(look(false, false, false))?,
            '<' | '\'' => {
                let name = self.name(if c == '<' { '>' } else { c })?;
                self.capture(Some(name))?
            }
            'P' => match self.peek() {
                None => return e(NO_CLOSE),
                Some('<') => {
                    self.i += 1;
                    let name = self.name('>')?;
                    self.capture(Some(name))?
                }
                Some('=') => {
                    self.i += 1;
                    N::Back(Ref::Name(self.name(')')?), self.o.i)
                }
                Some('>') => {
                    self.i += 1;
                    N::Call(Ref::Name(self.name(')')?))
                }
                _ => return e("unrecognized character after (?P"),
            },
            '&' => N::Call(Ref::Name(self.name(')')?)),
            'R' => {
                if !self.eat(')') {
                    return e("(?R (recursive pattern call) must be followed by a closing parenthesis");
                }
                N::Call(Ref::Num(0))
            }
            'C' => return self.callout().map(|()| None),
            '(' => self.condition()?,
            '+' | '-' | '0'..='9' if c != '-' || self.peek().is_some_and(|c| c.is_ascii_digit()) => {
                self.i -= 1;
                let Some(n) = self.group_number()? else { return e("digit expected after (?+ or (?-") };
                if !self.eat(')') {
                    return e(NO_CLOSE);
                }
                N::Call(Ref::Num(n))
            }
            _ => {
                self.i -= 1;
                return self.options();
            }
        }))
    }
    fn options(&mut self) -> R<Option<N>> {
        let saved = self.o;
        let mut o = self.o;
        let hat = self.eat('^');
        if hat {
            o = Opts { dup_names: o.dup_names, ungreedy: o.ungreedy, ..Opts::default() };
        }
        let mut on = true;
        loop {
            let c = self.peek().ok_or(NO_CLOSE)?;
            self.i += 1;
            match c {
                '-' if hat || !on => return e("invalid hyphen in option setting"),
                '-' => on = false,
                'J' => o.dup_names = on,
                'U' => o.ungreedy = on,
                'i' => o.i = on,
                'm' => o.m = on,
                'n' => o.no_groups = on,
                's' => o.s = on,
                'x' => {
                    o.x = on;
                    o.xx = on && self.eat('x');
                }
                ')' => {
                    // for the rest of the group around it
                    self.o = o;
                    return Ok(None);
                }
                ':' => break,
                _ => return e("unrecognized character after (? or (?-"),
            }
        }
        self.o = o;
        let n = self.inside()?;
        self.o = saved;
        Ok(Some(N::Group(Box::new(n), None)))
    }
    fn callout(&mut self) -> R<()> {
        const CLOSE: &str = "closing parenthesis for (?C expected";
        if let Some(q) = self.peek().filter(|c| "`'\"^%#${".contains(*c)) {
            let end = if q == '{' { '}' } else { q };
            self.i += 1;
            loop {
                match self.peek() {
                    None => return e("missing terminating delimiter for callout with string argument"),
                    Some(c) if c == end => {
                        self.i += 1;
                        if !self.eat(end) {
                            break;
                        }
                    }
                    _ => self.i += 1,
                }
            }
        } else {
            self.number(255, "number after (?C is greater than 255")?;
        }
        if self.eat(')') { Ok(()) } else { e(CLOSE) }
    }
    /// (*positive_lookahead:...) and other names for what symbols say too.
    fn alpha(&mut self) -> R<N> {
        let was = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_lowercase() || c == '_') {
            self.i += 1;
        }
        let name: String = self.s[was..self.i].iter().collect();
        const UNKNOWN: &str = "(*alpha_assertion) not recognized";
        if !self.eat(':') {
            return e(UNKNOWN);
        }
        let look = |ahead, neg, atomic| Look { ahead, neg, atomic };
        match &name[..] {
            "atomic" => Ok(N::Atomic(Box::new(self.inside()?))),
            "pla" | "positive_lookahead" => self.look(look(true, false, true)),
            "nla" | "negative_lookahead" => self.look(look(true, true, true)),
            "plb" | "positive_lookbehind" => self.look(look(false, false, true)),
            "nlb" | "negative_lookbehind" => self.look(look(false, true, true)),
            "napla" | "non_atomic_positive_lookahead" => self.look(look(true, false, false)),
            "naplb" | "non_atomic_positive_lookbehind" => self.look(look(false, false, false)),
            "sr" | "script_run" | "asr" | "atomic_script_run" => e("script runs are not supported"),
            _ => e(UNKNOWN),
        }
    }
    /// Does the pattern set a mark of this name somewhere?
    fn marked(&self, name: &str) -> bool {
        let all: String = self.s.iter().collect();
        all.contains(&format!("(*MARK:{name})")) || all.contains(&format!("(*:{name})"))
    }
    fn verb(&mut self) -> R<N> {
        let was = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_uppercase()) {
            self.i += 1;
        }
        let name: String = self.s[was..self.i].iter().collect();
        let mut arg = None;
        if self.eat(':') {
            let at = self.i;
            while self.peek().is_some_and(|c| c != ')') {
                self.i += 1;
            }
            arg = Some(self.s[at..self.i].iter().collect::<String>()).filter(|n| !n.is_empty());
        }
        if !self.eat(')') {
            return e("(*VERB) not recognized or malformed");
        }
        Ok(N::Verb(match (&name[..], arg) {
            ("" | "MARK", None) => return e("(*MARK) must have an argument"),
            ("" | "MARK", _) => return Ok(N::Seq(vec![])),
            ("ACCEPT", _) => {
                self.accepts = true;
                Verb::Accept
            }
            ("F" | "FAIL", _) => Verb::Fail,
            ("COMMIT", _) => Verb::Commit,
            ("PRUNE", _) => Verb::Prune,
            ("THEN", _) => Verb::Then,
            ("SKIP", None) => Verb::Skip,
            // a name that no mark has is passed over
            ("SKIP", Some(n)) if !self.marked(&n) => return Ok(N::Seq(vec![])),
            ("SKIP", _) => return e("(*SKIP) with a name is not supported"),
            _ => return e("(*VERB) not recognized or malformed"),
        }))
    }
    fn condition(&mut self) -> R<N> {
        const CLOSE: &str = "missing closing parenthesis for condition";
        let Some(c) = self.peek() else { return e(NO_CLOSE) };
        let mut define = false;
        let test = if c == '?' || c == '*' {
            self.i -= 1; // on the parenthesis
            if self.looking("(?C") {
                self.i += 3;
                self.callout()?;
                if self.peek() != Some('(') {
                    return e(BAD_COND);
                }
            }
            self.i += 1;
            if !(self.peek() == Some('*') && self.at(1).is_some_and(|c| c.is_ascii_lowercase())) && !["?=", "?!", "?*", "?<=", "?<!", "?<*"].iter().any(|t| self.looking(t)) {
                return e(BAD_COND);
            }
            match self.group()? {
                Some(N::Look(l, n)) if l.atomic => If::Look(l, n),
                Some(N::Look(..)) => return e("atomic assertion expected after (?( or (?(?C)"),
                _ => return e(BAD_COND),
            }
        } else if let Some(n) = self.group_number()? {
            if n == 0 {
                return e(NO_GROUP);
            }
            if !self.eat(')') {
                return e(CLOSE);
            }
            If::Group(Ref::Num(n))
        } else if self.looking("VERSION") && self.at(7).is_some_and(|c| c == '>' || c == '=') {
            const BAD: &str = "syntax error or number too big in (?(VERSION condition";
            self.i += 7;
            let above = self.eat('>');
            if !self.eat('=') {
                return e(BAD);
            }
            let major = self.number(1000, BAD)?.ok_or(BAD)?;
            let mut minor = 0;
            if self.eat('.') {
                let at = self.i;
                minor = self.number(99, BAD)?.ok_or(BAD)?;
                minor *= if self.i - at == 1 { 10 } else { 1 };
            }
            if !self.eat(')') {
                return e(BAD);
            }
            let (want, have) = ((major, minor), (10, 40)); // the version MongoDB 9.0 has
            if want == have || above && want < have { If::Always } else { If::Never }
        } else if self.take("R&") {
            If::Call(Some(Ref::Name(self.name(')')?)))
        } else {
            let end = match c {
                '<' => '>',
                '\'' => '\'',
                _ => ')',
            };
            self.i += (end != ')') as usize;
            let name = self.bare_name()?;
            if !self.eat(end) {
                return e("syntax error in subpattern name (missing terminator?)");
            }
            if end != ')' && !self.eat(')') {
                return e(CLOSE);
            }
            let known = |n: &str| self.names.iter().any(|x| x.0 == n);
            match name.strip_prefix('R').filter(|r| end == ')' && r.chars().all(|c| c.is_ascii_digit()) && !known(&name)) {
                Some("") => If::Call(None),
                Some(n) => If::Call(Some(Ref::Num(n.parse().map_err(|_| LONG_NUMBER)?))),
                None if end == ')' && name == "DEFINE" && !known(&name) => {
                    define = true;
                    If::Never
                }
                None => If::Group(Ref::Name(name)),
            }
        };
        let (yes, no) = match self.inside()? {
            N::Alt(mut v) => {
                if define {
                    self.late.get_or_insert("DEFINE subpattern contains more than one branch");
                }
                if v.len() > 2 {
                    self.late.get_or_insert("conditional subpattern contains more than two branches");
                    v.truncate(2);
                }
                let no = v.pop().unwrap();
                (v.pop().unwrap(), no)
            }
            n => (n, N::Seq(vec![])),
        };
        Ok(N::If(test, Box::new(yes), Box::new(no)))
    }
    fn resolve(&mut self, r: &mut Ref) {
        match r {
            Ref::Num(n) if *n > self.groups => _ = self.late.get_or_insert(NO_GROUP),
            Ref::Name(name) => {
                let v: Vec<usize> = self.names.iter().filter(|x| x.0 == *name).map(|x| x.1).collect();
                match v.len() {
                    0 => {
                        self.late.get_or_insert(NO_GROUP);
                        *r = Ref::Num(usize::MAX);
                    }
                    1 => *r = Ref::Num(v[0]),
                    _ => *r = Ref::Any(v),
                }
            }
            _ => {}
        }
    }
    /// Turns names into numbers. Notes the first group that does not exist, or \K in a lookaround.
    pub(super) fn refs(&mut self, n: &mut N, look: bool) {
        match n {
            N::Back(r, _) | N::Call(r) => self.resolve(r),
            N::Group(n, _) | N::Atomic(n) | N::Rep { n, .. } => self.refs(n, look),
            N::Look(_, n) => self.refs(n, true),
            N::If(c, a, b) => {
                match c {
                    If::Group(r) | If::Call(Some(r)) => self.resolve(r),
                    If::Look(_, n) => self.refs(n, true),
                    _ => {}
                }
                self.refs(a, look);
                self.refs(b, look);
            }
            N::Seq(v) | N::Alt(v) => v.iter_mut().for_each(|n| self.refs(n, look)),
            N::Verb(Verb::Keep) if look => _ = self.late.get_or_insert("\\K is not allowed in lookarounds (but see PCRE2_EXTRA_ALLOW_LOOKAROUND_BSK)"),
            _ => {}
        }
    }
}
pub(super) fn blank() -> Points {
    [&BLANK[..], &BLANK2].concat()
}
impl Ref {
    pub(super) fn list(&self) -> Box<[usize]> {
        match self {
            Ref::Num(n) => [*n].into(),
            Ref::Any(v) => v[..].into(),
            Ref::Name(_) => unreachable!("names are resolved"),
        }
    }
    /// The group a call runs.
    pub(super) fn one(&self) -> usize {
        self.list()[0]
    }
}
