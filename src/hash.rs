//! MD5, for what MongoDB's protocol still builds on it: checksums of files and databases, and the names in the older
//! kind of password. Nothing here is a defence against anyone.
use std::sync::OnceLock;

#[derive(Clone)]
pub struct Md5 {
    h: [u32; 4],
    buf: Vec<u8>,
    n: u64,
}
impl Md5 {
    pub fn new() -> Md5 {
        Md5 { h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476], buf: Vec::with_capacity(64), n: 0 }
    }
    fn block(h: &mut [u32; 4], p: &[u8]) {
        const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
        static K: OnceLock<[u32; 64]> = OnceLock::new();
        let k = K.get_or_init(|| std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32));
        let w: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(p[i * 4..i * 4 + 4].try_into().unwrap()));
        let [mut a, mut b, mut c, mut d] = *h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, 5 * i + 1),
                2 => (b ^ c ^ d, 3 * i + 5),
                _ => (c ^ (b | !d), 7 * i),
            };
            let x = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(w[g % 16]);
            (a, d, c, b) = (d, c, b, b.wrapping_add(x.rotate_left(S[i / 16][i % 4])));
        }
        h.iter_mut().zip([a, b, c, d]).for_each(|(x, y)| *x = x.wrapping_add(y));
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
        let mut whole = p.chunks_exact(64);
        whole.by_ref().for_each(|b| Self::block(&mut self.h, b));
        self.buf.extend_from_slice(whole.remainder());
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
        let mut end = vec![0x80];
        end.resize(1 + (119 - self.buf.len()) % 64, 0);
        end.extend_from_slice(&bits.to_le_bytes());
        self.add(&end);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum() {
        assert_eq!(crc32c(b""), 0);
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }
    #[test]
    fn known() {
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
    }
}
