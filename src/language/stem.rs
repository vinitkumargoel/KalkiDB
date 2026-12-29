//! Word stems in 15 languages (and English twice): a small interpreter for the stemming rules of the Snowball project
//! (https://snowballstem.org), in the version of 2011 that MongoDB uses. src/language/stem/ holds the original programs with their
//! BSD license, and rules.bin the compact form of them that runs here.
#[cfg(test)]
mod compile;
mod english;

// The commands. Those that hold others have their length in two bytes behind them.
const BACK: u8 = 0x80; // reads towards the start of the word
const LIT: u8 = 0;
const GROUP: u8 = 1;
const NON: u8 = 2;
const CALL: u8 = 3;
const OR: u8 = 4;
const AND: u8 = 5;
const NOT: u8 = 6;
const TRY: u8 = 7;
const DO: u8 = 8;
const TEST: u8 = 9;
const FAIL: u8 = 10;
const REPEAT: u8 = 11;
const GOTO: u8 = 12;
const GOPAST: u8 = 13;
const GOTO_GROUP: u8 = 14;
const GOPAST_GROUP: u8 = 15;
const BACKWARDS: u8 = 16;
const SETLIMIT: u8 = 17;
const NEXT: u8 = 18;
const BRA: u8 = 19;
const KET: u8 = 20;
const SLICE: u8 = 21;
const INSERT: u8 = 22;
const INSERT_VAR: u8 = 23;
const KEEP: u8 = 24;
const VAR: u8 = 25;
const SET: u8 = 26;
const UNSET: u8 = 27;
const IS: u8 = 28;
const SETMARK: u8 = 29;
const TOMARK: u8 = 30;
const ATMARK: u8 = 31;
const ATLIMIT: u8 = 32;
const TOLIMIT: u8 = 33;
const NUM: u8 = 34;
const FIND: u8 = 35;
#[cfg(test)]
const ACT: u8 = 36;

/// The languages with rules, in the order of rules.bin.
pub const LANGUAGES: [&str; 16] = ["danish", "dutch", "english", "finnish", "french", "german", "hungarian", "italian", "norwegian", "portuguese", "romanian", "russian", "spanish", "swedish", "turkish", "porter"];
/// Where each language's rules start, in two bytes each, then the rules.
static RULES: &[u8] = include_bytes!("stem/rules.bin");

fn u16_at(p: &[u8], i: usize) -> usize {
    u16::from_le_bytes([p[i], p[i + 1]]) as usize
}

