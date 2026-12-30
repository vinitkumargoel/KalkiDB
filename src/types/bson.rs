//! BSON reading, writing, ordering and the byte-comparable key encoding used by indexes and sorts.
use crate::base::err::{INVALID_UUID, Res, TYPE, bad, err};
use crate::types::collation;
use crate::types::dec::Dec;
use std::cmp::Ordering;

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
}
impl<'a> Iterator for Iter<'a> {
    type Item = El<'a>;
    #[inline]
    fn next(&mut self) -> Option<El<'a>> {
        self.step()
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
    while let Some(e) = it.next() {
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
            CODEWS => scope(&v[..n]).is_some(),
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
            let Some(n) = val_size(d[i], v) else { return };
            for (k, (want, key)) in self.0.iter().enumerate() {
                if *want == begin && name == key.len() && met >> k & 1 == 0 && (name <= 8 || d[i + 1..].starts_with(key)) {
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
                hash_secret(0, &k)
            }
        }
    }
}

fn cmp_docs(a: &[u8], b: &[u8], names: bool) -> Ordering {
    let (mut x, mut y) = (iter(a), iter(b));
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let mut c = class(p.t).cmp(&class(q.t));
                if names {
                    c = c.then_with(|| p.key.cmp(q.key));
                }
                c = c.then_with(|| p.cmp_same(&q));
                if c != Ordering::Equal {
                    return c;
                }
            }
        }
    }
}

// ---- byte-comparable encoding: memcmp order equals El::cmp order, and no encoding is a prefix of another ----

fn enc_bytes(p: &[u8], o: &mut Vec<u8>) {
    let mut rest = p;
    while let Some(i) = nul(rest) {
        o.extend_from_slice(&rest[..i]);
        o.extend_from_slice(&[0, 0xFF]);
        rest = &rest[i + 1..];
    }
    // the text and two zeros. Most are short, and a call to copy one would take longer than the copying.
    let n = rest.len();
    let mut b = [0; 18];
    if let (Some(x), Some(y), true) = (rest.first_chunk::<8>(), rest.last_chunk::<8>(), n <= 16) {
        b[..8].copy_from_slice(x);
        b[n - 8..n].copy_from_slice(y);
    } else if let (Some(x), Some(y), true) = (rest.first_chunk::<4>(), rest.last_chunk::<4>(), n <= 16) {
        b[..4].copy_from_slice(x);
        b[n - 4..n].copy_from_slice(y);
    } else {
        o.extend_from_slice(rest);
        o.extend_from_slice(&[0, 0]);
        return;
    }
    let at = o.len();
    o.extend_from_slice(&b);
    o.truncate(at + n + 2);
}
const TWO53: f64 = 9007199254740992.0;
fn enc_f64(d: f64, o: &mut Vec<u8>) {
    let b = if d.is_nan() {
        0
    } else {
        let b = (if d == 0.0 { 0.0 } else { d }).to_bits();
        if b >> 63 == 1 { !b } else { b | 1 << 63 }
    };
    o.extend_from_slice(&b.to_be_bytes());
}
/// The largest double at or below i, and what is left.
fn split_i64(i: i64) -> (f64, u16) {
    let mut d = i as f64;
    if d as i128 > i as i128 {
        d = d.next_down();
    }
    (d, (i as i128 - d as i128) as u16)
}

