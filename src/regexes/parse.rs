//! The parser: from the text of a pattern to its tree.
use crate::regexes::tree::{At, How, Nl, Node, Verb};
use crate::types::unicode::{self as uni, Points};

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
pub(super) struct Parser {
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
    /// The pattern names a line feed or a carriage return: it may want to begin between the two.
    pub(super) names_newline: bool,
    /// A complaint that waits until the whole pattern is read.
    pub(super) late: Option<&'static str>,
}
pub(super) enum Esc {
    Char(char),
    Set(Points),
    Node(Node),
}

impl Parser {
    pub(super) fn new(pat: &str, opts: &str) -> Parser {
        let has = |c| opts.contains(c);
        let o = Opts { i: has('i'), m: has('m'), s: has('s'), x: has('x'), ..Opts::default() };
        Parser { s: pat.chars().collect(), i: 0, o, groups: 0, names: vec![], sets: vec![], depth: 0, ucp: false, nl: Nl::Lf, accepts: false, names_newline: false, late: None }
    }
    /// The tree of the whole pattern, with groups as numbers.
    pub(super) fn whole(&mut self) -> R<Node> {
        let mut n = self.alt()?;
        if self.i < self.s.len() {
            return e("unmatched closing parenthesis");
        }
        if n.compiled().saturating_add(7) > 1 << 16 {
            return e("regular expression is too large");
        }
        // a group that is not there counts for more than what was put off before
        let late = self.late.take();
        self.refs(&mut n, false);
        self.late = self.late.or(late);
        Ok(n)
    }
    pub(super) fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    pub(super) fn at(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }
    pub(super) fn eat(&mut self, c: char) -> bool {
        let y = self.peek() == Some(c);
        self.i += y as usize;
        y
    }
    pub(super) fn looking(&self, t: &str) -> bool {
        t.chars().enumerate().all(|(k, c)| self.at(k) == Some(c))
    }
    pub(super) fn take(&mut self, t: &str) -> bool {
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
    pub(super) fn number(&mut self, max: usize, m: &str) -> R<Option<usize>> {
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
    pub(super) fn group_number(&mut self) -> R<Option<usize>> {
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
    pub(super) fn name(&mut self, end: char) -> R<String> {
        let name = self.bare_name()?;
        if self.eat(end) { Ok(name) } else { e("syntax error in subpattern name (missing terminator?)") }
    }
    pub(super) fn bare_name(&mut self) -> R<String> {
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
    pub(super) fn set(&mut self, s: Points) -> Node {
        Node::Set(self.sets.iter().position(|x| *x == s).unwrap_or_else(|| {
            self.sets.push(s);
            self.sets.len() - 1
        }) as u32)
    }
    pub(super) fn alt(&mut self) -> R<Node> {
        let mut alts = vec![self.seq()?];
        while self.eat('|') {
            alts.push(self.seq()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) })
    }
    /// What is between here and the closing parenthesis.
    pub(super) fn deeper(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > 250 { e("parentheses are too deeply nested") } else { Ok(()) }
    }
    pub(super) fn inside(&mut self) -> R<Node> {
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
    pub(super) fn seq(&mut self) -> R<Node> {
        let mut v = vec![];
        loop {
            self.skip()?;
            let Some(c) = self.peek() else { break };
            if c == '|' || c == ')' {
                break;
            }
            if self.take("\\Q") {
                while self.peek().is_some() && !self.looking("\\E") {
                    v.push(Node::Char(self.s[self.i], self.o.i));
                    self.names_newline |= matches!(self.s[self.i], '\r' | '\n');
                    self.i += 1;
                }
                if let Some(n) = v.pop() {
                    let n = self.quant(n)?;
                    v.push(n);
                }
                continue;
            }
            let Some(a) = self.atom()? else { continue };
            self.names_newline |= matches!(a, Node::Char('\r' | '\n', _));
            v.push(self.quant(a)?);
        }
        Ok(Node::Seq(v))
    }
    fn quant(&mut self, a: Node) -> R<Node> {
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
        if matches!(a, Node::Is(_)) || matches!(a, Node::Verb(v) if v != Verb::Accept) {
            return e(NO_QUANT);
        }
        self.i += 1;
        // comments may stand before the sign that makes it lazy or possessive too
        self.skip()?;
        let how = if self.eat('+') {
            How::Possessive
        } else if self.eat('?') != self.o.ungreedy {
            How::Lazy
        } else {
            How::Greedy
        };
        // a look says the same each time
        let max = if matches!(a, Node::Look(..)) { max.min(1) } else { max };
        Ok(Node::Rep { n: Box::new(a), min: min.min(max), max, how })
    }
    /// {n}, {n,} or {n,m}. Leaves the position on the closing brace.
    pub(super) fn braces(&mut self) -> R<Option<(u32, u32)>> {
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
    fn atom(&mut self) -> R<Option<Node>> {
        let c = self.peek().unwrap();
        self.i += 1;
        Ok(Some(match c {
            '.' => Node::Any(self.o.s),
            '^' => Node::Is(if self.o.m { At::LineStart } else { At::Start }),
            '$' => Node::Is(if self.o.m { At::LineEnd } else { At::End(true) }),
            '*' | '+' | '?' => return e(NO_QUANT),
            '{' => {
                self.i -= 1;
                if self.braces()?.is_some() {
                    return e(NO_QUANT);
                }
                self.i += 1;
                Node::Char(c, false)
            }
            '[' => return self.class().map(Some),
            '(' => return self.group(),
            '\\' => match self.escape(false)? {
                Esc::Char(c) => Node::Char(c, self.o.i),
                Esc::Set(s) => self.set(s),
                Esc::Node(n) => n,
            },
            c => Node::Char(c, self.o.i),
        }))
    }
}
pub(super) fn blank() -> Points {
    [&BLANK[..], &BLANK2].concat()
}
