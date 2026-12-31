//! Takes a column apart.
use super::word::unpack;
use super::{APART, APART_ALL, APART_ARRAY, BITS, number, steady, unfold, unscaled};
use crate::types::bson::*;

/// The values of a column, in order.
pub struct Values {
    buf: Vec<u8>,
    all: Vec<At>,
}
/// Type and place of a value in the buffer. Values that are the same share theirs.
type At = (u8, usize, usize);
const NONE: At = (MISSING, 0, 0);
impl Values {
    pub fn len(&self) -> usize {
        self.all.len()
    }
    /// None: missing there.
    pub fn get(&self, i: usize) -> Option<El<'_>> {
        self.all.get(i).filter(|a| a.0 != MISSING).map(|a| self.at(a))
    }
    /// Bytes that they take.
    fn size(&self) -> usize {
        self.buf.len() + self.all.len() * size_of::<At>()
    }
    fn at(&self, a: &At) -> El<'_> {
        El { t: a.0, key: b"", v: &self.buf[a.1..a.2] }
    }
    fn put(&mut self, t: u8, v: &[u8]) -> At {
        let from = self.buf.len();
        self.buf.extend_from_slice(v);
        (t, from, self.buf.len())
    }
}
/// Room for the columns of a bucket. A few bytes can say thousands of times that a value is the same, so what they become is counted while
/// they are read.
pub struct Room {
    /// How many values a column has.
    pub count: usize,
    /// Bytes that are left for all columns together.
    pub left: usize,
}
impl Room {
    /// Is there room for a value more in a column that has these, which took so much work to read?
    fn has(&self, vals: &Values, work: usize) -> bool {
        vals.all.len() <= self.count && vals.size().saturating_add(work) <= self.left
    }
}
/// None: it is no column, or there is no room for its values.
pub fn read(col: &[u8], room: &mut Room) -> Option<Values> {
    let vals = values(col, room)?;
    room.left -= vals.size();
    Some(vals)
}
fn values(col: &[u8], room: &Room) -> Option<Values> {
    let mut vals = Values { buf: vec![], all: vec![] };
    let (mut p, mut one) = (col, Stream::new(NONE));
    loop {
        if one.is_dry() {
            match p.first()? {
                0 => return (p.len() == 1).then_some(vals),
                APART..=APART_ARRAY => {
                    p = apart(p, &mut vals, room)?;
                    one = Stream::new(NONE);
                    continue;
                }
                _ => {}
            }
        }
        let v = one.next(&mut p, &mut vals)?;
        vals.all.push(v);
        if !room.has(&vals, 0) {
            return None;
        }
    }
}
/// Documents that were taken apart: a pattern, and then for each of its fields what a column has. Whichever of them needs more
/// first finds it first.
fn apart<'a>(p: &'a [u8], vals: &mut Values, room: &Room) -> Option<&'a [u8]> {
    let (arrays, pattern) = (p[0] >= APART_ALL, validate(&p[1..]).ok()?);
    let root = if p[0] == APART_ARRAY { ARRAY } else { DOC };
    let mut p = &p[1 + pattern.len()..];
    let mut fields = vec![];
    leaves(pattern, arrays, vals, &mut fields);
    let (mut o, mut work) = (vec![], 0);
    loop {
        if fields.first()?.is_dry() && p.first() == Some(&0) {
            return Some(&p[1..]);
        }
        let mut found = Vec::with_capacity(fields.len());
        for f in &mut fields {
            found.push(f.next(&mut p, vals)?);
        }
        o.clear();
        let there = together(pattern, arrays, vals, &mut found.iter(), &mut o);
        let v = if there { vals.put(root, &o) } else { NONE };
        vals.all.push(v);
        // fields that are missing everywhere take no place, but time
        work += fields.len();
        if !room.has(vals, work) {
            return None;
        }
    }
}
fn is_inner(e: &El, arrays: bool) -> bool {
    e.t == DOC || e.t == ARRAY && arrays
}
fn leaves(d: &[u8], arrays: bool, vals: &mut Values, out: &mut Vec<Stream>) {
    for e in iter(d) {
        if is_inner(&e, arrays) {
            leaves(e.v, arrays, vals, out);
        } else {
            let at = vals.put(e.t, e.v);
            out.push(Stream::new(at));
            if let Some(s) = out.last_mut() {
                s.start(vals);
            }
        }
    }
}
/// Puts a document together. False: none of its fields is there.
fn together(d: &[u8], arrays: bool, vals: &Values, found: &mut std::slice::Iter<At>, o: &mut Vec<u8>) -> bool {
    let mut any = is_empty(d);
    let start = o.begin();
    for e in iter(d) {
        if is_inner(&e, arrays) {
            let from = o.len();
            o.raw(e.t, e.key, &[]);
            if together(e.v, arrays, vals, found, o) {
                any = true;
            } else {
                o.truncate(from);
            }
        } else if let Some(a) = found.next().filter(|a| a.0 != MISSING) {
            o.el(&El { key: e.key, ..vals.at(a) });
            any = true;
        }
    }
    o.end(start);
    any
}
/// Values that follow each other.
struct Stream<'a> {
    last: At,
    /// The last value as a number, and by how much it was more than the one before.
    n: Option<i128>,
    step: i64,
    scale: u8,
    /// Words that have not been read.
    words: &'a [u8],
    now: Vec<Option<u128>>,
    at: usize,
    /// How many times the numbers of this word are there.
    times: usize,
    before: Option<u128>,
}
impl<'a> Stream<'a> {
    fn new(last: At) -> Stream<'a> {
        Stream { last, n: None, step: 0, scale: BITS, words: &[], now: vec![], at: 0, times: 0, before: Some(0) }
    }
    fn is_dry(&self) -> bool {
        self.words.is_empty() && self.at == self.now.len()
    }
    fn start(&mut self, vals: &Values) {
        (self.step, self.before) = (0, Some(0));
        self.n = match self.last.0 {
            MISSING => None,
            // what follows a text that is no number is told by itself
            STR | CODE => number(&vals.at(&self.last), BITS).or(Some(0)),
            _ => number(&vals.at(&self.last), BITS),
        };
    }
    fn next(&mut self, p: &mut &'a [u8], vals: &mut Values) -> Option<At> {
        if self.is_dry() {
            let (&c, rest) = p.split_first()?;
            if (0x80..=0xEF).contains(&c) {
                let (words, rest) = rest.split_at_checked(8 * (c as usize % 16 + 1))?;
                (self.words, *p) = (words, rest);
                if self.last.0 == DOUBLE {
                    self.scale = c >> 4;
                    self.n = number(&vals.at(&self.last), self.scale);
                }
            } else {
                let v = rest.strip_prefix(&[0])?;
                let v = &v[..val_size(c, v)?];
                match c {
                    MISSING => return None,
                    DOC | ARRAY if validate(v).ok()?.len() != v.len() => return None,
                    CODEWS if scope(v).is_none_or(|(_, d)| validate(d).map_or(0, |x| x.len()) != d.len()) => return None,
                    _ => {}
                }
                *p = &rest[1 + v.len()..];
                self.last = vals.put(c, v);
                self.start(vals);
                return Some(self.last);
            }
        }
        if self.at == self.now.len() {
            self.now.clear();
            self.at = 0;
            let (w, rest) = self.words.split_at_checked(8)?;
            self.words = rest;
            self.times = unpack(rd64(w), self.before, &mut self.now)?;
            self.before = *self.now.last()?;
        }
        let d = self.now[self.at];
        self.times -= 1;
        if self.times == 0 {
            (self.at, self.times) = (self.at + 1, 1);
        }
        let Some(d) = d else { return Some(NONE) };
        if d == 0 && !(steady(self.last.0) && self.step != 0) {
            return (self.last.0 != MISSING).then_some(self.last);
        }
        self.more(unfold(d), vals)
    }
    /// The value that is this much more than the last one.
    fn more(&mut self, d: i128, vals: &mut Values) -> Option<At> {
        let (t, n) = (self.last.0, self.n?);
        let mut small = n as i64;
        if steady(t) {
            self.step = self.step.wrapping_add(d as i64);
            small = small.wrapping_add(self.step);
        } else {
            small = small.wrapping_add(d as i64);
        }
        self.n = Some(small as i128);
        self.last = match t {
            I64 | DATE | TS => vals.put(t, &small.to_le_bytes()),
            I32 => vals.put(t, &(small as i32).to_le_bytes()),
            BOOL => vals.put(t, &[(small != 0) as u8]),
            DOUBLE => vals.put(t, &unscaled(small, self.scale).to_le_bytes()),
            OID => {
                let (b, mut id) = (small.to_le_bytes(), [0; 12]);
                id.copy_from_slice(&vals.buf[self.last.1..self.last.2]);
                for (from, to) in [11, 3, 10, 2, 9, 1, 0].into_iter().enumerate() {
                    id[to] = b[from];
                }
                vals.put(t, &id)
            }
            _ => {
                let n = n.wrapping_add(d);
                self.n = Some(n);
                match t {
                    DEC => vals.put(t, &n.to_le_bytes()),
                    BIN => {
                        let size = self.last.2 - self.last.1 - 5;
                        let mut v = vals.buf[self.last.1..self.last.2].to_vec();
                        v[5..].copy_from_slice(&n.to_le_bytes()[..size]);
                        vals.put(t, &v)
                    }
                    _ => {
                        let b = n.to_be_bytes();
                        let s = &b[(n.leading_zeros() / 8) as usize..];
                        let mut v = (s.len() as u32 + 1).to_le_bytes().to_vec();
                        v.extend_from_slice(s);
                        v.push(0);
                        vals.put(t, &v)
                    }
                }
            }
        };
        Some(self.last)
    }
}