pub fn encode(e: &El, o: &mut Vec<u8>) {
    let c = class(e.t);
    // A missing field sorts and indexes as null.
    o.push(if e.t == MISSING { 5 } else { c });
    match c {
        10 => {
            // the largest double not above the number, for whole numbers a double cannot hold the distance to it, and
            // for decimals between two doubles their digits
            let (d, r, digits) = match e.t {
                I32 | I64 => {
                    let (d, r) = split_i64(e.as_i64().unwrap());
                    (d, r, None)
                }
                DEC => {
                    let x = Dec::read(e.v);
                    let (d, digits) = x.split();
                    match x.to_i64() {
                        Some((i, exact)) if d.abs() >= TWO53 && digits.is_some() => {
                            let i = if exact || i > 0 { i } else { i - 1 };
                            (d, (i as i128 - d as i128) as u16, if exact { None } else { digits })
                        }
                        _ => (d, 0, digits),
                    }
                }
                _ => (e.as_f64(), 0, None),
            };
            enc_f64(d, o);
            if d.abs() >= TWO53 {
                o.extend_from_slice(&r.to_be_bytes());
            }
            match digits {
                None => o.push(0),
                Some(x) => {
                    o.push(1);
                    o.extend_from_slice(&x);
                }
            }
        }
        15 if collation::current().is_some() => {
            // no zero bytes in there
            collation::current().unwrap().key(&e.text(), o);
            o.extend_from_slice(&[0, 0]);
        }
        15 | 60 => enc_bytes(e.str_bytes(), o),
        20 => {
            for x in iter(e.v) {
                o.push(class(x.t));
                enc_bytes(x.key, o);
                encode(&x, o);
            }
            o.push(0);
        }
        25 => {
            for x in iter(e.v) {
                encode(&x, o);
            }
            o.push(0);
        }
        30 => {
            o.extend_from_slice(&rd32(e.v).to_be_bytes());
            o.extend_from_slice(&e.v[4..]);
        }
        35 | 40 => o.extend_from_slice(e.v),
        45 => o.extend_from_slice(&((rd64(e.v) ^ 1 << 63).to_be_bytes())),
        47 => o.extend_from_slice(&rd64(e.v).to_be_bytes()),
        50 | 55 => enc_bytes(e.v, o),
        65 => {
            if let Some((code, scope)) = scope(e.v) {
                enc_bytes(&code[4..code.len() - 1], o);
                collation::under(None, || encode(&El { t: DOC, key: b"", v: scope }, o));
            }
        }
        _ => {}
    }
}
/// Encodes one index field; descending fields are stored inverted.
pub fn encode_dir(e: &El, desc: bool, o: &mut Vec<u8>) {
    let at = o.len();
    encode(e, o);
    if desc {
        o[at..].iter_mut().for_each(|b| *b = !*b);
    }
}

/// Eight bytes of a key.
#[inline]
fn key8(p: &[u8], at: usize, desc: bool) -> Option<u64> {
    let b = u64::from_be_bytes(p.get(at..at + 8)?.try_into().unwrap());
    Some(if desc { !b } else { b })
}
/// How long the string at the start of p is in there, without the two zeros at its end.
#[inline]
fn key_text(p: &[u8], desc: bool) -> Option<usize> {
    let zero = if desc { 255 } else { 0 };
    let mut i = 0;
    loop {
        i += p[i..].iter().position(|b| *b == zero)?;
        if *p.get(i + 1)? == zero {
            return Some(i);
        }
        i += 2;
    }
}
/// The length of one encoded scalar, or None for those that decode() cannot rebuild.
#[inline]
pub fn encoded_len(p: &[u8], desc: bool) -> Option<usize> {
    let at = |i: usize| p.get(i).map(|&b| if desc { !b } else { b });
    Some(match at(0)? {
        1 | 5 | 127 => 1,
        10 => {
            let b = key8(p, 1, desc)?;
            // the numbers from 2^53 on, of either sign
            let n = if b != 0 && (if b >> 63 == 1 { b & !(1 << 63) } else { !b & !(1 << 63) }) >= TWO53.to_bits() { 12 } else { 10 };
            if at(n - 1)? != 0 {
                return None;
            }
            n
        }
        15 => key_text(&p[1..], desc)? + 3,
        35 => 13,
        40 => 2,
        45 => 9,
        _ => return None,
    })
}
/// Reads one encoded scalar back. `num` is the BSON type numbers had. Returns the bytes used, or None for
/// values that cannot be rebuilt (documents, arrays, regexes...).
#[inline]
pub fn decode(p: &[u8], desc: bool, num: u8, key: &[u8], o: &mut Vec<u8>) -> Option<usize> {
    let at = |i: usize| p.get(i).map(|&b| if desc { !b } else { b });
    let n = match at(0)? {
        1 => {
            o.raw(MINKEY, key, &[]);
            1
        }
        5 => {
            o.raw(NULL, key, &[]);
            1
        }
        10 => {
            let b = key8(p, 1, desc)?;
            let d = if b == 0 { f64::NAN } else { f64::from_bits(if b >> 63 == 1 { b & !(1 << 63) } else { !b }) };
            let big = d.abs() >= TWO53;
            let r = if big { u16::from_be_bytes([at(9)?, at(10)?]) } else { 0 };
            match num {
                I32 => o.raw(I32, key, &(d as i32).to_le_bytes()),
                // d is the largest double not above the number, so what is added to it cannot take it past the last one
                I64 => o.raw(I64, key, &(d as i64).wrapping_add(r as i64).to_le_bytes()),
                DOUBLE => o.raw(DOUBLE, key, &d.to_le_bytes()),
                _ => return None,
            }
            if big { 12 } else { 10 }
        }
        15 => {
            let n = key_text(&p[1..], desc)?;
            o.raw(STR, key, &[0; 4]);
            let from = o.len();
            if !desc && nul(&p[1..=n]).is_none() {
                o.extend_from_slice(&p[1..=n]);
            } else {
                let mut i = 1;
                while i <= n {
                    let b = at(i)?;
                    o.push(b);
                    i += 1 + (b == 0) as usize;
                }
            }
            o.push(0);
            let len = (o.len() - from) as u32;
            o[from - 4..from].copy_from_slice(&len.to_le_bytes());
            n + 3
        }
        35 => {
            let mut id: [u8; 12] = p.get(1..13)?.try_into().unwrap();
            if desc {
                id.iter_mut().for_each(|b| *b = !*b);
            }
            o.raw(OID, key, &id);
            13
        }
        40 => {
            o.raw(BOOL, key, &[at(1)?]);
            2
        }
        45 => {
            o.raw(DATE, key, &(key8(p, 1, desc)? ^ 1 << 63).to_le_bytes());
            9
        }
        127 => {
            o.raw(MAXKEY, key, &[]);
            1
        }
        _ => return None,
    };
    Some(n)
}

