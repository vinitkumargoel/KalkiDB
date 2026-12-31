//! What a pattern says, as a tree.
use crate::types::unicode as uni;

#[derive(Debug, Clone)]
pub(super) enum Node {
    Char(char, bool), // the flag: any case
    Any(bool),        // the flag: a newline too
    Set(u32),
    Is(At),
    Newline,
    Cluster,
    Group(Box<Node>, Option<usize>),
    Atomic(Box<Node>),
    /// What it takes has to be a run of one script.
    Script(Box<Node>),
    Back(Ref, bool),
    Look(Look, Box<Node>),
    If(If, Box<Node>, Box<Node>),
    Call(Ref),
    Verb(Verb),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Rep { n: Box<Node>, min: u32, max: u32, how: How },
}
impl Node {
    /// About how many bytes PCRE2 makes of it: it writes out what is repeated, and refuses patterns that get larger than
    /// 64 kB. A set counts as the shortest there is.
    pub(super) fn compiled(&self) -> u64 {
        const LINK: u64 = 3; // an opcode and an offset
        let sum = |v: &[Node]| v.iter().map(Node::compiled).fold(0, u64::saturating_add);
        match self {
            Node::Char(c, _) => 1 + c.len_utf8() as u64,
            Node::Group(n, i) => n.compiled().saturating_add(2 * LINK + 2 * i.is_some() as u64),
            Node::Atomic(n) | Node::Script(n) => n.compiled().saturating_add(2 * LINK),
            Node::Look(_, n) => n.compiled().saturating_add(2 * LINK),
            Node::If(_, a, b) => a.compiled().saturating_add(b.compiled()).saturating_add(3 * LINK),
            Node::Back(..) | Node::Call(_) => LINK,
            Node::Seq(v) => sum(v),
            Node::Alt(v) => sum(v).saturating_add(LINK * (v.len() as u64 - 1)),
            Node::Rep { n, min, max, .. } => {
                let (one, min) = (n.compiled(), *min as u64);
                if !matches!(**n, Node::Group(..) | Node::Atomic(_) | Node::Script(_) | Node::Look(..) | Node::If(..)) {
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
pub(super) fn plain(n: &Node) -> Option<char> {
    match n {
        Node::Char(c, i) => (!*i || !uni::has_case(*c)).then_some(*c),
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
    Look(Look, Box<Node>),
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
