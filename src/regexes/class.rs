//! Reads classes of characters: what stands in brackets.
use crate::regexes::parse::{BAD_RANGE, DIGIT, Esc, Parser, R, SPACE, WORD, blank, e};
use crate::regexes::tree::{At, Look, Node};
use crate::types::unicode::{self as uni, Points};

impl Parser {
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
    pub(super) fn class(&mut self) -> R<Node> {
        for (t, ahead) in [("[:<:]]", true), ("[:>:]]", false)] {
            if self.take(t) {
                let w = self.word();
                let w = self.set(w);
                return Ok(Node::Seq(vec![Node::Is(At::Word(true)), Node::Look(Look { ahead, neg: false, atomic: true }, Box::new(w))]));
            }
        }
        if self.posix().is_some() {
            return e(if self.peek() == Some(':') { "POSIX named classes are supported only within a class" } else { "POSIX collating elements are not supported" });
        }
        const OPEN: &str = "missing terminating ] for character class";
        let gap = |p: &mut Parser| while p.take("\\E") || p.take("\\Q\\E") || p.o.xx && (p.eat(' ') || p.eat('\t')) {};
        gap(self);
        let neg = self.eat('^');
        gap(self);
        let mut sets: Points = vec![];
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
                    found = Esc::Set(self.named_class(end)?);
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
        let named = |c: u32| c == '\r' as u32 || c == '\n' as u32;
        // PCRE2 does not count [^\n], which it reads as a character's opposite
        self.names_newline |= !(neg && sets.is_empty() && singles.len() == 1 && singles[0].0 == singles[0].1) && singles.iter().any(|s| named(s.0) || named(s.1));
        let mut plain = ranges(singles);
        if self.o.i {
            plain = uni::caseless(&plain);
        }
        let s = if sets.is_empty() { plain } else { uni::or(&plain, &sets) };
        Ok(self.set(if neg { uni::xor(&s, &[0]) } else { s }))
    }
    /// Reads `[:name:]`, which ends at `end`.
    fn named_class(&mut self, end: usize) -> R<Points> {
        if self.peek() != Some(':') {
            return e("POSIX collating elements are not supported");
        }
        self.i += 1;
        let not = self.eat('^');
        let name: String = self.s[self.i..end].iter().collect();
        let s = self.posix_class(&name)?;
        self.i = end + 2;
        Ok(if not { uni::xor(&s, &[0]) } else { s })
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
    pub(super) fn word(&self) -> Points {
        if self.ucp { uni::word(true) } else { WORD.to_vec() }
    }
}
/// First and last characters as a set.
fn ranges(mut singles: Vec<(u32, u32)>) -> Points {
    singles.sort_unstable();
    let mut o: Points = vec![];
    for (a, b) in singles {
        match o.last_mut() {
            Some(end) if *end >= a => *end = (*end).max(b + 1),
            _ => o.extend([a, b + 1]),
        }
    }
    o
}
