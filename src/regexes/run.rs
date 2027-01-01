//! The machine: it runs the instructions over a text, with a stack of its own.
use crate::base::work;
use crate::regexes::parse::VERTICAL;
use crate::regexes::program::{Inst, One, Star};
use crate::regexes::tree::{At, How, Nl, Verb};
use crate::regexes::{Regex, Tries, scripts};
use crate::types::bson::memchr;
use crate::types::search;
use crate::types::unicode as uni;
use std::collections::HashSet;

/// What the stack holds: ways to go on after a failure, and old values to put back on the way there.
#[derive(Debug, Clone, Copy)]
pub(super) enum Saved {
    Go(u32, u32),
    /// A greedy run that can give characters back: instruction, shortest end, end.
    Run(u32, u32, u32),
    /// A lazy run that can take more: instruction, end, how many.
    More(u32, u32, u32),
    Reg(u32, u32),
    /// The call that was running, and how many there were.
    Call(u32, u32),
    /// Start of a negative look or a call, which verbs do not reach past.
    Fence,
    Alts(u32),
    Verb(Verb, u32),
    Then(u32),
}
pub(super) struct Call {
    group: u32,
    back: u32,
    pos: u32,
    up: u32,
    regs: Box<[u32]>,
}
pub(super) struct Machine<'a> {
    re: &'a Regex,
    s: &'a [u8],
    from: usize,
    regs: Vec<u32>,
    stack: Vec<Saved>,
    calls: Vec<Call>,
    call: u32,
    /// Size of what calls keep.
    kept: usize,
    steps: usize,
    /// Steps already reported to the command's account.
    told: usize,
    seen: Seen,
    /// How the last attempt ended: a verb may forbid further ones or name their start.
    then: Option<usize>,
}
pub(super) const MAX_STEPS: usize = 30_000_000;
/// Entries of 16 bytes.
pub(super) const MAX_STACK: usize = 4_000_000;
pub(super) const NONE: u32 = u32::MAX;

/// Where a long search went back to already. The same place at the same character leads to the same end, so nobody has to go there twice:
/// without this, a repeat inside a repeat tries every way to share out the characters, and there are 2^n of them.
#[derive(Default)]
struct Seen {
    on: Option<bool>,
    /// The registers of the loops, and the counts from which on one is as good as another.
    loops: Vec<(u32, u32)>,
    all: HashSet<(u32, u32, u64)>,
}
/// A search of fewer steps does without, and no more places than this are kept.
const SHORT: usize = 50_000;
const MOST_SEEN: usize = 2_000_000;
impl Seen {
    /// Only for a pattern where nothing but the place, the character and the loops' counts matters for what follows: no look around, no
    /// reference to a group, no call and no verb.
    fn begin(re: &Regex) -> Seen {
        let simple = |i: &Inst| {
            use Inst::*;
            matches!(i, Byte(_) | Two(..) | Lit(_) | One(_) | Star(_) | Is(_) | Newline | Cluster | Jump(_) | Split(..) | Or(_) | Alts(_) | Set(..) | Here(_) | Close(..) | Loop { .. } | Again { .. } | Verb(self::Verb::Fail) | Done)
        };
        let loops = re.prog.iter().filter_map(|i| if let Inst::Loop { r, min, max, .. } = i { Some((*r, if *max == u32::MAX { *min } else { u32::MAX })) } else { None });
        Seen { on: Some(!re.not_empty && re.prog.iter().all(simple)), loops: loops.collect(), all: HashSet::new() }
    }
}

/// The character at i.
#[inline]
pub(super) fn char_at(s: &[u8], i: usize) -> Option<(char, usize)> {
    let &a = s.get(i)?;
    if a < 128 {
        return Some((a as char, i + 1));
    }
    let b = |k: usize| s.get(i + k).map_or(0, |b| *b as u32 & 63);
    let (c, n) = match a {
        0xF0.. => ((a as u32 & 7) << 18 | b(1) << 12 | b(2) << 6 | b(3), 4),
        0xE0.. => ((a as u32 & 15) << 12 | b(1) << 6 | b(2), 3),
        _ => ((a as u32 & 31) << 6 | b(1), 2),
    };
    Some((char::from_u32(c)?, i + n))
}
#[inline]
pub(super) fn before(s: &[u8], i: usize) -> usize {
    let mut i = i - 1;
    while i > 0 && s[i] & 0xC0 == 0x80 {
        i -= 1;
    }
    i
}
pub(super) fn char_before(s: &[u8], i: usize) -> Option<char> {
    if i == 0 { None } else { char_at(s, before(s, i)).map(|c| c.0) }
}

