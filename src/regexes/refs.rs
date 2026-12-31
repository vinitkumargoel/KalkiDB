//! Finds the groups that a pattern names, once all of it has been read.
use crate::regexes::parse::{NO_GROUP, Parser};
use crate::regexes::tree::{If, Node, Ref, Verb};

impl Parser {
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
    pub(super) fn refs(&mut self, n: &mut Node, look: bool) {
        match n {
            Node::Back(r, _) | Node::Call(r) => self.resolve(r),
            Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) | Node::Rep { n, .. } => self.refs(n, look),
            Node::Look(_, n) => self.refs(n, true),
            Node::If(c, a, b) => {
                match c {
                    If::Group(r) | If::Call(Some(r)) => self.resolve(r),
                    If::Look(_, n) => self.refs(n, true),
                    _ => {}
                }
                self.refs(a, look);
                self.refs(b, look);
            }
            Node::Seq(v) | Node::Alt(v) => v.iter_mut().for_each(|n| self.refs(n, look)),
            Node::Verb(Verb::Keep) if look => _ = self.late.get_or_insert("\\K is not allowed in lookarounds (but see PCRE2_EXTRA_ALLOW_LOOKAROUND_BSK)"),
            _ => {}
        }
    }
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
