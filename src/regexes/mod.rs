//! Regular expressions as PCRE2 reads them, which is what $regex promises: a parser for its syntax, and a backtracking
//! machine whose stack is on the heap. It works on UTF-8 characters, \w and its kin know ASCII only unless the pattern
//! begins with (*UCP), and a limit on steps stops patterns that would run away.
use crate::base::work;
use crate::regexes::compile::{C, first, least, need, survey, takes, tries, verbs};
use crate::regexes::parse::{Opts, P, R, e};
use crate::regexes::program::{I, Set};
use crate::regexes::run::NONE;
use crate::regexes::tree::{At, How, If, N, Nl, plain};
use crate::types::search;
use crate::types::unicode::{self as uni, Points};
use std::cell::RefCell;

mod class;
mod compile;
mod escape;
mod group;
mod parse;
mod program;
mod refs;
mod run;
mod tree;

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
            let hit = b.get(from..).and_then(|t| search::find(t, l.as_bytes()));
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
    pub fn is_match(&self, s: &str) -> bool {
        if let Some(l) = &self.literal {
            work::more(s.len() / 32);
            // the library's search compares many bytes at once from the start, which wins in short text
            return if s.len() < 256 { s.contains(&l[..]) } else { search::find(s.as_bytes(), l.as_bytes()).is_some() };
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
