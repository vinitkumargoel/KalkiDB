//! BSON: reading and ordering here, and in the folder writing, values, hashes and the encoding of keys.
use crate::base::err::{INVALID_UUID, Res, TYPE, bad, err};
use crate::types::collation;
use crate::types::dec::Dec;
use std::cmp::Ordering;

pub mod holes;
mod encode;
mod hash;
mod value;
mod write;
pub use encode::*;
pub use hash::*;
pub use value::*;
pub use write::*;

/// The most bytes that a document may have, and a message.
pub const MAX_DOC: usize = 16_777_216;
pub const MAX_MSG: usize = 48_000_000;

pub const MAX_DEPTH: usize = 180;
/// The deepest nesting of a message.
const DEEPEST: usize = 200;
/// The deepest nesting of what a query makes and sends back. Clients differ in what they take, so it is a bit above
/// that of messages, and low enough for every walk through a document to be safe.
pub const MADE: usize = 250;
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
/// Never on the wire either, and only in documents between two stages: keeps the place of a field that one has taken away and a later
/// one sets again. Whoever reads a document doesn't see it; see holes.rs.
pub const HOLE: u8 = 0x7E;
pub const EMPTY: &[u8] = &[5, 0, 0, 0, 0];

#[inline]
pub fn rd32(p: &[u8]) -> u32 {
    u32::from_le_bytes(p[..4].try_into().unwrap())
}
#[inline]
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
    crate::base::sys::find_byte(rest, b).map(|i| at + i)
}

#[derive(Clone, Copy, Debug)]
pub struct El<'a> {
    pub t: u8,
    pub key: &'a [u8],
    pub v: &'a [u8],
}

/// Size of a value of the given type, or None when it does not fit in v.
#[inline(always)]
pub(super) fn val_size(t: u8, v: &[u8]) -> Option<usize> {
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
/// The same for elements that have no document around them.
pub fn elements(p: &[u8]) -> Iter<'_> {
    Iter { rest: p }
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
    /// Goes on behind a place that is kept, if that is what comes here.
    #[cold]
    fn hole(&mut self) -> Option<El<'a>> {
        let (_, p) = self.rest.split_first().filter(|x| *x.0 == HOLE)?;
        let k = nul(p)?;
        self.rest = &p[k + 1..];
        Some(El { t: HOLE, key: &p[..k], v: &[] })
    }
    /// next(), which also gives the places that are kept.
    pub fn next_or_hole(&mut self) -> Option<El<'a>> {
        self.step().or_else(|| self.hole())
    }
    #[cold]
    fn past_holes(&mut self) -> Option<El<'a>> {
        while self.hole().is_some() {}
        self.step()
    }
}
impl<'a> Iterator for Iter<'a> {
    type Item = El<'a>;
    #[inline]
    fn next(&mut self) -> Option<El<'a>> {
        match self.step() {
            None if !self.rest.is_empty() => self.past_holes(),
            e => e,
        }
    }
}

