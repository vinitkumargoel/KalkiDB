//! What a pattern says, as a tree.
use crate::types::unicode as uni;

#[derive(Debug, Clone)]
pub(super) enum N {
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
    pub(super) fn compiled(&self) -> u64 {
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
pub(super) fn plain(n: &N) -> Option<char> {
    match n {
        N::Char(c, i) => (!*i || !uni::has_case(*c)).then_some(*c),
        _ => None,
    }
}
/// Tests of a position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum At {
    Start,
    End(bool), // the flag: also before a last newline
    LineStart,
    LineEnd,
    From, // \G
    Word(bool),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum How {
    Greedy,
    Lazy,
    Possessive,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Look {
    pub(super) ahead: bool,
    pub(super) neg: bool,
    pub(super) atomic: bool,
}
#[derive(Debug, Clone)]
pub(super) enum Ref {
    Num(usize),
    Name(String),
    /// Groups that share a name.
    Any(Vec<usize>),
}
#[derive(Debug, Clone)]
pub(super) enum If {
    Group(Ref),
    /// Inside a call: of any group, or of these.
    Call(Option<Ref>),
    Look(Look, Box<N>),
    Never,
    Always,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Verb {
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
pub(super) enum Nl {
    Lf,
    Cr,
    CrLf,
    AnyCrLf,
    Any,
    Nul,
}
