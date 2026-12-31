//! Writing documents.
use super::{BIN, BOOL, DATE, DOC, DOUBLE, EMPTY, El, I32, I64, STR, iter};

/// BSON writer methods on a plain byte vector.
pub trait Write {
    fn raw(&mut self, t: u8, key: &[u8], v: &[u8]);
    fn el(&mut self, e: &El);
    fn i32(&mut self, key: &str, v: i32);
    fn i64(&mut self, key: &str, v: i64);
    /// The smallest of int, long that holds v (as MongoDB reports counts).
    fn int(&mut self, key: &str, v: i64);
    fn f64(&mut self, key: &str, v: f64);
    fn bool(&mut self, key: &str, v: bool);
    fn date(&mut self, key: &str, ms: i64);
    fn str(&mut self, key: &str, s: &str);
    fn doc(&mut self, key: &str, d: &[u8]);
    /// A binary field, written straight into the buffer. Not for subtype 2, as binary().
    fn bin(&mut self, key: &str, sub: u8, b: &[u8]);
    fn begin(&mut self) -> usize;
    fn begin_el(&mut self, t: u8, key: &[u8]) -> usize;
    fn end(&mut self, at: usize);
}
impl Write for Vec<u8> {
    #[inline]
    fn raw(&mut self, t: u8, key: &[u8], v: &[u8]) {
        debug_assert!(!key.contains(&0), "a field name with a NUL byte");
        self.reserve(key.len() + v.len() + 2);
        self.push(t);
        self.extend_from_slice(key);
        self.push(0);
        self.extend_from_slice(v);
    }
    fn el(&mut self, e: &El) {
        self.raw(e.t, e.key, e.v);
    }
    fn i32(&mut self, key: &str, v: i32) {
        self.raw(I32, key.as_bytes(), &v.to_le_bytes());
    }
    fn i64(&mut self, key: &str, v: i64) {
        self.raw(I64, key.as_bytes(), &v.to_le_bytes());
    }
    fn int(&mut self, key: &str, v: i64) {
        match i32::try_from(v) {
            Ok(i) => self.i32(key, i),
            Err(_) => self.i64(key, v),
        }
    }
    fn f64(&mut self, key: &str, v: f64) {
        self.raw(DOUBLE, key.as_bytes(), &v.to_le_bytes());
    }
    fn bool(&mut self, key: &str, v: bool) {
        self.raw(BOOL, key.as_bytes(), &[v as u8]);
    }
    fn date(&mut self, key: &str, ms: i64) {
        self.raw(DATE, key.as_bytes(), &ms.to_le_bytes());
    }
    fn str(&mut self, key: &str, s: &str) {
        self.raw(STR, key.as_bytes(), &(s.len() as i32 + 1).to_le_bytes());
        self.extend_from_slice(s.as_bytes());
        self.push(0);
    }
    fn doc(&mut self, key: &str, d: &[u8]) {
        self.raw(DOC, key.as_bytes(), d);
    }
    fn bin(&mut self, key: &str, sub: u8, b: &[u8]) {
        self.reserve(key.len() + b.len() + 7);
        self.raw(BIN, key.as_bytes(), &(b.len() as i32).to_le_bytes());
        self.push(sub);
        self.extend_from_slice(b);
    }
    fn begin(&mut self) -> usize {
        self.extend_from_slice(&[0; 4]);
        self.len() - 4
    }
    fn begin_el(&mut self, t: u8, key: &[u8]) -> usize {
        self.raw(t, key, &[]);
        self.begin()
    }
    fn end(&mut self, at: usize) {
        self.push(0);
        let n = (self.len() - at) as u32;
        self[at..at + 4].copy_from_slice(&n.to_le_bytes());
    }
}

/// Builds one document.
pub fn doc(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    f(&mut o);
    o.end(d);
    o
}
/// A document of one field.
pub fn doc_of(name: &str, t: u8, v: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.raw(t, name.as_bytes(), v);
    o.end(d);
    o
}

/// Decimal digits of an array index, without allocating.
pub struct Idx([u8; 10], usize);
pub fn idx(mut n: usize) -> Idx {
    let mut b = [0; 10];
    let mut i = 10;
    loop {
        i -= 1;
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 || i == 0 {
            return Idx(b, i);
        }
    }
}
impl std::ops::Deref for Idx {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0[self.1..]
    }
}
/// Copies doc into o with the field at a path set, or taken out.
pub fn set_path(doc: &[u8], segs: &[Box<[u8]>], v: Option<&El>, o: &mut Vec<u8>) {
    let d = o.begin();
    let mut done = false;
    let mut fields = iter(doc);
    while let Some(e) = fields.next_or_hole() {
        if *e.key != *segs[0] {
            o.el(&e);
            continue;
        }
        done = true;
        if segs.len() == 1 {
            if let Some(v) = v {
                o.raw(v.t, e.key, v.v);
            }
        } else {
            o.raw(DOC, e.key, &[]);
            set_path(if e.t == DOC { e.v } else { EMPTY }, &segs[1..], v, o);
        }
    }
    if !done && let Some(v) = v {
        if segs.len() == 1 {
            o.raw(v.t, &segs[0], v.v);
        } else {
            o.raw(DOC, &segs[0], &[]);
            set_path(EMPTY, &segs[1..], Some(v), o);
        }
    }
    o.end(d);
}