/// What keeps a document from being taken.
#[derive(Debug, PartialEq)]
pub enum Fault {
    /// It isn't BSON: whatever sent it can't be trusted to have meant anything.
    Broken,
    /// Nested too deeply, at this path.
    Deep(String),
    /// Binary data at this path that claims to be a column and isn't one.
    Column(String),
}
/// Checks that p starts with a well-formed document from this server's own files and returns it.
pub fn validate(p: &[u8]) -> Result<&[u8], Fault> {
    check(p, 0, false)
}
/// Checks that p starts with a document fit to be taken from a client and returns it.
pub fn validate_sent(p: &[u8]) -> Result<&[u8], Fault> {
    check(p, 0, true)
}
fn check(p: &[u8], depth: usize, sent: bool) -> Result<&[u8], Fault> {
    if depth > DEEPEST {
        return Err(Fault::Deep(String::new()));
    }
    let n = p.first_chunk().map_or(0, |n| u32::from_le_bytes(*n) as usize);
    if n < 5 || n > p.len() || p[n - 1] != 0 {
        return Err(Fault::Broken);
    }
    let mut it = iter(p);
    while let Some(e) = it.step() {
        let inner = match e.t {
            DOC | ARRAY => e.v,
            CODEWS => scope(e.v).ok_or(Fault::Broken)?.1,
            BOOL if e.v[0] > 1 => return Err(Fault::Broken),
            BIN if sent && e.v[4] == 7 && !column(&e.v[5..], depth) => return Err(Fault::Column(String::from_utf8_lossy(e.key).into_owned())),
            _ => continue,
        };
        // the inner size must fill the element exactly
        if check(inner, depth + 1, sent).map_err(|f| under(&e, f))?.len() != inner.len() {
            return Err(Fault::Broken);
        }
    }
    if it.rest.is_empty() { Ok(&p[..n]) } else { Err(Fault::Broken) }
}
#[cold]
fn under(e: &El, f: Fault) -> Fault {
    let at = |p: String| if p.is_empty() { String::from_utf8_lossy(e.key).into_owned() } else { format!("{}.{p}", String::from_utf8_lossy(e.key)) };
    match f {
        Fault::Broken => Fault::Broken,
        Fault::Deep(p) => Fault::Deep(at(p)),
        Fault::Column(p) => Fault::Column(at(p)),
    }
}
/// Takes the value of code with a scope apart: the code, as a string's value, and the scope.
pub fn scope(v: &[u8]) -> Option<(&[u8], &[u8])> {
    let v = v.get(4..)?;
    let n = val_size(STR, v)?;
    Some(v.split_at(n))
}
/// The text and the scope of a value of that kind, which has been checked.
pub fn code_of<'a>(e: &El<'a>) -> (&'a [u8], El<'a>) {
    let (code, inner) = scope(e.v).unwrap_or((b"\x01\0\0\0\0", EMPTY));
    (&code[4..code.len() - 1], El { t: DOC, key: b"", v: inner })
}
/// Is this a column of values, in the compressed form that time series buckets have? `depth`: of the document that has it.
/// The documents in it may have columns again.
#[cold]
fn column(mut p: &[u8], depth: usize) -> bool {
    // a value as it is, without a name
    fn plain(p: &[u8], depth: usize) -> Option<&[u8]> {
        let (&t, v) = p.split_first()?;
        let v = v.strip_prefix(&[0])?;
        let n = val_size(t, v)?;
        let ok = match t {
            DOC | ARRAY => check(&v[..n], depth + 1, true).is_ok_and(|d| d.len() == n),
            BOOL => v[0] < 2,
            CODEWS => scope(&v[..n]).is_some_and(|(_, d)| check(d, depth + 1, true).is_ok_and(|c| c.len() == d.len())),
            _ => true,
        };
        ok.then_some(&v[n..])
    }
    // up to 16 blocks of 8 bytes, each with the differences between values
    fn blocks(p: &[u8]) -> Option<&[u8]> {
        p.get(1 + 8 * (p[0] as usize % 16 + 1)..)
    }
    loop {
        let rest = match p.first() {
            None => return false,
            Some(0) => return p.len() == 1,
            Some(0x80..=0xEF) => blocks(p),
            // documents taken apart: one to go by, then blocks for each of its fields
            Some(0xF0..=0xF2) => (|| {
                let d = check(&p[1..], depth + 1, true).ok()?;
                let mut q = &p[1 + d.len()..];
                loop {
                    match q.first()? {
                        0 => return Some(&q[1..]),
                        0x80..=0xEF => q = blocks(q)?,
                        _ => q = plain(q, depth)?,
                    }
                }
            })(),
            _ => plain(p, depth),
        };
        match rest {
            Some(r) => p = r,
            None => return false,
        }
    }
}

/// Is something in a document nested deeper than stored ones may be?
pub fn too_deep(doc: &[u8]) -> bool {
    deeper(doc, MAX_DEPTH)
}
/// Is something in a computed document nested too deeply to go on with?
pub fn runs_deep(doc: &[u8]) -> bool {
    deeper(doc, MADE)
}
pub fn deeper(doc: &[u8], most: usize) -> bool {
    fn go(d: &[u8], left: usize) -> bool {
        // a level takes 7 bytes at least, so small documents need no look inside
        d.len() / 7 >= left && (left == 0 || iter(d).any(|e| matches!(e.t, DOC | ARRAY) && go(e.v, left - 1)))
    }
    go(doc, most)
}

