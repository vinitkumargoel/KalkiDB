//! Sort keys, and comparing without them.
use super::CaseFirst::*;
use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use super::{Collation, DATA, FIXED, MERGE, NO_CE, is_special};
use super::elements::Elements;
use super::normal::{decomposed, ordered};

/// The bytes of one level after the first. Short ones, which is most, need no allocation.
pub(super) struct Level {
    pub(super) first: [u8; 32],
    pub(super) n: usize,
    pub(super) more: Vec<u8>,
    /// Common weights not written yet: runs of them become one byte.
    pub(super) common: u32,
}
impl Level {
    pub(super) fn new() -> Level {
        Level { first: [0; 32], n: 0, more: vec![], common: 0 }
    }
    #[inline]
    pub(super) fn push(&mut self, b: u32) {
        if self.more.is_empty() {
            if let Some(x) = self.first.get_mut(self.n) {
                *x = b as u8;
                self.n += 1;
                return;
            }
            self.more.extend_from_slice(&self.first);
        }
        self.more.push(b as u8);
    }
    pub(super) fn bytes(&mut self) -> &mut [u8] {
        if self.more.is_empty() { &mut self.first[..self.n] } else { &mut self.more }
    }
    pub(super) fn weight(&mut self, w: u32) {
        self.push(w >> 8);
        if w & 0xFF != 0 {
            self.push(w & 0xFF);
        }
    }
    /// Writes the pending common weights: from `low` up when a lower weight follows, else from `high` down, `max` of them at a time.
    pub(super) fn flush(&mut self, up: bool, low: u32, high: u32, middle: u32, max: u32) {
        if self.common > 0 {
            let mut n = self.common - 1;
            while n >= max {
                self.push(middle);
                n -= max;
            }
            self.push(if up { low + n } else { high - n });
            self.common = 0;
        }
    }
}

/// The second level, which French writes from the end to the start.
struct Second {
    l: Level,
    /// Going backwards: the last weight, and where the part begins that is not turned around yet.
    before: u32,
    segment: usize,
}
impl Default for Second {
    fn default() -> Second {
        Second { l: Level::new(), before: 0, segment: 0 }
    }
}
impl Second {
    /// Adds a weight to a level that is turned around at the end of each part.
    fn backwards(&mut self, p: u32, w: u32) {
        let l = &mut self.l;
        if l.common > 0 {
            let (n, middles) = ((l.common - 1) % 0x21, (l.common - 1) / 0x21);
            l.push(if self.before < 0x500 { 5 + n } else { 0x45 - n });
            (0..middles).for_each(|_| l.push(0x25));
            l.common = 0;
        }
        if p > 0 && p <= MERGE {
            l.bytes()[self.segment..].reverse();
            l.push(if p == 1 { 1 } else { 2 });
            self.before = 0;
            self.segment = l.bytes().len();
        } else {
            if w & 0xFF != 0 {
                l.push(w & 0xFF);
            }
            l.push(w >> 8);
            self.before = w;
        }
    }
}

/// Do primary weights with this one's first byte write it once when they follow each other?
pub(super) fn compressible(p: u32) -> bool {
    DATA[FIXED + (p >> 27) as usize] >> (p >> 24 & 7) & 1 == 1
}
pub(super) const SEP: u8 = 1;
pub(super) const CASES: usize = 1;

impl Collation {
    /// Appends a sort key: keys compare byte by byte as the strings do, and have no zero byte.
    pub fn key(&self, s: &str, out: &mut Vec<u8>) {
        let text = if self.normalization && !s.is_ascii() { ordered(s) } else { Cow::Borrowed(s) };
        out.reserve(s.len() + 8);
        self.levels(&text, out);
        if self.strength == 5 {
            out.push(SEP);
            identical(s, out);
        }
    }

