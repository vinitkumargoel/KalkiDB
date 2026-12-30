//! The checksum of a file that came in parts, from those of its parts: nothing is read again.
use crate::base::base64::{base64, unbase64};
use aws_lc_rs::digest;

/// A CRC as programs for S3 use it: its polynomial with the lowest bit first, and how many bits it has.
#[derive(Clone, Copy)]
struct Crc {
    poly: u64,
    bits: u32,
}
fn crc_of(name: &str) -> Option<Crc> {
    Some(match name {
        "crc32" => Crc { poly: 0xEDB8_8320, bits: 32 },
        "crc32c" => Crc { poly: 0x82F6_3B78, bits: 32 },
        "crc64nvme" => Crc { poly: 0x9A6C_9329_AC4B_C9B5, bits: 64 },
        _ => return None,
    })
}
/// Is there a checksum of this name, and can that of a whole file be made from those of its parts as if it had come in one?
pub fn known(name: &str) -> Option<bool> {
    if crc_of(name).is_some() { Some(true) } else { matches!(name, "sha1" | "sha256").then_some(false) }
}
impl Crc {
    /// Of a few bytes. (Slow, but these are only the checksums of parts.)
    fn sum(self, p: &[u8]) -> u64 {
        let all = u64::MAX >> (64 - self.bits);
        !p.iter().fold(all, |c, b| (0..8).fold(c ^ *b as u64, |c, _| self.next(c))) & all
    }
    /// Times x.
    fn next(self, c: u64) -> u64 {
        if c & 1 == 1 { c >> 1 ^ self.poly } else { c >> 1 }
    }
    /// The product of two polynomials.
    fn times(self, a: u64, mut b: u64) -> u64 {
        let mut p = 0;
        for i in (0..self.bits).rev() {
            if a >> i & 1 == 1 {
                p ^= b;
            }
            b = self.next(b);
        }
        p
    }
    /// What so many bytes behind it do to a checksum: x to the power of their bits.
    fn shift(self, bytes: u64) -> u64 {
        let one = 1 << (self.bits - 1);
        let (mut p, mut x) = (one, (0..8).fold(one, |c, _| self.next(c)));
        for i in 0..64 - bytes.leading_zeros() {
            if bytes >> i & 1 == 1 {
                p = self.times(p, x);
            }
            x = self.times(x, x);
        }
        p
    }
}
/// The checksum of the whole. `parts`: the checksum of each in base64, and its length. `full`: as if the file had come in one;
/// otherwise that of the parts' checksums, and how many they are. None: a part has none, or there is no way.
pub fn whole(name: &str, full: bool, parts: &[(Option<&str>, u64)]) -> Option<String> {
    let sums: Vec<(Vec<u8>, u64)> = parts.iter().map(|(s, n)| Some((unbase64((*s)?)?, *n))).collect::<Option<_>>()?;
    let crc = crc_of(name);
    let text = |c: Crc, sum: u64| base64(&sum.to_be_bytes()[8 - c.bits as usize / 8..]);
    if full {
        let c = crc?;
        let (mut all, mut last) = (0, None);
        for (s, n) in &sums {
            if s.len() * 8 != c.bits as usize {
                return None;
            }
            // (parts are mostly of one length)
            let by = last.filter(|l: &(u64, u64)| l.0 == *n).map_or_else(|| c.shift(*n), |l| l.1);
            last = Some((*n, by));
            all = c.times(by, all) ^ s.iter().fold(0, |a, b| a << 8 | *b as u64);
        }
        return Some(text(c, all));
    }
    let bytes = sums.iter().flat_map(|s| s.0.iter().copied()).collect::<Vec<u8>>();
    let sum = match (crc, name) {
        (Some(c), _) => text(c, c.sum(&bytes)),
        (_, "sha1") => base64(digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &bytes).as_ref()),
        (_, "sha256") => base64(digest::digest(&digest::SHA256, &bytes).as_ref()),
        _ => return None,
    };
    Some(format!("{sum}-{}", parts.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parts_make_the_whole() {
        // (the known sums of these nine digits)
        for (name, sum) in [("crc32", 0xCBF4_3926), ("crc32c", 0xE306_9283), ("crc64nvme", 0xAE8B_1486_0A79_9888u64)] {
            let c = crc_of(name).unwrap();
            assert_eq!(c.sum(b"123456789"), sum, "{name}");
            let text = |p: &[u8]| base64(&c.sum(p).to_be_bytes()[8 - c.bits as usize / 8..]);
            let parts: Vec<(String, u64)> = [&b"1234"[..], b"", b"5678", b"9"].iter().map(|p| (text(p), p.len() as u64)).collect();
            let parts: Vec<_> = parts.iter().map(|p| (Some(&p.0[..]), p.1)).collect();
            assert_eq!(whole(name, true, &parts), Some(text(b"123456789")), "{name}");
        }
        assert_eq!(whole("sha256", true, &[(Some("AA=="), 1)]), None);
        assert_eq!(whole("crc32", true, &[(None, 1)]), None);
        assert_eq!(whole("crc32", true, &[(Some("AA=="), 1)]), None);
        assert!(whole("sha1", false, &[(Some("AA=="), 1)]).unwrap().ends_with("=-1"));
    }
}
