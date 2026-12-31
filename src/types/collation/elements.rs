//! From text to weights.
use super::{CES, COMMON, Collation, DATA, LOWS, MERGE, NO_CE, NUMERIC_PRIMARY, Place, RECORDS, classes, half, is_special, listed, simple, unassigned, word};

/// Combining marks passed over while matching a contraction whose parts do not stand together.
#[derive(Default)]
pub(super) struct Skipped {
    /// Passed over in matches already made; they are read again from here.
    pub(super) old: Vec<char>,
    /// Passed over in the match under way.
    pub(super) new: Vec<char>,
    /// Reading position in `old`; past its end it counts the characters read from the text.
    pub(super) pos: usize,
    /// Length of `new` at the last match.
    pub(super) matched: usize,
    pub(super) place: Place,
}

/// Walks over a text's collation elements.
pub(super) struct Elements<'a> {
    pub(super) c: &'a Collation,
    pub(super) s: &'a str,
    pub(super) at: usize,
    /// The next elements, when one character gave several.
    pub(super) first: [u64; 6],
    pub(super) more: Vec<u64>,
    pub(super) n: usize,
    pub(super) i: usize,
    pub(super) skipped: Skipped,
}

impl<'a> Elements<'a> {
    pub(super) fn new(c: &'a Collation, s: &'a str, at: usize) -> Elements<'a> {
        Elements { c, s, at, first: [0; 6], more: vec![], n: 0, i: 0, skipped: Skipped::default() }
    }
    #[inline]
    pub(super) fn push(&mut self, ce: u64) {
        match self.first.get_mut(self.n) {
            Some(x) => *x = ce,
            None => self.more.push(ce),
        }
        self.n += 1;
    }
    /// The next element, NO_CE at the end.
    #[inline]
    pub(super) fn next(&mut self) -> u64 {
        if self.i < self.n {
            return self.queued();
        }
        let code = match self.s.as_bytes().get(self.at) {
            None => return NO_CE,
            Some(&b) if b < 128 => {
                self.at += 1;
                let v = self.c.ascii[b as usize];
                if !is_special(v) {
                    return simple(v);
                }
                (b as char, v)
            }
            Some(_) => {
                let c = self.forward().unwrap();
                (c, self.c.code(c as u32))
            }
        };
        if !is_special(code.1) {
            return simple(code.1);
        }
        (self.n, self.i) = (0, 0);
        self.more.clear();
        self.append(Some(code.0), code.1);
        self.queued()
    }
    pub(super) fn queued(&mut self) -> u64 {
        self.i += 1;
        self.first.get(self.i - 1).copied().unwrap_or_else(|| self.more[self.i - 1 - self.first.len()])
    }
    /// The next primary weight that counts, 1 at the end.
    #[inline]
    pub(super) fn primary(&mut self) -> u32 {
        loop {
            let p = (self.next() >> 32) as u32;
            if p != 0 && (p > self.c.variable || p <= MERGE) {
                return self.c.reordered(p);
            }
        }
    }

    pub(super) fn forward(&mut self) -> Option<char> {
        let c = self.s[self.at..].chars().next()?;
        self.at += c.len_utf8();
        Some(c)
    }
    pub(super) fn backward(&mut self) -> Option<char> {
        let c = self.s[..self.at].chars().next_back()?;
        self.at -= c.len_utf8();
        Some(c)
    }
    pub(super) fn back(&mut self, n: usize) {
        for _ in 0..n {
            self.backward();
        }
    }
    /// The next character, of the skipped marks first.
    pub(super) fn next_skipped(&mut self) -> Option<char> {
        let k = &mut self.skipped;
        if k.pos < k.old.len() {
            k.pos += 1;
            return Some(k.old[k.pos - 1]);
        }
        let c = self.forward()?;
        if !self.skipped.old.is_empty() {
            self.skipped.pos += 1;
        }
        Some(c)
    }
    pub(super) fn back_skipped(&mut self, n: usize) {
        let k = &mut self.skipped;
        if k.old.is_empty() {
            return self.back(n);
        }
        let beyond = k.pos.saturating_sub(k.old.len());
        k.pos = k.pos.saturating_sub(n);
        self.back(beyond.min(n));
    }

    /// Queues what a special code stands for.
    pub(super) fn append(&mut self, c: Option<char>, mut v: u32) {
        while is_special(v) {
            let i = v as usize >> 13;
            match v & 15 {
                1 | 2 => break,
                4 => {
                    // two short ones: a letter and its accent
                    self.push(((v & 0xFF00_0000) as u64) << 32 | 0x0500_0000 | (v >> 8 & 0xFF00) as u64);
                    return self.push(((v & 0xFF00) as u64) << 16 | 0x0500);
                }
                5 => return (i..i + (v >> 8 & 31) as usize).for_each(|i| self.push(simple(listed(i)))),
                6 => {
                    for i in i..i + (v >> 8 & 31) as usize {
                        let at = CES + 5 * i;
                        self.push((word(at) as u64) << 32 | word(LOWS + 4 * DATA[at + 4] as usize) as u64);
                    }
                    return;
                }
                7 => return self.append_hanja(v),
                8 => {
                    // depends on what comes before
                    self.back(1);
                    v = self.after_prefix(i as u32);
                    self.forward();
                }
                9 => match self.contraction(v) {
                    Some(x) => v = x,
                    None => return,
                },
                10 if self.c.numeric => return self.append_number(v),
                10 => v = listed(i),
                12 => {
                    let s = c.unwrap() as u32 - 0xAC00;
                    let j = self.c.jamo;
                    self.append(None, listed(j + (s / 588) as usize));
                    self.append(None, listed(j + 19 + (s / 28 % 21) as usize));
                    if s % 28 == 0 {
                        return;
                    }
                    v = listed(j + 39 + (s % 28) as usize);
                }
                _ => return self.push(c.map_or(0, |c| unassigned(c as u32))),
            }
        }
        self.push(simple(v));
    }
    /// A Hanja sorts as the Hangul syllable it is read as, with a secondary weight of its own.
    pub(super) fn append_hanja(&mut self, v: u32) {
        let x = v >> 8 | (v >> 4 & 3) << 24;
        let (syllable, second) = ((x >> 11) as usize, x & 2047);
        let second = if second < 57 { (0x46 + second) << 8 } else { (0x79 + (second - 57) / 255) << 8 | (1 + (second - 57) % 255) };
        let root = half(RECORDS + 2) as usize;
        let tail = syllable % 28;
        self.push(simple(listed(root + syllable / 588)));
        let mut last = simple(listed(root + 19 + syllable / 28 % 21));
        if tail > 0 {
            self.push(last);
            last = simple(listed(root + 39 + tail));
        }
        self.push(last & !0xFFFF_0000 | (second as u64) << 16);
    }
    pub(super) fn after_prefix(&mut self, node: u32) -> u32 {
        let start = self.at;
        let mut p = Place::at(node);
        let mut v = p.value.unwrap();
        while p.more {
            let Some(c) = self.backward() else { break };
            p = p.step(c);
            v = p.value.unwrap_or(v);
        }
        self.at = start;
        v
    }

    /// Matches what follows against the character's contractions. None when the elements are queued already.
    pub(super) fn contraction(&mut self, code: u32) -> Option<u32> {
        let node = code >> 13;
        let default = Place::at(node).value.unwrap();
        let Some(c) = self.next_skipped() else { return Some(default) };
        // flag: every contraction goes on with a combining mark
        if code & 0x200 != 0 && classes(c) >> 8 == 0 {
            self.back_skipped(1);
            return Some(default);
        }
        self.longest(code, node, default, c)
    }
    pub(super) fn longest(&mut self, code: u32, node: u32, mut v: u32, mut c: char) -> Option<u32> {
        // characters read after the first one, and those since the last match
        let (mut ahead, mut since) = (1, 1);
        let mut place = Place::at(node);
        if !self.skipped.old.is_empty() {
            self.skipped.place = place;
        }
        loop {
            let p = place.step(c);
            let mut next = None;
            if let Some(x) = p.value {
                v = x;
                if !p.more {
                    return Some(v);
                }
                let Some(n) = self.next_skipped() else { return Some(v) };
                c = n;
                if !self.skipped.old.is_empty() {
                    self.skipped.place = p;
                }
                since = 1;
            } else {
                if p.more {
                    next = self.next_skipped();
                }
                match next {
                    Some(n) => {
                        c = n;
                        since += 1;
                    }
                    None => {
                        // flags: some contraction ends with a combining mark; the character alone is no match
                        if code & 0x400 != 0 && (code & 0x100 == 0 || since < ahead) {
                            if since > 1 {
                                self.back_skipped(since);
                                c = self.next_skipped().unwrap();
                                ahead -= since - 1;
                                since = 1;
                            }
                            if classes(c) > 0xFF {
                                return self.discontiguous(node, v, ahead, c);
                            }
                        }
                        break;
                    }
                }
            }
            place = p;
            ahead += 1;
        }
        self.back_skipped(since);
        Some(v)
    }
    /// Goes on past combining marks that do not take part, when they could be reordered out of the way.
    pub(super) fn discontiguous(&mut self, node: u32, mut v: u32, ahead: usize, mut c: char) -> Option<u32> {
        let mut cc = classes(c);
        let Some(n) = self.next_skipped() else {
            self.back_skipped(1);
            return Some(v);
        };
        let ahead = ahead + 1;
        let mut previous = cc & 0xFF;
        cc = classes(n);
        if cc <= 0xFF {
            self.back_skipped(2);
            return Some(v);
        }
        let mut place = Place::at(node);
        if self.skipped.old.is_empty() {
            if ahead > 2 {
                // replay the match so far
                self.back(ahead);
                for _ in 2..ahead {
                    place = place.step(self.forward().unwrap());
                }
                self.forward();
                self.forward();
            }
            self.skipped.place = place;
        } else {
            place = self.skipped.place;
        }
        self.skipped.matched = 0;
        self.skipped.new.clear();
        self.skipped.new.push(c);
        let mut since = 2;
        c = n;
        // a text of nothing but marks makes this quadratic, so it counts as work and can be stopped
        while crate::base::work::more(8) {
            let p = if previous < cc >> 8 { place.step(c) } else { Place::default() };
            if let Some(x) = p.value {
                v = x;
                since = 0;
                self.skipped.matched = self.skipped.new.len();
                if !p.more {
                    break;
                }
                self.skipped.place = p;
                place = p;
            } else {
                self.skipped.new.push(c);
                previous = cc & 0xFF;
            }
            let Some(n) = self.next_skipped() else { break };
            c = n;
            since += 1;
            cc = classes(c);
            if cc <= 0xFF {
                break;
            }
        }
        self.back_skipped(since);
        let k = &mut self.skipped;
        let outermost = k.old.is_empty();
        // the marks read are replaced by the ones passed over
        k.old.drain(..k.pos.min(k.old.len()));
        k.old.splice(..0, k.new.drain(..).take(k.matched));
        k.pos = 0;
        if !outermost || k.old.is_empty() {
            return Some(v);
        }
        let mut c = None;
        loop {
            self.append(c, v);
            let k = &mut self.skipped;
            if k.pos >= k.old.len() {
                break;
            }
            k.pos += 1;
            let m = k.old[k.pos - 1];
            c = Some(m);
            v = self.c.code_of(m);
        }
        self.skipped.old.clear();
        self.skipped.pos = 0;
        None
    }

    /// Digits that count as one number.
    pub(super) fn append_number(&mut self, mut v: u32) {
        let mut digits: Vec<u8> = vec![];
        loop {
            digits.push((v >> 8 & 15) as u8);
            let Some(c) = self.forward() else { break };
            v = self.c.code_of(c);
            if v & 0xCF != 0xCA {
                self.back(1);
                break;
            }
        }
        let mut d = &digits[..];
        while !d.is_empty() {
            // no leading zeros, and at most 254 digits at a time
            d = &d[d.iter().position(|&x| x != 0).unwrap_or(d.len() - 1)..];
            let (part, rest) = d.split_at(d.len().min(254));
            self.append_digits(part);
            d = rest;
        }
    }
    pub(super) fn append_digits(&mut self, mut d: &[u8]) {
        let mut push = |p: u32| self.push(((NUMERIC_PRIMARY | p) as u64) << 32 | COMMON);
        if d.len() <= 7 {
            let mut n = d.iter().fold(0, |n, &x| n * 10 + x as u32);
            if n < 74 {
                return push((2 + n) << 16);
            }
            n -= 74;
            if n < 40 * 254 {
                return push((76 + n / 254) << 16 | (2 + n % 254) << 8);
            }
            n -= 40 * 254;
            if n < 16 * 254 * 254 {
                return push((116 + n / 254 / 254) << 16 | (2 + n / 254 % 254) << 8 | (2 + n % 254));
            }
        }
        // how many pairs of digits, then the pairs without trailing zeros
        let mut p = (132 - 4 + d.len().div_ceil(2) as u32) << 16;
        while let [rest @ .., 0, 0] = d {
            d = rest;
        }
        let odd = d.len() % 2;
        let mut pair = 11 + 2 * d[..2 - odd].iter().fold(0, |n, &x| n * 10 + x as u32);
        let mut shift = 8;
        for x in d[2 - odd..].chunks_exact(2) {
            if shift == 0 {
                push(p | pair);
                p = 0;
                shift = 16;
            } else {
                p |= pair << shift;
                shift -= 8;
            }
            pair = 11 + 2 * (x[0] as u32 * 10 + x[1] as u32);
        }
        push(p | (pair - 1) << shift);
    }
}