    pub(super) fn levels(&self, s: &str, out: &mut Vec<u8>) {
        let mut it = Elements::new(self, s, 0);
        let (with_second, with_third, with_fourth) = (self.strength > 1, self.strength > 2, self.strength > 3);
        let (mut second, mut cases, mut third, mut fourth) = (Second::default(), Level::new(), Level::new(), Level::new());
        // the last lead byte of the primary weights, when it stands for the next ones too
        let mut lead = 0;
        loop {
            if it.i == it.n && lead == 0 {
                let n = self.quick_letters(s, &mut it.at, out);
                second.l.common += if with_second { n } else { 0 };
                cases.common += if self.case_level { n } else { 0 };
                third.common += if with_third { n } else { 0 };
                fourth.common += if with_fourth { n } else { 0 };
            }
            let mut ce = it.next();
            let p = (ce >> 32) as u32;
            if p <= self.variable && p > MERGE {
                ce = self.ignored(ce, &mut it, &mut fourth);
            }
            let (p, low) = ((ce >> 32) as u32, ce as u32);
            if p > 1 {
                lead = self.first_level(p, lead, out);
            }
            if low == 0 {
                continue;
            }
            if with_second {
                self.second_level(p, low, &mut second);
            }
            if self.case_level && if self.strength == 1 { p != 0 } else { low > 0xFFFF } {
                self.case_bits(low, &mut cases);
            }
            if with_third {
                self.third_level(low, &mut third);
            }
            if with_fourth {
                self.fourth_level(low, &mut fourth);
            }
            if ce == NO_CE {
                break;
            }
        }
        // each level ends with a mark that only served to end its last run
        for (i, (level, on)) in [(&mut second.l, with_second), (&mut cases, self.case_level), (&mut third, with_third), (&mut fourth, with_fourth)].into_iter().enumerate() {
            if on {
                out.push(SEP);
                let b = level.bytes();
                let b = &b[..b.len() - 1];
                match i {
                    CASES => out.extend(b.chunks(2).map(|x| x[0] << 4 | x.get(1).unwrap_or(&0))),
                    _ => out.extend_from_slice(b),
                }
            }
        }
    }
    /// Letters without accents or capitals, the bulk of most texts: writes their primary weights from `at` on and gives their number.
    #[inline(always)]
    fn quick_letters(&self, s: &str, at: &mut usize, out: &mut Vec<u8>) -> u32 {
        let from = *at;
        while let Some(&b) = s.as_bytes().get(*at).filter(|&&b| b < 128 && self.quick >> b & 1 == 1) {
            let q = self.reordered(self.ascii[b as usize] & 0xFFFF_0000);
            out.push((q >> 24) as u8);
            if q & 0xFF_0000 != 0 {
                out.push((q >> 16) as u8);
            }
            *at += 1;
        }
        (*at - from) as u32
    }
    /// Elements that are ignored, or only count on the fourth level. Gives the first one after them.
    fn ignored(&self, mut ce: u64, it: &mut Elements, fourth: &mut Level) -> u64 {
        let mut p = (ce >> 32) as u32;
        fourth.flush(true, 0x1C, 0, 0x8C, 0x71);
        while p <= self.variable && p > MERGE {
            if self.strength > 3 {
                let p = self.reordered(p);
                if p >> 24 >= 0x1B {
                    fourth.push(0x1B);
                }
                p.to_be_bytes().iter().take_while(|&&b| b != 0).for_each(|&b| fourth.push(b as u32));
            }
            // what follows without a primary weight goes the same way
            loop {
                ce = it.next();
                p = (ce >> 32) as u32;
                if p != 0 {
                    break;
                }
            }
        }
        ce
    }
    /// Writes a primary weight. Gives the lead byte that the next one may leave out, or 0.
    #[inline(always)]
    fn first_level(&self, p: u32, mut lead: u32, out: &mut Vec<u8>) -> u32 {
        let compressible = compressible(p);
        let q = self.reordered(p);
        if !compressible || q >> 24 != lead >> 24 {
            if lead != 0 {
                if q >= lead {
                    out.push(0xFF);
                } else if q >> 24 > 2 {
                    out.push(3);
                }
            }
            out.push((q >> 24) as u8);
            lead = if compressible { q } else { 0 };
        }
        let b = q.to_be_bytes();
        if b[1] != 0 {
            out.extend_from_slice(if b[2] == 0 { &b[1..2] } else { if b[3] == 0 { &b[1..3] } else { &b[1..4] } });
        }
        lead
    }
    /// Accents.
    #[inline(always)]
    fn second_level(&self, p: u32, low: u32, s: &mut Second) {
        let w = low >> 16;
        if w == 0x500 && !(self.backwards && p == MERGE) {
            s.l.common += 1;
        } else if w != 0 && !self.backwards {
            s.l.flush(w < 0x500, 5, 0x45, 0x25, 0x21);
            s.l.weight(w);
        } else if w != 0 {
            s.backwards(p, w);
        }
    }
    #[inline(always)]
    fn case_bits(&self, low: u32, cases: &mut Level) {
        let c = low >> 8 & 0xFF;
        if c & 0xC0 == 0 && c > 1 {
            cases.common += 1;
        } else if self.case_first != Upper {
            // half bytes: lowercase runs 1 to 13, mixed 14, upper 15; nothing at all when there is only lowercase
            if c > 1 || cases.n > 0 {
                cases.flush(c <= 1, 1, 13, 7, 7);
            }
            cases.push(if c > 1 { 13 + (c >> 6) } else { 0 });
        } else {
            cases.flush(true, 3, 0, 3, 13);
            cases.push(if c > 1 { 3 - (c >> 6) } else { 0 });
        }
    }
    /// Capitals and other variants of a letter.
    #[inline(always)]
    fn third_level(&self, low: u32, third: &mut Level) {
        // case bits take part when they have no level of their own
        let with_case = self.case_first != Off && !self.case_level;
        let mut t = low & if with_case { 0xFF3F } else { 0x3F3F };
        if t == 0x500 {
            third.common += 1;
            return;
        }
        if !with_case {
            third.flush(t < 0x500, 5, 0xC5, 0x65, 0x61);
            t += if t > 0x500 { 0xC000 } else { 0 };
        } else if self.case_first == Lower {
            third.flush(t < 0x500, 5, 0x45, 0x25, 0x21);
            t += if t > 0x500 { 0x4000 } else { 0 };
        } else {
            if t > 0x100 {
                if low > 0xFFFF {
                    t ^= 0xC000;
                    t -= if t < 0xC500 { 0x4000 } else { 0 };
                } else {
                    t += 0x4000;
                }
            }
            third.flush(t < 0x8500, 0x85, 0xC5, 0xA5, 0x21);
        }
        third.weight(t);
    }
    #[inline(always)]
    fn fourth_level(&self, low: u32, fourth: &mut Level) {
        let q = low & 0xFFFF;
        if q & 0xC0 == 0 && q > 0x100 {
            fourth.common += 1;
        } else if q == 0x100 && !self.shifted && fourth.n == 0 {
            // nothing but common weights: as many as on the level before, so they say nothing
            fourth.push(1);
        } else {
            let q = if q == 0x100 { 1 } else { 0xFC + (q >> 6 & 3) };
            fourth.flush(q < 0x1C, 0x1C, 0xFC, 0x8C, 0x71);
            fourth.push(q);
        }
    }

