//! A small backtracking regular expression engine for the PCRE subset applications send in $regex.
//! Works on UTF-8 characters. A step limit stops patterns that would run away.
use crate::work;
#[derive(Debug, Clone)]
enum N {
    Char(char),
    Any,
    Set(Vec<(char, char)>, bool),
    Start,
    End,
    AbsStart,
    AbsEnd(bool),
    Word(bool),
    Group(Box<N>, Option<usize>),
    Back(usize),
    Look { ahead: bool, neg: bool, n: Box<N> },
    Seq(Vec<N>),
    Alt(Vec<N>),
    Rep { n: Box<N>, min: u32, max: u32, lazy: bool, poss: bool },
}
#[derive(Debug, Clone)]
pub struct Regex {
    n: N,
    icase: bool,
    multi: bool,
    dotall: bool,
    groups: usize,
    pub names: Vec<(String, usize)>,
    /// Literal every match starts with, when the pattern is anchored at the start.
    pub prefix: Option<String>,
    /// The pattern is nothing but text to find.
    literal: Option<String>,
}
struct P<'a> {
    s: Vec<char>,
    i: usize,
    ext: bool,
    icase: bool,
    groups: usize,
    names: Vec<(String, usize)>,
    depth: usize,
    _p: std::marker::PhantomData<&'a ()>,
}
type R<T> = Result<T, String>;
const WORD: [(char, char); 4] = [('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')];
const SPACE: [(char, char); 2] = [('\t', '\r'), (' ', ' ')];

fn invert(r: &[(char, char)]) -> Vec<(char, char)> {
    let mut r = r.to_vec();
    r.sort();
    let (mut out, mut lo) = (vec![], 0u32);
    for (a, b) in r {
        if a as u32 > lo {
            out.push((char::from_u32(lo).unwrap_or('\0'), char::from_u32(a as u32 - 1).unwrap_or('\u{D7FF}')));
        }
        lo = lo.max(b as u32 + 1);
    }
    out.push((char::from_u32(lo).unwrap_or('\u{E000}'), char::MAX));
    out
}
fn class(c: char) -> Option<Vec<(char, char)>> {
    Some(match c {
        'd' => vec![('0', '9')],
        'D' => invert(&[('0', '9')]),
        'w' => WORD.to_vec(),
        'W' => invert(&WORD),
        's' => SPACE.to_vec(),
        'S' => invert(&SPACE),
        'h' => vec![(' ', ' '), ('\t', '\t')],
        _ => return None,
    })
}

