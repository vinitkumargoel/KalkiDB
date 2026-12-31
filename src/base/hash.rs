//! MD5, for what MongoDB's protocol still builds on it: checksums of files and databases, and the names in the older
//! kind of password. Nothing here is a defence against anyone.
use aws_lc_sys::{MD5_CTX, MD5_Update};
use std::sync::OnceLock;

#[derive(Clone)]
pub struct Md5 {
    h: [u32; 4],
    buf: Vec<u8>,
    n: u64,
}
impl Md5 {
    pub fn new() -> Md5 {
        Md5 { h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476], buf: vec![], n: 0 }
    }
    fn block(h: &mut [u32; 4], p: &[u8]) {
        static K: OnceLock<[u32; 64]> = OnceLock::new();
        let k = K.get_or_init(|| std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32));
        let w: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(p[i * 4..i * 4 + 4].try_into().unwrap()));
        // four times 16 steps, which take the words in an order of their own; four steps in a row need no moves
        #[inline(always)]
        fn quarter(h: &mut [u32; 4], w: &[u32; 16], k: &[u32], at: [usize; 2], turn: [u32; 4], f: impl Fn(u32, u32, u32) -> u32) {
            let [mut a, mut b, mut c, mut d] = *h;
            let k: &[u32; 16] = k.try_into().unwrap();
            let step = |a: u32, b: u32, x: u32, i: usize| b.wrapping_add(a.wrapping_add(k[i]).wrapping_add(w[(at[0] * i + at[1]) & 15]).wrapping_add(x).rotate_left(turn[i & 3]));
            for i in [0, 4, 8, 12] {
                a = step(a, b, f(b, c, d), i);
                d = step(d, a, f(a, b, c), i + 1);
                c = step(c, d, f(d, a, b), i + 2);
                b = step(b, c, f(c, d, a), i + 3);
            }
            *h = [a, b, c, d];
        }
        let mut x = *h;
        quarter(&mut x, &w, &k[..16], [1, 0], [7, 12, 17, 22], |b, c, d| d ^ (b & (c ^ d)));
        quarter(&mut x, &w, &k[16..32], [5, 1], [5, 9, 14, 20], |b, c, d| c ^ (d & (b ^ c)));
        quarter(&mut x, &w, &k[32..48], [3, 5], [4, 11, 16, 23], |b, c, d| b ^ c ^ d);
        quarter(&mut x, &w, &k[48..], [7, 0], [6, 10, 15, 21], |b, c, d| c ^ (b | !d));
        h.iter_mut().zip(x).for_each(|(h, x)| *h = h.wrapping_add(x));
    }
    pub fn add(&mut self, mut p: &[u8]) {
        self.n += p.len() as u64;
        if !self.buf.is_empty() {
            let (a, b) = p.split_at(p.len().min(64 - self.buf.len()));
            self.buf.extend_from_slice(a);
            p = b;
            if self.buf.len() < 64 {
                return;
            }
            Self::block(&mut self.h, &self.buf);
            self.buf.clear();
        }
        let (whole, rest) = p.split_at(p.len() / 64 * 64);
        // for much at once the library has code of its own for each processor
        if whole.len() >= 1024 {
            let mut c = MD5_CTX { h: self.h, Nl: 0, Nh: 0, data: [0; 64], num: 0 };
            // SAFETY: a plain structure of our own and a slice. As these are whole blocks, nothing stays behind in `data`.
            unsafe { MD5_Update(&mut c, whole.as_ptr().cast(), whole.len() as _) };
            self.h = c.h;
        } else {
            whole.chunks_exact(64).for_each(|b| Self::block(&mut self.h, b));
        }
        self.buf.extend_from_slice(rest);
    }
    /// How far it has come, in the form filemd5 hands out: bits in whole blocks, sums, bytes left over.
    pub fn state(&self) -> Vec<u8> {
        let whole = self.n - self.buf.len() as u64;
        let mut o = [&(whole * 8).to_le_bytes()[..], &self.h.map(u32::to_le_bytes).concat(), &(self.buf.len() as u32).to_le_bytes(), &self.buf].concat();
        o.resize(Self::STATE, 0);
        o
    }
    pub const STATE: usize = 416;
    pub fn resume(s: &[u8]) -> Option<Md5> {
        let w = |i: usize| s.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let left = w(24).filter(|&n| n < 64 && s.len() == Self::STATE)? as usize;
        Some(Md5 { h: [w(8)?, w(12)?, w(16)?, w(20)?], buf: s[28..28 + left].to_vec(), n: (w(0)? as u64 | (w(4)? as u64) << 32) / 8 + left as u64 })
    }
    pub fn done(mut self) -> [u8; 16] {
        let bits = self.n * 8;
        // the rest, a one bit, and the length at the very end of a block
        let (mut end, n) = ([0; 128], self.buf.len());
        end[..n].copy_from_slice(&self.buf);
        end[n] = 0x80;
        let size = if n < 56 { 64 } else { 128 };
        end[size - 8..size].copy_from_slice(&bits.to_le_bytes());
        end[..size].chunks(64).for_each(|b| Self::block(&mut self.h, b));
        let mut o = [0; 16];
        o.chunks_mut(4).zip(self.h).for_each(|(c, x)| c.copy_from_slice(&x.to_le_bytes()));
        o
    }
}
pub fn sha256(p: &[u8]) -> [u8; 32] {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, p).as_ref().try_into().unwrap()
}
pub fn md5(p: &[u8]) -> [u8; 16] {
    let mut m = Md5::new();
    m.add(p);
    m.done()
}
pub fn hex(p: &[u8]) -> String {
    p.iter().map(|b| format!("{b:02x}")).collect()
}
/// A UUID as people write it.
pub fn uuid_text(id: &[u8]) -> String {
    let h = hex(&id[..16]);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}
