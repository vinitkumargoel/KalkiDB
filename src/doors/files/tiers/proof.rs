//! Content that was moved is compared with what was stored, while it is read: what comes back wrong must not be taken for the file, least of
//! all when the file is brought back and the object is deleted after that.
//!
//! A checksum of each part is in the card (`Far::sums`). Files that were moved before there were these have their ETag alone, which needs the
//! whole content. The last bytes of a part are given out only when it is right, so whoever wants all of them gets an error instead.
use super::super::Card;
use super::cloud::part_of;
use crate::base::hash::{Md5, hex};
use std::io::{self, Read};

/// What is kept of the MD5 of a part.
pub(super) fn sum_of(md5: [u8; 16]) -> i64 {
    i64::from_le_bytes(md5[..8].try_into().unwrap())
}
enum By {
    /// The part `n` is the one that is being read.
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
    pub fn new(card: &Card, sums: &[i64], at: u64, from: R) -> Result<Proof<R>, R> {
        let step = part_of(card.size);
        let (by, ends) = if sums.len() as u64 == card.size.div_ceil(step) && !sums.is_empty() {
            (By::Sums(sums.to_vec()), (1..=sums.len() as u64).map(|n| (n * step).min(card.size)).collect::<Vec<_>>())
        } else if at > 0 {
            return Err(from);
        } else {
            let lens = card.lens();
            let ends = match card.etag.split_once('-') {
                None => vec![card.size],
                Some((_, n)) if n.parse() == Ok(lens.len()) => lens.iter().scan(0, |at, n| { *at += n; Some(*at) }).collect(),
                _ => return Err(from),
            };
            let md5 = card.etag.split('-').next().unwrap_or("");
            if md5.len() != 32 || !md5.bytes().all(|b| b.is_ascii_hexdigit()) || ends.last() != Some(&card.size) {
                return Err(from);
            }
            (By::Etag(card.etag.clone(), vec![]), ends)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::hash::md5;
    use crate::doors::files::Far;
    #[test]
    fn wrong_bytes_are_not_given_out_whole() {
        let all: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let of = |etag: String, lens: Vec<u64>| Card { etag, size: 100_000, far: Some(Far { lens, ..Far::default() }), ..Card::default() };
        let one = of(hex(&md5(&all)), vec![]);
        let two = of(format!("{}-2", hex(&md5(&[md5(&all[..60_000]), md5(&all[60_000..])].concat()))), vec![60_000, 40_000]);
        let read = |c: &Card, sums: &[i64], at: usize, d: &[u8]| {
            let mut o = vec![];
            Proof::new(c, sums, at as u64, &d[at..]).ok().map(|mut p| p.read_to_end(&mut o).is_ok() && o == d[at..])
        };
        let mut bad = all.clone();
        bad[50_000] ^= 1;
        let sums = [sum_of(md5(&all))];
        for (c, s) in [(&one, &[][..]), (&two, &[]), (&one, &sums), (&two, &sums)] {
            assert_eq!((read(c, s, 0, &all), read(c, s, 0, &bad)), (Some(true), Some(false)));
        }
        // from the middle of a part nothing is known, and what is no MD5 says nothing
        assert_eq!((read(&one, &sums, 5, &bad), read(&one, &[], 5, &bad), read(&of("x".into(), vec![]), &[], 0, &bad)), (Some(true), None, None));
    }
}
