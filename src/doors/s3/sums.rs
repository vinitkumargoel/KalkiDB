//! The checksums that a sender may give along with a file, in headers or after the body.
use super::no::{No, invalid, no, not_here};
use crate::base::base64::{base64, read_base64};
use crate::base::hash::{Md5, hex};
use aws_lc_rs::digest;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Crc32,
    Crc32c,
    Crc64,
    Sha1,
    Sha256,
    Sha512,
    Md5,
    /// The header Content-MD5, which is only compared.
    ContentMd5,
}
impl Kind {
    /// The one that a header is about, by the header's name. None: it is about something else.
    pub fn of(header: &str) -> Result<Option<Kind>, No> {
        Ok(Some(match header.strip_prefix("x-amz-checksum-") {
            Some("crc32") => Kind::Crc32,
            Some("crc32c") => Kind::Crc32c,
            Some("crc64nvme") => Kind::Crc64,
            Some("sha1") => Kind::Sha1,
            Some("sha256") => Kind::Sha256,
            Some("sha512") => Kind::Sha512,
            Some("md5") => Kind::Md5,
            None if header == "content-md5" => Kind::ContentMd5,
            None | Some("algorithm" | "type" | "mode") => return Ok(None),
            // (whoever sends one believes that it is compared)
            Some(_) => return Err(not_here(&format!("the checksum {header}. It has crc32, crc32c, crc64nvme, sha1, sha256, sha512 and md5"))),
        }))
    }
    /// The one that this name stands for in small letters, among those that a program can ask for.
    pub fn named(name: &str) -> Option<Kind> {
        Kind::of(&format!("x-amz-checksum-{name}")).ok().flatten()
    }
    /// As cards call it.
    fn name(self) -> &'static str {
        match self {
            Kind::Crc32 => "crc32",
            Kind::Crc32c => "crc32c",
            Kind::Crc64 => "crc64nvme",
            Kind::Sha1 => "sha1",
            Kind::Sha256 => "sha256",
            Kind::Sha512 => "sha512",
            Kind::Md5 => "md5",
            Kind::ContentMd5 => "Content-MD5",
        }
    }
    fn len(self) -> usize {
        match self {
            Kind::Crc32 | Kind::Crc32c => 4,
            Kind::Crc64 => 8,
            Kind::Sha1 => 20,
            Kind::Sha256 => 32,
            Kind::Sha512 => 64,
            Kind::Md5 | Kind::ContentMd5 => 16,
        }
    }
    /// Reads such a checksum from a header.
    pub fn read(self, s: &str) -> Result<Vec<u8>, No> {
        let mut o = vec![];
        if read_base64(s.as_bytes(), false, &mut o).is_ok() && o.len() == self.len() {
            return Ok(o);
        }
        Err(match self {
            Kind::ContentMd5 => no("400 Bad Request", "InvalidDigest", "Content-MD5 is not an MD5 in base64."),
            _ => invalid(format!("The checksum {} is not one in base64.", self.name())),
        })
    }
}
enum Hash {
    /// The remainder so far, and the tables for its polynomial.
    Crc(u64, &'static Tables),
    Sha(digest::Context),
    Md5(Md5),
}
impl Hash {
    fn done(self, k: Kind) -> Vec<u8> {
        match self {
            Hash::Crc(c, _) if k == Kind::Crc64 => (!c).to_be_bytes().to_vec(),
            Hash::Crc(c, _) => (!c as u32).to_be_bytes().to_vec(),
            Hash::Sha(c) => c.finish().as_ref().to_vec(),
            Hash::Md5(m) => m.done().to_vec(),
        }
    }
}
/// What a sender says of the content, to be compared once all of it has come.
#[derive(Default)]
pub struct Sums {
    hashes: Vec<(Kind, Hash)>,
    said: Vec<(Kind, Vec<u8>)>,
    /// The SHA-256 in the signature of the request, in hex.
    signed: Option<(String, digest::Context)>,
}
impl Sums {
    /// Reckons this one from now on: its value comes later.
    pub fn begin(&mut self, k: Kind) {
        if self.has(k) {
            return;
        }
        let h = match k {
            Kind::Crc32 => Hash::Crc(u32::MAX as u64, &CRC32),
            Kind::Crc32c => Hash::Crc(u32::MAX as u64, &CRC32C),
            Kind::Crc64 => Hash::Crc(u64::MAX, &CRC64),
            Kind::Sha1 => Hash::Sha(digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY)),
            Kind::Sha256 => Hash::Sha(digest::Context::new(&digest::SHA256)),
            Kind::Sha512 => Hash::Sha(digest::Context::new(&digest::SHA512)),
            Kind::Md5 | Kind::ContentMd5 => Hash::Md5(Md5::new()),
        };
        self.hashes.push((k, h));
    }
    pub fn has(&self, k: Kind) -> bool {
        self.hashes.iter().any(|h| h.0 == k)
    }
    /// The content has to have this one. It must have begun before the content came.
    pub fn expect(&mut self, k: Kind, value: Vec<u8>) {
        self.said.push((k, value));
    }
    /// The signature of the request covers this SHA-256.
    pub fn signed(&mut self, hex: &str) {
        self.signed = Some((hex.into(), digest::Context::new(&digest::SHA256)));
    }
    pub fn add(&mut self, p: &[u8]) {
        if let Some((_, c)) = &mut self.signed {
            c.update(p);
        }
        for (_, h) in &mut self.hashes {
            match h {
                Hash::Crc(c, t) => *c = crc(t, *c, p),
                Hash::Sha(c) => c.update(p),
                Hash::Md5(m) => m.add(p),
            }
        }
    }
    /// One of this kind for content that comes from here, where nobody says what it has to be.
    pub fn of_own(k: Kind) -> Sums {
        let mut s = Sums::default();
        s.begin(k);
        s
    }
    /// What the content has come to, with nothing to compare.
    pub fn done(self) -> Vec<(String, String)> {
        self.hashes.into_iter().map(|(k, h)| (k.name().to_string(), base64(&h.done(k)))).collect()
    }
    /// Compares them, and gives those that a card keeps: its name and its value in base64.
    pub fn check(self) -> Result<Vec<(String, String)>, No> {
        if self.signed.is_some_and(|(s, c)| hex(c.finish().as_ref()) != s) {
            return Err(no("400 Bad Request", "XAmzContentSHA256Mismatch", "The content is not the one that was signed."));
        }
        let mut o = vec![];
        for (k, h) in self.hashes {
            let is = h.done(k);
            let mut said = self.said.iter().filter(|s| s.0 == k).peekable();
            if said.peek().is_none() || said.any(|s| s.1 != is) {
                return Err(no("400 Bad Request", "BadDigest", format!("The content does not have the {} that was sent with it.", k.name())));
            }
            if k != Kind::ContentMd5 {
                o.push((k.name().to_string(), base64(&is)));
            }
        }
        Ok(o)
    }
}

