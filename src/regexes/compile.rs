//! From the tree to the machine's instructions, and what the tree says about where a match can be.
use crate::regexes::Tries;
use crate::regexes::parse::{NO_GROUP, NOT_FIXED, R, e};
use crate::regexes::program::{I, One};
use crate::regexes::run::NONE;
use crate::regexes::tree::{At, How, If, Look, N, Ref, Verb, plain};
use crate::types::unicode::{self as uni, Points};
use std::cell::RefCell;

pub(super) struct C<'a> {
    pub(super) prog: Vec<I>,
    pub(super) regs: u32,
    pub(super) sets: &'a [Points],
    /// Groups that a call enters, where they begin, and the calls to fill in.
    pub(super) called: Vec<bool>,
    pub(super) begins: Vec<u32>,
    pub(super) groups: Vec<Option<&'a N>>,
    /// How many characters each group takes, once a lookbehind has asked.
    pub(super) widths: RefCell<Vec<Option<usize>>>,
    /// Captures that (*ACCEPT) has to close, or None below a look that it ends.
    pub(super) open: Vec<(u32, u32)>,
    pub(super) look_end: Option<Vec<u32>>,
    /// Next alternative for (*THEN) to go to.
    pub(super) next_alt: Option<u32>,
}
/// Finds every group and which of them are called.
pub(super) fn survey<'a>(n: &'a N, groups: &mut Vec<Option<&'a N>>, called: &mut [bool]) {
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
    pub(super) fn put(&mut self, i: I) -> usize {
        self.prog.push(i);
        self.prog.len() - 1
    }
    fn reg(&mut self, n: u32) -> u32 {
        self.regs += n;
        self.regs - n
    }
    /// The single character n takes, if that is what it does.
    pub(super) fn one(&self, n: &N) -> Option<One> {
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
    pub(super) fn behinds(&self, n: &N) -> R<()> {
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
    pub(super) fn emit(&mut self, n: &'a N) -> R<()> {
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
pub(super) const HOLE: u32 = u32::MAX;
/// May n match without taking a character?
pub(super) fn empty(n: &N) -> bool {
    match n {
        N::Char(..) | N::Any(_) | N::Set(_) | N::Newline | N::Cluster => false,
        N::Group(n, _) | N::Atomic(n) => empty(n),
        N::Seq(v) => v.iter().all(empty),
        N::Alt(v) => v.iter().any(empty),
        N::Rep { n, min, .. } => *min == 0 || empty(n),
        _ => true,
    }
}
pub(super) fn least(n: &N) -> usize {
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
pub(super) fn first(n: &N, sets: &[Points], o: &mut [bool; 256]) -> bool {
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
pub(super) fn tries(n: &N, top: bool) -> Tries {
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
pub(super) fn verbs(prog: &[I]) -> bool {
    prog.iter().any(|i| matches!(i, I::Then(_) | I::Accept | I::Verb(Verb::Commit | Verb::Prune | Verb::Skip)))
}
/// The last plain ASCII byte that every match has.
pub(super) fn need(n: &N) -> Option<u8> {
    match n {
        N::Char(c, i) => (c.is_ascii() && !(*i && uni::has_case(*c))).then_some(*c as u8),
        N::Group(n, _) | N::Atomic(n) => need(n),
        N::Rep { n, min, .. } if *min > 0 => need(n),
        N::Seq(v) => v.iter().rev().find_map(need),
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