thread_local!(static ENDLESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// Has a search on this thread been given up, since this was last asked, because the pattern called itself without end?
pub fn endless() -> bool {
    ENDLESS.take()
}
impl Machine<'_> {
    fn tell(&mut self) -> bool {
        let n = self.steps - self.told;
        self.told = self.steps;
        work::more(n)
    }
    #[inline]
    pub(super) fn one(&self, o: One, i: usize) -> Option<usize> {
        let s = self.s;
        match o {
            One::Byte(b) => (*s.get(i)? == b).then_some(i + 1),
            One::Two(a, b) => {
                let c = *s.get(i)?;
                (c == a || c == b).then_some(i + 1)
            }
            One::Char(c) => char_at(s, i).filter(|x| x.0 == c).map(|x| x.1),
            One::Any => char_at(s, i).map(|x| x.1),
            One::Line => {
                if self.re.nl != Nl::Lf {
                    return if self.newline_at(i).is_some() { None } else { char_at(s, i).map(|x| x.1) };
                }
                char_at(s, i).filter(|x| x.0 != '\n').map(|x| x.1)
            }
            One::Set(k) => char_at(s, i).filter(|x| self.re.sets[k as usize].has(x.0)).map(|x| x.1),
        }
    }
    /// The end of the newline at i.
    fn newline_at(&self, i: usize) -> Option<usize> {
        let (a, b) = (*self.s.get(i)?, self.s.get(i + 1));
        let crlf = a == b'\r' && b == Some(&b'\n');
        match self.re.nl {
            Nl::Lf => (a == b'\n').then_some(i + 1),
            Nl::Cr => (a == b'\r').then_some(i + 1),
            Nl::Nul => (a == 0).then_some(i + 1),
            Nl::CrLf => crlf.then_some(i + 2),
            Nl::AnyCrLf | Nl::Any if crlf => Some(i + 2),
            Nl::AnyCrLf => matches!(a, b'\n' | b'\r').then_some(i + 1),
            Nl::Any => char_at(self.s, i).filter(|c| uni::has(&VERTICAL, c.0 as u32)).map(|c| c.1),
        }
    }
    /// The start of the newline that ends at i.
    fn newline_before(&self, i: usize) -> Option<usize> {
        let a = before(self.s, i.max(1));
        [a.wrapping_sub(1), a].into_iter().find(|&a| a < i && self.newline_at(a) == Some(i))
    }
    fn is(&self, a: At, i: usize) -> bool {
        let end = self.s.len();
        let lf = self.re.nl == Nl::Lf;
        match a {
            At::Start => i == 0,
            At::From => i == self.from,
            At::End(nl) => i == end || nl && if lf { i + 1 == end && self.s[i] == b'\n' } else { self.newline_at(i) == Some(end) },
            // a newline that ends the text starts no line
            At::LineStart => i == 0 || i < end && if lf { self.s[i - 1] == b'\n' } else { self.newline_before(i).is_some() },
            At::LineEnd => i == end || if lf { self.s[i] == b'\n' } else { self.newline_at(i).is_some() },
            At::Word(want) => {
                let ucp = self.re.ucp;
                let w = |c: Option<char>| c.is_some_and(|c| if c.is_ascii() || !ucp { c.is_ascii_alphanumeric() || c == '_' } else { uni::has(uni::words(), c as u32) });
                (w(char_before(self.s, i)) != w(char_at(self.s, i).map(|c| c.0))) == want
            }
        }
    }
    /// \R
    fn any_newline(&self, i: usize) -> Option<usize> {
        if self.s[i..].starts_with(b"\r\n") {
            return Some(i + 2);
        }
        char_at(self.s, i).filter(|c| uni::has(&VERTICAL, c.0 as u32)).map(|c| c.1)
    }
    /// \X: the end of the character with all that combines with it.
    fn cluster(&mut self, i: usize) -> Option<usize> {
        const CONTROL: usize = 0;
        const EXTEND: usize = 1;
        const PREPEND: usize = 2;
        const SPACING: usize = 3;
        const L: usize = 4;
        const V: usize = 5;
        const T: usize = 6;
        const PICTURE: usize = 7;
        const FLAG: usize = 8;
        const LV: usize = 9;
        const LVT: usize = 10;
        const OTHER: usize = 11;
        const CR: usize = 12;
        const LF: usize = 13;
        const ZWJ: usize = 14;
        let kind = |c: char| match c {
            '\r' => CR,
            '\n' => LF,
            ' '..='~' => OTHER,
            '\u{200D}' => ZWJ,
            '\u{AC00}'..='\u{D7A3}' => {
                if (c as u32 - 0xAC00) % 28 == 0 {
                    LV
                } else {
                    LVT
                }
            }
            c => uni::breaks().iter().position(|s| uni::has(s, c as u32)).unwrap_or(OTHER),
        };
        let (c, mut i) = char_at(self.s, i)?;
        let mut left = kind(c);
        let (mut flags, mut picture) = ((left == FLAG) as usize, left == PICTURE);
        while let Some((c, j)) = char_at(self.s, i) {
            let right = kind(c);
            let join = match (left, right) {
                (CR, LF) => true,
                (CONTROL | CR | LF, _) | (_, CONTROL | CR | LF) => false,
                // PCRE 10.40 ends a cluster after a lone flag letter, and joins pictographs without a joiner
                (FLAG, _) => right == FLAG && flags & 1 == 1,
                (_, EXTEND | ZWJ | SPACING) => true,
                (PREPEND, _) => right != PICTURE,
                (L, L | V | LV | LVT) | (LV | V, V | T) | (LVT | T, T) => true,
                (_, PICTURE) => picture,
                _ => false,
            };
            if !join {
                break;
            }
            flags += (right == FLAG) as usize;
            picture = right == PICTURE || picture && matches!(right, EXTEND | ZWJ);
            (left, i) = (right, j);
            self.steps += 1;
        }
        Some(i)
    }
    /// The end of the same text at i.
    fn same(&self, a: usize, b: usize, i: usize, icase: bool) -> Option<usize> {
        let t = &self.s[a..b];
        if !icase {
            return self.s[i..].starts_with(t).then_some(i + t.len());
        }
        let (mut a, mut i) = (a, i);
        while a < b {
            let ((x, p), (y, q)) = (char_at(self.s, a)?, char_at(self.s, i)?);
            if x != y && uni::fold(x) != uni::fold(y) {
                return None;
            }
            (a, i) = (p, q);
        }
        Some(i)
    }
    #[inline]
    fn set(&mut self, r: u32, v: u32) {
        let old = std::mem::replace(&mut self.regs[r as usize], v);
        self.stack.push(Saved::Reg(r, old));
    }
    fn undo(&mut self, b: Saved) {
        match b {
            Saved::Reg(r, v) => self.regs[r as usize] = v,
            Saved::Call(c, n) => {
                self.call = c;
                for c in self.calls.drain(n as usize..) {
                    self.kept -= c.regs.len();
                }
            }
            _ => {}
        }
    }
    /// Drops the ways out above a height but keeps what they would put back.
    fn cut(&mut self, h: usize) {
        self.steps += (self.stack.len() - h) / 8;
        let mut w = h;
        for r in h..self.stack.len() {
            if matches!(self.stack[r], Saved::Reg(..) | Saved::Call(..)) {
                self.stack[w] = self.stack[r];
                w += 1;
            }
        }
        self.stack.truncate(w);
    }
    fn unwind(&mut self, h: usize) {
        self.steps += (self.stack.len() - h) / 8;
        while self.stack.len() > h {
            let b = self.stack.pop().unwrap();
            self.undo(b);
        }
    }
    fn stop(&mut self) -> Option<(u32, usize)> {
        work::stop(crate::base::err::REGEX_LIMIT); // "no match" would be a wrong answer
        self.steps = MAX_STEPS + 1;
        self.stack.clear();
        None
    }
    /// Goes back to the last choice that has something left.
    fn back(&mut self) -> Option<(u32, usize)> {
        loop {
            match self.stack.pop()? {
                Saved::Go(pc, i) => return Some((pc, i as usize)),
                Saved::Run(pc, min, end) => {
                    let mut end = end as usize;
                    let next = if let Inst::Star(s) = &self.re.prog[pc as usize] { s.next } else { None };
                    let was = end;
                    let found = loop {
                        if end <= min as usize {
                            break false;
                        }
                        end = before(self.s, end);
                        if next.is_none_or(|b| self.s[end] == b) {
                            break true;
                        }
                    };
                    self.steps += (was - end) / 16;
                    if !found {
                        continue;
                    }
                    if end > min as usize {
                        self.stack.push(Saved::Run(pc, min, end as u32));
                    }
                    return Some((pc + 1, end));
                }
                Saved::More(pc, end, n) => {
                    let Inst::Star(Star { one, max, next, .. }) = self.re.prog[pc as usize] else { continue };
                    let (mut end, mut n) = (end as usize, n);
                    let was = end;
                    let found = loop {
                        let Some(j) = (if n < max { self.one(one, end) } else { None }) else { break false };
                        end = j;
                        n = n.saturating_add(1);
                        if next.is_none_or(|b| self.s.get(end) == Some(&b)) {
                            break true;
                        }
                    };
                    self.steps += (end - was) / 16;
                    if !found {
                        continue;
                    }
                    self.stack.push(Saved::More(pc, end as u32, n));
                    return Some((pc + 1, end));
                }
                Saved::Verb(v, i) => {
                    // give up all that was tried before the verb
                    loop {
                        match self.stack.pop() {
                            Some(Saved::Fence) => break,
                            Some(b) => self.undo(b),
                            None => {
                                self.then = match v {
                                    Verb::Commit => Some(usize::MAX),
                                    Verb::Skip => Some(i as usize),
                                    _ => None,
                                };
                                return None;
                            }
                        }
                    }
                }
                Saved::Then(alts) => {
                    // on to the next alternative around the verb
                    while let Some(b) = self.stack.pop() {
                        match b {
                            Saved::Go(pc, _) if alts != NONE && self.alt_of(pc) == alts => {
                                self.stack.push(b);
                                break;
                            }
                            Saved::Alts(a) if a == alts => break,
                            Saved::Fence => break,
                            b => self.undo(b),
                        }
                    }
                }
                b => self.undo(b),
            }
        }
    }
    /// The group of alternatives that the one starting at pc belongs to.
    fn alt_of(&self, pc: u32) -> u32 {
        self.re.alts.iter().find(|a| a.0 == pc).map_or(NONE, |a| a.1)
    }
    /// Runs from the start of the program at i. The end of a match, or None.
    ///
    /// Every character of a text comes through here, so the instructions stay together in one loop. What two or more of them
    /// share, or what takes long anyway, has a function.
    pub(super) fn run(&mut self, i: usize) -> Option<usize> {
        let (mut pc, mut i) = (0u32, i);
        let s = self.s;
        let re = self.re;
        loop {
            self.steps += 1;
            if self.steps - self.told > 4096 {
                if self.steps > MAX_STEPS || self.stack.len() + self.kept / 4 > MAX_STACK {
                    self.stop();
                    return None;
                }
                if !self.tell() {
                    self.steps = MAX_STEPS + 1;
                    return None;
                }
            }
            let mut ok = true;
            pc += 1;
            match &re.prog[pc as usize - 1] {
                Inst::Byte(b) => {
                    ok = s.get(i) == Some(b);
                    i += 1;
                }
                Inst::Two(a, b) => {
                    ok = s.get(i).is_some_and(|c| c == a || c == b);
                    i += 1;
                }
                Inst::Lit(t) => {
                    ok = s.get(i..i + t.len()).is_some_and(|x| *x == **t);
                    i += t.len();
                }
                Inst::One(o) => match self.one(*o, i) {
                    Some(j) => i = j,
                    None => ok = false,
                },
                Inst::Star(star) => {
                    let from = i;
                    (i, ok) = self.star(star, pc - 1, i);
                    self.steps += (i - from) / 16;
                }
                Inst::Is(a) => ok = self.is(*a, i),
                Inst::Newline => match self.any_newline(i) {
                    Some(j) => i = j,
                    None => ok = false,
                },
                Inst::Cluster => match self.cluster(i) {
                    Some(j) => i = j,
                    None => ok = false,
                },
                Inst::Jump(to) => pc = *to,
                Inst::Split(a, b) => {
                    self.stack.push(Saved::Go(*b, i as u32));
                    pc = *a;
                }
                Inst::Or(b) => self.stack.push(Saved::Go(*b, i as u32)),
                Inst::Alts(a) => self.stack.push(Saved::Alts(*a)),
                Inst::Set(r, v) => self.set(*r, *v),
                Inst::Here(r) => self.set(*r, i as u32),
                Inst::Close(c, r) => {
                    let at = self.regs[*r as usize];
                    self.set(c * 2, at);
                    self.set(c * 2 + 1, i as u32);
                }
                Inst::Loop { r, min, max, how, out } => {
                    let n = self.regs[*r as usize];
                    if n >= *max {
                        pc = *out;
                        continue;
                    }
                    if n >= *min {
                        if *how == How::Lazy {
                            // the round starts in Again's place once this is tried
                            self.stack.push(Saved::Go(pc - 1 + LAZY, i as u32));
                            pc = *out;
                            continue;
                        }
                        self.stack.push(Saved::Go(*out, i as u32));
                    }
                    self.set(*r, n.saturating_add(1));
                    self.set(*r + 1, i as u32);
                }
                Inst::Again { r, min, top } => {
                    if self.regs[*r as usize + 1] != i as u32 || self.regs[*r as usize] < *min {
                        pc = *top;
                    }
                }
                Inst::Look { r, other, neg } => {
                    self.set(*r + 1, i as u32);
                    let h = self.stack.len() as u32 + 1;
                    self.set(*r, h);
                    if let Some(to) = other {
                        self.stack.push(Saved::Go(*to, i as u32));
                    }
                    if *neg {
                        self.stack.push(Saved::Fence);
                    }
                }
                Inst::LookEnd(r, atomic) => {
                    if *atomic {
                        self.cut(self.regs[*r as usize] as usize);
                    }
                    i = self.regs[*r as usize + 1] as usize;
                }
                Inst::NegEnd(r, to) => {
                    let at = self.regs[*r as usize + 1];
                    self.unwind(self.regs[*r as usize] as usize);
                    match to {
                        Some(to) => (pc, i) = (*to, at as usize),
                        None => ok = false,
                    }
                }
                Inst::Atomic(r) => {
                    let h = self.stack.len() as u32 + 1;
                    self.set(*r, h);
                }
                Inst::AtomicEnd(r) => self.cut(self.regs[*r as usize] as usize),
                Inst::Script(r) => {
                    let from = self.regs[*r as usize] as usize;
                    self.steps += i.saturating_sub(from) / 4;
                    // a look behind may have ended before it began
                    ok = s.get(from..i).is_none_or(scripts::one_script);
                }
                Inst::Behind(n) => {
                    for _ in 0..*n {
                        if i == 0 {
                            ok = false;
                            break;
                        }
                        i = before(s, i);
                    }
                    self.steps += *n as usize / 16;
                }
                Inst::Back(v, icase) => match v.iter().find(|&&g| self.regs[g * 2 + 1] != NONE) {
                    Some(g) => {
                        let (a, b) = (self.regs[g * 2] as usize, self.regs[g * 2 + 1] as usize);
                        self.steps += (b - a) / 16;
                        match self.same(a, b, i, *icase) {
                            Some(j) => i = j,
                            None => ok = false,
                        }
                    }
                    None => ok = false,
                },
                Inst::IfSet(v, no) => {
                    if !v.iter().any(|g| self.regs[g * 2 + 1] != NONE) {
                        pc = *no;
                    }
                }
                Inst::IfCall(v, no) => {
                    let now = self.calls.get(self.call as usize).map(|c| c.group as usize);
                    if !now.is_some_and(|g| v.as_ref().is_none_or(|v| v.contains(&g))) {
                        pc = *no;
                    }
                }
                Inst::Call(group, to) => {
                    if !self.enter(*group, pc, i) {
                        // it would go on for ever: PCRE2 gives up on the whole text then, and that is no match
                        ENDLESS.set(true);
                        self.then = Some(usize::MAX);
                        return None;
                    }
                    pc = *to;
                }
                Inst::Return(g) => {
                    if self.calls.get(self.call as usize).is_some_and(|c| c.group == *g) {
                        pc = self.leave();
                    }
                }
                Inst::Verb(Verb::Keep) => self.set(0, i as u32),
                Inst::Verb(Verb::Fail) => ok = false,
                Inst::Verb(v) => self.stack.push(Saved::Verb(*v, i as u32)),
                Inst::Then(to) => self.stack.push(if *to == NONE { Saved::Verb(Verb::Prune, 0) } else { Saved::Then(*to) }),
                Inst::Accept | Inst::Done => {
                    if self.call != NONE {
                        pc = self.leave();
                    } else if !re.not_empty || i as u32 != self.regs[0] {
                        return Some(i);
                    } else {
                        ok = false;
                    }
                }
            }
            if !ok {
                loop {
                    (pc, i) = self.back()?;
                    if self.steps > SHORT && self.was_at(pc, i) {
                        continue;
                    }
                    if pc < LAZY {
                        break;
                    }
                    // a lazy loop starts one more round
                    pc -= LAZY;
                    if let Inst::Loop { r, .. } = &re.prog[pc as usize] {
                        self.set(*r, self.regs[*r as usize].saturating_add(1));
                        self.set(*r + 1, i as u32);
                        pc += 1;
                        break;
                    }
                }
            }
        }
    }
    /// Has the search gone back to this place before, in the same state? It was no good then.
    #[cold]
    fn was_at(&mut self, pc: u32, i: usize) -> bool {
        self.steps += 1;
        if self.seen.on.is_none() {
            self.seen = Seen::begin(self.re);
        }
        if self.seen.on != Some(true) {
            return false;
        }
        // (of a loop's count, and whether its round has taken anything yet)
        let state = self.seen.loops.iter().fold(0u64, |h, (r, most)| {
            let (n, at) = (self.regs[*r as usize], self.regs[*r as usize + 1]);
            (h.rotate_left(5) ^ ((n.min(*most) as u64) << 1 | (at == i as u32) as u64)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        });
        let here = (pc, i as u32, state);
        if self.seen.all.len() >= MOST_SEEN { self.seen.all.contains(&here) } else { !self.seen.all.insert(here) }
    }
    /// Runs a repeated character at i, the instruction `at`. Gives where it stopped, and whether there were enough and what follows can be there.
    /// The ways to repeat are apart because one loop for all of them took 3 to 7 % longer.
    #[inline]
    fn star(&mut self, star: &Star, at: u32, from: usize) -> (usize, bool) {
        let (Star { one, min, max, how, next }, mut i) = (*star, from);
        let mut n = 0;
        if how == How::Lazy {
            while n < min {
                let Some(j) = self.one(one, i) else { return (i, false) };
                i = j;
                n += 1;
            }
            self.stack.push(Saved::More(at, i as u32, n));
        } else {
            // where the shortest run ends that is enough
            let mut least = i;
            if max == u32::MAX && min <= 1 {
                if min == 1 {
                    let Some(j) = self.one(one, i) else { return (i, false) };
                    (i, least) = (j, j);
                }
                i = self.all(one, i);
            } else {
                while n < max
                    && let Some(j) = self.one(one, i)
                {
                    i = j;
                    n += 1;
                    if n == min {
                        least = i;
                    }
                }
                if n < min {
                    return (i, false);
                }
            }
            if how == How::Greedy && i > least {
                self.stack.push(Saved::Run(at, least as u32, i as u32));
            }
        }
        // no use to go on when the next character is another one
        (i, next.is_none_or(|b| self.s.get(i) == Some(&b)))
    }
    /// Starts a call of a group, which comes back to `back`. False when the group calls itself at the same place.
    fn enter(&mut self, group: u32, back: u32, i: usize) -> bool {
        let mut c = self.call;
        while let Some(x) = self.calls.get(c as usize) {
            if x.group == group {
                if x.pos == i as u32 {
                    return false;
                }
                break;
            }
            c = x.up;
        }
        self.stack.push(Saved::Call(self.call, self.calls.len() as u32));
        self.calls.push(Call { group, back, pos: i as u32, up: self.call, regs: self.regs[..].into() });
        self.kept += self.regs.len();
        self.steps += self.regs.len() / 8;
        self.call = self.calls.len() as u32 - 1;
        self.stack.push(Saved::Fence);
        true
    }
    /// Ends a call: groups have again what they had before it.
    fn leave(&mut self) -> u32 {
        let c = self.call as usize;
        for r in 0..self.regs.len() {
            let v = self.calls[c].regs[r];
            if self.regs[r] != v && r != 0 {
                self.set(r as u32, v);
            }
        }
        self.steps += self.regs.len() / 8;
        self.stack.push(Saved::Call(self.call, self.calls.len() as u32));
        self.call = self.calls[c].up;
        self.calls[c].back
    }
    /// Takes as many as there are.
    #[inline]
    fn all(&self, one: One, mut i: usize) -> usize {
        let s = self.s;
        match one {
            One::Any => s.len(),
            One::Line if self.re.nl == Nl::Lf => memchr(b'\n', &s[i..]).map_or(s.len(), |n| i + n),
            One::Set(k) => {
                let set = &self.re.sets[k as usize];
                while let Some(&b) = s.get(i) {
                    if b < 128 {
                        if set.low[b as usize >> 6] >> (b & 63) & 1 == 0 {
                            break;
                        }
                        i += 1;
                    } else {
                        match self.one(one, i) {
                            Some(j) => i = j,
                            None => break,
                        }
                    }
                }
                i
            }
            _ => {
                while let Some(j) = self.one(one, i) {
                    i = j;
                }
                i
            }
        }
    }
}
/// Marks a lazy loop's instruction on the stack.
pub(super) const LAZY: u32 = 1 << 30;

impl Regex {
    /// The end of the first match; its groups go to `o`.
    pub(super) fn run(&self, b: &[u8], from: usize, mut o: Option<&mut Vec<Option<(usize, usize)>>>) -> Option<usize> {
        // each thread keeps its stack and registers from one text to the next, as a filter runs over many short ones
        type Kept = (Vec<Saved>, Vec<u32>);
        thread_local!(static KEPT: std::cell::Cell<Kept> = const { std::cell::Cell::new((vec![], vec![])) });
        if self.need.is_some_and(|n| b.get(from..).is_none_or(|t| memchr(n, t).is_none())) {
            work::more(1 + b.len() / 32);
            return None;
        }
        let (mut stack, mut regs) = KEPT.take();
        stack.clear();
        regs.clear();
        regs.resize(self.regs, NONE);
        let mut m = Machine { re: self, s: b, from, regs, stack, calls: vec![], call: NONE, kept: 0, steps: 0, told: 0, seen: Seen::default(), then: None };
        let mut i = from;
        let mut found = None;
        while i + self.least <= b.len() {
            if self.tries == Tries::LineStarts && i > from && b[i - 1] != b'\n' {
                match memchr(b'\n', &b[i..]) {
                    Some(n) => i += n + 1,
                    None => break,
                }
            }
            if let Some(l) = &self.lead {
                let n = search::find(&b[i..], l.as_bytes()).unwrap_or(b.len() - i);
                m.steps += 1 + n / 64;
                i += n;
                if i == b.len() {
                    break;
                }
            } else if let Some(f) = &self.first {
                let was = i;
                i = match self.only {
                    Some(c) => memchr(c, &b[i..]).map_or(b.len(), |n| i + n),
                    None => i + b[i..].iter().position(|&c| f[c as usize]).unwrap_or(b.len() - i),
                };
                m.steps += (i - was) / 16;
                if i == b.len() {
                    break;
                }
                if i > was && self.tries != Tries::Everywhere {
                    if self.tries == Tries::Once {
                        break;
                    }
                    continue;
                }
            }
            m.regs[0] = i as u32;
            if let Some(end) = m.run(i) {
                let pair = |a: u32, b: u32| (b != NONE).then_some((a as usize, b as usize));
                found = Some(end);
                if let Some(o) = &mut o {
                    // \K in a group that a lookaround calls can leave the start past the end, or before where the search began
                    let start = (m.regs[0] as usize).clamp(from, end);
                    o.push(Some((start, end)));
                    o.extend((1..=self.groups).map(|g| pair(m.regs[g * 2], m.regs[g * 2 + 1])));
                }
                break;
            }
            if self.tries == Tries::Once || m.steps > MAX_STEPS {
                break;
            }
            m.stack.clear();
            i = match m.then.take() {
                Some(usize::MAX) => break,
                Some(n) if n > i => n,
                _ => char_at(b, i).map_or(b.len() + 1, |c| c.1),
            };
            // no match begins inside a newline of two characters, unless the pattern names one of them
            if matches!(self.nl, Nl::CrLf | Nl::AnyCrLf | Nl::Any) && !self.names_newline && b[i.min(b.len()) - 1] == b'\r' && b.get(i) == Some(&b'\n') {
                i += 1;
            }
        }
        m.tell();
        m.stack.clear();
        m.stack.shrink_to(4096);
        KEPT.set((m.stack, m.regs));
        found
    }
}