const K: u64 = 0x9E3779B97F4A7C15;
pub fn hash_bytes(seed: u64, p: &[u8]) -> u64 {
    let mut h = seed ^ (p.len() as u64).wrapping_mul(K);
    let mut words = p.chunks_exact(8);
    for w in &mut words {
        h = (h ^ rd64(w)).wrapping_mul(K);
        h ^= h >> 32;
    }
    last_bytes(h, words.remainder())
}
/// The end of hash_bytes(): fewer than eight bytes.
fn last_bytes(mut h: u64, r: &[u8]) -> u64 {
    if !r.is_empty() {
        let mut w = [0u8; 8];
        w[..r.len()].copy_from_slice(r);
        h = (h ^ u64::from_le_bytes(w)).wrapping_mul(K);
        h ^= h >> 32;
    }
    h
}

/// hash_bytes() of several at once. Each step of a hash waits for the one before, so the processor has time for those of others:
/// four together take little longer than one.
pub fn hash_all(all: &[(u64, &[u8])]) -> Vec<u64> {
    struct Lane<'a> {
        at: usize,
        h: u64,
        rest: &'a [u8],
    }
    fn together<const N: usize>(lanes: &mut [Lane]) {
        let n = lanes.iter().map(|l| l.rest.len() / 8).min().unwrap() * 8;
        let p: [&[u8]; N] = std::array::from_fn(|i| &lanes[i].rest[..n]);
        let mut h: [u64; N] = std::array::from_fn(|i| lanes[i].h);
        for at in (0..n).step_by(8) {
            for i in 0..N {
                h[i] = (h[i] ^ rd64(&p[i][at..at + 8])).wrapping_mul(K);
                h[i] ^= h[i] >> 32;
            }
        }
        lanes.iter_mut().zip(h).for_each(|(l, h)| (l.h, l.rest) = (h, &l.rest[n..]));
    }
    let mut done = vec![0; all.len()];
    let mut more = all.iter().enumerate();
    let mut lanes: Vec<Lane> = Vec::with_capacity(4);
    loop {
        lanes.extend(more.by_ref().take(4 - lanes.len()).map(|(at, (seed, p))| Lane { at, h: seed ^ (p.len() as u64).wrapping_mul(K), rest: p }));
        match lanes.len() {
            0 => return done,
            1 => together::<1>(&mut lanes),
            2 => together::<2>(&mut lanes),
            3 => together::<3>(&mut lanes),
            _ => together::<4>(&mut lanes),
        }
        lanes.retain(|l| {
            if l.rest.len() < 8 {
                done[l.at] = last_bytes(l.h, l.rest);
            }
            l.rest.len() >= 8
        });
    }
}