impl P<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        let y = self.peek() == Some(c);
        self.i += y as usize;
        y
    }
    fn looking(&self, t: &str) -> bool {
        t.chars().enumerate().all(|(k, c)| self.s.get(self.i + k) == Some(&c))
    }
    fn alt(&mut self) -> R<N> {
        self.depth += 1;
        if self.depth > 200 {
            return Err("pattern is nested too deeply".into());
        }
        let mut alts = vec![self.seq()?];
        while self.eat('|') {
            alts.push(self.seq()?);
        }
        self.depth -= 1;
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { N::Alt(alts) })
    }
    fn seq(&mut self) -> R<N> {
        let mut v = vec![];
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            if self.ext && c.is_whitespace() {
                self.i += 1;
                continue;
            }
            if self.ext && c == '#' {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.i += 1;
                }
                continue;
            }
            let Some(a) = self.atom()? else { continue };
            v.push(self.quant(a)?);
        }
        Ok(N::Seq(v))
    }
    fn quant(&mut self, a: N) -> R<N> {
        let mut a = a;
        let mut n = 0;
        loop {
            let at = self.i;
            let (min, max) = match self.peek() {
                Some('*') => (0, u32::MAX),
                Some('+') => (1, u32::MAX),
                Some('?') => (0, 1),
                Some('{') => match self.braces() {
                    Some(r) => r,
                    None => return Ok(a), // a literal brace
                },
                _ => return Ok(a),
            };
            if self.i == at {
                self.i += 1;
            }
            if min > max {
                return Err("numbers out of order in {} quantifier".into());
            }
            let lazy = self.eat('?');
            let poss = !lazy && self.eat('+');
            n += 1;
            if n > 20 {
                return Err("too many quantifiers on one item".into());
            }
            a = N::Rep { n: Box::new(a), min, max, lazy, poss };
        }
    }
    fn braces(&mut self) -> Option<(u32, u32)> {
        let rest: String = self.s[self.i + 1..].iter().take(24).take_while(|&&c| c != '}').collect();
        if rest.len() > 22 || self.i + 1 + rest.chars().count() >= self.s.len() {
            return None;
        }
        let (a, b) = match rest.split_once(',') {
            None => {
                let n = rest.parse().ok()?;
                (n, n)
            }
            Some((a, "")) => (a.parse().ok()?, u32::MAX),
            Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
        };
        self.i += rest.chars().count() + 2;
        Some((a, b))
    }
    fn atom(&mut self) -> R<Option<N>> {
        let c = self.peek().unwrap();
        self.i += 1;
        Ok(Some(match c {
            '.' => N::Any,
            '^' => N::Start,
            '$' => N::End,
            '*' | '+' | '?' => return Err("quantifier does not follow a repeatable item".into()),
            '[' => self.set()?,
            '(' => {
                let mut cap = None;
                let mut look = None;
                let saved = (self.icase, self.ext);
                if self.eat('?') {
                    if self.eat(':') {
                    } else if self.eat('=') {
                        look = Some((true, false));
                    } else if self.eat('!') {
                        look = Some((true, true));
                    } else if self.looking("<=") || self.looking("<!") {
                        look = Some((false, self.s[self.i + 1] == '!'));
                        self.i += 2;
                    } else if self.eat('#') {
                        while self.peek().is_some_and(|c| c != ')') {
                            self.i += 1;
                        }
                        self.i += 1;
                        return Ok(None);
                    } else if self.looking("P<") || self.looking("<") || self.looking("'") {
                        self.eat('P');
                        self.i += 1;
                        let mut name = String::new();
                        while let Some(c) = self.peek() {
                            self.i += 1;
                            if c == '>' || c == '\'' {
                                break;
                            }
                            name.push(c);
                        }
                        self.groups += 1;
                        cap = Some(self.groups);
                        self.names.push((name, self.groups));
                    } else {
                        let mut on = true;
                        while let Some(c) = self.peek() {
                            self.i += 1;
                            match c {
                                '-' => on = false,
                                'i' => self.icase = on,
                                'x' => self.ext = on,
                                's' | 'm' => return Err("inline s and m flags are not supported; use $options".into()),
                                ')' => {
                                    // applies to the rest of the enclosing group
                                    if self.icase != saved.0 {
                                        return Err("inline (?i) is not supported; use $options".into());
                                    }
                                    return Ok(None);
                                }
                                ':' => break,
                                _ => return Err("unrecognized character after (?".into()),
                            }
                        }
                        if self.icase != saved.0 {
                            return Err("inline (?i) is not supported; use $options".into());
                        }
                    }
                } else {
                    self.groups += 1;
                    cap = Some(self.groups);
                }
                let n = Box::new(self.alt()?);
                if !self.eat(')') {
                    return Err("missing closing parenthesis".into());
                }
                (self.icase, self.ext) = saved;
                match look {
                    Some((ahead, neg)) => N::Look { ahead, neg, n },
                    None => N::Group(n, cap),
                }
            }
            '\\' => {
                let c = self.peek().ok_or("\\ at end of pattern")?;
                self.i += 1;
                match c {
                    'b' => N::Word(true),
                    'B' => N::Word(false),
                    'A' => N::AbsStart,
                    'z' => N::AbsEnd(false),
                    'Z' => N::AbsEnd(true),
                    '1'..='9' => N::Back(c as usize - '0' as usize),
                    'Q' => {
                        let mut v = vec![];
                        while self.i < self.s.len() && !self.looking("\\E") {
                            v.push(N::Char(self.s[self.i]));
                            self.i += 1;
                        }
                        self.i = (self.i + 2).min(self.s.len());
                        N::Group(Box::new(N::Seq(v)), None)
                    }
                    'E' => return Ok(None),
                    _ => match class(c) {
                        Some(r) => N::Set(r, false),
                        None => N::Char(self.escape(c)?),
                    },
                }
            }
            c => N::Char(c),
        }))
    }
    fn escape(&mut self, c: char) -> R<char> {
        Ok(match c {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'f' => '\x0C',
            'v' => '\x0B',
            'a' => '\x07',
            'e' => '\x1B',
            '0' => '\0',
            'x' | 'u' => {
                let h: String = if self.eat('{') {
                    let h: String = self.s[self.i..].iter().take_while(|&&c| c != '}').collect();
                    self.i += h.chars().count() + 1;
                    h
                } else {
                    let n = if c == 'x' { 2 } else { 4 };
                    let h: String = self.s[self.i..].iter().take(n).take_while(|c| c.is_ascii_hexdigit()).collect();
                    self.i += h.len();
                    h
                };
                u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).ok_or("bad character code")?
            }
            c if c.is_ascii_alphanumeric() => return Err(format!("unrecognized escape \\{c}")),
            c => c,
        })
    }
    fn set(&mut self) -> R<N> {
        let neg = self.eat('^');
        let mut r: Vec<(char, char)> = vec![];
        let mut first = true;
        loop {
            let c = self.peek().ok_or("missing terminating ] for character class")?;
            self.i += 1;
            if c == ']' && !first {
                break;
            }
            first = false;
            if c == '[' && self.peek() == Some(':') {
                let name: String = self.s[self.i + 1..].iter().take_while(|&&c| c != ':').collect();
                self.i += name.chars().count() + 3;
                r.extend(match &name[..] {
                    "alpha" => vec![('a', 'z'), ('A', 'Z')],
                    "digit" => vec![('0', '9')],
                    "alnum" => vec![('a', 'z'), ('A', 'Z'), ('0', '9')],
                    "space" => SPACE.to_vec(),
                    "upper" => vec![('A', 'Z')],
                    "lower" => vec![('a', 'z')],
                    "punct" => vec![('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
                    "xdigit" => vec![('0', '9'), ('a', 'f'), ('A', 'F')],
                    _ => return Err("unknown POSIX class name".into()),
                });
                continue;
            }
            let lo = if c == '\\' {
                let e = self.peek().ok_or("\\ at end of pattern")?;
                self.i += 1;
                if let Some(k) = class(e) {
                    r.extend(k);
                    continue;
                }
                if e == 'b' { '\x08' } else { self.escape(e)? }
            } else {
                c
            };
            if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|&c| c != ']') {
                self.i += 1;
                let mut hi = self.peek().unwrap();
                self.i += 1;
                if hi == '\\' {
                    let e = self.peek().ok_or("\\ at end of pattern")?;
                    self.i += 1;
                    if let Some(k) = class(e) {
                        r.extend(k);
                        r.push((lo, lo));
                        r.push(('-', '-'));
                        continue;
                    }
                    hi = self.escape(e)?;
                }
                if hi < lo {
                    return Err("range out of order in character class".into());
                }
                r.push((lo, hi));
            } else {
                r.push((lo, lo));
            }
        }
        Ok(N::Set(r, neg))
    }
}

