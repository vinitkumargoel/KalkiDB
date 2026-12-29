//! Copied word for word from src/bson.rs: what finding a field needs. The whole file would bring half of the database along.
pub const MISSING: u8 = 0x00; // never on the wire: "no such field"
pub const DOUBLE: u8 = 0x01;
pub const STR: u8 = 0x02;
pub const DOC: u8 = 0x03;
pub const ARRAY: u8 = 0x04;
pub const BIN: u8 = 0x05;
pub const UNDEF: u8 = 0x06;
pub const OID: u8 = 0x07;
pub const BOOL: u8 = 0x08;
pub const DATE: u8 = 0x09;
pub const NULL: u8 = 0x0A;
pub const REGEX: u8 = 0x0B;
pub const DBPTR: u8 = 0x0C;
pub const CODE: u8 = 0x0D;
pub const SYMBOL: u8 = 0x0E;
pub const CODEWS: u8 = 0x0F;
pub const I32: u8 = 0x10;
pub const TS: u8 = 0x11;
pub const I64: u8 = 0x12;
pub const DEC: u8 = 0x13;
pub const MINKEY: u8 = 0xFF;
pub const MAXKEY: u8 = 0x7F;
pub fn rd32(p: &[u8]) -> u32 {
    u32::from_le_bytes(p[..4].try_into().unwrap())
}
pub fn rd64(p: &[u8]) -> u64 {
    u64::from_le_bytes(p[..8].try_into().unwrap())
}
/// Position of the first NUL byte.
#[inline]
pub fn nul(p: &[u8]) -> Option<usize> {
    memchr(0, p)
}
/// a == b, without a call for what is short, as names and most values are.
#[inline(always)]
pub fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    let n = a.len();
    if n != b.len() {
        return false;
    }
    // short ones by their first and last bytes, which may overlap
    match n {
        8..=16 => rd64(a) == rd64(b) && rd64(&a[n - 8..]) == rd64(&b[n - 8..]),
        4..8 => rd32(a) == rd32(b) && rd32(&a[n - 4..]) == rd32(&b[n - 4..]),
        0..4 => n == 0 || a[0] == b[0] && a[n / 2] == b[n / 2] && a[n - 1] == b[n - 1],
        _ => rd64(a) == rd64(b) && a == b,
    }
}
/// Marks zero bytes in a word. Only the lowest mark is sure to be one.
#[inline(always)]
fn zeros(w: u64) -> u64 {
    w.wrapping_sub(0x0101_0101_0101_0101) & !w & 0x8080_8080_8080_8080
}
/// Position of the first byte b.
#[inline]
pub fn memchr(b: u8, p: &[u8]) -> Option<usize> {
    // It is often near, as after field names and words, and then eight bytes at once beat a call. The lowest bit set in
    // zeros() is that of the first zero byte.
    let mut at = 0;
    while let Some(w) = p.get(at..at + 8).filter(|_| at < 16) {
        let z = zeros(rd64(w) ^ u64::from_le_bytes([b; 8]));
        if z != 0 {
            return Some(at + z.trailing_zeros() as usize / 8);
        }
        at += 8;
    }
    let rest = &p[at..];
    if rest.len() < 8 {
        return rest.iter().position(|&x| x == b).map(|i| at + i);
    }
    // SAFETY: the pointer and length describe rest.
    let r = unsafe { libc::memchr(rest.as_ptr().cast(), b as i32, rest.len()) };
    (!r.is_null()).then(|| r as usize - p.as_ptr() as usize)
}
#[derive(Clone, Copy, Debug)]
pub struct El<'a> {
    pub t: u8,
    pub key: &'a [u8],
    pub v: &'a [u8],
}
/// Size of a value of the given type, or None when it does not fit in v.
#[inline(always)]
fn val_size(t: u8, v: &[u8]) -> Option<usize> {
    let n = match t {
        DOUBLE | DATE | TS | I64 => 8,
        I32 => 4,
        OID => 12,
        BOOL => 1,
        STR if v.len() >= 5 => {
            let s = rd32(v) as usize;
            if s < 1 || s > v.len() - 4 || v[4 + s - 1] != 0 {
                return None;
            }
            4 + s
        }
        DOC | ARRAY if v.len() >= 5 && rd32(v) >= 5 => rd32(v) as usize,
        _ => own_size(t, v)?,
    };
    (n <= v.len()).then_some(n)
}
/// The same for a value that says itself how long it is. The result may be more than there is.
#[inline(never)]
fn own_size(t: u8, v: &[u8]) -> Option<usize> {
    Some(match t {
        STR | CODE | SYMBOL | DBPTR => {
            if v.len() < 5 {
                return None;
            }
            let s = rd32(v) as usize;
            if s < 1 || s > v.len() - 4 || v[4 + s - 1] != 0 {
                return None;
            }
            4 + s + if t == DBPTR { 12 } else { 0 }
        }
        UNDEF | NULL | MINKEY | MAXKEY => 0,
        DEC => 16,
        DOC | ARRAY | CODEWS => {
            if v.len() < 5 {
                return None;
            }
            let n = rd32(v) as usize;
            if n < 5 {
                return None;
            }
            n
        }
        BIN => {
            if v.len() < 5 {
                return None;
            }
            5 + rd32(v) as usize
        }
        REGEX => {
            let a = nul(v)? + 1;
            a + nul(&v[a..])? + 1
        }
        _ => return None,
    })
}
/// Iterates over the elements of a document. Anything else, such as a number's bytes, reads as an empty one.
#[derive(Clone)]
pub struct Iter<'a> {
    pub rest: &'a [u8],
}
#[inline]
pub fn iter(doc: &[u8]) -> Iter<'_> {
    let n = doc.first_chunk().map_or(0, |n| u32::from_le_bytes(*n) as usize);
    Iter { rest: doc.get(4..n.wrapping_sub(1)).unwrap_or(&[]) }
}
impl<'a> Iter<'a> {
    /// next(), for the loops that must not pay for a call for each element.
    #[inline(always)]
    fn step(&mut self) -> Option<El<'a>> {
        let (&t, p) = self.rest.split_first()?;
        let k = nul(p)?;
        let (key, v) = (&p[..k], &p[k + 1..]);
        let n = val_size(t, v)?;
        self.rest = &v[n..];
        Some(El { t, key, v: &v[..n] })
    }
}
/// The first field with this name. Most of the time of a scan goes by in here, so it looks at eight bytes of a name at once.
pub fn get<'a>(doc: &'a [u8], key: &[u8]) -> Option<El<'a>> {
    let d = iter(doc).rest;
    // the name with the zero byte behind it, or its first eight bytes
    let (want, mask) = match key.first_chunk() {
        Some(k) => (u64::from_le_bytes(*k), u64::MAX),
        None => (key.iter().rev().fold(0, |w, &b| w << 8 | b as u64), u64::MAX >> (56 - 8 * key.len())),
    };
    let mut i = 0;
    while let Some(w) = d.get(i + 1..i + 9) {
        let w = rd64(w);
        // Byte by byte and not with zeros(): documents of one kind have names of the same lengths, and where the processor
        // guesses the way through a loop it need not wait for the length to go on.
        let mut name = 0;
        while name < 8 && w >> (8 * name) & 0xFF != 0 {
            name += 1;
        }
        if name == 8 {
            name += nul(&d[i + 9..])?;
        }
        let v = &d[i + name + 2..];
        let n = val_size(d[i], v)?;
        if w & mask == want && name == key.len() && (name <= 8 || d[i + 1..].starts_with(key)) {
            return Some(El { t: d[i], key: &d[i + 1..i + 1 + name], v: &v[..n] });
        }
        i += name + 2 + n;
    }
    // one of the last few
    let mut it = Iter { rest: &d[i..] };
    while let Some(e) = it.step() {
        if same_bytes(e.key, key) {
            return Some(e);
        }
    }
    None
}

/// Only so that src/compress.rs compiles: it writes its statistics with this.
pub trait Write {
    fn begin_el(&mut self, t: u8, key: &[u8]) -> usize;
    fn i64(&mut self, key: &str, v: i64);
    fn end(&mut self, at: usize);
}
impl Write for Vec<u8> {
    fn begin_el(&mut self, _: u8, _: &[u8]) -> usize {
        0
    }
    fn i64(&mut self, _: &str, _: i64) {}
    fn end(&mut self, _: usize) {}
}