/// The last `n` bytes of p, seven at most, with zeros behind them.
#[inline(always)]
fn last(p: &[u8], n: usize) -> u64 {
    match p.last_chunk() {
        Some(w) => u64::from_le_bytes(*w) >> 8 >> (56 - 8 * n),
        None => p[p.len() - n..].iter().rev().fold(0, |w, &b| w << 8 | b as u64),
    }
}
/// The size of a value behind its name, where a field that isn't there may keep its place.
#[inline(always)]
fn size_at(t: u8, v: &[u8]) -> Option<usize> {
    #[cold]
    fn none(t: u8) -> Option<usize> {
        (t == HOLE).then_some(0)
    }
    val_size(t, v).or_else(|| none(t))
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
        let n = size_at(d[i], v)?;
        if w & mask == want && name == key.len() && d[i] != HOLE && (name <= 8 || d[i + 1..].starts_with(key)) {
            return Some(El { t: d[i], key: &d[i + 1..i + 1 + name], v: &v[..n] });
        }
        i += name + 2 + n;
    }
    // One of the last few, whose name can't have eight bytes. Small documents in others are often no longer than this.
    while i < d.len() {
        // with the four bytes before the fields, so that there are eight; a name that doesn't end is found to be too long below
        let w = last(&doc[..4 + d.len()], d.len() - i - 1);
        let name = zeros(w).trailing_zeros() as usize / 8;
        let v = d.get(i + name + 2..)?;
        let n = size_at(d[i], v)?;
        if w & mask == want && name == key.len() && d[i] != HOLE {
            return Some(El { t: d[i], key: &d[i + 1..i + 1 + name], v: &v[..n] });
        }
        i += name + 2 + n;
    }
    None
}
/// Names to look for together, each with its first eight bytes.
pub struct Names<'k>(Vec<(u64, &'k [u8])>);
impl<'k> Names<'k> {
    /// So many at most.
    pub const MOST: usize = 64;
    /// They all have to differ.
    pub fn new(names: impl Iterator<Item = &'k [u8]>) -> Names<'k> {
        Names(names.map(|k| (k.iter().take(8).rev().fold(0, |w, &b| w << 8 | b as u64), k)).collect())
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// The first fields with these names, found in one walk, which goes as in `get`: `out` has a place for each.
    pub fn get<'a>(&self, doc: &'a [u8], out: &mut [El<'a>]) {
        if let [(_, one)] = self.0[..] {
            out[0] = get(doc, one).unwrap_or(El::MISSING);
            return;
        }
        out.fill(El::MISSING);
        let (d, mut left) = (iter(doc).rest, self.0.len() as u32);
        let mut met = 0u64;
        let mut i = 0;
        while left > 0
            && let Some(w) = d.get(i + 1..i + 9)
        {
            let w = rd64(w);
            let mut name = 0;
            while name < 8 && w >> (8 * name) & 0xFF != 0 {
                name += 1;
            }
            let begin = if name == 8 { w } else { w & ((1 << (8 * name)) - 1) };
            if name == 8 {
                let Some(n) = nul(&d[i + 9..]) else { return };
                name += n;
            }
            let v = &d[i + name + 2..];
            let Some(n) = size_at(d[i], v) else { return };
            for (k, (want, key)) in self.0.iter().enumerate() {
                if *want == begin && name == key.len() && d[i] != HOLE && met >> k & 1 == 0 && (name <= 8 || d[i + 1..].starts_with(key)) {
                    out[k] = El { t: d[i], key: &d[i + 1..i + 1 + name], v: &v[..n] };
                    met |= 1 << k;
                    left -= 1;
                    break;
                }
            }
            i += name + 2 + n;
        }
        // one of the last few
        if left > 0 {
            for e in (Iter { rest: &d[i..] }) {
                if let Some(k) = self.0.iter().position(|(_, key)| same_bytes(key, e.key)).filter(|k| met >> k & 1 == 0) {
                    out[k] = e;
                    met |= 1 << k;
                }
            }
        }
    }
}
/// Follows a dotted path through documents only (no arrays).
pub fn get_path<'a>(doc: &'a [u8], path: &[u8]) -> Option<El<'a>> {
    let mut d = doc;
    let mut segs = path.split(|&b| b == b'.').peekable();
    while let Some(s) = segs.next() {
        let e = get(d, s)?;
        if segs.peek().is_none() {
            return Some(e);
        }
        if e.t != DOC && e.t != ARRAY {
            return None;
        }
        d = e.v;
    }
    None
}
pub fn opt_doc<'a>(doc: &'a [u8], key: &str) -> &'a [u8] {
    match get(doc, key.as_bytes()) {
        Some(e) if e.t == DOC => e.v,
        _ => EMPTY,
    }
}
pub fn opt_bool(doc: &[u8], key: &str, default: bool) -> bool {
    get(doc, key.as_bytes()).map_or(default, |e| e.truthy())
}
pub fn opt_int(doc: &[u8], key: &str, default: i64) -> i64 {
    get(doc, key.as_bytes()).filter(|e| e.is_num()).map_or(default, |e| e.whole())
}
pub fn opt_str<'a>(doc: &'a [u8], key: &str) -> Option<&'a str> {
    get(doc, key.as_bytes()).and_then(|e| e.as_str())
}
pub fn is_empty(doc: &[u8]) -> bool {
    doc.len() <= 5
}