/// The key of hash_secret(). The first call settles it for the life of this process: it becomes `old`, the one that saved indexes
/// were made with, or a new one.
pub fn hash_key(old: Option<[u64; 3]>) -> &'static [u64; 3] {
    static KEY: std::sync::OnceLock<[u64; 3]> = std::sync::OnceLock::new();
    KEY.get_or_init(|| old.unwrap_or_else(|| std::array::from_fn(|_| u64::from_le_bytes(random_bytes()))))
}
/// Hash for tables that hold what clients send. Its key is a random one that only the data directory knows, so nobody can
/// prepare values that all meet in one place of a table.
pub fn hash_secret(seed: u64, p: &[u8]) -> u64 {
    let k = hash_key(None);
    let fold = |a: u64, b: u64| {
        let r = a as u128 * b as u128;
        r as u64 ^ (r >> 64) as u64
    };
    let mut h = k[0] ^ seed;
    let mut pairs = p.chunks_exact(16);
    for c in &mut pairs {
        h = fold(rd64(c) ^ k[1], rd64(&c[8..]) ^ h);
    }
    let r = pairs.remainder();
    let mut w = [0u8; 16];
    w[..r.len()].copy_from_slice(r);
    h = fold(rd64(&w) ^ k[1], rd64(&w[8..]) ^ h);
    fold(h ^ p.len() as u64, k[2])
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

/// The bytes of a value: another's, or its own. Numbers and dates keep theirs in place, so that computing them allocates nothing.
#[derive(Clone)]
pub enum Bytes<'a> {
    Borrowed(&'a [u8]),
    Owned(Own),
    B4([u8; 4]),
    B8([u8; 8]),
    B16([u8; 16]),
}
impl std::ops::Deref for Bytes<'_> {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Borrowed(b) => b,
            Bytes::Owned(b) => &b.0,
            Bytes::B4(b) => b,
            Bytes::B8(b) => b,
            Bytes::B16(b) => b,
        }
    }
}
impl std::fmt::Debug for Bytes<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        (**self).fmt(f)
    }
}
impl PartialEq for Bytes<'_> {
    fn eq(&self, o: &Bytes) -> bool {
        **self == **o
    }
}
impl<'a> From<&'a [u8]> for Bytes<'a> {
    fn from(b: &'a [u8]) -> Self {
        Bytes::Borrowed(b)
    }
}
impl From<Vec<u8>> for Bytes<'_> {
    #[inline]
    fn from(b: Vec<u8>) -> Self {
        Bytes::Owned(Own::new(b))
    }
}
/// From this size on a value counts among the memory that commands hold.
const LONG: usize = 1 << 16;
/// The bytes of a value that has its own. Whether they are counted shows in their capacity, which stays as it is: another variant of
/// Bytes that needs to be dropped would make every report slower by a tenth.
#[derive(Debug)]
pub struct Own(Vec<u8>);
impl Own {
    #[inline]
    fn new(b: Vec<u8>) -> Own {
        if b.capacity() >= LONG {
            crate::base::work::value(b.capacity());
        }
        Own(b)
    }
}
impl Clone for Own {
    fn clone(&self) -> Own {
        Own::new(self.0.clone())
    }
}
impl Drop for Own {
    #[inline]
    fn drop(&mut self) {
        if self.0.capacity() >= LONG {
            crate::base::work::value_gone(self.0.capacity());
        }
    }
}
impl Bytes<'_> {
    pub fn copy(b: &[u8]) -> Bytes<'static> {
        if let Ok(b) = b.try_into() {
            Bytes::B8(b)
        } else if let Ok(b) = b.try_into() {
            Bytes::B4(b)
        } else {
            b.to_vec().into()
        }
    }
    pub fn owned(self) -> Bytes<'static> {
        match self {
            Bytes::Borrowed(b) => Bytes::copy(b),
            Bytes::Owned(b) => Bytes::Owned(b),
            Bytes::B4(b) => Bytes::B4(b),
            Bytes::B8(b) => Bytes::B8(b),
            Bytes::B16(b) => Bytes::B16(b),
        }
    }
    pub fn into_owned(self) -> Vec<u8> {
        let Bytes::Owned(mut b) = self else { return self.to_vec() };
        if b.0.capacity() >= LONG {
            crate::base::work::value_gone(b.0.capacity());
        }
        std::mem::take(&mut b.0)
    }
}