/// xxHash of 64 bits with seed 0.
pub fn xxh64(p: &[u8]) -> u64 {
    const A: u64 = 0x9E3779B185EBCA87;
    const B: u64 = 0xC2B2AE3D27D4EB4F;
    const C: u64 = 0x165667B19E3779F9;
    const D: u64 = 0x85EBCA77C2B2AE63;
    const E: u64 = 0x27D4EB2F165667C5;
    let word = |p: &[u8]| u64::from_le_bytes(p[..8].try_into().unwrap());
    let round = |h: u64, w: u64| h.wrapping_add(w.wrapping_mul(B)).rotate_left(31).wrapping_mul(A);
    let mut h = E;
    let mut blocks = p.chunks_exact(32);
    if p.len() >= 32 {
        let mut v = [A.wrapping_add(B), B, 0, A.wrapping_neg()];
        for b in &mut blocks {
            v.iter_mut().zip(b.chunks_exact(8)).for_each(|(v, w)| *v = round(*v, word(w)));
        }
        h = [1, 7, 12, 18].iter().zip(v).fold(0, |h: u64, (r, v)| h.wrapping_add(v.rotate_left(*r)));
        h = v.iter().fold(h, |h, v| (h ^ round(0, *v)).wrapping_mul(A).wrapping_add(D));
    }
    h = h.wrapping_add(p.len() as u64);
    let mut words = blocks.remainder().chunks_exact(8);
    for w in &mut words {
        h = (h ^ round(0, word(w))).rotate_left(27).wrapping_mul(A).wrapping_add(D);
    }
    let mut rest = words.remainder();
    if let Some((w, r)) = rest.split_first_chunk::<4>() {
        h = (h ^ (u32::from_le_bytes(*w) as u64).wrapping_mul(A)).rotate_left(23).wrapping_mul(B).wrapping_add(C);
        rest = r;
    }
    for b in rest {
        h = (h ^ (*b as u64).wrapping_mul(E)).rotate_left(11).wrapping_mul(A);
    }
    h = (h ^ h >> 33).wrapping_mul(B);
    h = (h ^ h >> 29).wrapping_mul(C);
    h ^ h >> 32
}
/// The checksum a message may carry.
pub fn crc32c(p: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut n = 0;
            while n < 8 {
                c = c >> 1 ^ if c & 1 != 0 { 0x82F6_3B78 } else { 0 };
                n += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !p.iter().fold(!0, |c, &b| c >> 8 ^ TABLE[(c as u8 ^ b) as usize])
}

/// For keys that are hashes already.
#[derive(Default)]
pub struct Hash64(u64);
impl std::hash::Hasher for Hash64 {
    fn write(&mut self, _: &[u8]) {}
    fn write_u64(&mut self, x: u64) {
        self.0 = x;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
pub type ByHash = std::collections::HashMap<u64, u32, std::hash::BuildHasherDefault<Hash64>>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum() {
        assert_eq!(crc32c(b""), 0);
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }
    #[test]
    fn hexes() {
        assert_eq!([hex(&[]), hex(&[0x00, 0x0F, 0xFF])], ["", "000fff"]);
    }
    /// Around the length at which the padding takes a second block.
    #[test]
    fn padding() {
        for (n, sum) in [(0, "d41d8cd98f00b204e9800998ecf8427e"), (55, "04364420e25c512fd958a70738aa8f72"), (56, "668a72d5ba17f08e62dabcafad6db14b"), (64, "c1bb4f81d892b2d57947682aeb252456")] {
            assert_eq!(hex(&md5(&vec![b'x'; n])), sum, "{n}");
        }
    }
    #[test]
    fn known() {
        assert_eq!([xxh64(b""), xxh64(b"abc"), xxh64(&[b'x'; 31])], [0xEF46DB3751D8E999, 0x44BC2CF5AD770999, 0x60DD0D01083B99F0]);
        assert_eq!([xxh64(&[b'x'; 32]), xxh64(&[b'x'; 100])], [0xE2DF261FC2EC30EB, 0x92F0DE5A88A3C094]);
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        let long = b"12345678901234567890123456789012345678901234567890123456789012345678901234567890";
        assert_eq!(hex(&md5(long)), "57edf4a22be3c955ac49da2e2107b67a");
        for cut in 0..long.len() {
            let mut m = Md5::new();
            m.add(&long[..cut]);
            m = Md5::resume(&m.state()).unwrap();
            m.add(&long[cut..]);
            assert_eq!(m.done(), md5(long));
        }
        // much at once is the same as block by block
        let much: Vec<u8> = (0..5000u32).map(|i| (i * i >> 3) as u8).collect();
        let mut m = Md5::new();
        much.chunks(777).for_each(|c| m.add(c));
        assert_eq!(m.done(), md5(&much));
    }
}