/// Canonical type order, as MongoDB sorts values of different types.
#[inline]
pub fn class(t: u8) -> u8 {
    static OF: [u8; 256] = {
        let mut a = [0; 256];
        let mut t = 0;
        while t < 256 {
            a[t] = class_of(t as u8);
            t += 1;
        }
        a
    };
    OF[t as usize]
}
const fn class_of(t: u8) -> u8 {
    match t {
        MINKEY => 1,
        MISSING | UNDEF => 3,
        NULL => 5,
        DOUBLE | I32 | I64 | DEC => 10,
        STR | SYMBOL => 15,
        DOC => 20,
        ARRAY => 25,
        BIN => 30,
        OID => 35,
        BOOL => 40,
        DATE => 45,
        TS => 47,
        REGEX => 50,
        DBPTR => 55,
        CODE => 60,
        CODEWS => 65,
        MAXKEY => 127,
        _ => 100,
    }
}
pub fn type_name(t: u8) -> &'static str {
    match t {
        MISSING => "missing",
        DOUBLE => "double",
        STR => "string",
        DOC => "object",
        ARRAY => "array",
        BIN => "binData",
        UNDEF => "undefined",
        OID => "objectId",
        BOOL => "bool",
        DATE => "date",
        NULL => "null",
        REGEX => "regex",
        DBPTR => "dbPointer",
        CODE => "javascript",
        SYMBOL => "symbol",
        CODEWS => "javascriptWithScope",
        I32 => "int",
        TS => "timestamp",
        I64 => "long",
        DEC => "decimal",
        MINKEY => "minKey",
        _ => "maxKey",
    }
}
pub fn type_code(name: &str) -> Option<u8> {
    (0..=0x13u8).chain([MINKEY, MAXKEY]).find(|&t| t != 0 && type_name(t) == name)
}

fn cmp_f64(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.partial_cmp(&b).unwrap(),
    }
}
/// Exact comparison of an integer with a double.
fn cmp_i64_f64(a: i64, b: f64) -> Ordering {
    if b.is_nan() {
        return Ordering::Greater;
    }
    if b >= 9223372036854775808.0 {
        return Ordering::Less;
    }
    if b < -9223372036854775808.0 {
        return Ordering::Greater;
    }
    let t = b.trunc();
    a.cmp(&(t as i64)).then_with(|| 0.0.partial_cmp(&(b - t)).unwrap())
}