/// Runs one language's rules. Keep one for many words: it reuses its memory.
pub struct Stemmer {
    english: bool,
    code: &'static [u8],
    /// The word, its cursor and the ends it may reach: `end` going forward, `start` going back.
    p: Vec<u8>,
    c: usize,
    end: usize,
    start: usize,
    bra: usize,
    ket: usize,
    /// The action of the string found last.
    hit: u8,
    bools: u8,
    nums: [usize; 4],
    var: Vec<u8>,
}
impl Stemmer {
    /// For a language by its place in LANGUAGES.
    pub fn new(lang: usize) -> Stemmer {
        let code = &RULES[u16_at(RULES, lang * 2)..];
        Stemmer { english: LANGUAGES[lang] == "english", code, p: vec![], c: 0, end: 0, start: 0, bra: 0, ket: 0, hit: 0, bools: 0, nums: [0; 4], var: vec![] }
    }
    pub fn stem(&mut self, word: &str) -> &str {
        self.p.clear();
        self.p.extend_from_slice(word.as_bytes());
        if self.english && word.is_ascii() {
            english::stem(&mut self.p);
            return std::str::from_utf8(&self.p).unwrap_or("");
        }
        (self.c, self.start, self.end, self.bra, self.ket) = (0, 0, self.p.len(), 0, 0);
        (self.bools, self.nums) = (0, [0; 4]);
        self.var.clear();
        self.call(u16_at(self.code, 0));
        // rules cut and join whole letters only
        std::str::from_utf8(&self.p).unwrap_or("")
    }
    fn call(&mut self, at: usize) -> bool {
        self.run(at + 2, at + 2 + u16_at(self.code, at))
    }
    /// The cursor as something that stays right when the text on the far side of it changes.
    fn keep(&self, back: bool) -> usize {
        if back { self.end - self.c } else { self.c }
    }
    fn restore(&mut self, back: bool, k: usize) {
        self.c = if back { self.end - k } else { k };
    }
    /// The next letter and its size.
    fn letter(&self, back: bool) -> Option<(u32, usize)> {
        if back {
            if self.c <= self.start {
                return None;
            }
            let b = self.p[self.c - 1];
            if b < 0x80 {
                return Some((b as u32, 1));
            }
            let (mut n, mut v, mut shift) = (1, b as u32 & 0x3F, 6);
            while self.c - n > self.start && self.p[self.c - n] & 0xC0 == 0x80 {
                n += 1;
                let b = self.p[self.c - n] as u32;
                v |= (if b & 0xC0 == 0x80 { b & 0x3F } else { b & (0x3F >> n) }) << shift;
                shift += 6;
            }
            return Some((v, n));
        }
        if self.c >= self.end {
            return None;
        }
        let b = self.p[self.c];
        if b < 0x80 {
            return Some((b as u32, 1));
        }
        let mut n = 1;
        let mut v = b as u32 & (0x3F >> b.leading_ones().saturating_sub(1).max(1));
        while self.c + n < self.end && self.p[self.c + n] & 0xC0 == 0x80 {
            v = v << 6 | self.p[self.c + n] as u32 & 0x3F;
            n += 1;
        }
        Some((v, n))
    }
    fn step(&mut self, back: bool, n: usize) {
        self.c = if back { self.c - n } else { self.c + n };
    }
    /// The size of the next letter if it is in the grouping, or, with non, if it is not.
    #[inline]
    fn grouped(&self, back: bool, group: usize, non: bool) -> Option<usize> {
        let (l, n) = self.letter(back)?;
        let i = (l as usize).wrapping_sub(u16_at(self.code, group));
        let yes = i / 8 < self.code[group + 2] as usize && self.code[group + 3 + i / 8] >> (i % 8) & 1 == 1;
        (yes != non).then_some(n)
    }
    fn literal(&mut self, back: bool, s: &[u8]) -> bool {
        let y = if back { self.p[self.start.min(self.c)..self.c].ends_with(s) } else { self.p[self.c..self.end].starts_with(s) };
        if y {
            self.step(back, s.len());
        }
        y
    }
    /// Puts s in place of a part of the word; the cursor moves with the text behind it.
    fn replace(&mut self, from: usize, to: usize, s: &[u8]) {
        self.p.splice(from..to, s.iter().copied());
        if self.c >= to {
            self.c = self.c - to + from + s.len();
        } else if self.c > from {
            self.c = from;
        }
        self.end = self.end - (to - from) + s.len();
    }
    /// Finds the longest string of an among whose condition holds.
    fn find(&mut self, back: bool, at: usize) -> bool {
        let code = self.code;
        let mask = u32::from_le_bytes(code[at..at + 4].try_into().unwrap());
        let next = |s: &Stemmer, d: usize| if back { s.c.checked_sub(d + 1).filter(|&i| i >= s.start).map(|i| s.p[i]) } else { s.p[..s.end].get(s.c + d).copied() };
        if next(self, 0).map_or(mask != u32::MAX, |b| mask >> (b & 31) & 1 == 0) {
            return false;
        }
        let (n, list) = (code[at + 4] as usize, at + 5);
        let text = list + n * 6;
        let len = |i: usize| code[list + i * 6 + 2] as usize;
        let (mut lo, mut hi, mut d, mut found, mut count) = (0, n, 0, [0u8; 16], 0);
        // the strings are sorted: [lo, hi) are those that start with the d bytes read
        while lo < hi {
            if len(lo) == d {
                found[count] = lo as u8;
                count += 1;
                lo += 1;
            }
            let Some(b) = next(self, d) else { break };
            let byte = |i: usize| code[text + u16_at(code, list + i * 6) + d];
            let cut = |mut a: usize, mut z: usize, low: bool| {
                while a < z {
                    let m = (a + z) / 2;
                    if byte(m) < b || !low && byte(m) == b { a = m + 1 } else { z = m }
                }
                a
            };
            lo = cut(lo, hi, true);
            hi = cut(lo, hi, false);
            d += 1;
        }
        let from = self.keep(back);
        for &i in found[..count].iter().rev() {
            let e = list + i as usize * 6;
            self.step(back, code[e + 2] as usize);
            let cond = u16_at(code, e + 4);
            if cond == 0 || self.call(cond) {
                self.restore(back, from);
                self.step(back, code[e + 2] as usize);
                self.hit = code[e + 3];
                return true;
            }
            self.restore(back, from);
        }
        false
    }
    fn compare(&mut self, a: &[u8]) -> bool {
        let v = match a[2] {
            0 => a[3] as usize,
            1 => self.end,
            2 => self.c,
            _ => self.nums[a[3] as usize],
        };
        let x = &mut self.nums[a[1] as usize];
        match a[0] {
            0 => *x = v,
            1 => return *x == v,
            2 => return *x < v,
            _ => return *x <= v,
        }
        true
    }
    /// LIT looks for a text at the cursor, SLICE puts it in the place of what is marked, and INSERT puts it at the cursor.
    #[inline(always)]
    fn text(&mut self, op: u8, back: bool, s: &[u8]) -> bool {
        match op {
            LIT => return self.literal(back, s),
            SLICE => {
                self.replace(self.bra, self.ket, s);
                self.ket = self.bra + s.len();
            }
            _ => {
                let at = self.c;
                self.replace(at, at, s);
                if back {
                    self.c = at;
                }
            }
        }
        true
    }
    /// SETMARK keeps the cursor's place, TOMARK goes to a kept one unless the cursor is past it, and ATMARK asks if it is there.
    #[inline(always)]
    fn mark(&mut self, op: u8, back: bool, n: usize) -> bool {
        let m = self.nums[n];
        match op {
            SETMARK => self.nums[n] = self.c,
            TOMARK if if back { self.c < m } else { self.c > m } => return false,
            TOMARK => self.c = m,
            _ => return self.c == m,
        }
        true
    }
    /// Runs the commands from pc to end; false when one fails.
    fn run(&mut self, mut pc: usize, stop: usize) -> bool {
        let code = self.code;
        while pc < stop {
            let (op, back) = (code[pc] & !BACK, code[pc] & BACK != 0);
            pc += 1;
            let ok = match op {
                LIT | SLICE | INSERT => {
                    let s = &code[pc + 1..pc + 1 + code[pc] as usize];
                    pc += 1 + s.len();
                    self.text(op, back, s)
                }
                GROUP | NON => {
                    let n = self.grouped(back, u16_at(code, pc), op == NON);
                    pc += 2;
                    self.step(back, n.unwrap_or(0));
                    n.is_some()
                }
                GOTO_GROUP | GOPAST_GROUP => {
                    let (non, group) = (code[pc] != 0, u16_at(code, pc + 1));
                    pc += 3;
                    self.go(back, group, non, op == GOPAST_GROUP)
                }
                CALL => {
                    pc += 2;
                    self.call(u16_at(code, pc - 2))
                }
                NEXT => {
                    let n = self.letter(back).map(|x| x.1);
                    self.step(back, n.unwrap_or(0));
                    n.is_some()
                }
                BRA | KET => {
                    *(if op == BRA { &mut self.bra } else { &mut self.ket }) = self.c;
                    true
                }
                INSERT_VAR => {
                    let (at, s) = (self.c, std::mem::take(&mut self.var));
                    self.replace(at, at, &s);
                    self.var = s;
                    if back {
                        self.c = at;
                    }
                    true
                }
                KEEP => {
                    self.var.clear();
                    self.var.extend_from_slice(&self.p[self.bra..self.ket]);
                    true
                }
                VAR => {
                    let s = std::mem::take(&mut self.var);
                    let y = self.literal(back, &s);
                    self.var = s;
                    y
                }
                SET | UNSET | IS => {
                    let bit = 1 << code[pc];
                    pc += 1;
                    match op {
                        SET => self.bools |= bit,
                        UNSET => self.bools &= !bit,
                        _ => {}
                    }
                    op != IS || self.bools & bit != 0
                }
                SETMARK | TOMARK | ATMARK => {
                    pc += 1;
                    self.mark(op, back, code[pc - 1] as usize)
                }
                ATLIMIT => self.c == if back { self.start } else { self.end },
                TOLIMIT => {
                    self.c = if back { self.start } else { self.end };
                    true
                }
                NUM => {
                    pc += 4;
                    self.compare(&code[pc - 4..pc])
                }
                FIND => {
                    let at = pc + 2;
                    pc = at + u16_at(code, pc);
                    self.find(back, at)
                }
                REPEAT => {
                    let (least, from) = (code[pc] as usize, pc + 3);
                    pc = from + u16_at(code, pc + 1);
                    self.repeat(back, from, pc, least)
                }
                _ => {
                    let from = pc + 2;
                    pc = from + u16_at(code, pc);
                    self.block(op, back, from, pc)
                }
            };
            if !ok {
                return false;
            }
        }
        true
    }
    fn go(&mut self, back: bool, group: usize, non: bool, past: bool) -> bool {
        loop {
            if let Some(n) = self.grouped(back, group, non) {
                self.step(back, if past { n } else { 0 });
                return true;
            }
            let Some((_, n)) = self.letter(back) else { return false };
            self.step(back, n);
        }
    }
    fn repeat(&mut self, back: bool, from: usize, to: usize, least: usize) -> bool {
        let mut n = 0;
        loop {
            let k = self.keep(back);
            if !self.run(from, to) {
                self.restore(back, k);
                return n >= least;
            }
            n += 1;
        }
    }
    /// The commands that hold others.
    fn block(&mut self, op: u8, back: bool, mut from: usize, to: usize) -> bool {
        let code = self.code;
        let k = self.keep(back);
        match op {
            OR | AND => {
                // each part starts where the first did
                while from < to {
                    let end = from + 2 + u16_at(code, from);
                    if self.run(from + 2, end) == (op == OR) {
                        return op == OR;
                    }
                    if op == OR || end < to {
                        self.restore(back, k);
                    }
                    from = end;
                }
                op == AND
            }
            DO | TRY | NOT | TEST | FAIL => {
                let y = self.run(from, to);
                if op == DO || op == NOT || op == TEST && y || op == TRY && !y {
                    self.restore(back, k);
                }
                match op {
                    NOT => !y,
                    TEST => y,
                    FAIL => false,
                    _ => true,
                }
            }
            GOTO | GOPAST => loop {
                let k = self.keep(back);
                let y = self.run(from, to);
                if !y || op == GOTO {
                    self.restore(back, k);
                }
                if y {
                    return true;
                }
                let Some((_, n)) = self.letter(back) else { return false };
                self.step(back, n);
            },
            BACKWARDS => {
                (self.start, self.c) = (self.c, self.end);
                let y = self.run(from, to);
                self.c = self.start;
                y
            }
            SETLIMIT => {
                // only backwards in the rules there are
                let mid = from + 2 + u16_at(code, from);
                if !self.run(from + 2, mid) {
                    return false;
                }
                let old = std::mem::replace(&mut self.start, self.c);
                self.restore(back, k);
                let y = self.run(mid + 2, to);
                self.start = old;
                y
            }
            _ => {
                // ACT: what goes with the string found
                for _ in 1..self.hit {
                    from += 2 + u16_at(code, from);
                }
                self.hit == 0 || self.run(from + 2, from + 2 + u16_at(code, from))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/language/stem/");
        let (mut starts, mut all) = (vec![], vec![]);
        for l in LANGUAGES {
            starts.extend(((all.len() + 2 * LANGUAGES.len()) as u16).to_le_bytes());
            all.extend(compile::compile(&std::fs::read_to_string(format!("{dir}{l}.sbl")).unwrap()));
        }
        starts.extend(all);
        if std::env::var_os("WRITE_STEM_RULES").is_some() {
            std::fs::write(format!("{dir}rules.bin"), &starts).unwrap();
        } else {
            assert!(starts == RULES, "the rules changed: run this test with WRITE_STEM_RULES=1");
        }
    }

    /// The English written by hand cuts words as the rules do.
    #[test]
    fn english_by_hand() {
        let ends = "s 's 's' ' es ies ied ed eed eedly edly ing ingly y yy ly li ational tional ation izer ization alism aliti alli fulness ousli ousness iveness iviti biliti bli ogi logi fulli lessli \
            icate iciti ical ful ness ative ance ence er ic able ible ant ement ment ent ism ate iti ous ive ize sion tion e l ll le at bl iz tt";
        let starts = "a b be by y yy ye Y 'y hop hopp hope commun gener arsen sk sky skis news proceed inn earr rat trad rel op log controll cri cr feud vietnam sens cond decis bow box play sayYe";
        let ends: Vec<_> = std::iter::once("").chain(ends.split_whitespace()).collect();
        let (mut hand, mut rules) = (Stemmer::new(2), Stemmer::new(2));
        rules.english = false;
        for a in starts.split(' ') {
            for b in &ends {
                for c in &ends {
                    let w = format!("{a}{b}{c}");
                    assert_eq!(hand.stem(&w), rules.stem(&w), "{w}");
                }
            }
        }
    }
}
