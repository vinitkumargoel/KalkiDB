//! Regular expressions as PCRE2 reads them, which is what $regex promises: a parser for its syntax, and a backtracking
//! machine whose stack is on the heap. It works on UTF-8 characters, \w and its kin know ASCII only unless the pattern
//! begins with (*UCP), and a limit on steps stops patterns that would run away.
use crate::base::work;
use crate::regexes::compile::{Program, case_sets, compile, first, least, need, tries, verbs};
use crate::regexes::parse::{Parser, R, e};
use crate::regexes::program::{Inst, Set};
use crate::regexes::tree::{At, Nl, Node, plain};
use crate::types::search;
use crate::types::unicode as uni;

mod class;
mod compile;
mod escape;
mod group;
mod parse;
mod program;
mod refs;
mod run;
mod scripts;
mod tree;
pub use run::endless;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tries {
    Everywhere,
    LineStarts,
    Once,
}
#[derive(Debug, Clone)]
pub struct Regex {
    prog: Vec<Inst>,
    sets: Vec<Set>,
    groups: usize,
    regs: usize,
    nl: Nl,
    ucp: bool,
    not_empty: bool,
    names_newline: bool,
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
        if pat.len() > MAX_PATTERN {
            return e("pattern string is longer than the limit set by the application");
        }
        let mut p = Parser::new(pat, opts);
        let not_empty = p.leading()?;
        let n = p.whole()?;
        case_sets(&n, &mut p.sets);
        let Program { prog, regs, alts } = compile(&n, &p)?;
        let Texts { prefix, only_prefix, literal, lead } = if not_empty { Texts { literal: None, lead: None, only_prefix: false, ..Texts::of(&n) } } else { Texts::of(&n) };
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
            names_newline: p.names_newline,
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
/// Text that a pattern's matches are known to have.
#[derive(Default)]
struct Texts {
    prefix: Option<String>,
    only_prefix: bool,
    literal: Option<String>,
    lead: Option<String>,
}
impl Texts {
    fn of(n: &Node) -> Texts {
        let Node::Seq(v) = n else { return Texts::default() };
        let text = |v: &[Node]| v.iter().map_while(plain).collect::<String>();
        let mut t = Texts::default();
        if matches!(v.first(), Some(Node::Is(At::Start))) {
            t.prefix = Some(text(&v[1..])).filter(|s| !s.is_empty());
            t.only_prefix = t.prefix.as_ref().is_some_and(|s| s.chars().count() + 1 == v.len());
        }
        let start = text(v);
        if start.chars().count() == v.len() {
            t.literal = Some(start);
        } else if !start.is_empty() {
            t.lead = Some(start);
        }
        t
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