impl<'a> El<'a> {
    pub const MISSING: El<'static> = El { t: MISSING, key: b"", v: b"" };
    /// Its name, for messages.
    pub fn text_key(&self) -> String {
        String::from_utf8_lossy(self.key).into_owned()
    }
    pub fn is_num(&self) -> bool {
        matches!(self.t, DOUBLE | I32 | I64 | DEC)
    }
    pub fn is_int(&self) -> bool {
        matches!(self.t, I32 | I64)
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self.t, MISSING | NULL | UNDEF)
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self.t {
            I32 => Some(rd32(self.v) as i32 as i64),
            I64 => Some(rd64(self.v) as i64),
            DOUBLE => {
                let d = self.as_f64();
                ((-9223372036854775808.0..9223372036854775808.0).contains(&d) && d as i64 as f64 == d).then_some(d as i64)
            }
            DEC => Dec::read(self.v).to_i64().filter(|x| x.1).map(|x| x.0),
            _ => None,
        }
    }
    /// A number as the options of commands take it: a double loses its fraction, a decimal is rounded (halves to even), NaN is 0 and
    /// what is out of range becomes the nearest end of it.
    pub fn whole(&self) -> i64 {
        if self.t == DEC {
            let d = Dec::read(self.v).round(0, crate::types::dec::Round::Even);
            return d.to_i64().map_or_else(|| d.to_f64() as i64, |x| x.0);
        }
        self.as_i64().unwrap_or_else(|| self.as_f64() as i64)
    }
    /// A number as a decimal; doubles keep their first 15 digits.
    pub fn as_dec(&self) -> Dec {
        match self.t {
            DEC => Dec::read(self.v),
            I32 | I64 => Dec::int(self.as_i64().unwrap()),
            _ => Dec::from_f64(self.as_f64()),
        }
    }
    pub fn as_f64(&self) -> f64 {
        match self.t {
            DOUBLE => f64::from_bits(rd64(self.v)),
            I32 => rd32(self.v) as i32 as f64,
            I64 => rd64(self.v) as i64 as f64,
            DEC => Dec::read(self.v).to_f64(),
            _ => 0.0,
        }
    }
    /// Milliseconds of a date.
    pub fn millis(&self) -> i64 {
        rd64(self.v) as i64
    }
    pub fn str_bytes(&self) -> &'a [u8] {
        &self.v[4..self.v.len() - 1]
    }
    pub fn text(&self) -> std::borrow::Cow<'a, str> {
        String::from_utf8_lossy(self.str_bytes())
    }
    pub fn as_str(&self) -> Option<&'a str> {
        if self.t == STR || self.t == SYMBOL { std::str::from_utf8(self.str_bytes()).ok() } else { None }
    }
    /// Truth as command options read it.
    pub fn truthy(&self) -> bool {
        match self.t {
            BOOL => self.v[0] != 0,
            DOUBLE => self.as_f64() != 0.0,
            DEC => !crate::types::dec::Dec::read(self.v).is_zero(),
            I32 | I64 => self.as_i64() != Some(0),
            MISSING | NULL | UNDEF => false,
            _ => true,
        }
    }
    pub fn items(&self) -> Iter<'a> {
        if self.t == ARRAY || self.t == DOC { iter(self.v) } else { Iter { rest: &[] } }
    }
    #[inline]
    pub fn cmp(&self, o: &El) -> Ordering {
        if self.t == I32 && o.t == I32 {
            return (rd32(self.v) as i32).cmp(&(rd32(o.v) as i32));
        }
        if self.t == DATE && o.t == DATE {
            return (rd64(self.v) as i64).cmp(&(rd64(o.v) as i64));
        }
        class(self.t).cmp(&class(o.t)).then_with(|| self.cmp_same(o))
    }
    /// Orders two values of the same class.
    fn cmp_same(&self, o: &El) -> Ordering {
        match class(self.t) {
            10 if self.t == DEC || o.t == DEC => {
                use crate::types::dec::Dec;
                match (self.t, o.t) {
                    (DOUBLE, _) => Dec::read(o.v).cmp_f64(self.as_f64()).reverse(),
                    (_, DOUBLE) => Dec::read(self.v).cmp_f64(o.as_f64()),
                    _ => self.as_dec().order(o.as_dec()),
                }
            }
            10 => match (self.is_int(), o.is_int()) {
                (true, true) => self.as_i64().cmp(&o.as_i64()),
                (false, false) => cmp_f64(self.as_f64(), o.as_f64()),
                (true, false) => cmp_i64_f64(self.as_i64().unwrap(), o.as_f64()),
                (false, true) => cmp_i64_f64(o.as_i64().unwrap(), self.as_f64()).reverse(),
            },
            15 => match collation::current() {
                None => self.str_bytes().cmp(o.str_bytes()),
                Some(c) => c.cmp(&self.text(), &o.text()),
            },
            60 => self.str_bytes().cmp(o.str_bytes()),
            65 => match (scope(self.v), scope(o.v)) {
                // collations leave the scope alone
                (Some(a), Some(b)) => a.0[4..].cmp(&b.0[4..]).then_with(|| collation::under(None, || cmp_docs(a.1, b.1, true))),
                (a, b) => a.is_some().cmp(&b.is_some()),
            },
            20 | 25 => cmp_docs(self.v, o.v, self.t == DOC),
            30 => rd32(self.v).cmp(&rd32(o.v)).then_with(|| self.v[4..].cmp(&o.v[4..])),
            45 => (rd64(self.v) as i64).cmp(&(rd64(o.v) as i64)),
            47 => rd64(self.v).cmp(&rd64(o.v)),
            // null and the like: comparing no bytes at no address is slow on some processors (100 ns)
            _ if self.v.is_empty() || o.v.is_empty() => self.v.len().cmp(&o.v.len()),
            _ => self.v.cmp(o.v),
        }
    }
    pub fn same(&self, o: &El) -> bool {
        if self.t == o.t && matches!(self.t, OID | STR | I32 | BOOL | DATE) && (self.t != STR || collation::current().is_none()) {
            return same_bytes(self.v, o.v);
        }
        self.cmp(o) == Ordering::Equal
    }
    /// Equal values (across number types) hash equally. Differs from one run of the server to the next.
    pub fn hash(&self) -> u64 {
        match self.t {
            STR | SYMBOL if collation::current().is_some() => {
                let mut k = Vec::with_capacity(self.v.len() + 16);
                encode(self, &mut k);
                hash_secret(0, &k)
            }
            OID | STR | SYMBOL | DATE | BOOL => hash_secret(class(self.t) as u64, self.v),
            I32 | I64 => hash_secret(I64 as u64, &self.as_i64().unwrap().to_le_bytes()),
            _ => {
                let mut k = Vec::with_capacity(self.v.len() + 16);
                match self.as_i64() {
                    Some(i) => return hash_secret(I64 as u64, &i.to_le_bytes()),
                    None => encode(self, &mut k),
                }
                if k.len() > 1 << 10 {
                    crate::base::work::more(k.len() / 16);
                }
                hash_secret(0, &k)
            }
        }
    }
}

