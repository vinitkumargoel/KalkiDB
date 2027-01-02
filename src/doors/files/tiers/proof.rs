//! Content that was moved is compared with what was stored, while it is read: what comes back wrong must not be taken for the file, least of
//! all when the file is brought back and the object is deleted after that.
//!
//! A checksum of each block is in the card (`Far::sums`). Files that were moved before there were these have their ETag alone, which needs the
//! whole content: `Files::proven` gives them checksums of their blocks before anything of their middle is stored elsewhere. The last bytes of a block are given out only when it is right, so whoever wants all of them gets an error instead. Who wants
//! some bytes from the middle of one has all of it read (`Within`).
use super::super::Card;
use crate::base::hash::{Md5, hex};
use std::io::{self, Read};

/// Whoever reads a few bytes has a whole block fetched and paid for, so they are short. But there are not more than so many.
const BLOCK: u64 = 1 << 20;
const MOST: u64 = 9_000;

/// What is kept of the MD5 of a block.
fn sum_of(md5: [u8; 16]) -> i64 {
    i64::from_le_bytes(md5[..8].try_into().unwrap())
}
/// Reckons the checksums of content that goes there.
pub(super) struct Sums {
    pub block: u64,
    all: Vec<i64>,
    md5: Md5,
    left: u64,
}
impl Sums {
    pub fn new(size: u64) -> Sums {
        let block = BLOCK.max(size.div_ceil(MOST));
        Sums { block, all: vec![], md5: Md5::new(), left: block }
    }
    pub fn add(&mut self, mut b: &[u8]) {
        while !b.is_empty() {
            let (now, rest) = b.split_at((b.len() as u64).min(self.left) as usize);
            self.md5.add(now);
            self.left -= now.len() as u64;
            if self.left == 0 {
                self.end();
            }
            b = rest;
        }
    }
    fn end(&mut self) {
        self.all.push(sum_of(std::mem::replace(&mut self.md5, Md5::new()).done()));
        self.left = self.block;
    }
    pub fn done(mut self) -> (Vec<i64>, u64) {
        if self.left < self.block {
            self.end();
        }
        (self.all, self.block)
    }
}
/// Where the parts end whose MD5s the ETag is made of. None: it is made of something else, and nothing can be compared with it.
pub(super) fn ends_by_etag(card: &Card) -> Option<Vec<u64>> {
    let lens = card.lens();
    let ends: Vec<u64> = match card.etag.split_once('-') {
        None => vec![card.size],
        Some((_, n)) if n.parse() == Ok(lens.len()) => lens.iter().scan(0, |at, n| { *at += n; Some(*at) }).collect(),
        _ => return None,
    };
    let md5 = card.etag.split('-').next().unwrap_or("");
    (md5.len() == 32 && md5.bytes().all(|b| b.is_ascii_hexdigit()) && ends.last() == Some(&card.size)).then_some(ends)
}
enum By {
    Sums(Vec<i64>),
    /// The ETag, and the MD5s of the parts so far if there are several.
    Etag(String, Vec<u8>),
}
/// Reads content from a tier, and compares it.
pub(super) struct Proof<R> {
    from: R,
    by: By,
    /// Where the parts end, and which one is being read.
    ends: Vec<u64>,
    n: usize,
    at: u64,
    /// The MD5 of this part. None: it was not read from its beginning, so nothing can be said of it.
    md5: Option<Md5>,
    what: String,
}
impl<R: Read> Proof<R> {
    /// `from` gives the content of the file from `at` on. It comes back if there is nothing to compare it with.
    pub fn new(card: &Card, at: u64, from: R) -> Result<Proof<R>, R> {
        let (by, ends) = match (super::block_of(card), &card.far) {
            (Some(block), Some(far)) => (By::Sums(far.sums.clone()), (1..=far.sums.len() as u64).map(|n| (n * block).min(card.size)).collect::<Vec<_>>()),
            _ => match ends_by_etag(card).filter(|_| at == 0) {
                Some(ends) => (By::Etag(card.etag.clone(), vec![]), ends),
                None => return Err(from),
            },
        };
        let n = ends.partition_point(|e| *e <= at);
        let begins = at == if n == 0 { 0 } else { ends[n - 1] };
        Ok(Proof { from, by, n, at, md5: begins.then(Md5::new), ends, what: format!("{}/{}", card.bucket, card.key) })
    }
    fn right(&mut self, md5: [u8; 16]) -> bool {
        let last = self.n + 1 == self.ends.len();
        match &mut self.by {
            By::Sums(all) => all[self.n] == sum_of(md5),
            By::Etag(e, parts) if e.contains('-') => {
                parts.extend_from_slice(&md5);
                !last || hex(&crate::base::hash::md5(parts)) == e[..32].to_ascii_lowercase()
            }
            By::Etag(e, _) => hex(&md5) == e.to_ascii_lowercase(),
        }
    }
}
impl<R: Read> Read for Proof<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let Some(end) = self.ends.get(self.n).copied() else { return Ok(0) };
        let most = b.len().min((end - self.at).min(1 << 30) as usize);
        let n = self.from.read(&mut b[..most])?;
        self.md5.iter_mut().for_each(|m| m.add(&b[..n]));
        self.at += n as u64;
        // (parts with nothing in them end where the one before them does)
        while self.ends.get(self.n) == Some(&self.at) && n > 0 {
            if let Some(md5) = self.md5.replace(Md5::new())
                && !self.right(md5.done())
            {
                super::tell(&format!("the cheaper storage gives other bytes for {} than those that were stored", self.what));
                return Err(io::Error::new(io::ErrorKind::InvalidData, "the cheaper storage gives other bytes than those that were stored"));
            }
            self.n += 1;
        }
        Ok(n)
    }
}
/// Some bytes of what is compared. What is before them and behind them is read too, and the last of them come only after that.
pub(super) struct Within<R> {
    from: R,
    skip: u64,
    left: u64,
}
impl<R: Read> Within<R> {
    pub fn new(from: R, skip: u64, left: u64) -> Within<R> {
        Within { from, skip, left }
    }
}
impl<R: Read> Read for Within<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() || self.left == 0 {
            return Ok(0);
        }
        if self.skip > 0 {
            if io::copy(&mut self.from.by_ref().take(self.skip), &mut io::sink())? < self.skip {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.skip = 0;
        }
        let most = b.len().min(self.left.min(1 << 30) as usize);
        let n = self.from.read(&mut b[..most])?;
        if n as u64 == self.left {
            io::copy(&mut self.from, &mut io::sink())?;
        }
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::hash::md5;
    use crate::doors::files::Far;
    #[test]
    fn wrong_bytes_are_not_given_out_whole() {
        let all: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let of = |etag: String, lens: Vec<u64>, sums: &[i64], block: u64| Card { etag, size: 100_000, far: Some(Far { lens, sums: sums.to_vec(), block, ..Far::default() }), ..Card::default() };
        let one = || (hex(&md5(&all)), vec![]);
        let two = || (format!("{}-2", hex(&md5(&[md5(&all[..60_000]), md5(&all[60_000..])].concat()))), vec![60_000, 40_000]);
        let read = |c: &Card, at: usize, d: &[u8]| {
            let mut o = vec![];
            Proof::new(c, at as u64, &d[at..]).ok().map(|mut p| p.read_to_end(&mut o).is_ok() && o == d[at..])
        };
        let mut bad = all.clone();
        bad[50_000] ^= 1;
        let sums: Vec<i64> = all.chunks(30_000).map(|c| sum_of(md5(c))).collect();
        for (etag, lens) in [one(), two()] {
            for (sums, block) in [(&[][..], 0), (&sums[..], 30_000)] {
                let c = of(etag.clone(), lens.clone(), sums, block);
                assert_eq!((read(&c, 0, &all), read(&c, 0, &bad)), (Some(true), Some(false)));
            }
        }
        // any bytes of a block are as good as the block
        let c = of(one().0, vec![], &sums, 30_000);
        let some = |a: usize, b: usize, d: &[u8]| {
            let (begin, mut o) = (a / 30_000 * 30_000, vec![]);
            let end = b.next_multiple_of(30_000).min(d.len());
            let mut r = Within::new(Proof::new(&c, begin as u64, &d[begin..end]).ok().unwrap(), (a - begin) as u64, (b - a) as u64);
            r.read_to_end(&mut o).is_ok() && o == d[a..b]
        };
        for (a, b) in [(0, 1), (5, 30_000), (29_999, 30_001), (30_000, 30_010), (59_990, 60_000), (40_000, 99_000), (60_000, 100_000), (99_999, 100_000)] {
            assert_eq!((some(a, b, &all), some(a, b, &bad)), (true, b <= 30_000 || a >= 60_000), "{a}..{b}");
        }
        // without them nothing is known of some bytes, and what is no MD5 says nothing
        assert_eq!((read(&of(one().0, vec![], &[], 0), 5, &bad), read(&of("x".into(), vec![], &[], 0), 0, &bad)), (None, None));
    }
    #[test]
    fn checksums_of_what_comes_in_pieces() {
        let all: Vec<u8> = (0..BLOCK * 2 + 5).map(|i| (i % 251) as u8).collect();
        let mut s = Sums::new(all.len() as u64);
        all.chunks(700_001).for_each(|c| s.add(c));
        assert_eq!(s.done(), (all.chunks(BLOCK as usize).map(|c| sum_of(md5(c))).collect(), BLOCK));
        assert_eq!(Sums::new(0).done(), (vec![], BLOCK));
        assert!((50u64 << 40).div_ceil(Sums::new(50 << 40).block) <= MOST);
    }
}