    /// Orders two strings as their keys would.
    pub fn cmp(&self, a: &str, b: &str) -> Ordering {
        let (x, y) = (a.as_bytes(), b.as_bytes());
        let mut at = x.iter().zip(y).take_while(|(a, b)| a == b).count();
        if at == x.len() && at == y.len() {
            return Ordering::Equal;
        }
        let ascii = a.is_ascii() && b.is_ascii();
        let (mut a, mut b) = (Cow::Borrowed(a), Cow::Borrowed(b));
        if self.normalization && !ascii {
            (a, b) = match (a, b) {
                (Cow::Borrowed(a), Cow::Borrowed(b)) => (ordered(a), ordered(b)),
                x => x,
            };
            at = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        }
        // The start they share weighs the same in both, up to a character that has no part in what comes before it.
        // (The root has contractions with ASCII characters too, but only after U+FDD1.)
        let alone = |s: &[u8], i: usize| s.get(i).is_none_or(|&b| b < 128 && self.inner >> b & 1 == 0) && (i == 0 || s[i - 1] < 128);
        while at > 0 && !(alone(a.as_bytes(), at) && alone(b.as_bytes(), at)) {
            at -= 1;
        }
        let (mut i, mut j) = (Elements::new(self, &a, at), Elements::new(self, &b, at));
        loop {
            let (p, q) = (i.primary(), j.primary());
            if p != q {
                return p.cmp(&q);
            }
            if p == 1 {
                break;
            }
        }
        if self.flat
            && ascii
            && let Some(r) = self.cmp_case(&a.as_bytes()[at..], &b.as_bytes()[at..])
        {
            return r;
        }
        if self.strength == 1 && !self.case_level {
            return Ordering::Equal;
        }
        // for each thread, so that comparing allocates nothing
        thread_local!(static KEYS: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((vec![], vec![])) });
        KEYS.with_borrow_mut(|(k, l)| {
            k.clear();
            l.clear();
            self.key(&a, k);
            self.key(&b, l);
            let r = k.cmp(&l);
            // one long string is no reason to hold on to its memory
            k.shrink_to(1 << 12);
            l.shrink_to(1 << 12);
            r
        })
    }
    /// Orders ASCII texts of equal primary weights by case. None when a character has other weights to look at.
    pub(super) fn cmp_case(&self, a: &[u8], b: &[u8]) -> Option<Ordering> {
        let plain = |&b: &u8| matches!(self.ascii[b as usize], v if v == 0 || !is_special(v) && v >> 16 != 0 && v >> 8 & 0xFF == 5);
        if !(a.iter().all(plain) && b.iter().all(plain)) {
            return None;
        }
        if self.strength < 3 {
            return Some(Ordering::Equal);
        }
        let mask = if self.case_first == Off { 0x3F } else { 0xFF };
        let turn = if self.case_first == Upper { 0xC0 } else { 0 };
        let weight = |b: &u8| Some(self.ascii[*b as usize]).filter(|&v| v != 0).map(|v| (v & mask) ^ turn);
        Some(a.iter().filter_map(weight).cmp(b.iter().filter_map(weight)))
    }
}

/// Appends the decomposed text itself, each character as its distance from the last one's neighbourhood, larger ones for later characters.
pub(super) fn identical(s: &str, out: &mut Vec<u8>) {
    let mut previous = 0i32;
    for c in decomposed(s) {
        let c = c as i32;
        previous = if (0x4E00..0xA000).contains(&previous) { 0x9FFF - 10667 } else { (previous & !0x7F) + 80 };
        if c == 0xFFFE {
            out.push(2);
            previous = 0;
            continue;
        }
        let d = c - previous;
        previous = c;
        // 1 to 4 bytes from 3 up; the lead byte tells how many
        let (lead, n) = match d {
            -80..=80 => (0x81, 0),
            81..=10667 => (0xD2, 1),
            10668..=192785 => (0xFC, 2),
            192786.. => (0xFF, 3),
            -10668..=-81 => (0x31, 1),
            -192786..=-10669 => (0x07, 2),
            _ => (3 + 1, 3),
        };
        let unit = 253i32.pow(n);
        out.push((lead + d.div_euclid(unit)) as u8);
        (0..n).rev().for_each(|k| out.push((3 + d.div_euclid(253i32.pow(k)).rem_euclid(253)) as u8));
    }
}