/// Reports its work, as a command can compare the same large documents any number of times.
fn cmp_docs(a: &[u8], b: &[u8], names: bool) -> Ordering {
    let (mut x, mut y, mut n) = (iter(a), iter(b), 0);
    let end = loop {
        match (x.next(), y.next()) {
            (None, None) => break Ordering::Equal,
            (None, _) => break Ordering::Less,
            (_, None) => break Ordering::Greater,
            (Some(p), Some(q)) => {
                let mut c = class(p.t).cmp(&class(q.t));
                if names {
                    c = c.then_with(|| p.key.cmp(q.key));
                }
                c = c.then_with(|| p.cmp_same(&q));
                n += 1;
                if c != Ordering::Equal {
                    break c;
                }
            }
        }
    };
    if n > 8 {
        crate::base::work::more(n);
    }
    end
}

/// Bytes nobody can guess, from the kernel.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    assert!(crate::base::sys::random(&mut b), "no random numbers from the system");
    b
}
/// A new ObjectId: the time, a number of this process, and one that counts up.
pub fn new_oid() -> [u8; 12] {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static N: AtomicU32 = AtomicU32::new(0);
    static R: OnceLock<u64> = OnceLock::new();
    let r = R.get_or_init(crate::base::chance::random_u64);
    let mut o = [0u8; 12];
    let now = (crate::base::clock::now_ms() / 1000) as u32;
    o[..4].copy_from_slice(&now.to_be_bytes());
    o[4..9].copy_from_slice(&r.to_le_bytes()[..5]);
    o[9..].copy_from_slice(&N.fetch_add(1, Relaxed).to_be_bytes()[1..]);
    o
}
/// The name of a field as text.
pub fn key_str(k: &[u8]) -> Res<&str> {
    std::str::from_utf8(k).or_else(|_| bad("field names must be valid UTF-8"))
}
/// Marks 16 random bytes as a UUID of version 4.
pub fn as_v4(mut b: [u8; 16]) -> [u8; 16] {
    b[6] = b[6] & 15 | 64;
    b[8] = b[8] & 63 | 128;
    b
}
pub fn new_uuid() -> [u8; 16] {
    as_v4(random_bytes())
}
/// The value of a binary field. Not for subtype 2, which has a second length.
pub fn binary(sub: u8, b: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(5 + b.len());
    o.extend_from_slice(&(b.len() as i32).to_le_bytes());
    o.push(sub);
    o.extend_from_slice(b);
    o
}
pub fn subtype(t: u8) -> &'static str {
    match t {
        0 => "general",
        1 => "function",
        2 => "byte(deprecated)",
        3 => "UUID(deprecated)",
        5 => "MD5",
        6 => "encrypt",
        7 => "column",
        8 => "sensitive",
        9 => "vector",
        128.. => "Custom",
        _ => "invalid",
    }
}
/// Checks binary data that has to be a UUID.
pub fn uuid_checked(e: &El, at: &str) -> Res<()> {
    if e.v[4] != 4 {
        return err(TYPE, format!("BSON field '{at}' is the wrong binData type '{}', expected type 'UUID'", subtype(e.v[4])));
    }
    if e.v.len() != 21 { err(INVALID_UUID, "uuid must be a 16-byte binary field with UUID (4) subtype") } else { Ok(()) }
}
/// The 16 bytes of a UUID as stored. No look at type or subtype.
pub fn uuid_in(e: &El) -> Option<[u8; 16]> {
    e.v.get(5..21)?.try_into().ok()
}