struct M<'a> {
    re: &'a Regex,
    s: &'a str,
    caps: Vec<Option<(usize, usize)>>,
    steps: u32,
    depth: u32,
    /// Steps already reported to the command's account.
    told: u32,
}
const MAX_STEPS: u32 = 5_000_000;
const MAX_DEPTH: u32 = 8_000;

fn fold(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}
fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl<'a> M<'a> {
    fn tell(&mut self) -> bool {
        let n = self.steps - self.told;
        self.told = self.steps;
        work::more(n as usize * 4)
    }
    fn next(&self, i: usize) -> Option<char> {
        self.s[i..].chars().next()
    }
    fn prev(&self, i: usize) -> Option<char> {
        self.s[..i].chars().next_back()
    }
    fn one(&self, n: &N, i: usize) -> Option<usize> {
        let c = self.next(i)?;
        let ok = match n {
            N::Char(x) => c == *x || self.re.icase && fold(c) == fold(*x),
            N::Any => self.re.dotall || c != '\n',
            N::Set(r, neg) => {
                if r.len() > 32 && !work::more(r.len() / 8) {
                    return None;
                }
                let has = |c: char| r.iter().any(|&(a, b)| a <= c && c <= b);
                let hit = has(c) || self.re.icase && (has(fold(c)) || c.to_uppercase().next().is_some_and(has));
                hit != *neg
            }
            _ => false,
        };
        ok.then(|| i + c.len_utf8())
    }
    /// Matches n at i, then calls k with the end. True as soon as k accepts.
    fn go(&mut self, n: &'a N, i: usize, k: &mut dyn FnMut(&mut M<'a>, usize) -> bool) -> bool {
        self.steps += 1;
        if self.steps > MAX_STEPS || self.depth > MAX_DEPTH {
            work::stop(crate::err::REGEX_LIMIT); // "no match" would be a wrong answer
            self.steps = MAX_STEPS + 1;
            return false;
        }
        if self.steps - self.told > 4096 && !self.tell() {
            self.steps = MAX_STEPS + 1;
            return false;
        }
        self.depth += 1;
        let r = self.go2(n, i, k);
        self.depth -= 1;
        r
    }
    fn go2(&mut self, n: &'a N, i: usize, k: &mut dyn FnMut(&mut M<'a>, usize) -> bool) -> bool {
        match n {
            N::Char(_) | N::Any | N::Set(..) => match self.one(n, i) {
                Some(j) => k(self, j),
                None => false,
            },
            N::Start => (i == 0 || self.re.multi && self.prev(i) == Some('\n')) && k(self, i),
            N::End => (i == self.s.len() || i + 1 == self.s.len() && self.s.ends_with('\n') || self.re.multi && self.next(i) == Some('\n')) && k(self, i),
            N::AbsStart => i == 0 && k(self, i),
            N::AbsEnd(nl) => (i == self.s.len() || *nl && i + 1 == self.s.len() && self.s.ends_with('\n')) && k(self, i),
            N::Word(want) => (is_word(self.prev(i)) != is_word(self.next(i))) == *want && k(self, i),
            N::Group(n, cap) => match *cap {
                None => self.go(n, i, k),
                Some(c) => {
                    let old = self.caps[c];
                    let r = self.go(n, i, &mut |m, j| {
                        let was = m.caps[c].replace((i, j));
                        k(m, j) || {
                            m.caps[c] = was;
                            false
                        }
                    });
                    if !r {
                        self.caps[c] = old;
                    }
                    r
                }
            },
            N::Back(c) => {
                let Some(Some((a, b))) = self.caps.get(*c).copied() else { return false };
                let t = &self.s[a..b];
                let ok = self.s.get(i..i + t.len()).is_some_and(|x| x == t || self.re.icase && x.chars().map(fold).eq(t.chars().map(fold)));
                ok && k(self, i + t.len())
            }
            N::Look { ahead: true, neg, n } => self.go(n, i, &mut |_, _| true) != *neg && k(self, i),
            N::Look { ahead: false, neg, n } => {
                self.steps = self.steps.saturating_add(i as u32 / 8);
                let hit = (0..=i).rev().filter(|&a| self.s.is_char_boundary(a)).collect::<Vec<_>>().into_iter().any(|a| self.go(n, a, &mut |_, j| j == i));
                hit != *neg && k(self, i)
            }
            N::Seq(v) => self.seq(v, i, k),
            N::Alt(v) => v.iter().any(|n| self.go(n, i, k)),
            N::Rep { n, min, max, lazy, poss } => {
                if matches!(**n, N::Char(_) | N::Any | N::Set(..)) {
                    // single characters: loop instead of recursing
                    let mut ends = vec![i];
                    let mut j = i;
                    if *lazy {
                        let mut c = 0;
                        loop {
                            if c >= *min && k(self, j) {
                                return true;
                            }
                            self.steps += 1;
                            if self.steps > MAX_STEPS {
                                work::stop(crate::err::REGEX_LIMIT);
                                return false;
                            }
                            if c == *max {
                                return false;
                            }
                            match self.one(n, j) {
                                Some(x) => j = x,
                                None => return false,
                            }
                            c += 1;
                        }
                    }
                    while (ends.len() as u32) <= *max {
                        match self.one(n, j) {
                            Some(x) => j = x,
                            None => break,
                        }
                        ends.push(j);
                    }
                    self.steps += ends.len() as u32 / 8;
                    if *poss {
                        return ends.len() as u32 > *min && k(self, j);
                    }
                    while ends.len() as u32 > *min {
                        if k(self, ends.pop().unwrap()) {
                            return true;
                        }
                    }
                    return false;
                }
                if *poss {
                    let mut end = None;
                    self.rep(n, *min, *max, false, i, usize::MAX, &mut |_, j| {
                        end = Some(j);
                        true
                    });
                    return end.is_some_and(|j| k(self, j));
                }
                self.rep(n, *min, *max, *lazy, i, usize::MAX, k)
            }
        }
    }
    fn seq(&mut self, v: &'a [N], i: usize, k: &mut dyn FnMut(&mut M<'a>, usize) -> bool) -> bool {
        let (mut v, mut i) = (v, i);
        let from = i;
        // plain characters need no recursion
        while let Some((n @ (N::Char(_) | N::Any | N::Set(..)), rest)) = v.split_first() {
            match self.one(n, i) {
                Some(j) => i = j,
                None => return false,
            }
            v = rest;
        }
        self.steps += (i - from) as u32 / 8;
        match v.split_first() {
            None => k(self, i),
            Some((n, rest)) => self.go(n, i, &mut |m, j| m.seq(rest, j, k)),
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn rep(&mut self, n: &'a N, min: u32, max: u32, lazy: bool, i: usize, last: usize, k: &mut dyn FnMut(&mut M<'a>, usize) -> bool) -> bool {
        if min == 0 && (max == 0 || i == last) {
            return k(self, i);
        }
        if min == 0 && lazy && k(self, i) {
            return true;
        }
        if self.go(n, i, &mut |m, j| m.rep(n, min.saturating_sub(1), if max == u32::MAX { max } else { max - 1 }, lazy, j, i, k)) {
            return true;
        }
        min == 0 && !lazy && k(self, i)
    }
}

