//! Finds the groups that a pattern names, once all of it has been read.
use crate::regexes::parse::{NO_GROUP, P};
use crate::regexes::tree::{If, N, Ref, Verb};

impl P {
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
