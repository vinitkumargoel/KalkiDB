//! From the tree to the machine's instructions, and what the tree says about where a match can be.
use crate::regexes::Tries;
use crate::regexes::parse::{NO_GROUP, NOT_FIXED, Parser, R, e};
use crate::regexes::program::{Inst, One, Star};
use crate::regexes::run::NONE;
use crate::regexes::tree::{At, How, If, Look, Nl, Node, Ref, Verb, plain};
use crate::types::unicode::{self as uni, Points};
use std::cell::RefCell;

pub(super) struct Compiler<'a> {
    pub(super) prog: Vec<Inst>,
    pub(super) regs: u32,
    pub(super) sets: &'a [Points],
    /// Groups that a call enters, where they begin, and the calls to fill in.
    pub(super) called: Vec<bool>,
    pub(super) begins: Vec<u32>,
    pub(super) groups: Vec<Option<&'a Node>>,
    /// How many characters each group takes, once a lookbehind has asked.
    pub(super) widths: RefCell<Vec<Option<usize>>>,
    /// Captures that (*ACCEPT) has to close, or None below a look that it ends.
    pub(super) open: Vec<(u32, u32)>,
    pub(super) look_end: Option<Vec<u32>>,
    /// Next alternative for (*THEN) to go to.
    pub(super) next_alt: Option<u32>,
}
/// Finds every group and which of them are called.
fn survey<'a>(n: &'a Node, groups: &mut Vec<Option<&'a Node>>, called: &mut [bool]) {
    match n {
        Node::Group(b, c) => {
            if let Some(c) = c {
                groups[*c].get_or_insert(n);
            }
            survey(b, groups, called);
        }
        Node::Atomic(n) | Node::Script(n) | Node::Look(_, n) | Node::Rep { n, .. } => survey(n, groups, called),
        Node::Call(r) => called.get_mut(r.one()).into_iter().for_each(|c| *c = true),
        Node::If(c, a, b) => {
            if let If::Look(_, n) = c {
                survey(n, groups, called);
            }
            survey(a, groups, called);
            survey(b, groups, called);
        }
        Node::Seq(v) | Node::Alt(v) => v.iter().for_each(|n| survey(n, groups, called)),
        _ => {}
    }
}
/// A program for the machine.
pub(super) struct Program {
    pub(super) prog: Vec<Inst>,
    /// How many registers it uses.
    pub(super) regs: usize,
    /// Starts of alternatives and the group of them each belongs to, for (*THEN).
    pub(super) alts: Vec<(u32, u32)>,
}
/// Makes the program of a pattern. What the parser put off complaining about is said here, after what PCRE2 looks at first.
pub(super) fn compile(n: &Node, p: &Parser) -> R<Program> {
    let mut c = Compiler {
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
    survey(n, &mut c.groups, &mut c.called);
    c.behinds(n)?;
    if let Some(m) = p.late {
        return e(m);
    }
    c.emit(n)?;
    c.put(Inst::Done);
    let (mut prog, regs) = (c.prog, c.regs as usize);
    let alts = link(&mut prog, &c.begins, p);
    Ok(Program { prog, regs, alts })
}
/// Fills in what is only known once all instructions are there: where calls go, and what follows a run. Gives the alternatives
/// for (*THEN).
fn link(prog: &mut [Inst], begins: &[u32], p: &Parser) -> Vec<(u32, u32)> {
    let mut alts = vec![];
    let thens = prog.iter().any(|i| matches!(i, Inst::Then(_)));
    for i in 0..prog.len() {
        // ends of groups take nothing
        let after = prog[i + 1..].iter().find(|i| !matches!(i, Inst::Close(..)));
        let next = match after {
            Some(Inst::Byte(b)) => Some(*b),
            Some(Inst::Lit(t)) => Some(t[0]),
            _ => None,
        };
        match &mut prog[i] {
            Inst::Call(g, to) => *to = if *g == 0 { 0 } else { begins[*g as usize] },
            Inst::Star(s) => {
                s.next = next;
                // what follows is nothing that the run takes, so there is no use in giving any of it back
                if s.how == How::Greedy && p.nl == Nl::Lf && next.is_some_and(|b| !takes(s.one, b, &p.sets)) {
                    s.how = How::Possessive;
                }
            }
            Inst::Alts(a) => {
                *a = i as u32;
                let mut at = i + 1;
                while let (true, Some(Inst::Or(b))) = (thens, prog.get(at)) {
                    alts.push((*b, i as u32));
                    at = *b as usize;
                }
            }
            _ => {}
        }
    }
    alts
}
/// Adds the sets that characters with odd relatives in other cases need.
pub(super) fn case_sets(n: &Node, sets: &mut Vec<Points>) {
    match n {
        Node::Char(c, true) if uni::has_case(*c) && (!c.is_ascii() || matches!(c, 'k' | 'K' | 's' | 'S')) => {
            let s = uni::cases(*c);
            if !sets.contains(&s) {
                sets.push(s);
            }
        }
        Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) | Node::Look(_, n) | Node::Rep { n, .. } => case_sets(n, sets),
        Node::If(c, a, b) => {
            if let If::Look(_, n) = c {
                case_sets(n, sets);
            }
            case_sets(a, sets);
            case_sets(b, sets);
        }
        Node::Seq(v) | Node::Alt(v) => v.iter().for_each(|n| case_sets(n, sets)),
        _ => {}
    }
}
impl<'a> Compiler<'a> {
    fn here(&self) -> u32 {
        self.prog.len() as u32
    }
    pub(super) fn put(&mut self, i: Inst) -> usize {
        self.prog.push(i);
        self.prog.len() - 1
    }
    fn reg(&mut self, n: u32) -> u32 {
        self.regs += n;
        self.regs - n
    }
    /// The single character n takes, if that is what it does.
    pub(super) fn one(&self, n: &Node) -> Option<One> {
        Some(match n {
            Node::Char(c, i) => match (*c, *i && uni::has_case(*c)) {
                (c, false) if c.is_ascii() => One::Byte(c as u8),
                (c, false) => One::Char(c),
                (c, true) if c.is_ascii() && !matches!(c, 'k' | 'K' | 's' | 'S') => One::Two(c.to_ascii_lowercase() as u8, c.to_ascii_uppercase() as u8),
                (c, true) => One::Set(self.sets.iter().position(|s| *s == uni::cases(c))? as u32),
            },
            Node::Any(true) => One::Any,
            Node::Any(false) => One::Line,
            Node::Set(s) => One::Set(*s),
            Node::Group(n, None) => return self.one(n),
            Node::Seq(v) if v.len() == 1 => return self.one(&v[0]),
            _ => return None,
        })
    }
    /// How many characters n takes, for a lookbehind.
    fn width(&self, n: &Node, depth: usize) -> R<usize> {
        if depth > 300 {
            return e(NOT_FIXED);
        }
        let sum = match n {
            Node::Char(..) | Node::Any(_) | Node::Set(_) => 1,
            Node::Is(_) | Node::Look(..) | Node::Verb(_) => 0,
            Node::Newline | Node::Cluster => return e(NOT_FIXED),
            Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) => self.width(n, depth)?,
            Node::Back(Ref::Any(_), _) | Node::Call(Ref::Any(_)) => return e(NOT_FIXED),
            Node::Back(r, _) | Node::Call(r) => match self.groups.get(r.one()) {
                Some(Some(Node::Group(n, _))) => {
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
            Node::If(_, a, b) => {
                let w = self.width(a, depth)?;
                if w != self.width(b, depth)? && !matches!(&**b, Node::Seq(v) if v.is_empty()) {
                    return e(NOT_FIXED);
                }
                w
            }
            Node::Seq(v) => v.iter().try_fold(0, |s, n| Ok::<_, String>(s + self.width(n, depth)?))?,
            Node::Alt(v) => {
                let w = self.width(&v[0], depth)?;
                for n in &v[1..] {
                    if self.width(n, depth)? != w {
                        return e(NOT_FIXED);
                    }
                }
                w
            }
            Node::Rep { n, min, max, .. } if min == max || matches!(**n, Node::Look(..)) => self.width(n, depth)? * *min as usize,
            Node::Rep { .. } => return e(NOT_FIXED),
        };
        if sum > 65535 { e("lookbehind assertion is too long") } else { Ok(sum) }
    }
    /// Checks that all lookbehinds have a width.
    pub(super) fn behinds(&self, n: &Node) -> R<()> {
        match n {
            Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) | Node::Rep { n, .. } => self.behinds(n),
            Node::Look(l, n) => {
                if !l.ahead {
                    self.widths(n)?;
                }
                self.behinds(n)
            }
            Node::If(c, a, b) => {
                if let If::Look(l, n) = c {
                    if !l.ahead {
                        self.widths(n)?;
                    }
                    self.behinds(n)?;
                }
                self.behinds(a)?;
                self.behinds(b)
            }
            Node::Seq(v) | Node::Alt(v) => v.iter().try_for_each(|n| self.behinds(n)),
            _ => Ok(()),
        }
    }
    fn widths(&self, n: &Node) -> R<Vec<usize>> {
        let one = std::slice::from_ref(n);
        (if let Node::Alt(v) = n { v } else { one }).iter().map(|n| self.width(n, 0)).collect()
    }
    pub(super) fn emit(&mut self, n: &'a Node) -> R<()> {
        if self.prog.len() > 1 << 20 || self.regs > 1 << 20 {
            return e("regular expression is too large");
        }
        if let Some(o) = self.one(n) {
            self.put(match o {
                One::Byte(b) => Inst::Byte(b),
                One::Two(a, b) => Inst::Two(a, b),
                One::Char(c) => Inst::Lit(c.to_string().into_bytes().into()),
                o => Inst::One(o),
            });
            return Ok(());
        }
        match n {
            Node::Seq(v) => {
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
                            self.put(Inst::Lit(text.into_bytes().into()));
                        }
                    }
                }
            }
            Node::Alt(v) => {
                self.put(Inst::Alts(0));
                let was = self.next_alt;
                let ends = self.branches(v.iter(), |c, n| c.emit(n))?;
                self.next_alt = was;
                self.patch(ends);
            }
            Node::Is(a) => drop(self.put(Inst::Is(*a))),
            Node::Newline => drop(self.put(Inst::Newline)),
            Node::Cluster => drop(self.put(Inst::Cluster)),
            Node::Group(n, None) => self.emit(n)?,
            Node::Group(n, Some(c)) => self.group(*c, n)?,
            Node::Atomic(n) => {
                let r = self.reg(1);
                self.put(Inst::Atomic(r));
                self.emit(n)?;
                self.put(Inst::AtomicEnd(r));
            }
            Node::Script(n) => {
                let r = self.reg(1);
                self.put(Inst::Here(r));
                self.emit(n)?;
                self.put(Inst::Script(r));
            }
            Node::Back(r, i) => drop(self.put(Inst::Back(r.list(), *i))),
            Node::Look(l, n) => self.look(*l, n, false)?,
            Node::Call(r) => drop(self.put(Inst::Call(r.one() as u32, 0))),
            Node::Verb(Verb::Then) => {
                let t = self.next_alt.map_or(u32::MAX, |x| x);
                self.put(Inst::Then(t));
            }
            Node::Verb(Verb::Accept) => {
                for (c, r) in self.open.clone() {
                    self.put(Inst::Close(c, r));
                }
                let i = self.put(if self.look_end.is_some() { Inst::Jump(0) } else { Inst::Accept });
                if let Some(l) = &mut self.look_end {
                    l.push(i as u32);
                }
            }
            Node::Verb(v) => drop(self.put(Inst::Verb(*v))),
            Node::If(test, yes, no) => self.condition(test, yes, no)?,
            Node::Rep { n, min, max, how } => self.rep(n, *min, *max, *how)?,
            Node::Char(..) | Node::Any(_) | Node::Set(_) => unreachable!("single characters are done"),
        }
        Ok(())
    }
    /// Alternatives tried in turn. Returns the jumps to their common end.
    /// A group that keeps what it matched.
    fn group(&mut self, c: usize, b: &'a Node) -> R<()> {
        let r = self.reg(1);
        let c32 = c as u32;
        if self.begins[c] == NONE {
            self.begins[c] = self.here();
        }
        self.put(Inst::Here(r));
        self.open.push((c32, r));
        self.emit(b)?;
        self.open.pop();
        self.put(Inst::Close(c32, r));
        if self.called[c] {
            self.put(Inst::Return(c32));
        }
        Ok(())
    }
    fn condition(&mut self, test: &'a If, yes: &'a Node, no: &'a Node) -> R<()> {
        let mut to_no = vec![];
        match test {
            If::Never => to_no.push(self.put(Inst::Jump(0))),
            If::Always => {}
            If::Group(r) => to_no.push(self.put(Inst::IfSet(r.list(), 0))),
            If::Call(r) => to_no.push(self.put(Inst::IfCall(r.as_ref().map(Ref::list), 0))),
            If::Look(l, n) => {
                let at = self.prog.len();
                self.look(*l, n, true)?;
                // the look left two holes that lead to "no"
                for i in at..self.prog.len() {
                    if matches!(self.prog[i], Inst::Look { other: Some(HOLE), .. } | Inst::NegEnd(_, Some(HOLE))) {
                        to_no.push(i);
                    }
                }
            }
        }
        self.emit(yes)?;
        let end = self.put(Inst::Jump(0));
        let at = self.here();
        for i in to_no {
            match &mut self.prog[i] {
                Inst::Jump(t) | Inst::IfSet(_, t) | Inst::IfCall(_, t) | Inst::Look { other: Some(t), .. } | Inst::NegEnd(_, Some(t)) => *t = at,
                _ => {}
            }
        }
        self.emit(no)?;
        self.patch(vec![end]);
        Ok(())
    }
    fn branches<T>(&mut self, v: impl ExactSizeIterator<Item = T>, f: impl Fn(&mut Self, T) -> R<()>) -> R<Vec<usize>> {
        let (mut ends, n) = (vec![], v.len());
        let top = self.prog.len().wrapping_sub(1);
        for (k, x) in v.enumerate() {
            let or = (k + 1 < n).then(|| self.put(Inst::Or(0)));
            // (*THEN) finds its way by the number of this instruction
            self.next_alt = Some(top as u32);
            f(self, x)?;
            if let Some(or) = or {
                ends.push(self.put(Inst::Jump(0)));
                let at = self.here();
                self.prog[or] = Inst::Or(at);
            }
        }
        Ok(ends)
    }
    fn patch(&mut self, jumps: Vec<usize>) {
        let at = self.here();
        for i in jumps {
            self.prog[i] = Inst::Jump(at);
        }
    }
    fn look(&mut self, l: Look, n: &'a Node, tested: bool) -> R<()> {
        let r = self.reg(2);
        let start = self.put(Inst::Look { r, other: None, neg: l.neg });
        let open = std::mem::take(&mut self.open);
        let ends = self.look_end.replace(vec![]);
        let alt = self.next_alt.take();
        if l.ahead {
            self.emit(n)?;
        } else {
            let one = std::slice::from_ref(n);
            let v = if let Node::Alt(v) = n { v } else { one };
            let widths = self.widths(n)?;
            let ends = self.branches(v.iter().zip(widths), |c, (n, w)| {
                if w > 0 {
                    c.put(Inst::Behind(w as u32));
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
            self.put(Inst::NegEnd(r, tested.then_some(HOLE)));
        } else {
            self.put(Inst::LookEnd(r, l.atomic));
        }
        // where to go on when nothing inside matches: past a negative look, or to "no"
        let after = self.here();
        self.prog[start] = Inst::Look { r, other: if l.neg { Some(after) } else { tested.then_some(HOLE) }, neg: l.neg };
        Ok(())
    }
    fn rep(&mut self, n: &'a Node, min: u32, max: u32, how: How) -> R<()> {
        if let Some(one) = self.one(n) {
            self.put(Inst::Star(Star { one, min, max, how, next: None }));
            return Ok(());
        }
        if how == How::Possessive {
            let r = self.reg(1);
            self.put(Inst::Atomic(r));
            self.rep(n, min, max, How::Greedy)?;
            self.put(Inst::AtomicEnd(r));
            return Ok(());
        }
        if max == 0 {
            // never runs here, but calls may enter it
            let j = self.put(Inst::Jump(0));
            self.emit(n)?;
            self.patch(vec![j]);
            return Ok(());
        }
        if (min, max) == (1, 1) {
            return self.emit(n);
        }
        let lazy = how == How::Lazy;
        let split = |a, b| if lazy { Inst::Split(b, a) } else { Inst::Split(a, b) };
        if (min, max) == (0, 1) {
            let s = self.put(Inst::Jump(0));
            self.emit(n)?;
            self.prog[s] = split(s as u32 + 1, self.here());
            return Ok(());
        }
        if min <= 1 && max == u32::MAX && !empty(n) {
            let j = (min == 1).then(|| self.put(Inst::Jump(0)));
            let s = self.put(Inst::Jump(0));
            self.patch(j.into_iter().collect());
            self.emit(n)?;
            self.put(Inst::Jump(s as u32));
            self.prog[s] = split(s as u32 + 1, self.here());
            return Ok(());
        }
        let r = self.reg(2);
        self.put(Inst::Set(r, 0));
        let top = self.put(Inst::Jump(0));
        self.emit(n)?;
        // a round without a character ends a loop that has no limit
        self.put(if max == u32::MAX { Inst::Again { r, min, top: top as u32 } } else { Inst::Jump(top as u32) });
        let out = self.here();
        self.prog[top] = Inst::Loop { r, min, max, how, out };
        Ok(())
    }
}
pub(super) const HOLE: u32 = u32::MAX;
/// May n match without taking a character?
pub(super) fn empty(n: &Node) -> bool {
    match n {
        Node::Char(..) | Node::Any(_) | Node::Set(_) | Node::Newline | Node::Cluster => false,
        Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) => empty(n),
        Node::Seq(v) => v.iter().all(empty),
        Node::Alt(v) => v.iter().any(empty),
        Node::Rep { n, min, .. } => *min == 0 || empty(n),
        _ => true,
    }
}
pub(super) fn least(n: &Node) -> usize {
    match n {
        Node::Char(..) | Node::Any(_) | Node::Set(_) | Node::Newline | Node::Cluster => 1,
        Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) => least(n),
        Node::Seq(v) => v.iter().map(least).fold(0, usize::saturating_add),
        Node::Alt(v) => v.iter().map(least).min().unwrap_or(0),
        Node::Rep { n, min, .. } => least(n).saturating_mul(*min as usize),
        Node::If(_, a, b) => least(a).min(least(b)),
        _ => 0,
    }
}
/// Adds the bytes n can start with. True when what follows n counts too.
pub(super) fn first(n: &Node, sets: &[Points], o: &mut [bool; 256]) -> bool {
    let mut add = |c: char| o[c.encode_utf8(&mut [0; 4]).as_bytes()[0] as usize] = true;
    match n {
        Node::Char(c, false) => add(*c),
        Node::Char(c, true) => uni::cases(*c).chunks(2).for_each(|r| (r[0]..r[1]).filter_map(char::from_u32).for_each(&mut add)),
        Node::Set(s) => {
            let s = &sets[*s as usize];
            (0..128).for_each(|c| o[c as usize] |= uni::has(s, c));
            if s.len() & 1 == 1 || s.last().is_some_and(|&c| c > 128) {
                o[128..].fill(true);
            }
        }
        Node::Newline => [10, 11, 12, 13, 0xC2, 0xE2].map(|b: usize| o[b] = true).fill(()),
        Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) => return first(n, sets, o),
        Node::Seq(v) => return v.iter().all(|n| first(n, sets, o)),
        Node::Alt(v) => return v.iter().fold(false, |e, n| first(n, sets, o) | e),
        Node::Rep { n, min, max, .. } => return *max == 0 || first(n, sets, o) || *min == 0,
        Node::Is(_) | Node::Look(..) => return true,
        Node::Verb(Verb::Fail) => {}
        Node::Verb(v) if *v != Verb::Accept => return true,
        _ => {
            o.fill(true); // could be anything, or nothing
            return true;
        }
    }
    false
}
/// Does every way through n begin at the start, or with .*?
pub(super) fn tries(n: &Node, top: bool) -> Tries {
    match n {
        Node::Is(At::Start | At::From) => Tries::Once,
        Node::Is(At::LineStart) => Tries::LineStarts,
        Node::Rep { n, min: 0, max: u32::MAX, how } if top && *how != How::Possessive => match **n {
            Node::Any(true) => Tries::Once,
            Node::Any(false) => Tries::LineStarts,
            _ => Tries::Everywhere,
        },
        Node::Group(n, None) => tries(n, top),
        Node::Group(n, _) => tries(n, false),
        Node::Seq(v) => v.first().map_or(Tries::Everywhere, |n| tries(n, top)),
        Node::Alt(v) => {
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
pub(super) fn verbs(prog: &[Inst]) -> bool {
    prog.iter().any(|i| matches!(i, Inst::Then(_) | Inst::Accept | Inst::Verb(Verb::Commit | Verb::Prune | Verb::Skip)))
}
/// The last plain ASCII byte that every match has.
pub(super) fn need(n: &Node) -> Option<u8> {
    match n {
        Node::Char(c, i) => (c.is_ascii() && !(*i && uni::has_case(*c))).then_some(*c as u8),
        Node::Group(n, _) | Node::Atomic(n) | Node::Script(n) => need(n),
        Node::Rep { n, min, .. } if *min > 0 => need(n),
        Node::Seq(v) => v.iter().rev().find_map(need),
        _ => None,
    }
}

/// Can a character that begins with byte b be one of these?
pub(super) fn takes(one: One, b: u8, sets: &[Points]) -> bool {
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