/// For 16 bytes at a time: table n has what a byte comes to when n more bytes follow it.
type Tables = [[u64; 256]; 16];
static CRC32: Tables = tables(0xEDB8_8320);
static CRC32C: Tables = tables(0x82F6_3B78);
/// The polynomial of NVMe, which Amazon's programs use.
static CRC64: Tables = tables(0x9A6C_9329_AC4B_C9B5);

const fn tables(poly: u64) -> Tables {
    let mut t = [[0; 256]; 16];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut n) = (i as u64, 0);
        while n < 8 {
            c = c >> 1 ^ if c & 1 != 0 { poly } else { 0 };
            n += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut n = 1;
    while n < 16 {
        i = 0;
        while i < 256 {
            let c = t[n - 1][i];
            t[n][i] = c >> 8 ^ t[0][(c & 255) as usize];
            i += 1;
        }
        n += 1;
    }
    t
}
/// The CRC32 of these bytes after others whose CRC32 was `was`.
pub fn crc32(was: u32, p: &[u8]) -> u32 {
    !(crc(&CRC32, !was as u64, p) as u32)
}
/// A remainder of 32 bits stands in the lower half, so that one function does both sizes.
fn crc(t: &Tables, mut c: u64, p: &[u8]) -> u64 {
    let (sixteens, rest) = p.as_chunks::<16>();
    for b in sixteens {
        let x = (u128::from_le_bytes(*b) ^ c as u128).to_le_bytes();
        c = 0;
        for i in 0..16 {
            c ^= t[15 - i][x[i] as usize];
        }
    }
    rest.iter().fold(c, |c, b| c >> 8 ^ t[0][(c as u8 ^ b) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Kind; 8] = [Kind::Crc32, Kind::Crc32c, Kind::Crc64, Kind::Sha1, Kind::Sha256, Kind::Md5, Kind::Sha512, Kind::ContentMd5];

    /// The sums of "123456789", as the lists of checksums have them.
    #[test]
    fn known() {
        let of = |h: &[u8]| base64(h);
        let said = [
            of(&0xCBF4_3926u32.to_be_bytes()),
            of(&0xE306_9283u32.to_be_bytes()),
            of(&0xAE8B_1486_0A79_9888u64.to_be_bytes()),
            "98O8HYCOBHMq32eZZczDTKeuNEE=".into(),
            "FeKw08M4keuw8e9gnsQZQgwg4yDOlMZfvIwzEkSOsiU=".into(),
            "JfnnlDI7RTiF9RgfG2JNCw==".into(),
            "2eZ2LdHI6vbWGzxhkvxAjU1tXxF20MKRabwk5xw/J0rSf81YEbMT1oH35V7ALXPUmclUVba1u1A6z1dPuo/+hQ==".into(),
            "JfnnlDI7RTiF9RgfG2JNCw==".into(),
        ];
        let mut s = Sums::default();
        for (k, v) in ALL.into_iter().zip(&said) {
            s.begin(k);
            s.expect(k, k.read(v).unwrap());
        }
        s.add(b"1234");
        s.add(b"");
        s.add(b"56789");
        let o = s.check().unwrap();
        assert_eq!(o.iter().map(|x| &x.1).collect::<Vec<_>>(), said[..7].iter().collect::<Vec<_>>());
        assert_eq!(o[2].0, "crc64nvme");
    }
    /// Without anything to compare, the value is the same.
    #[test]
    fn of_our_own() {
        let mut s = Sums::of_own(Kind::named("crc32").unwrap());
        s.add(b"123456789");
        assert_eq!(s.done(), [("crc32".to_string(), base64(&0xCBF4_3926u32.to_be_bytes()))]);
        assert!(Kind::named("type").is_none() && Kind::named("crc16").is_none());
    }
    /// The same whether it comes in one go or byte by byte.
    #[test]
    fn cuts() {
        let p: Vec<u8> = (0..1000u32).map(|i| (i * i >> 3) as u8).collect();
        for t in [&CRC32, &CRC32C, &CRC64] {
            let one = p.chunks(1).fold(!0 >> 32, |c, b| crc(t, c, b));
            for cut in [0, 1, 15, 16, 17, 500, 999] {
                assert_eq!(crc(t, crc(t, !0 >> 32, &p[..cut]), &p[cut..]), one, "{cut}");
            }
        }
        assert_eq!(!crc(&CRC32C, u32::MAX as u64, &p) as u32, crate::base::hash::crc32c(&p));
    }
    #[test]
    fn wrong() {
        for k in ALL {
            let mut s = Sums::default();
            s.begin(k);
            s.expect(k, vec![0; k.len()]);
            s.add(b"x");
            assert_eq!(s.check().unwrap_err().code, "BadDigest");
            // one that was promised and never came
            let mut s = Sums::default();
            s.begin(k);
            assert!(s.check().is_err());
            assert!(["", "x", "====", "AAAAAAA=", "ü"].iter().all(|v| k.read(v).is_err()));
        }
        assert!(Kind::of("x-amz-checksum-type").unwrap().is_none() && Kind::of("x-amz-checksum-new").is_err());
    }
    /// Run by hand: cargo test --release speed_of_sums -- --ignored --nocapture
    #[test]
    #[ignore = "only prints numbers"]
    fn speed_of_sums() {
        let p = vec![7u8; 256 << 10];
        for k in ALL {
            let mut s = Sums::default();
            s.begin(k);
            let t = std::time::Instant::now();
            (0..4096).for_each(|_| s.add(&p));
            println!("{}: {:.2} GB/s", k.name(), 4096.0 * p.len() as f64 / 1e9 / t.elapsed().as_secs_f64());
        }
    }
}
