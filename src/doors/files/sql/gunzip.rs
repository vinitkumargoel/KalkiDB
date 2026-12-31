//! Unpacks a file of gzip while it is read (RFC 1951 and 1952). base/compress.rs unpacks messages, which are whole in memory; this one never
//! holds more than the 32 KB that a file may refer back to and a little more. Whatever comes is checked: a file may come from anyone.
use crate::doors::s3::crc32;
use std::io::{self, ErrorKind, Read};

const WINDOW: usize = 32 << 10;
/// About so much is unpacked at a time.
const PART: usize = 64 << 10;
const INPUT: usize = 64 << 10;
const LONGEST: usize = 15;

fn broken() -> io::Error {
    ErrorKind::InvalidData.into()
}
/// Codes of up to 15 bits. For any 15 bits that come: which sign they begin with, and in the lowest four bits how long its code is. 0: none.
struct Codes(Vec<u16>);
impl Codes {
    fn new(lens: &[u8]) -> io::Result<Codes> {
        let mut per = [0u32; LONGEST + 1];
        lens.iter().for_each(|l| per[*l as usize] += 1);
        let used = lens.len() as u32 - per[0];
        per[0] = 0;
        let (mut next, mut code) = ([0u32; LONGEST + 2], 0);
        for l in 1..=LONGEST {
            next[l] = code;
            code = (code + per[l]) << 1;
        }
        // (`code` is now twice what all codes take of 2^15. One that is used alone may leave the rest empty)
        if code > 2 << LONGEST || code < 2 << LONGEST && (used > 1 || used == 1 && per[1] != 1) {
            return Err(broken());
        }
        let mut t = vec![0; 1 << LONGEST];
        for (s, l) in lens.iter().enumerate().filter(|(_, l)| **l > 0) {
            let l = *l as usize;
            let from = next[l].reverse_bits() >> (32 - l);
            next[l] += 1;
            t.iter_mut().skip(from as usize).step_by(1 << l).for_each(|x| *x = (s as u16) << 4 | l as u16);
        }
        Ok(Codes(t))
    }
}
enum State {
    /// At the beginning of a part of the file. True: it is not the first one.
    Head(bool),
    /// Between blocks. The last one has been there.
    Block(bool),
    /// So many bytes that are not packed.
    Plain(usize, bool),
    Packed(bool),
    Over,
}
pub struct Gunzip {
    from: Box<dyn Read + Send>,
    input: Vec<u8>,
    at: usize,
    ends: bool,
    bits: u64,
    n: u32,
    /// The last 32 KB, and what has not been given out yet.
    out: Vec<u8>,
    given: usize,
    /// Up to where the checksum goes.
    summed: usize,
    crc: u32,
    len: u32,
    state: State,
    codes: Option<(Codes, Codes)>,
}
impl Gunzip {
    pub fn new(from: Box<dyn Read + Send>) -> Gunzip {
        Gunzip { from, input: vec![], at: 0, ends: false, bits: 0, n: 0, out: vec![], given: 0, summed: 0, crc: 0, len: 0, state: State::Head(false), codes: None }
    }
    /// Brings at least 48 bits in, or all that there are.
    #[inline(always)]
    fn fill(&mut self) -> io::Result<()> {
        if self.n >= 48 {
            return Ok(());
        }
        if let Some(b) = self.input.get(self.at..self.at + 8) {
            self.bits |= u64::from_le_bytes(b.try_into().unwrap()) << self.n;
            self.at += (63 - self.n as usize) >> 3;
            self.n |= 56;
            return Ok(());
        }
        self.fill_slowly()
    }
    #[cold]
    fn fill_slowly(&mut self) -> io::Result<()> {
        while self.n < 48 {
            if self.at == self.input.len() {
                if self.ends {
                    break;
                }
                self.input.resize(INPUT, 0);
                let n = loop {
                    match self.from.read(&mut self.input) {
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        r => break r?,
                    }
                };
                self.input.truncate(n);
                self.at = 0;
                self.ends = n == 0;
                continue;
            }
            // (a wide read leaves bits above `n` that come once more: they are the same)
            self.bits = self.bits & ((1 << self.n) - 1) | (self.input[self.at] as u64) << self.n;
            self.at += 1;
            self.n += 8;
        }
        Ok(())
    }
    #[inline(always)]
    fn take(&mut self, k: u32) -> io::Result<usize> {
        if self.n < k {
            return Err(broken());
        }
        let v = self.bits & ((1 << k) - 1);
        self.bits >>= k;
        self.n -= k;
        Ok(v as usize)
    }
    fn get(&mut self, k: u32) -> io::Result<usize> {
        self.fill()?;
        self.take(k)
    }
    #[inline(always)]
    fn sign(&mut self, c: &Codes) -> io::Result<usize> {
        let e = c.0[self.bits as usize & ((1 << LONGEST) - 1)];
        if e == 0 {
            return Err(broken());
        }
        self.take(e as u32 & 15)?;
        Ok(e as usize >> 4)
    }
    /// The head of a part. False: the file ends before it.
    fn head(&mut self, later: bool) -> io::Result<bool> {
        self.fill()?;
        // (what follows the last part is mostly zeros, to fill a tape)
        if later && (self.n == 0 || self.bits & 0xff == 0) {
            return Ok(false);
        }
        if self.get(16)? != 0x8b1f || self.get(8)? != 8 {
            return Err(broken());
        }
        let flags = self.get(8)?;
        self.get(16)?;
        self.get(16)?;
        self.get(16)?;
        if flags & 0xe0 != 0 {
            return Err(broken());
        }
        if flags & 4 != 0 {
            for _ in 0..self.get(16)? {
                self.get(8)?;
            }
        }
        // a name and a comment
        for f in [8, 16] {
            while flags & f != 0 && self.get(8)? != 0 {}
        }
        if flags & 2 != 0 {
            self.get(16)?;
        }
        Ok(true)
    }
    fn tables(&mut self) -> io::Result<(Codes, Codes)> {
        const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
        let (nl, nd, nc) = (257 + self.get(5)?, 1 + self.get(5)?, 4 + self.get(4)?);
        if nl > 286 || nd > 30 {
            return Err(broken());
        }
        let mut lens = [0u8; 19];
        for o in &ORDER[..nc] {
            lens[*o] = self.get(3)? as u8;
        }
        let codes = Codes::new(&lens)?;
        let (mut all, mut i) = ([0u8; 316], 0);
        while i < nl + nd {
            self.fill()?;
            let (l, n) = match self.sign(&codes)? {
                16 => (if i == 0 { return Err(broken()) } else { all[i - 1] }, 3 + self.take(2)?),
                17 => (0, 3 + self.take(3)?),
                18 => (0, 11 + self.take(7)?),
                l => (l as u8, 1),
            };
            all.get_mut(i..i + n).filter(|_| i + n <= nl + nd).ok_or_else(broken)?.fill(l);
            i += n;
        }
        Ok((Codes::new(&all[..nl])?, Codes::new(&all[nl..nl + nd])?))
    }
    /// Unpacks until there is enough. True: the block has ended.
    fn unpack(&mut self, lit: &Codes, dist: &Codes) -> io::Result<bool> {
        while self.out.len() < WINDOW + PART {
            self.fill()?;
            let s = self.sign(lit)?;
            match s {
                0..256 => self.out.push(s as u8),
                256 => return Ok(true),
                257..=285 => {
                    // (how many bits follow, and what the length is without them)
                    let k = s - 257;
                    let len = match k {
                        0..8 => k + 3,
                        28 => 258,
                        _ => {
                            let more = k as u32 / 4 - 1;
                            ((4 + k % 4) << more) + 3 + self.take(more)?
                        }
                    };
                    self.fill()?;
                    let d = self.sign(dist)?;
                    let back = match d {
                        0..4 => d + 1,
                        4..30 => {
                            let more = d as u32 / 2 - 1;
                            ((2 + d % 2) << more) + 1 + self.take(more)?
                        }
                        _ => return Err(broken()),
                    };
                    let from = self.out.len().checked_sub(back).ok_or_else(broken)?;
                    if back >= len {
                        self.out.extend_from_within(from..from + len);
                    } else {
                        for i in from..from + len {
                            self.out.push(self.out[i]);
                        }
                    }
                }
                _ => return Err(broken()),
            }
        }
        Ok(false)
    }
    fn sum(&mut self) {
        self.crc = crc32(self.crc, &self.out[self.summed..]);
        self.len = self.len.wrapping_add((self.out.len() - self.summed) as u32);
        self.summed = self.out.len();
    }
    /// Unpacks some more, if there is any.
    fn more(&mut self) -> io::Result<()> {
        self.sum();
        let gone = self.out.len().saturating_sub(WINDOW);
        self.out.drain(..gone);
        self.given = self.out.len();
        self.summed = self.out.len();
        let mut rounds = 0;
        while self.out.len() == self.given {
            // (a file of nothing but empty blocks must not keep whoever reads it from looking at the clock)
            rounds += 1;
            if rounds > 1000 {
                return Err(ErrorKind::Interrupted.into());
            }
            self.state = match self.state {
                State::Over => return Ok(()),
                State::Head(later) => {
                    if self.head(later)? {
                        self.out.clear();
                        (self.given, self.summed, self.crc, self.len) = (0, 0, 0, 0);
                        State::Block(false)
                    } else {
                        State::Over
                    }
                }
                State::Block(true) => {
                    self.sum();
                    self.take(self.n % 8)?;
                    let crc = self.get(16)? | self.get(16)? << 16;
                    let len = self.get(16)? | self.get(16)? << 16;
                    if crc != self.crc as usize || len != self.len as usize {
                        return Err(broken());
                    }
                    State::Head(true)
                }
                State::Block(false) => {
                    let last = self.get(1)? == 1;
                    match self.get(2)? {
                        0 => {
                            self.take(self.n % 8)?;
                            let n = self.get(16)?;
                            if self.get(16)? != n ^ 0xffff {
                                return Err(broken());
                            }
                            State::Plain(n, last)
                        }
                        1 => {
                            let mut l = [8u8; 288];
                            l[144..256].fill(9);
                            l[256..280].fill(7);
                            self.codes = Some((Codes::new(&l)?, Codes::new(&[5; 32])?));
                            State::Packed(last)
                        }
                        2 => {
                            self.codes = Some(self.tables()?);
                            State::Packed(last)
                        }
                        _ => return Err(broken()),
                    }
                }
                State::Plain(0, last) => State::Block(last),
                State::Plain(n, last) => {
                    // (at most 64 KB)
                    for _ in 0..n {
                        let b = self.get(8)? as u8;
                        self.out.push(b);
                    }
                    State::Block(last)
                }
                State::Packed(last) => {
                    let (a, b) = self.codes.take().ok_or_else(broken)?;
                    let done = self.unpack(&a, &b)?;
                    if done {
                        State::Block(last)
                    } else {
                        self.codes = Some((a, b));
                        State::Packed(last)
                    }
                }
            };
        }
        Ok(())
    }
}
impl Read for Gunzip {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.given == self.out.len() {
            self.more()?;
        }
        let n = (&self.out[self.given..]).read(b)?;
        self.given += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::compress;
    /// What our own zlib packs, with the head and the end of gzip.
    fn pack(d: &[u8]) -> Vec<u8> {
        let mut z = vec![];
        compress::compress(compress::ZLIB, d, &mut z);
        let mut o = b"\x1f\x8b\x08\x08\0\0\0\0\0\x03name\0".to_vec();
        o.extend(&z[2..z.len() - 4]);
        o.extend(crc32(0, d).to_le_bytes());
        o.extend((d.len() as u32).to_le_bytes());
        o
    }
    fn unpack(d: Vec<u8>) -> io::Result<Vec<u8>> {
        let mut o = vec![];
        Gunzip::new(Box::new(io::Cursor::new(d))).read_to_end(&mut o).map(|_| o)
    }
    #[test]
    fn comes_back() {
        let mut x = 1u32;
        let mut noise = |n: usize, of: u32| -> Vec<u8> {
            (0..n)
                .map(|_| {
                    x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                    (x >> 24) as u8 % of as u8
                })
                .collect()
        };
        for d in [vec![], b"a".to_vec(), vec![b'a'; 500_000], noise(300_000, 3), noise(300_000, 200), noise(40_000, 9).repeat(5)] {
            assert!(unpack(pack(&d)).unwrap() == d, "{}", d.len());
            // two parts are one file, and zeros may follow
            assert!(unpack([pack(b"x"), pack(&d), vec![0; 100]].concat()).unwrap() == [b"x", &d[..]].concat());
        }
        let good = pack(&noise(5000, 7));
        for i in 0..good.len() {
            assert!(unpack(good[..i].to_vec()).is_err(), "cut at {i}");
            let mut bad = good.clone();
            bad[i] ^= 1 << (i % 8);
            let _ = unpack(bad); // (no panic)
        }
        assert!(unpack(b"plain,text\n".to_vec()).is_err());
    }
}