#[cfg(test)]
mod get_tests {
    use super::*;
    #[test]
    fn uuids() {
        let (zero, one) = (as_v4([0; 16]), as_v4([0xFF; 16]));
        assert_eq!((zero[6], zero[8], one[6], one[8]), (0x40, 0x80, 0x4F, 0xBF));
        assert!((0..16).filter(|i| ![6, 8].contains(i)).all(|i| zero[i] == 0 && one[i] == 0xFF));
        let u = new_uuid();
        assert_eq!((u[6] >> 4, u[8] >> 6), (4, 2));
        let of = |n: usize| {
            let v = binary(4, &u[..n]);
            uuid_in(&El { t: BIN, key: b"", v: &v })
        };
        assert_eq!([of(16), of(15), of(0)], [Some(u), None, None]);
    }
    #[test]
    fn binaries() {
        let u: [u8; 16] = std::array::from_fn(|i| i as u8);
        let old = [&[16, 0, 0, 0, 4][..], &u].concat();
        assert_eq!(binary(4, &u), old);
        let a = doc(|o| o.bin("u", 4, &u));
        assert_eq!(a, doc(|o| o.raw(BIN, b"u", &old)));
        assert_eq!(binary(0, &[]), [0, 0, 0, 0, 0]);
        assert_eq!(doc(|o| o.bin("e", 0, &[])), doc(|o| o.raw(BIN, b"e", &[0; 5])));
    }
    #[test]
    fn one_field() {
        let v = 7i32.to_le_bytes();
        assert_eq!(doc_of("n", I32, &v), doc(|o| o.raw(I32, b"n", &v)));
        assert_eq!(doc_of("n", I32, &v), [12, 0, 0, 0, 0x10, b'n', 0, 7, 0, 0, 0, 0]);
    }
    /// Columns in the documents of columns count as depth, like documents in documents.
    #[test]
    fn columns_in_columns_end_somewhere() {
        let nest = |levels: usize| {
            let mut d = EMPTY.to_vec();
            for _ in 0..levels {
                let column = [&[DOC, 0], &d[..], &[0]].concat();
                d.clear();
                let x = d.begin();
                d.raw(BIN, b"c", &[&(column.len() as u32).to_le_bytes()[..], &[7], &column].concat());
                d.end(x);
            }
            d
        };
        assert!(validate_sent(&nest(50)).is_ok());
        assert!(validate_sent(&nest(DEEPEST + 1)).is_err());
        assert!(validate_sent(&nest(5000)).is_err());
    }
    /// get() finds what a look at each field finds, whatever the names, and also in documents that are cut or damaged.
    #[test]
    fn finds_what_is_there() {
        let mut r = 11u64;
        let mut next = |n: usize| {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (r >> 33) as usize % n
        };
        let mut found = 0;
        for round in 0..60_000 {
            let name = |n: usize, k: usize| -> Vec<u8> { (0..n).map(|i| b'a' + (i / 7 + (i + 1 == n) as usize * k) as u8).collect() };
            let mut o = vec![];
            let d = o.begin();
            for _ in 0..next(6) {
                let k = name(next(20), next(3));
                match next(6) {
                    0 => o.raw(I32, &k, &[0; 4]),
                    1 => o.raw(NULL, &k, &[]),
                    2 => o.raw(STR, &k, &V::str("abcdefghijkl").b),
                    3 => o.raw(DOC, &k, &{ let mut x = vec![]; let d = x.begin(); x.raw(I64, &name(3, 1), &[7; 8]); x.end(d); x }),
                    4 => o.raw(BOOL, &k, &[1]),
                    _ => o.raw(OID, &k, &[0; 12]),
                }
            }
            o.end(d);
            if round % 3 == 0 {
                let (at, n) = (next(o.len()), next(256));
                o[at] = n as u8;
            }
            if round % 5 == 0 {
                o.truncate(next(o.len()));
            }
            let mut key = name(next(20), next(3));
            if round % 7 == 0 && !key.is_empty() {
                let at = next(key.len());
                key[at] = 0;
            }
            let (have, want) = (get(&o, &key), iter(&o).find(|e| e.key == key));
            assert_eq!(have.map(|e| (e.t, e.key, e.v)), want.map(|e| (e.t, e.key, e.v)), "{key:?} in {o:?}");
            found += have.is_some() as usize;
        }
        assert!(found > 1000);
    }
    /// Scalars come back from their keys, whatever follows them, and their keys are as long as encoded_len() says.
    #[test]
    fn keys_give_values_back() {
        let ints = [0, 1, -1, 7, i32::MAX as i64, 1 << 53, (1 << 53) + 1, -(1 << 53) - 1, (1 << 62) + 5, i64::MAX, i64::MIN, i64::MIN + 1];
        let doubles = [0.0, 0.5, -2.5, 1e300, -5e-324, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 9007199254740992.0, -9007199254740994.0];
        let mut all: Vec<V> = ints.iter().map(|i| V::i64(*i)).chain(doubles.iter().map(|d| V::f64(*d))).chain(ints.iter().map(|i| V::date(*i))).collect();
        all.extend(["", "a", "\0", "a\0", "\0\0b", "\u{ff}\u{ff}", "a\0\0\u{1}"].map(V::str));
        all.extend([V::bool(true), V::bool(false), V::null(), V::i32(-5), V::new(OID, &[0, 255, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0]), V::new(MINKEY, &[]), V::new(MAXKEY, &[])]);
        for v in &all {
            for (desc, next) in [(false, 0), (true, 0), (false, 255), (true, 255)] {
                let mut k = vec![];
                encode_dir(&v.el(), desc, &mut k);
                let n = k.len();
                k.extend_from_slice(&[next; 4]);
                let mut o = vec![];
                assert_eq!((encoded_len(&k, desc), decode(&k, desc, v.t, b"k", &mut o)), (Some(n), Some(n)), "{v:?}");
                assert_eq!((o[0], &o[3..]), (v.t, &v.b[..]), "{v:?}");
                assert!((0..n).all(|n| encoded_len(&k[..n], desc).is_none_or(|x| x > n) && decode(&k[..n], desc, v.t, b"k", &mut vec![]).is_none_or(|x| x > n)), "{v:?} cut");
            }
        }
        for v in [V::new(DOC, EMPTY), V::dec(crate::types::dec::Dec::parse("1.1").unwrap())] {
            let mut k = vec![];
            encode(&v.el(), &mut k);
            assert_eq!(encoded_len(&k, false), None);
        }
    }
}