impl Regex {
    pub fn new(pat: &str, opts: &str) -> R<Regex> {
        if pat.len() > 32764 {
            return Err("the pattern is too long".into());
        }
        if pat.contains('\0') {
            return Err("Regular expression cannot contain an embedded null byte".into());
        }
        if let Some(c) = opts.chars().find(|c| !"imsxu".contains(*c)) {
            return Err(format!("invalid flag in regex options: {c}"));
        }
        let has = |c| opts.contains(c);
        let mut p = P { s: pat.chars().collect(), i: 0, ext: has('x'), icase: has('i'), groups: 0, names: vec![], depth: 0, _p: std::marker::PhantomData };
        let n = p.alt()?;
        if p.i < p.s.len() {
            return Err("unmatched closing parenthesis".into());
        }
        let text = |v: &[N]| v.iter().map_while(|n| if let N::Char(c) = n { Some(*c) } else { None }).collect::<String>();
        let (mut prefix, mut literal) = (None, None);
        if let N::Seq(v) = &n
            && !has('i')
        {
            if matches!(v.first(), Some(N::Start | N::AbsStart)) && !has('m') {
                prefix = Some(text(&v[1..])).filter(|s| !s.is_empty());
            }
            let t = text(v);
            if t.chars().count() == v.len() {
                literal = Some(t);
            }
        }
        Ok(Regex { n, icase: has('i'), multi: has('m'), dotall: has('s'), groups: p.groups, names: p.names, prefix, literal })
    }
    /// First match at or after `from`: the whole match, then each group.
    pub fn find(&self, s: &str, from: usize) -> Option<Vec<Option<(usize, usize)>>> {
        let mut m = M { re: self, s, caps: vec![None; self.groups + 1], steps: 0, depth: 0, told: 0 };
        let anchored = matches!(&self.n, N::Seq(v) if matches!(v.first(), Some(N::Start | N::AbsStart))) && !self.multi;
        for i in (from..=s.len()).filter(|&i| s.is_char_boundary(i)) {
            let mut end = None;
            if m.go(&self.n, i, &mut |_, j| {
                end = Some(j);
                true
            }) {
                m.caps[0] = Some((i, end.unwrap()));
                m.tell();
                return Some(m.caps);
            }
            if anchored || m.steps > MAX_STEPS {
                break;
            }
        }
        m.tell();
        None
    }
    pub fn is_match(&self, s: &str) -> bool {
        match &self.literal {
            Some(l) => {
                work::more(s.len() / 32);
                s.contains(&l[..])
            }
            None => self.find(s, 0).is_some(),
        }
    }
}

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
}
