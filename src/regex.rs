//! Regular expressions as PCRE2 reads them, which is what $regex promises: a parser for its syntax, and a backtracking
//! machine whose stack is on the heap. It works on UTF-8 characters, \w and its kin know ASCII only unless the pattern
//! begins with (*UCP), and a limit on steps stops patterns that would run away.
use crate::bson::memchr;
use crate::string;
use crate::unicode::{self as uni, Points};
use crate::work;
use std::cell::RefCell;

#[derive(Debug, Clone)]
enum N {
    Char(char, bool), // the flag: any case
    Any(bool),        // the flag: a newline too
    Set(u32),
    Is(At),
    Newline,
    Cluster,
    Group(Box<N>, Option<usize>),
    Atomic(Box<N>),
    Back(Ref, bool),
    Look(Look, Box<N>),
    If(If, Box<N>, Box<N>),
    Call(Ref),
    Verb(Verb),
    Seq(Vec<N>),
    Alt(Vec<N>),
    Rep { n: Box<N>, min: u32, max: u32, how: How },
}
impl N {
    /// About how many bytes PCRE2 makes of it: it writes out what is repeated, and refuses patterns that get larger than
    /// 64 kB. A set counts as the shortest there is.
    fn compiled(&self) -> u64 {
        const LINK: u64 = 3; // an opcode and an offset
        let sum = |v: &[N]| v.iter().map(N::compiled).fold(0, u64::saturating_add);
        match self {
            N::Char(c, _) => 1 + c.len_utf8() as u64,
            N::Group(n, i) => n.compiled().saturating_add(2 * LINK + 2 * i.is_some() as u64),
            N::Atomic(n) => n.compiled().saturating_add(2 * LINK),
            N::Look(_, n) => n.compiled().saturating_add(2 * LINK),
            N::If(_, a, b) => a.compiled().saturating_add(b.compiled()).saturating_add(3 * LINK),
            N::Back(..) | N::Call(_) => LINK,
            N::Seq(v) => sum(v),
            N::Alt(v) => sum(v).saturating_add(LINK * (v.len() as u64 - 1)),
            N::Rep { n, min, max, .. } => {
                let (one, min) = (n.compiled(), *min as u64);
                if !matches!(**n, N::Group(..) | N::Atomic(_) | N::Look(..) | N::If(..)) {
                    return one.saturating_add(8);
                }
                let more = if *max == u32::MAX { 0 } else { (*max as u64).saturating_sub(min.max(1)) };
                one.saturating_mul(min.max(1)).saturating_add(more.saturating_mul(one.saturating_add(7)))
            }
            _ => 1,
        }
    }
}
/// The character a node stands for, if it is one and case makes no difference to it. What runs of these say
/// (`prefix`, `literal`) has to agree with the program, so both ask here.
fn plain(n: &N) -> Option<char> {
    match n {
        N::Char(c, i) => (!*i || !uni::has_case(*c)).then_some(*c),
        _ => None,
    }
}
/// Tests of a position.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    Start,
    End(bool), // the flag: also before a last newline
    LineStart,
    LineEnd,
    From, // \G
    Word(bool),
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Greedy,
    Lazy,
    Possessive,
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    ahead: bool,
    neg: bool,
    atomic: bool,
}
#[derive(Debug, Clone)]
enum Ref {
    Num(usize),
    Name(String),
    /// Groups that share a name.
    Any(Vec<usize>),
}
#[derive(Debug, Clone)]
enum If {
    Group(Ref),
    /// Inside a call: of any group, or of these.
    Call(Option<Ref>),
    Look(Look, Box<N>),
    Never,
    Always,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Verb {
    Accept,
    Fail,
    Commit,
    Prune,
    Skip,
    Then,
    /// \K
    Keep,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Nl {
    Lf,
    Cr,
    CrLf,
    AnyCrLf,
    Any,
    Nul,
}

/// Instructions of the machine. A u32 names an instruction, a set or a register.
#[derive(Debug, Clone)]
enum I {
    Byte(u8),
    Two(u8, u8),
    Lit(Box<[u8]>),
    One(One),
    Star {
        one: One,
        min: u32,
        max: u32,
        how: How,
        next: Option<u8>,
    },
    Is(At),
    Newline,
    Cluster,
    Jump(u32),
    /// Tries the first, later the second.
    Split(u32, u32),
    /// Tries what follows, later the other alternative.
    Or(u32),
    /// Marks where the alternatives begin, for (*THEN).
    Alts(u32),
    Set(u32, u32),
    Here(u32),
    Close(u32, u32),
    /// Top of a counted loop: registers count and position, limits, exit.
    Loop {
        r: u32,
        min: u32,
        max: u32,
        how: How,
        out: u32,
    },
    /// Its end: leaves after an empty round.
    Again {
        r: u32,
        min: u32,
        top: u32,
    },
    /// Keeps the height of the stack in r and the position after it. The other way out waits below.
    Look {
        r: u32,
        other: Option<u32>,
        neg: bool,
    },
    LookEnd(u32, bool),
    /// The inside of a negative look matched: go there, or fail.
    NegEnd(u32, Option<u32>),
    Atomic(u32),
    AtomicEnd(u32),
    Behind(u32),
    Back(Box<[usize]>, bool),
    IfSet(Box<[usize]>, u32),
    IfCall(Option<Box<[usize]>>, u32),
    Call(u32, u32),
    /// End of a group that is called somewhere.
    Return(u32),
    Verb(Verb),
    Then(u32),
    Accept,
    Done,
}
/// What takes one character.
#[derive(Debug, Clone, Copy)]
enum One {
    Byte(u8),
    Two(u8, u8),
    Char(char),
    Any,
    Line,
    Set(u32),
}
#[derive(Debug, Clone)]
struct Set {
    low: [u64; 2],
    all: Points,
}
impl Set {
    #[inline]
    fn has(&self, c: char) -> bool {
        let c = c as u32;
        if c < 128 { self.low[c as usize >> 6] >> (c & 63) & 1 == 1 } else { uni::has(&self.all, c) }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Tries {
    Everywhere,
    LineStarts,
    Once,
}
#[derive(Debug, Clone)]
pub struct Regex {
    prog: Vec<I>,
    sets: Vec<Set>,
    groups: usize,
    regs: usize,
    nl: Nl,
    ucp: bool,
    not_empty: bool,
    tries: Tries,
    /// Characters a match has at least.
    least: usize,
    /// Bytes a match can start with; None when it may be empty.
    first: Option<Box<[bool; 256]>>,
    /// The only one of those.
    only: Option<u8>,
    /// A byte every match has.
    need: Option<u8>,
    /// Literal every match starts with, when the pattern is anchored at the start.
    pub prefix: Option<String>,
    /// The pattern is nothing but text to find, or nothing but its prefix.
    literal: Option<String>,
    pub only_prefix: bool,
    /// Text every match starts with, wherever it is.
    lead: Option<String>,
    /// Starts of alternatives and the group of them each belongs to, for (*THEN).
    alts: Vec<(u32, u32)>,
}

type R<T> = Result<T, String>;
const DIGIT: [u32; 2] = [48, 58];
const WORD: [u32; 8] = [48, 58, 65, 91, 95, 96, 97, 123];
const SPACE: [u32; 4] = [9, 14, 32, 33];
const BLANK: [u32; 14] = [9, 10, 32, 33, 0xA0, 0xA1, 0x1680, 0x1681, 0x180E, 0x180F, 0x2000, 0x200B, 0x202F, 0x2030];
const BLANK2: [u32; 4] = [0x205F, 0x2060, 0x3000, 0x3001];
const VERTICAL: [u32; 6] = [10, 14, 0x85, 0x86, 0x2028, 0x202A];
const EXPECT_NAME: &str = "subpattern name expected";
const NO_GROUP: &str = "reference to non-existent subpattern";
const NO_CLOSE: &str = "missing closing parenthesis";
const NO_QUANT: &str = "quantifier does not follow a repeatable item";
const NO_ESCAPE: &str = "PCRE2 does not support \\F, \\L, \\l, \\N{name}, \\U, or \\u";
const TOO_BIG: &str = "character code point value in \\x{} or \\o{} is too large";
const NOT_FIXED: &str = "lookbehind assertion is not fixed length";
const LONG_NUMBER: &str = "subpattern number is too big";
const BAD_RANGE: &str = "invalid range in character class";
const BAD_G: &str = "\\g is not followed by a braced, angle-bracketed, or quoted name/number or by a plain number";
const BAD_COND: &str = "assertion expected after (?( or (?(?C)";

fn e<T>(m: &str) -> R<T> {
    Err(m.into())
}
#[derive(Debug, Clone, Copy, Default)]
struct Opts {
    i: bool,
    m: bool,
    s: bool,
    x: bool,
    xx: bool,
    no_groups: bool,
    dup_names: bool,
    ungreedy: bool,
}
struct P {
    s: Vec<char>,
    i: usize,
    o: Opts,
    groups: usize,
    names: Vec<(String, usize)>,
    sets: Vec<Points>,
    depth: usize,
    ucp: bool,
    nl: Nl,
    accepts: bool,
    /// A complaint that waits until the whole pattern is read.
    late: Option<&'static str>,
}
enum Esc {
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
    fn leading(&mut self) -> R<bool> {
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
    fn alt(&mut self) -> R<N> {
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
    fn refs(&mut self, n: &mut N, look: bool) {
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
fn blank() -> Points {
    [&BLANK[..], &BLANK2].concat()
}
impl Ref {
    fn list(&self) -> Box<[usize]> {
        match self {
            Ref::Num(n) => [*n].into(),
            Ref::Any(v) => v[..].into(),
            Ref::Name(_) => unreachable!("names are resolved"),
        }
    }
    /// The group a call runs.
    fn one(&self) -> usize {
        self.list()[0]
    }
}

// ---- from the tree to instructions ----

struct C<'a> {
    prog: Vec<I>,
    regs: u32,
    sets: &'a [Points],
    /// Groups that a call enters, where they begin, and the calls to fill in.
    called: Vec<bool>,
    begins: Vec<u32>,
    groups: Vec<Option<&'a N>>,
    /// How many characters each group takes, once a lookbehind has asked.
    widths: RefCell<Vec<Option<usize>>>,
    /// Captures that (*ACCEPT) has to close, or None below a look that it ends.
    open: Vec<(u32, u32)>,
    look_end: Option<Vec<u32>>,
    /// Next alternative for (*THEN) to go to.
    next_alt: Option<u32>,
}
/// Finds every group and which of them are called.
fn survey<'a>(n: &'a N, groups: &mut Vec<Option<&'a N>>, called: &mut [bool]) {
    match n {
        N::Group(b, c) => {
            if let Some(c) = c {
                groups[*c].get_or_insert(n);
            }
            survey(b, groups, called);
        }
        N::Atomic(n) | N::Look(_, n) | N::Rep { n, .. } => survey(n, groups, called),
        N::Call(r) => called.get_mut(r.one()).into_iter().for_each(|c| *c = true),
        N::If(c, a, b) => {
            if let If::Look(_, n) = c {
                survey(n, groups, called);
            }
            survey(a, groups, called);
            survey(b, groups, called);
        }
        N::Seq(v) | N::Alt(v) => v.iter().for_each(|n| survey(n, groups, called)),
        _ => {}
    }
}
impl<'a> C<'a> {
    fn here(&self) -> u32 {
        self.prog.len() as u32
    }
    fn put(&mut self, i: I) -> usize {
        self.prog.push(i);
        self.prog.len() - 1
    }
    fn reg(&mut self, n: u32) -> u32 {
        self.regs += n;
        self.regs - n
    }
    /// The single character n takes, if that is what it does.
    fn one(&self, n: &N) -> Option<One> {
        Some(match n {
            N::Char(c, i) => match (*c, *i && uni::has_case(*c)) {
                (c, false) if c.is_ascii() => One::Byte(c as u8),
                (c, false) => One::Char(c),
                (c, true) if c.is_ascii() && !matches!(c, 'k' | 'K' | 's' | 'S') => One::Two(c.to_ascii_lowercase() as u8, c.to_ascii_uppercase() as u8),
                (c, true) => One::Set(self.sets.iter().position(|s| *s == uni::cases(c))? as u32),
            },
            N::Any(true) => One::Any,
            N::Any(false) => One::Line,
            N::Set(s) => One::Set(*s),
            N::Group(n, None) => return self.one(n),
            N::Seq(v) if v.len() == 1 => return self.one(&v[0]),
            _ => return None,
        })
    }
    /// How many characters n takes, for a lookbehind.
    fn width(&self, n: &N, depth: usize) -> R<usize> {
        if depth > 300 {
            return e(NOT_FIXED);
        }
        let sum = match n {
            N::Char(..) | N::Any(_) | N::Set(_) => 1,
            N::Is(_) | N::Look(..) | N::Verb(_) => 0,
            N::Newline | N::Cluster => return e(NOT_FIXED),
            N::Group(n, _) | N::Atomic(n) => self.width(n, depth)?,
            N::Back(Ref::Any(_), _) | N::Call(Ref::Any(_)) => return e(NOT_FIXED),
            N::Back(r, _) | N::Call(r) => match self.groups.get(r.one()) {
                Some(Some(N::Group(n, _))) => {
                    // groups that call others several times would be gone through again and again
                    let known = self.widths.borrow()[r.one()];
                    match known {
                        Some(w) => w,
                        None => {
                            let w = self.width(n, depth + 10)?;
                            self.widths.borrow_mut()[r.one()] = Some(w);
                            w
                        }
                    }
                }
                None => return e(NO_GROUP),
                _ => return e(NOT_FIXED),
            },
            N::If(_, a, b) => {
                let w = self.width(a, depth)?;
                if w != self.width(b, depth)? && !matches!(&**b, N::Seq(v) if v.is_empty()) {
                    return e(NOT_FIXED);
                }
                w
            }
            N::Seq(v) => v.iter().try_fold(0, |s, n| Ok::<_, String>(s + self.width(n, depth)?))?,
            N::Alt(v) => {
                let w = self.width(&v[0], depth)?;
                for n in &v[1..] {
                    if self.width(n, depth)? != w {
                        return e(NOT_FIXED);
                    }
                }
                w
            }
            N::Rep { n, min, max, .. } if min == max || matches!(**n, N::Look(..)) => self.width(n, depth)? * *min as usize,
            N::Rep { .. } => return e(NOT_FIXED),
        };
        if sum > 65535 { e("lookbehind assertion is too long") } else { Ok(sum) }
    }
    /// Checks that all lookbehinds have a width.
    fn behinds(&self, n: &N) -> R<()> {
        match n {
            N::Group(n, _) | N::Atomic(n) | N::Rep { n, .. } => self.behinds(n),
            N::Look(l, n) => {
                if !l.ahead {
                    self.widths(n)?;
                }
                self.behinds(n)
            }
            N::If(c, a, b) => {
                if let If::Look(l, n) = c {
                    if !l.ahead {
                        self.widths(n)?;
                    }
                    self.behinds(n)?;
                }
                self.behinds(a)?;
                self.behinds(b)
            }
            N::Seq(v) | N::Alt(v) => v.iter().try_for_each(|n| self.behinds(n)),
            _ => Ok(()),
        }
    }
    fn widths(&self, n: &N) -> R<Vec<usize>> {
        let one = std::slice::from_ref(n);
        (if let N::Alt(v) = n { v } else { one }).iter().map(|n| self.width(n, 0)).collect()
    }
    fn emit(&mut self, n: &'a N) -> R<()> {
        if self.prog.len() > 1 << 20 || self.regs > 1 << 20 {
            return e("regular expression is too large");
        }
        if let Some(o) = self.one(n) {
            self.put(match o {
                One::Byte(b) => I::Byte(b),
                One::Two(a, b) => I::Two(a, b),
                One::Char(c) => I::Lit(c.to_string().into_bytes().into()),
                o => I::One(o),
            });
            return Ok(());
        }
        match n {
            N::Seq(v) => {
                let mut i = 0;
                while i < v.len() {
                    // runs of plain characters become one instruction
                    let text: String = v[i..].iter().map_while(plain).collect();
                    match text.len() {
                        0 | 1 => {
                            self.emit(&v[i])?;
                            i += 1;
                        }
                        _ => {
                            i += text.chars().count();
                            self.put(I::Lit(text.into_bytes().into()));
                        }
                    }
                }
            }
            N::Alt(v) => {
                self.put(I::Alts(0));
                let was = self.next_alt;
                let ends = self.branches(v.iter(), |c, n| c.emit(n))?;
                self.next_alt = was;
                self.patch(ends);
            }
            N::Is(a) => drop(self.put(I::Is(*a))),
            N::Newline => drop(self.put(I::Newline)),
            N::Cluster => drop(self.put(I::Cluster)),
            N::Group(n, None) => self.emit(n)?,
            N::Group(b, Some(c)) => {
                let r = self.reg(1);
                let c32 = *c as u32;
                if self.begins[*c] == NONE {
                    self.begins[*c] = self.here();
                }
                self.put(I::Here(r));
                self.open.push((c32, r));
                self.emit(b)?;
                self.open.pop();
                self.put(I::Close(c32, r));
                if self.called[*c] {
                    self.put(I::Return(c32));
                }
            }
            N::Atomic(n) => {
                let r = self.reg(1);
                self.put(I::Atomic(r));
                self.emit(n)?;
                self.put(I::AtomicEnd(r));
            }
            N::Back(r, i) => drop(self.put(I::Back(r.list(), *i))),
            N::Look(l, n) => self.look(*l, n, None)?,
            N::Call(r) => drop(self.put(I::Call(r.one() as u32, 0))),
            N::Verb(Verb::Then) => {
                let t = self.next_alt.map_or(u32::MAX, |x| x);
                self.put(I::Then(t));
            }
            N::Verb(Verb::Accept) => {
                for (c, r) in self.open.clone() {
                    self.put(I::Close(c, r));
                }
                let i = self.put(if self.look_end.is_some() { I::Jump(0) } else { I::Accept });
                if let Some(l) = &mut self.look_end {
                    l.push(i as u32);
                }
            }
            N::Verb(v) => drop(self.put(I::Verb(*v))),
            N::If(test, yes, no) => {
                let mut to_no = vec![];
                match test {
                    If::Never => to_no.push(self.put(I::Jump(0))),
                    If::Always => {}
                    If::Group(r) => to_no.push(self.put(I::IfSet(r.list(), 0))),
                    If::Call(r) => to_no.push(self.put(I::IfCall(r.as_ref().map(Ref::list), 0))),
                    If::Look(l, n) => {
                        let at = self.prog.len();
                        self.look(*l, n, Some(()))?;
                        // the look left two holes that lead to "no"
                        for i in at..self.prog.len() {
                            if matches!(self.prog[i], I::Look { other: Some(HOLE), .. } | I::NegEnd(_, Some(HOLE))) {
                                to_no.push(i);
                            }
                        }
                    }
                }
                self.emit(yes)?;
                let end = self.put(I::Jump(0));
                let at = self.here();
                for i in to_no {
                    match &mut self.prog[i] {
                        I::Jump(t) | I::IfSet(_, t) | I::IfCall(_, t) | I::Look { other: Some(t), .. } | I::NegEnd(_, Some(t)) => *t = at,
                        _ => {}
                    }
                }
                self.emit(no)?;
                self.patch(vec![end]);
            }
            N::Rep { n, min, max, how } => self.rep(n, *min, *max, *how)?,
            N::Char(..) | N::Any(_) | N::Set(_) => unreachable!("single characters are done"),
        }
        Ok(())
    }
    /// Alternatives tried in turn. Returns the jumps to their common end.
    fn branches<T>(&mut self, v: impl ExactSizeIterator<Item = T>, f: impl Fn(&mut Self, T) -> R<()>) -> R<Vec<usize>> {
        let (mut ends, n) = (vec![], v.len());
        let top = self.prog.len().wrapping_sub(1);
        for (k, x) in v.enumerate() {
            let or = (k + 1 < n).then(|| self.put(I::Or(0)));
            // (*THEN) finds its way by the number of this instruction
            self.next_alt = Some(top as u32);
            f(self, x)?;
            if let Some(or) = or {
                ends.push(self.put(I::Jump(0)));
                let at = self.here();
                self.prog[or] = I::Or(at);
            }
        }
        Ok(ends)
    }
    fn patch(&mut self, jumps: Vec<usize>) {
        let at = self.here();
        for i in jumps {
            self.prog[i] = I::Jump(at);
        }
    }
    fn look(&mut self, l: Look, n: &'a N, cond: Option<()>) -> R<()> {
        let r = self.reg(2);
        let start = self.put(I::Look { r, other: None, neg: l.neg });
        let open = std::mem::take(&mut self.open);
        let ends = self.look_end.replace(vec![]);
        let alt = self.next_alt.take();
        if l.ahead {
            self.emit(n)?;
        } else {
            let one = std::slice::from_ref(n);
            let v = if let N::Alt(v) = n { v } else { one };
            let widths = self.widths(n)?;
            let ends = self.branches(v.iter().zip(widths), |c, (n, w)| {
                if w > 0 {
                    c.put(I::Behind(w as u32));
                }
                c.emit(n)
            })?;
            self.patch(ends);
        }
        self.open = open;
        self.next_alt = alt;
        let accepts = std::mem::replace(&mut self.look_end, ends).unwrap();
        self.patch(accepts.into_iter().map(|i| i as usize).collect());
        if l.neg {
            self.put(I::NegEnd(r, cond.map(|()| HOLE)));
        } else {
            self.put(I::LookEnd(r, l.atomic));
        }
        // where to go on when nothing inside matches: past a negative look, or to "no"
        let after = self.here();
        self.prog[start] = I::Look { r, other: if l.neg { Some(after) } else { cond.map(|()| HOLE) }, neg: l.neg };
        Ok(())
    }
    fn rep(&mut self, n: &'a N, min: u32, max: u32, how: How) -> R<()> {
        if let Some(one) = self.one(n) {
            self.put(I::Star { one, min, max, how, next: None });
            return Ok(());
        }
        if how == How::Possessive {
            let r = self.reg(1);
            self.put(I::Atomic(r));
            self.rep(n, min, max, How::Greedy)?;
            self.put(I::AtomicEnd(r));
            return Ok(());
        }
        if max == 0 {
            // never runs here, but calls may enter it
            let j = self.put(I::Jump(0));
            self.emit(n)?;
            self.patch(vec![j]);
            return Ok(());
        }
        if (min, max) == (1, 1) {
            return self.emit(n);
        }
        let lazy = how == How::Lazy;
        let split = |a, b| if lazy { I::Split(b, a) } else { I::Split(a, b) };
        if (min, max) == (0, 1) {
            let s = self.put(I::Jump(0));
            self.emit(n)?;
            self.prog[s] = split(s as u32 + 1, self.here());
            return Ok(());
        }
        if min <= 1 && max == u32::MAX && !empty(n) {
            let j = (min == 1).then(|| self.put(I::Jump(0)));
            let s = self.put(I::Jump(0));
            self.patch(j.into_iter().collect());
            self.emit(n)?;
            self.put(I::Jump(s as u32));
            self.prog[s] = split(s as u32 + 1, self.here());
            return Ok(());
        }
        let r = self.reg(2);
        self.put(I::Set(r, 0));
        let top = self.put(I::Jump(0));
        self.emit(n)?;
        // a round without a character ends a loop that has no limit
        self.put(if max == u32::MAX { I::Again { r, min, top: top as u32 } } else { I::Jump(top as u32) });
        let out = self.here();
        self.prog[top] = I::Loop { r, min, max, how, out };
        Ok(())
    }
}
const HOLE: u32 = u32::MAX;
/// May n match without taking a character?
fn empty(n: &N) -> bool {
    match n {
        N::Char(..) | N::Any(_) | N::Set(_) | N::Newline | N::Cluster => false,
        N::Group(n, _) | N::Atomic(n) => empty(n),
        N::Seq(v) => v.iter().all(empty),
        N::Alt(v) => v.iter().any(empty),
        N::Rep { n, min, .. } => *min == 0 || empty(n),
        _ => true,
    }
}
fn least(n: &N) -> usize {
    match n {
        N::Char(..) | N::Any(_) | N::Set(_) | N::Newline | N::Cluster => 1,
        N::Group(n, _) | N::Atomic(n) => least(n),
        N::Seq(v) => v.iter().map(least).fold(0, usize::saturating_add),
        N::Alt(v) => v.iter().map(least).min().unwrap_or(0),
        N::Rep { n, min, .. } => least(n).saturating_mul(*min as usize),
        N::If(_, a, b) => least(a).min(least(b)),
        _ => 0,
    }
}
/// Adds the bytes n can start with. True when what follows n counts too.
fn first(n: &N, sets: &[Points], o: &mut [bool; 256]) -> bool {
    let mut add = |c: char| o[c.encode_utf8(&mut [0; 4]).as_bytes()[0] as usize] = true;
    match n {
        N::Char(c, false) => add(*c),
        N::Char(c, true) => uni::cases(*c).chunks(2).for_each(|r| (r[0]..r[1]).filter_map(char::from_u32).for_each(&mut add)),
        N::Set(s) => {
            let s = &sets[*s as usize];
            (0..128).for_each(|c| o[c as usize] |= uni::has(s, c));
            if s.len() & 1 == 1 || s.last().is_some_and(|&c| c > 128) {
                o[128..].fill(true);
            }
        }
        N::Newline => [10, 11, 12, 13, 0xC2, 0xE2].map(|b: usize| o[b] = true).fill(()),
        N::Group(n, _) | N::Atomic(n) => return first(n, sets, o),
        N::Seq(v) => return v.iter().all(|n| first(n, sets, o)),
        N::Alt(v) => return v.iter().fold(false, |e, n| first(n, sets, o) | e),
        N::Rep { n, min, max, .. } => return *max == 0 || first(n, sets, o) || *min == 0,
        N::Is(_) | N::Look(..) => return true,
        N::Verb(Verb::Fail) => {}
        N::Verb(v) if *v != Verb::Accept => return true,
        _ => {
            o.fill(true); // could be anything, or nothing
            return true;
        }
    }
    false
}
/// Does every way through n begin at the start, or with .*?
fn tries(n: &N, top: bool) -> Tries {
    match n {
        N::Is(At::Start | At::From) => Tries::Once,
        N::Is(At::LineStart) => Tries::LineStarts,
        N::Rep { n, min: 0, max: u32::MAX, how } if top && *how != How::Possessive => match **n {
            N::Any(true) => Tries::Once,
            N::Any(false) => Tries::LineStarts,
            _ => Tries::Everywhere,
        },
        N::Group(n, None) => tries(n, top),
        N::Group(n, _) => tries(n, false),
        N::Seq(v) => v.first().map_or(Tries::Everywhere, |n| tries(n, top)),
        N::Alt(v) => {
            let t: Vec<Tries> = v.iter().map(|n| tries(n, top)).collect();
            if t.contains(&Tries::Everywhere) {
                Tries::Everywhere
            } else if t.contains(&Tries::LineStarts) {
                Tries::LineStarts
            } else {
                Tries::Once
            }
        }
        _ => Tries::Everywhere,
    }
}
fn verbs(prog: &[I]) -> bool {
    prog.iter().any(|i| matches!(i, I::Then(_) | I::Accept | I::Verb(Verb::Commit | Verb::Prune | Verb::Skip)))
}
/// The last plain ASCII byte that every match has.
fn need(n: &N) -> Option<u8> {
    match n {
        N::Char(c, i) => (c.is_ascii() && !(*i && uni::has_case(*c))).then_some(*c as u8),
        N::Group(n, _) | N::Atomic(n) => need(n),
        N::Rep { n, min, .. } if *min > 0 => need(n),
        N::Seq(v) => v.iter().rev().find_map(need),
        _ => None,
    }
}

/// Can a character that begins with byte b be one of these?
fn takes(one: One, b: u8, sets: &[Points]) -> bool {
    match one {
        _ if b >= 128 => true,
        One::Byte(x) => x == b,
        One::Two(x, y) => x == b || y == b,
        One::Char(_) => false,
        One::Any => true,
        One::Line => b != b'\n',
        One::Set(k) => uni::has(&sets[k as usize], b as u32),
    }
}

// ---- the machine ----

/// What the stack holds: ways to go on after a failure, and old values to put back on the way there.
#[derive(Debug, Clone, Copy)]
enum B {
    Go(u32, u32),
    /// A greedy run that can give characters back: instruction, shortest end, end.
    Run(u32, u32, u32),
    /// A lazy run that can take more: instruction, end, how many.
    More(u32, u32, u32),
    Reg(u32, u32),
    /// The call that was running, and how many there were.
    Call(u32, u32),
    /// Start of a negative look or a call, which verbs do not reach past.
    Fence,
    Alts(u32),
    Verb(Verb, u32),
    Then(u32),
}
struct Call {
    group: u32,
    back: u32,
    pos: u32,
    up: u32,
    regs: Box<[u32]>,
}
struct M<'a> {
    re: &'a Regex,
    s: &'a [u8],
    from: usize,
    regs: Vec<u32>,
    stack: Vec<B>,
    calls: Vec<Call>,
    call: u32,
    /// Size of what calls keep.
    kept: usize,
    steps: usize,
    /// Steps already reported to the command's account.
    told: usize,
    /// How the last attempt ended: a verb may forbid further ones or name their start.
    then: Option<usize>,
}
const MAX_STEPS: usize = 30_000_000;
/// Entries of 16 bytes.
const MAX_STACK: usize = 4_000_000;
const NONE: u32 = u32::MAX;

/// The character at i.
#[inline]
fn char_at(s: &[u8], i: usize) -> Option<(char, usize)> {
    let &a = s.get(i)?;
    if a < 128 {
        return Some((a as char, i + 1));
    }
    let b = |k: usize| s.get(i + k).map_or(0, |b| *b as u32 & 63);
    let (c, n) = match a {
        0xF0.. => ((a as u32 & 7) << 18 | b(1) << 12 | b(2) << 6 | b(3), 4),
        0xE0.. => ((a as u32 & 15) << 12 | b(1) << 6 | b(2), 3),
        _ => ((a as u32 & 31) << 6 | b(1), 2),
    };
    Some((char::from_u32(c)?, i + n))
}
#[inline]
fn before(s: &[u8], i: usize) -> usize {
    let mut i = i - 1;
    while i > 0 && s[i] & 0xC0 == 0x80 {
        i -= 1;
    }
    i
}
fn char_before(s: &[u8], i: usize) -> Option<char> {
    if i == 0 { None } else { char_at(s, before(s, i)).map(|c| c.0) }
}

impl M<'_> {
    fn tell(&mut self) -> bool {
        let n = self.steps - self.told;
        self.told = self.steps;
        work::more(n)
    }
    #[inline]
    fn one(&self, o: One, i: usize) -> Option<usize> {
        let s = self.s;
        match o {
            One::Byte(b) => (*s.get(i)? == b).then_some(i + 1),
            One::Two(a, b) => {
                let c = *s.get(i)?;
                (c == a || c == b).then_some(i + 1)
            }
            One::Char(c) => char_at(s, i).filter(|x| x.0 == c).map(|x| x.1),
            One::Any => char_at(s, i).map(|x| x.1),
            One::Line => {
                if self.re.nl != Nl::Lf {
                    return if self.newline_at(i).is_some() { None } else { char_at(s, i).map(|x| x.1) };
                }
                char_at(s, i).filter(|x| x.0 != '\n').map(|x| x.1)
            }
            One::Set(k) => char_at(s, i).filter(|x| self.re.sets[k as usize].has(x.0)).map(|x| x.1),
        }
    }
    /// The end of the newline at i.
    fn newline_at(&self, i: usize) -> Option<usize> {
        let (a, b) = (*self.s.get(i)?, self.s.get(i + 1));
        let crlf = a == b'\r' && b == Some(&b'\n');
        match self.re.nl {
            Nl::Lf => (a == b'\n').then_some(i + 1),
            Nl::Cr => (a == b'\r').then_some(i + 1),
            Nl::Nul => (a == 0).then_some(i + 1),
            Nl::CrLf => crlf.then_some(i + 2),
            Nl::AnyCrLf | Nl::Any if crlf => Some(i + 2),
            Nl::AnyCrLf => matches!(a, b'\n' | b'\r').then_some(i + 1),
            Nl::Any => char_at(self.s, i).filter(|c| uni::has(&VERTICAL, c.0 as u32)).map(|c| c.1),
        }
    }
    /// The start of the newline that ends at i.
    fn newline_before(&self, i: usize) -> Option<usize> {
        let a = before(self.s, i.max(1));
        [a.wrapping_sub(1), a].into_iter().find(|&a| a < i && self.newline_at(a) == Some(i))
    }
    fn is(&self, a: At, i: usize) -> bool {
        let end = self.s.len();
        let lf = self.re.nl == Nl::Lf;
        match a {
            At::Start => i == 0,
            At::From => i == self.from,
            At::End(nl) => i == end || nl && if lf { i + 1 == end && self.s[i] == b'\n' } else { self.newline_at(i) == Some(end) },
            // a newline that ends the text starts no line
            At::LineStart => i == 0 || i < end && if lf { self.s[i - 1] == b'\n' } else { self.newline_before(i).is_some() },
            At::LineEnd => i == end || if lf { self.s[i] == b'\n' } else { self.newline_at(i).is_some() },
            At::Word(want) => {
                let ucp = self.re.ucp;
                let w = |c: Option<char>| c.is_some_and(|c| if c.is_ascii() || !ucp { c.is_ascii_alphanumeric() || c == '_' } else { uni::has(uni::words(), c as u32) });
                (w(char_before(self.s, i)) != w(char_at(self.s, i).map(|c| c.0))) == want
            }
        }
    }
    /// \R
    fn any_newline(&self, i: usize) -> Option<usize> {
        if self.s[i..].starts_with(b"\r\n") {
            return Some(i + 2);
        }
        char_at(self.s, i).filter(|c| uni::has(&VERTICAL, c.0 as u32)).map(|c| c.1)
    }
    /// \X: the end of the character with all that combines with it.
    fn cluster(&mut self, i: usize) -> Option<usize> {
        const CONTROL: usize = 0;
        const EXTEND: usize = 1;
        const PREPEND: usize = 2;
        const SPACING: usize = 3;
        const L: usize = 4;
        const V: usize = 5;
        const T: usize = 6;
        const PICTURE: usize = 7;
        const FLAG: usize = 8;
        const LV: usize = 9;
        const LVT: usize = 10;
        const OTHER: usize = 11;
        const CR: usize = 12;
        const LF: usize = 13;
        const ZWJ: usize = 14;
        let kind = |c: char| match c {
            '\r' => CR,
            '\n' => LF,
            ' '..='~' => OTHER,
            '\u{200D}' => ZWJ,
            '\u{AC00}'..='\u{D7A3}' => {
                if (c as u32 - 0xAC00) % 28 == 0 {
                    LV
                } else {
                    LVT
                }
            }
            c => uni::breaks().iter().position(|s| uni::has(s, c as u32)).unwrap_or(OTHER),
        };
        let (c, mut i) = char_at(self.s, i)?;
        let mut left = kind(c);
        let (mut flags, mut picture) = ((left == FLAG) as usize, left == PICTURE);
        while let Some((c, j)) = char_at(self.s, i) {
            let right = kind(c);
            let join = match (left, right) {
                (CR, LF) => true,
                (CONTROL | CR | LF, _) | (_, CONTROL | CR | LF) => false,
                // PCRE 10.40 ends a cluster after a lone flag letter, and joins pictographs without a joiner
                (FLAG, _) => right == FLAG && flags & 1 == 1,
                (_, EXTEND | ZWJ | SPACING) => true,
                (PREPEND, _) => right != PICTURE,
                (L, L | V | LV | LVT) | (LV | V, V | T) | (LVT | T, T) => true,
                (_, PICTURE) => picture,
                _ => false,
            };
            if !join {
                break;
            }
            flags += (right == FLAG) as usize;
            picture = right == PICTURE || picture && matches!(right, EXTEND | ZWJ);
            (left, i) = (right, j);
            self.steps += 1;
        }
        Some(i)
    }
    /// The end of the same text at i.
    fn same(&self, a: usize, b: usize, i: usize, icase: bool) -> Option<usize> {
        let t = &self.s[a..b];
        if !icase {
            return self.s[i..].starts_with(t).then_some(i + t.len());
        }
        let (mut a, mut i) = (a, i);
        while a < b {
            let ((x, p), (y, q)) = (char_at(self.s, a)?, char_at(self.s, i)?);
            if x != y && uni::fold(x) != uni::fold(y) {
                return None;
            }
            (a, i) = (p, q);
        }
        Some(i)
    }
    #[inline]
    fn set(&mut self, r: u32, v: u32) {
        let old = std::mem::replace(&mut self.regs[r as usize], v);
        self.stack.push(B::Reg(r, old));
    }
    fn undo(&mut self, b: B) {
        match b {
            B::Reg(r, v) => self.regs[r as usize] = v,
            B::Call(c, n) => {
                self.call = c;
                for c in self.calls.drain(n as usize..) {
                    self.kept -= c.regs.len();
                }
            }
            _ => {}
        }
    }
    /// Drops the ways out above a height but keeps what they would put back.
    fn cut(&mut self, h: usize) {
        self.steps += (self.stack.len() - h) / 8;
        let mut w = h;
        for r in h..self.stack.len() {
            if matches!(self.stack[r], B::Reg(..) | B::Call(..)) {
                self.stack[w] = self.stack[r];
                w += 1;
            }
        }
        self.stack.truncate(w);
    }
    fn unwind(&mut self, h: usize) {
        self.steps += (self.stack.len() - h) / 8;
        while self.stack.len() > h {
            let b = self.stack.pop().unwrap();
            self.undo(b);
        }
    }
    fn stop(&mut self) -> Option<(u32, usize)> {
        work::stop(crate::err::REGEX_LIMIT); // "no match" would be a wrong answer
        self.steps = MAX_STEPS + 1;
        self.stack.clear();
        None
    }
    /// Goes back to the last choice that has something left.
    fn back(&mut self) -> Option<(u32, usize)> {
        loop {
            match self.stack.pop()? {
                B::Go(pc, i) => return Some((pc, i as usize)),
                B::Run(pc, min, end) => {
                    let mut end = end as usize;
                    let next = if let I::Star { next, .. } = &self.re.prog[pc as usize] { *next } else { None };
                    let was = end;
                    let found = loop {
                        if end <= min as usize {
                            break false;
                        }
                        end = before(self.s, end);
                        if next.is_none_or(|b| self.s[end] == b) {
                            break true;
                        }
                    };
                    self.steps += (was - end) / 16;
                    if !found {
                        continue;
                    }
                    if end > min as usize {
                        self.stack.push(B::Run(pc, min, end as u32));
                    }
                    return Some((pc + 1, end));
                }
                B::More(pc, end, n) => {
                    let I::Star { one, max, next, .. } = self.re.prog[pc as usize] else { continue };
                    let (mut end, mut n) = (end as usize, n);
                    let was = end;
                    let found = loop {
                        let Some(j) = (if n < max { self.one(one, end) } else { None }) else { break false };
                        end = j;
                        n = n.saturating_add(1);
                        if next.is_none_or(|b| self.s.get(end) == Some(&b)) {
                            break true;
                        }
                    };
                    self.steps += (end - was) / 16;
                    if !found {
                        continue;
                    }
                    self.stack.push(B::More(pc, end as u32, n));
                    return Some((pc + 1, end));
                }
                B::Verb(v, i) => {
                    // give up all that was tried before the verb
                    loop {
                        match self.stack.pop() {
                            Some(B::Fence) => break,
                            Some(b) => self.undo(b),
                            None => {
                                self.then = match v {
                                    Verb::Commit => Some(usize::MAX),
                                    Verb::Skip => Some(i as usize),
                                    _ => None,
                                };
                                return None;
                            }
                        }
                    }
                }
                B::Then(alts) => {
                    // on to the next alternative around the verb
                    while let Some(b) = self.stack.pop() {
                        match b {
                            B::Go(pc, _) if alts != NONE && self.alt_of(pc) == alts => {
                                self.stack.push(b);
                                break;
                            }
                            B::Alts(a) if a == alts => break,
                            B::Fence => break,
                            b => self.undo(b),
                        }
                    }
                }
                b => self.undo(b),
            }
        }
    }
    /// The group of alternatives that the one starting at pc belongs to.
    fn alt_of(&self, pc: u32) -> u32 {
        self.re.alts.iter().find(|a| a.0 == pc).map_or(NONE, |a| a.1)
    }
    /// Runs from the start of the program at i. The end of a match, or None.
    fn run(&mut self, i: usize) -> Option<usize> {
        let (mut pc, mut i) = (0u32, i);
        let s = self.s;
        let re = self.re;
        loop {
            self.steps += 1;
            if self.steps - self.told > 4096 {
                if self.steps > MAX_STEPS || self.stack.len() + self.kept / 4 > MAX_STACK {
                    self.stop();
                    return None;
                }
                if !self.tell() {
                    self.steps = MAX_STEPS + 1;
                    return None;
                }
            }
            let mut ok = true;
            pc += 1;
            match &re.prog[pc as usize - 1] {
                I::Byte(b) => {
                    ok = s.get(i) == Some(b);
                    i += 1;
                }
                I::Two(a, b) => {
                    ok = s.get(i).is_some_and(|c| c == a || c == b);
                    i += 1;
                }
                I::Lit(t) => {
                    ok = s.get(i..i + t.len()).is_some_and(|x| *x == **t);
                    i += t.len();
                }
                I::One(o) => match self.one(*o, i) {
                    Some(j) => i = j,
                    None => ok = false,
                },
                I::Star { one, min, max, how, next } => {
                    let from = i;
                    let (min, max) = (*min, *max);
                    let mut n = 0;
                    if *how == How::Lazy {
                        while n < min && ok {
                            match self.one(*one, i) {
                                Some(j) => i = j,
                                None => ok = false,
                            }
                            n += 1;
                        }
                        if ok {
                            self.stack.push(B::More(pc - 1, i as u32, n));
                            ok = next.is_none_or(|b| s.get(i) == Some(&b));
                        }
                    } else {
                        let mut least = i;
                        if max == u32::MAX && min <= 1 {
                            if min == 1 {
                                match self.one(*one, i) {
                                    Some(j) => (i, least) = (j, j),
                                    None => ok = false,
                                }
                            }
                            if ok {
                                i = self.all(*one, i);
                            }
                        } else {
                            while n < max {
                                match self.one(*one, i) {
                                    Some(j) => i = j,
                                    None => break,
                                }
                                n += 1;
                                if n == min {
                                    least = i;
                                }
                            }
                            ok = n >= min;
                        }
                        if ok && *how == How::Greedy && i > least {
                            self.stack.push(B::Run(pc - 1, least as u32, i as u32));
                        }
                        // no use to go on when the next character is another one
                        ok &= next.is_none_or(|b| s.get(i) == Some(&b));
                    }
                    self.steps += (i - from) / 16;
                }
                I::Is(a) => ok = self.is(*a, i),
                I::Newline => match self.any_newline(i) {
                    Some(j) => i = j,
                    None => ok = false,
                },
                I::Cluster => match self.cluster(i) {
                    Some(j) => i = j,
                    None => ok = false,
                },
                I::Jump(to) => pc = *to,
                I::Split(a, b) => {
                    self.stack.push(B::Go(*b, i as u32));
                    pc = *a;
                }
                I::Or(b) => self.stack.push(B::Go(*b, i as u32)),
                I::Alts(a) => self.stack.push(B::Alts(*a)),
                I::Set(r, v) => self.set(*r, *v),
                I::Here(r) => self.set(*r, i as u32),
                I::Close(c, r) => {
                    let at = self.regs[*r as usize];
                    self.set(c * 2, at);
                    self.set(c * 2 + 1, i as u32);
                }
                I::Loop { r, min, max, how, out } => {
                    let n = self.regs[*r as usize];
                    if n >= *max {
                        pc = *out;
                        continue;
                    }
                    if n >= *min {
                        if *how == How::Lazy {
                            // the round starts in Again's place once this is tried
                            self.stack.push(B::Go(pc - 1 + LAZY, i as u32));
                            pc = *out;
                            continue;
                        }
                        self.stack.push(B::Go(*out, i as u32));
                    }
                    self.set(*r, n.saturating_add(1));
                    self.set(*r + 1, i as u32);
                }
                I::Again { r, min, top } => {
                    if self.regs[*r as usize + 1] != i as u32 || self.regs[*r as usize] < *min {
                        pc = *top;
                    }
                }
                I::Look { r, other, neg } => {
                    self.set(*r + 1, i as u32);
                    let h = self.stack.len() as u32 + 1;
                    self.set(*r, h);
                    if let Some(to) = other {
                        self.stack.push(B::Go(*to, i as u32));
                    }
                    if *neg {
                        self.stack.push(B::Fence);
                    }
                }
                I::LookEnd(r, atomic) => {
                    if *atomic {
                        self.cut(self.regs[*r as usize] as usize);
                    }
                    i = self.regs[*r as usize + 1] as usize;
                }
                I::NegEnd(r, to) => {
                    let at = self.regs[*r as usize + 1];
                    self.unwind(self.regs[*r as usize] as usize);
                    match to {
                        Some(to) => (pc, i) = (*to, at as usize),
                        None => ok = false,
                    }
                }
                I::Atomic(r) => {
                    let h = self.stack.len() as u32 + 1;
                    self.set(*r, h);
                }
                I::AtomicEnd(r) => self.cut(self.regs[*r as usize] as usize),
                I::Behind(n) => {
                    for _ in 0..*n {
                        if i == 0 {
                            ok = false;
                            break;
                        }
                        i = before(s, i);
                    }
                    self.steps += *n as usize / 16;
                }
                I::Back(v, icase) => match v.iter().find(|&&g| self.regs[g * 2 + 1] != NONE) {
                    Some(g) => {
                        let (a, b) = (self.regs[g * 2] as usize, self.regs[g * 2 + 1] as usize);
                        self.steps += (b - a) / 16;
                        match self.same(a, b, i, *icase) {
                            Some(j) => i = j,
                            None => ok = false,
                        }
                    }
                    None => ok = false,
                },
                I::IfSet(v, no) => {
                    if !v.iter().any(|g| self.regs[g * 2 + 1] != NONE) {
                        pc = *no;
                    }
                }
                I::IfCall(v, no) => {
                    let now = self.calls.get(self.call as usize).map(|c| c.group as usize);
                    if !now.is_some_and(|g| v.as_ref().is_none_or(|v| v.contains(&g))) {
                        pc = *no;
                    }
                }
                I::Call(group, to) => {
                    let mut c = self.call;
                    while let Some(x) = self.calls.get(c as usize) {
                        if x.group == *group {
                            if x.pos == i as u32 {
                                self.stop(); // it would go on for ever
                                return None;
                            }
                            break;
                        }
                        c = x.up;
                    }
                    self.stack.push(B::Call(self.call, self.calls.len() as u32));
                    self.calls.push(Call { group: *group, back: pc, pos: i as u32, up: self.call, regs: self.regs[..].into() });
                    self.kept += self.regs.len();
                    self.steps += self.regs.len() / 8;
                    self.call = self.calls.len() as u32 - 1;
                    self.stack.push(B::Fence);
                    pc = *to;
                }
                I::Return(g) => {
                    if self.calls.get(self.call as usize).is_some_and(|c| c.group == *g) {
                        pc = self.leave();
                    }
                }
                I::Verb(Verb::Keep) => self.set(0, i as u32),
                I::Verb(Verb::Fail) => ok = false,
                I::Verb(v) => self.stack.push(B::Verb(*v, i as u32)),
                I::Then(to) => self.stack.push(if *to == NONE { B::Verb(Verb::Prune, 0) } else { B::Then(*to) }),
                I::Accept | I::Done => {
                    if self.call != NONE {
                        pc = self.leave();
                    } else if !re.not_empty || i as u32 != self.regs[0] {
                        return Some(i);
                    } else {
                        ok = false;
                    }
                }
            }
            if !ok {
                loop {
                    (pc, i) = self.back()?;
                    if pc < LAZY {
                        break;
                    }
                    // a lazy loop starts one more round
                    pc -= LAZY;
                    if let I::Loop { r, .. } = &re.prog[pc as usize] {
                        self.set(*r, self.regs[*r as usize].saturating_add(1));
                        self.set(*r + 1, i as u32);
                        pc += 1;
                        break;
                    }
                }
            }
        }
    }
    /// Ends a call: groups have again what they had before it.
    fn leave(&mut self) -> u32 {
        let c = self.call as usize;
        for r in 0..self.regs.len() {
            let v = self.calls[c].regs[r];
            if self.regs[r] != v && r != 0 {
                self.set(r as u32, v);
            }
        }
        self.steps += self.regs.len() / 8;
        self.stack.push(B::Call(self.call, self.calls.len() as u32));
        self.call = self.calls[c].up;
        self.calls[c].back
    }
    /// Takes as many as there are.
    #[inline]
    fn all(&self, one: One, mut i: usize) -> usize {
        let s = self.s;
        match one {
            One::Any => s.len(),
            One::Line if self.re.nl == Nl::Lf => memchr(b'\n', &s[i..]).map_or(s.len(), |n| i + n),
            One::Set(k) => {
                let set = &self.re.sets[k as usize];
                while let Some(&b) = s.get(i) {
                    if b < 128 {
                        if set.low[b as usize >> 6] >> (b & 63) & 1 == 0 {
                            break;
                        }
                        i += 1;
                    } else {
                        match self.one(one, i) {
                            Some(j) => i = j,
                            None => break,
                        }
                    }
                }
                i
            }
            _ => {
                while let Some(j) = self.one(one, i) {
                    i = j;
                }
                i
            }
        }
    }
}
/// Marks a lazy loop's instruction on the stack.
const LAZY: u32 = 1 << 30;

impl Regex {
    pub fn new(pat: &str, opts: &str) -> R<Regex> {
        let has = |c| opts.contains(c);
        let o = Opts { i: has('i'), m: has('m'), s: has('s'), x: has('x'), ..Opts::default() };
        let mut p = P { s: pat.chars().collect(), i: 0, o, groups: 0, names: vec![], sets: vec![], depth: 0, ucp: false, nl: Nl::Lf, accepts: false, late: None };
        if pat.len() > MAX_PATTERN {
            return e("pattern string is longer than the limit set by the application");
        }
        let not_empty = p.leading()?;
        let mut n = p.alt()?;
        if p.i < p.s.len() {
            return e("unmatched closing parenthesis");
        }
        if n.compiled().saturating_add(7) > 1 << 16 {
            return e("regular expression is too large");
        }
        let late = p.late.take();
        p.refs(&mut n, false);
        // characters with odd relatives in other cases need a set
        fn odd(n: &N, sets: &mut Vec<Points>) {
            match n {
                N::Char(c, true) if uni::has_case(*c) && (!c.is_ascii() || matches!(c, 'k' | 'K' | 's' | 'S')) => {
                    let s = uni::cases(*c);
                    if !sets.contains(&s) {
                        sets.push(s);
                    }
                }
                N::Group(n, _) | N::Atomic(n) | N::Look(_, n) | N::Rep { n, .. } => odd(n, sets),
                N::If(c, a, b) => {
                    if let If::Look(_, n) = c {
                        odd(n, sets);
                    }
                    odd(a, sets);
                    odd(b, sets);
                }
                N::Seq(v) | N::Alt(v) => v.iter().for_each(|n| odd(n, sets)),
                _ => {}
            }
        }
        odd(&n, &mut p.sets);
        let mut c = C {
            prog: vec![],
            regs: (p.groups as u32 + 1) * 2,
            sets: &p.sets,
            called: vec![false; p.groups + 1],
            begins: vec![NONE; p.groups + 1],
            groups: vec![None; p.groups + 1],
            widths: RefCell::new(vec![None; p.groups + 1]),
            open: vec![],
            look_end: None,
            next_alt: None,
        };
        survey(&n, &mut c.groups, &mut c.called);
        c.behinds(&n)?;
        if let Some(m) = p.late.or(late) {
            return e(m);
        }
        c.emit(&n)?;
        c.put(I::Done);
        let (mut prog, begins, regs) = (c.prog, c.begins, c.regs as usize);
        let mut alts = vec![];
        let thens = prog.iter().any(|i| matches!(i, I::Then(_)));
        for i in 0..prog.len() {
            // ends of groups take nothing
            let after = prog[i + 1..].iter().find(|i| !matches!(i, I::Close(..)));
            let next = match after {
                Some(I::Byte(b)) => Some(*b),
                Some(I::Lit(t)) => Some(t[0]),
                _ => None,
            };
            match &mut prog[i] {
                I::Call(g, to) => *to = if *g == 0 { 0 } else { begins[*g as usize] },
                I::Star { one, how, next: n, .. } => {
                    *n = next;
                    // what follows is nothing that the run takes, so there is no use in giving any of it back
                    if *how == How::Greedy && p.nl == Nl::Lf && next.is_some_and(|b| !takes(*one, b, &p.sets)) {
                        *how = How::Possessive;
                    }
                }
                I::Alts(a) => {
                    *a = i as u32;
                    let mut at = i + 1;
                    while let (true, Some(I::Or(b))) = (thens, prog.get(at)) {
                        alts.push((*b, i as u32));
                        at = *b as usize;
                    }
                }
                _ => {}
            }
        }
        let (mut prefix, mut literal, mut only_prefix, mut lead) = (None, None, false, None);
        if let N::Seq(v) = &n {
            let text = |v: &[N]| v.iter().map_while(plain).collect::<String>();
            if matches!(v.first(), Some(N::Is(At::Start))) {
                prefix = Some(text(&v[1..])).filter(|s| !s.is_empty());
                only_prefix = prefix.as_ref().is_some_and(|s| s.chars().count() + 1 == v.len()) && !not_empty;
            }
            let t = text(v);
            if t.chars().count() == v.len() && !not_empty {
                literal = Some(t);
            } else if !t.is_empty() && !not_empty {
                lead = Some(t);
            }
        }
        let verbs = verbs(&prog);
        let mut f = Box::new([false; 256]);
        let sets = p.sets.iter().map(|s| Set { low: [0, 64].map(|a| (a..a + 64).fold(0, |m, c| m | (uni::has(s, c) as u64) << (c - a))), all: s.clone() }).collect();
        let first = (!first(&n, &p.sets, &mut f) && f.contains(&false)).then_some(f);
        let only = first.as_ref().filter(|f| f.iter().filter(|x| **x).count() == 1).and_then(|f| f.iter().position(|x| *x)).map(|c| c as u8);
        Ok(Regex {
            only,
            tries: if verbs || p.nl != Nl::Lf { Tries::Everywhere } else { tries(&n, true) },
            need: if p.accepts { None } else { need(&n) },
            least: if p.accepts { 0 } else { least(&n) },
            first,
            prog,
            sets,
            groups: p.groups,
            regs,
            nl: p.nl,
            ucp: p.ucp,
            not_empty,
            prefix,
            literal,
            only_prefix,
            lead: lead.filter(|_| !verbs),
            alts,
        })
    }
    /// First match at or after `from`: the whole match, then each group.
    pub fn find(&self, s: &str, from: usize) -> Option<Vec<Option<(usize, usize)>>> {
        let mut o = vec![];
        self.search(s, from, &mut o).then_some(o)
    }
    /// The same, into a buffer that the caller keeps.
    pub fn search(&self, s: &str, from: usize, o: &mut Vec<Option<(usize, usize)>>) -> bool {
        o.clear();
        let b = s.as_bytes();
        if let Some(l) = &self.literal {
            let hit = b.get(from..).and_then(|t| string::find(t, l.as_bytes()));
            work::more(1 + hit.unwrap_or(b.len().saturating_sub(from)) / 32);
            o.extend(hit.map(|i| Some((from + i, from + i + l.len()))));
            return hit.is_some();
        }
        match self.run(b, from, Some(o)) {
            Some(_) => true,
            None => {
                o.clear();
                false
            }
        }
    }
    /// The end of the first match; its groups go to `o`.
    fn run(&self, b: &[u8], from: usize, mut o: Option<&mut Vec<Option<(usize, usize)>>>) -> Option<usize> {
        type Kept = (Vec<B>, Vec<u32>);
        thread_local!(static KEPT: std::cell::Cell<Kept> = const { std::cell::Cell::new((vec![], vec![])) });
        if self.need.is_some_and(|n| b.get(from..).is_none_or(|t| memchr(n, t).is_none())) {
            work::more(1 + b.len() / 32);
            return None;
        }
        let (mut stack, mut regs) = KEPT.take();
        stack.clear();
        regs.clear();
        regs.resize(self.regs, NONE);
        let mut m = M { re: self, s: b, from, regs, stack, calls: vec![], call: NONE, kept: 0, steps: 0, told: 0, then: None };
        let mut i = from;
        let mut found = None;
        while i + self.least <= b.len() {
            if self.tries == Tries::LineStarts && i > from && b[i - 1] != b'\n' {
                match memchr(b'\n', &b[i..]) {
                    Some(n) => i += n + 1,
                    None => break,
                }
            }
            if let Some(l) = &self.lead {
                let n = string::find(&b[i..], l.as_bytes()).unwrap_or(b.len() - i);
                m.steps += 1 + n / 64;
                i += n;
                if i == b.len() {
                    break;
                }
            } else if let Some(f) = &self.first {
                let was = i;
                i = match self.only {
                    Some(c) => memchr(c, &b[i..]).map_or(b.len(), |n| i + n),
                    None => i + b[i..].iter().position(|&c| f[c as usize]).unwrap_or(b.len() - i),
                };
                m.steps += (i - was) / 16;
                if i == b.len() {
                    break;
                }
                if i > was && self.tries != Tries::Everywhere {
                    if self.tries == Tries::Once {
                        break;
                    }
                    continue;
                }
            }
            m.regs[0] = i as u32;
            if let Some(end) = m.run(i) {
                let pair = |a: u32, b: u32| (b != NONE).then_some((a as usize, b as usize));
                found = Some(end);
                if let Some(o) = &mut o {
                    // \K in a group that a lookaround calls can leave the start past the end, or before where the search began
                    let start = (m.regs[0] as usize).clamp(from, end);
                    o.push(Some((start, end)));
                    o.extend((1..=self.groups).map(|g| pair(m.regs[g * 2], m.regs[g * 2 + 1])));
                }
                break;
            }
            if self.tries == Tries::Once || m.steps > MAX_STEPS {
                break;
            }
            m.stack.clear();
            i = match m.then.take() {
                Some(usize::MAX) => break,
                Some(n) if n > i => n,
                _ => char_at(b, i).map_or(b.len() + 1, |c| c.1),
            };
        }
        m.tell();
        m.stack.clear();
        m.stack.shrink_to(4096);
        KEPT.set((m.stack, m.regs));
        found
    }
    pub fn is_match(&self, s: &str) -> bool {
        if let Some(l) = &self.literal {
            work::more(s.len() / 32);
            // the library's search compares many bytes at once from the start, which wins in short text
            return if s.len() < 256 { s.contains(&l[..]) } else { string::find(s.as_bytes(), l.as_bytes()).is_some() };
        }
        if self.only_prefix {
            return s.starts_with(self.prefix.as_deref().unwrap_or(""));
        }
        self.run(s.as_bytes(), 0, None).is_some()
    }
}
/// MongoDB's limit on the size of a pattern.
const MAX_PATTERN: usize = 32764;

#[cfg(test)]
mod tests {
    use super::Regex;
    #[test]
    fn patterns() {
        for (p, o, s, want) in [
            ("^ab+c$", "", "abbbc", true),
            ("^ab+c$", "", "ac", false),
            ("B", "i", "abc", true),
            ("a.c", "", "a\nc", false),
            ("a.c", "s", "a\nc", true),
            ("^(?!site:|project:).*:(2026-01-01|2026-01-02)$", "", "user:1:2026-01-02", true),
            ("^(?!site:|project:).*:(2026-01-01)$", "", "site:1:2026-01-01", false),
            ("^[^:]+:(x|y)$", "", "a:b:x", false),
            ("^[^:]+:(x|y)$", "", "ab:y", true),
            ("^p(\\|.*)?$", "", "p|z", true),
            ("^p(\\|.*)?$", "", "pq", false),
            ("(a|ab)(c|bcd)(d*)$", "", "abcd", true),
            ("(\\w+) \\1", "", "hey hey", true),
            ("\\bcat\\b", "", "a cat.", true),
            ("\\bcat\\b", "", "concat", false),
            ("^x{2,3}$", "", "xxxx", false),
            ("a{,3}", "", "a{,3}", true),
            ("(?<=\\$)\\d+", "", "cost $42", true),
            ("(a*)*b", "", "aaaa", false),
            ("É", "i", "é", true),
            ("^b", "m", "a\nb", true),
            ("[\\w.-]+@[a-z]+\\.com", "", "ana.b@example.com", true),
            ("a # c\n b", "x", "ab", true),
            ("(a+)+$", "", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!", false),
        ] {
            assert_eq!(Regex::new(p, o).unwrap().is_match(s), want, "{p} on {s}");
        }
        for bad in ["(", ")", "*a", "[a", "a{3,1}", "[z-a]", "\\"] {
            assert!(Regex::new(bad, "").is_err(), "{bad}");
        }
        assert_eq!(Regex::new("^user:a\\.b", "").unwrap().prefix.as_deref(), Some("user:a.b"));
        assert_eq!(Regex::new("^ab*", "").unwrap().prefix.as_deref(), Some("a"));
        assert_eq!(Regex::new("^ab|c", "").unwrap().prefix, None);
    }
    /// `\K` reached through a call from a lookaround moves the start of the match past its end, or before the search.
    #[test]
    fn a_match_never_ends_before_it_starts() {
        let r = Regex::new(r"(?=(?1))(?(DEFINE)(ab\K))", "").unwrap();
        assert_eq!(r.find("ab", 0).unwrap()[0], Some((0, 0)));
        let r = Regex::new(r"(?<=(?1))(?(DEFINE)(a\Kb))", "").unwrap();
        for from in 0..=4 {
            if let Some(m) = r.find("abab", from) {
                let (a, b) = m[0].unwrap();
                assert!(from <= a && a <= b, "from {from}: {a}..{b}");
            }
        }
    }
    #[test]
    fn a_pattern_too_large_to_count_is_refused() {
        let mut p = "a".to_string();
        for _ in 0..4 {
            p = format!("(?:{p}){{65535}}");
        }
        assert_eq!(Regex::new(&p, "").err().as_deref(), Some("regular expression is too large"));
    }
}