/// An owned or borrowed value: a type and its BSON bytes.
#[derive(Clone, Debug)]
pub struct V<'a> {
    pub t: u8,
    pub b: Bytes<'a>,
}
impl<'a> V<'a> {
    pub fn new(t: u8, b: &[u8]) -> V<'static> {
        V { t, b: Bytes::copy(b) }
    }
    pub fn own(t: u8, b: Vec<u8>) -> V<'static> {
        V { t, b: b.into() }
    }
    pub fn of(e: El<'a>) -> V<'a> {
        V { t: e.t, b: Bytes::Borrowed(e.v) }
    }
    /// A part of this value, which borrows what this one does.
    pub fn part(&self, e: &El) -> V<'a> {
        if let Bytes::Borrowed(b) = self.b {
            let at = (e.v.as_ptr() as usize).wrapping_sub(b.as_ptr() as usize);
            if let Some(v) = at.checked_add(e.v.len()).and_then(|end| b.get(at..end)) {
                return V { t: e.t, b: Bytes::Borrowed(v) };
            }
        }
        V::new(e.t, e.v)
    }
    pub const fn missing() -> V<'static> {
        V { t: MISSING, b: Bytes::Borrowed(&[]) }
    }
    pub const fn null() -> V<'static> {
        V { t: NULL, b: Bytes::Borrowed(&[]) }
    }
    pub fn bool(x: bool) -> V<'static> {
        V { t: BOOL, b: Bytes::Borrowed(if x { &[1] } else { &[0] }) }
    }
    pub fn i32(x: i32) -> V<'static> {
        V { t: I32, b: Bytes::B4(x.to_le_bytes()) }
    }
    pub fn i64(x: i64) -> V<'static> {
        V { t: I64, b: Bytes::B8(x.to_le_bytes()) }
    }
    pub fn int(x: i64) -> V<'static> {
        i32::try_from(x).map_or_else(|_| V::i64(x), V::i32)
    }
    pub fn f64(x: f64) -> V<'static> {
        V { t: DOUBLE, b: Bytes::B8(x.to_le_bytes()) }
    }
    pub fn dec(x: Dec) -> V<'static> {
        V { t: DEC, b: Bytes::B16(x.bytes()) }
    }
    pub fn date(ms: i64) -> V<'static> {
        V { t: DATE, b: Bytes::B8(ms.to_le_bytes()) }
    }
    pub fn str(s: &str) -> V<'static> {
        V::str_bytes(s.as_bytes())
    }
    pub fn str_bytes(s: &[u8]) -> V<'static> {
        let mut b = Vec::with_capacity(s.len() + 5);
        b.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
        b.extend_from_slice(s);
        b.push(0);
        V::own(STR, b)
    }
    pub fn array<'x>(items: impl IntoIterator<Item = V<'x>>) -> V<'static> {
        let mut o = Vec::new();
        let at = o.begin();
        for (i, v) in items.into_iter().enumerate() {
            let t = if v.t == MISSING { NULL } else { v.t };
            o.raw(t, &idx(i), &v.b);
        }
        o.end(at);
        V::own(ARRAY, o)
    }
    pub fn el(&self) -> El<'_> {
        El { t: self.t, key: b"", v: &self.b }
    }
    pub fn owned(self) -> V<'static> {
        V { t: self.t, b: self.b.owned() }
    }
    pub fn is_nullish(&self) -> bool {
        self.el().is_nullish()
    }
}

/// Copies doc into o with the field at a path set, or taken out.
pub fn set_path(doc: &[u8], segs: &[Box<[u8]>], v: Option<&El>, o: &mut Vec<u8>) {
    let d = o.begin();
    let mut done = false;
    for e in iter(doc) {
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
    #[test]
    fn hashes_together_are_the_same() {
        let bytes: Vec<u8> = (0..5000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        for n in 0..12 {
            for step in [0, 1, 7, 8, 333] {
                let all: Vec<(u64, &[u8])> = (0..n).map(|i| ((i as u64).wrapping_mul(K), &bytes[i..i + (i * step + n) % 4000])).collect();
                assert_eq!(hash_all(&all), all.iter().map(|(seed, p)| hash_bytes(*seed, p)).collect::<Vec<_>>());
            }
        }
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
