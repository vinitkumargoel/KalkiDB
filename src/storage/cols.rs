//! Columns: the values of single fields, side by side in memory, so that a query which goes through a whole collection need not
//! look at its documents. They are made for the fields that such queries ask for again and again, and hold nothing that the
//! documents don't: they can be dropped at any time, and are made anew after a start.
//!
//! A write only marks its record (`Marks`). The next query looks at the marked documents again before it uses the columns, all
//! under the collection's lock, so what it finds is what the documents say. Where a column can't tell (an array on the way to
//! the field, say), the document is asked.
use crate::types::bson::*;
use crate::base::err::*;
use crate::engine::exec::Run;
use crate::storage::log::{Asked, Log, Vals};
use crate::language::query::{Cmp, M, P, Path};
use crate::storage::store::{Coll, Data, Db};
use crate::base::work;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// Rows whose answers fit in one word.
const WORD: usize = 64;
/// Rows of a zone, for which a column of numbers knows the least and the greatest.
const ZONE: usize = 4096;
/// Collections with fewer documents are read as fast without this.
pub const LEAST: usize = if cfg!(feature = "tiny-segments") { 8 } else { 4096 };
/// So many times as many documents as there are have to be read for a field before it gets a column.
const ASKED: usize = if cfg!(feature = "tiny-segments") { 1 } else { 2 };
/// Documents to read under one lock while a column is made.
const STEP: usize = if cfg!(feature = "tiny-segments") { 16 } else { 2048 };
/// Rows that a query goes through under one lock at most, and at first.
pub const REGION: usize = if cfg!(feature = "tiny-segments") { 128 } else { 1 << 18 };
pub const PART: usize = if cfg!(feature = "tiny-segments") { 64 } else { 1 << 15 };
/// So long a writer may have to wait.
pub const BRIEF: Duration = Duration::from_millis(4);
/// Collections with more rows are for the pool's threads.
pub const QUICK: usize = 1 << 14;
/// Changed documents that a query looks at again while it has the lock.
const BEHIND: usize = 2 * STEP;
/// Documents of a region that a query looks at under one lock where the columns can't tell. With more it does without columns.
const UNSURE: usize = if cfg!(feature = "tiny-segments") { 48 } else { 2048 };
/// Different numbers from which on they are kept as such, and different values of any kind that are kept at all.
const FEW: usize = if cfg!(feature = "tiny-segments") { 24 } else { 4096 };
const MOST: usize = if cfg!(feature = "tiny-segments") { 60 } else { 60_000 };
/// Bytes of the different values of a column, and of one of them.
const ROOM: usize = 8 << 20;
const LONG: usize = 1 << 10;
/// Fields of a collection that are remembered for how often they were asked for.
const KNOWN: usize = 64;
/// Seconds that a column is kept without being used: as a rule, and when there is no room for others.
const IDLE: u64 = 900;
const IDLE_FULL: u64 = 30;

// ---- memory ----

/// How often a query was given columns to read.
pub static READS: AtomicU64 = AtomicU64::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);
/// What all columns may hold, in bytes, and one more. 0: not decided yet.
static LIMIT: AtomicU64 = AtomicU64::new(0);
/// Another column wanted room.
static FULL: AtomicU64 = AtomicU64::new(0);
pub fn limit(bytes: u64) {
    LIMIT.store(bytes.saturating_add(1), Relaxed);
}
pub fn used() -> u64 {
    USED.load(Relaxed) as u64
}
/// After a fork: the columns of the other process do not count in the new one.
#[cfg(feature = "embed")]
pub fn forked() {
    USED.store(0, Relaxed);
}
/// Bytes held by columns, and how many they may hold: an eighth of the memory if nothing else was said, and never more than a
/// quarter of what the indexes leave.
pub fn held() -> (u64, u64) {
    let most = match LIMIT.load(Relaxed) {
        0 => {
            let n = work::machine() / 8;
            limit(n);
            n
        }
        n => n - 1,
    };
    let used = used();
    (used, if work::scarce() { 0 } else { most.min((work::spare() as u64 + used) / 4) })
}
fn seconds() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() + 1
}

// ---- marks ----

#[derive(Default)]
struct Changed {
    list: Vec<u32>,
    /// One bit for each record in the list.
    bits: Vec<u64>,
}
/// The records that were written since the columns looked at them.
#[derive(Default)]
pub struct Marks {
    /// Records from here on are not in any column yet. 0: there are no columns, or too much has changed for them to be of use.
    upto: AtomicU32,
    changed: Mutex<Changed>,
}
impl Marks {
    #[inline(always)]
    pub fn touch(&mut self, rid: u32) {
        if rid < *self.upto.get_mut() {
            self.note(rid);
        }
    }
    fn note(&mut self, rid: u32) {
        let upto = *self.upto.get_mut() as usize;
        let c = self.changed.get_mut().unwrap();
        let (w, bit) = (rid as usize / 64, 1 << (rid % 64));
        if c.bits.len() <= w {
            c.bits.resize(upto.div_ceil(64), 0);
        }
        if c.bits[w] & bit != 0 {
            return;
        }
        c.bits[w] |= bit;
        c.list.push(rid);
        // to read them all again takes no longer then
        if c.list.len() > (upto / 4).max(1024) {
            *c = Changed::default();
            *self.upto.get_mut() = 0;
        }
    }
    fn any(&self) -> bool {
        !self.changed.lock().unwrap().list.is_empty()
    }
}

// ---- columns ----

/// What a document has at a path.
enum Got<'a> {
    Here(El<'a>),
    /// There is an array on the way.
    Odd,
}
fn fetch<'a>(doc: &'a [u8], segs: &[Box<[u8]>]) -> Got<'a> {
    let (last, first) = segs.split_last().unwrap();
    let mut d = doc;
    for s in first {
        match get(d, s) {
            Some(e) if e.t == DOC => d = e.v,
            Some(e) if e.t == ARRAY => return Got::Odd,
            _ => return Got::Here(El::MISSING),
        }
    }
    Got::Here(get(d, last).unwrap_or(El::MISSING))
}

/// Numbers that stand for values begin with those for rows without a document and rows of which only the document can tell.
const ABSENT: u16 = 0;
const ODD: u16 = 1;
const FIRST: usize = 2;
#[derive(Default)]
struct Dict {
    /// Another one whenever a number may stand for another value than before, which new values do not do.
    id: u64,
    codes: Vec<u16>,
    vals: Vec<(u8, Box<[u8]>)>,
    find: HashMap<u64, u16, std::hash::BuildHasherDefault<crate::base::hash::Hash64>>,
    bytes: usize,
    /// Short values met lately and their numbers, which spares most rows a search in `find`.
    lately: Vec<(u128, u16)>,
    /// Worked out when it is asked for, and brought up to date after new values.
    order: Mutex<Arc<Order>>,
}
/// How many values of a dictionary have a place among those met lately.
const LATELY: usize = 256;
/// A value of up to 15 bytes with its type as one number, another one for each. Not for types whose bytes don't tell how many there are.
#[inline]
fn short(e: &El) -> Option<u128> {
    let v = e.v;
    let x = match v.len() {
        8 => rd64(v) as u128,
        4 => rd32(v) as u128,
        0 => 0,
        // two parts that overlap
        9..=15 => rd64(v) as u128 | (rd64(&v[v.len() - 8..]) as u128) << (8 * (v.len() - 8)),
        5..=7 => rd32(v) as u128 | (rd32(&v[v.len() - 4..]) as u128) << (8 * (v.len() - 4)),
        1 => v[0] as u128,
        _ => return None,
    };
    (e.t != REGEX).then_some(x | (e.t as u128) << 120)
}
/// The places of a column's different values in the order of a sort.
#[derive(Default)]
pub struct Order {
    /// The numbers of the values in this order, without those that count as null.
    by: Vec<u16>,
    /// The least is 1, and what sorts as null does has 0. Equal ones have the same.
    pub of: Vec<u32>,
    /// Some look different, but are equal, as 1 and 1.0.
    equals: bool,
    /// Some come before null, or are arrays, which sort by their items.
    odd: bool,
}
fn mixed(x: u128) -> usize {
    ((x as u64 ^ ((x >> 64) as u64).rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize
}
impl Dict {
    fn new() -> Dict {
        static IDS: AtomicU64 = AtomicU64::new(1);
        Dict { id: IDS.fetch_add(1, Relaxed), vals: vec![(MISSING, Box::default()); FIRST], ..Dict::default() }
    }
    fn el(&self, c: u16) -> El<'_> {
        let (t, v) = &self.vals[c as usize];
        El { t: *t, key: b"", v }
    }
    /// The number of a value, and whether it is a new one. None: there are too many different ones.
    fn code(&mut self, e: &El) -> Option<(u16, bool)> {
        let Some(x) = short(e) else { return self.search(e) };
        let at = mixed(x) % LATELY;
        if let Some((y, c)) = self.lately.get(at)
            && *y == x
            && *c >= FIRST as u16
        {
            return Some((*c, false));
        }
        let r = self.search(e);
        if let Some((c, _)) = r {
            self.lately.resize(LATELY, (0, ABSENT));
            self.lately[at] = (x, c);
        }
        r
    }
    fn search(&mut self, e: &El) -> Option<(u16, bool)> {
        if e.v.len() > LONG {
            return Some((ODD, false));
        }
        let h = hash_secret(e.t as u64, e.v);
        if let Some(&c) = self.find.get(&h) {
            let (t, v) = &self.vals[c as usize];
            // two values with one hash are next to impossible, but must not be taken for one
            return Some((if *t == e.t && **v == *e.v { c } else { ODD }, false));
        }
        if self.vals.len() >= MOST || self.bytes > ROOM {
            return None;
        }
        let c = self.vals.len() as u16;
        self.vals.push((e.t, e.v.into()));
        self.find.insert(h, c);
        self.bytes += e.v.len() + 48;
        Some((c, true))
    }
    fn order(&self) -> Arc<Order> {
        let mut now = self.order.lock().unwrap();
        let (n, old) = (self.vals.len(), &**now);
        let had = old.of.len().max(FIRST);
        if had < n || old.of.is_empty() {
            let el = |c: u16| self.el(c);
            let mut new: Vec<u16> = (had..n).map(|c| c as u16).filter(|c| !el(*c).is_nullish()).collect();
            new.sort_by(|a, b| el(*a).cmp(&el(*b)));
            // each goes behind the last of those before that is not greater
            let (mut by, mut from) = (Vec::with_capacity(old.by.len() + new.len()), 0);
            for c in &new {
                let to = from + old.by[from..].partition_point(|x| el(*x).cmp(&el(*c)).is_le());
                by.extend_from_slice(&old.by[from..to]);
                by.push(*c);
                from = to;
            }
            by.extend_from_slice(&old.by[from..]);
            let (mut of, mut equals) = (vec![0; n], old.equals);
            for (k, c) in by.iter().enumerate() {
                let same = k > 0 && {
                    let (a, b) = (by[k - 1] as usize, *c as usize);
                    if a < had && b < had { old.of[a] == old.of[b] } else { el(by[k - 1]).cmp(&el(*c)).is_eq() }
                };
                equals |= same;
                of[*c as usize] = if same { of[by[k - 1] as usize] } else { k as u32 + 1 };
            }
            let odd = old.odd || self.vals[had..].iter().any(|v| matches!(v.0, ARRAY | MINKEY | UNDEF));
            *now = Arc::new(Order { by, of, equals, odd });
        }
        now.clone()
    }
    /// What a column of hashes has in the place of the numbers.
    fn hashes(&self) -> Vec<u32> {
        let to: Vec<u32> = (0..self.vals.len()).map(|c| if c < FIRST { c as u32 } else { hash32(&self.el(c as u16)) }).collect();
        self.codes.iter().map(|c| to[*c as usize]).collect()
    }
    /// Drops the values that no row has any more.
    fn compact(&mut self) {
        let mut to = vec![0; self.vals.len()];
        self.codes.iter().for_each(|c| to[*c as usize] = 1);
        let old = std::mem::replace(self, Dict::new());
        self.codes = old.codes;
        for (i, (t, v)) in old.vals.into_iter().enumerate() {
            to[i] = if i < FIRST {
                i as u16
            } else if to[i] == 1 {
                self.code(&El { t, key: b"", v: &v }).map_or(ODD, |c| c.0)
            } else {
                ABSENT
            };
        }
        self.codes.iter_mut().for_each(|c| *c = to[*c as usize]);
    }
}

/// How the row of a column of numbers differs from the others. Those that are absent look like any other: `live` knows them.
const PLAIN: u8 = 0;
const NONE: u8 = 1;
const NIL: u8 = 2;
const SHORT: u8 = 3; // an int among doubles or longs
const OTHER: u8 = 4;
struct Num {
    /// The type of the plain ones.
    t: u8,
    /// The bits of a double, or a whole number.
    vals: Vec<u64>,
    tags: Option<Vec<u8>>,
    /// The least and greatest of each zone. They may lie farther apart than the values do. NaN is not among them.
    zones: Vec<(u64, u64)>,
}
impl Num {
    fn new(t: u8) -> Num {
        Num { t, vals: vec![], tags: None, zones: vec![] }
    }
    fn tag(&self, i: usize) -> u8 {
        self.tags.as_ref().map_or(PLAIN, |t| t[i])
    }
    fn set_tag(&mut self, i: usize, tag: u8) {
        if tag != PLAIN && self.tags.is_none() {
            self.tags = Some(vec![PLAIN; self.vals.len()]);
        }
        if let Some(t) = &mut self.tags {
            t[i] = tag;
        }
    }
    fn is_double(&self) -> bool {
        self.t == DOUBLE
    }
    fn value(&self, i: usize) -> V<'static> {
        let (x, tag) = (self.vals[i], self.tag(i));
        match tag {
            NIL => V::null(),
            NONE | OTHER => V::missing(),
            SHORT if self.is_double() => V::i32(f64::from_bits(x) as i32),
            SHORT => V::i32(x as i32),
            _ => match self.t {
                DOUBLE => V::f64(f64::from_bits(x)),
                I32 => V::i32(x as i32),
                DATE => V::date(x as i64),
                _ => V::i64(x as i64),
            },
        }
    }
    /// Longs or doubles from here on, with the ints there are among them.
    fn widen(&mut self, t: u8, rows: usize) {
        for i in 0..rows {
            if t == DOUBLE {
                self.vals[i] = (self.vals[i] as i64 as f64).to_bits();
            }
            if self.tag(i) == PLAIN {
                self.set_tag(i, SHORT);
            }
        }
        if t == DOUBLE {
            self.zones.iter_mut().for_each(|z| *z = if z.0 as i64 <= z.1 as i64 { ((z.0 as i64 as f64).to_bits(), (z.1 as i64 as f64).to_bits()) } else { EMPTY_F });
        }
        self.t = t;
    }
    /// Notes a value in its zone.
    fn note(&mut self, i: usize, x: u64) {
        let empty = if self.is_double() { EMPTY_F } else { EMPTY_I };
        if self.zones.len() <= i / ZONE {
            self.zones.resize(i / ZONE + 1, empty);
        }
        let z = &mut self.zones[i / ZONE];
        if self.t == DOUBLE {
            let x = f64::from_bits(x);
            if x < f64::from_bits(z.0) {
                z.0 = x.to_bits();
            }
            if x > f64::from_bits(z.1) {
                z.1 = x.to_bits();
            }
        } else {
            *z = ((z.0 as i64).min(x as i64) as u64, (z.1 as i64).max(x as i64) as u64);
        }
    }
    fn put(&mut self, i: usize, e: &El, rows: usize) {
        match (self.t, e.t) {
            (I32, DOUBLE | I64) => self.widen(e.t, rows),
            _ => {}
        }
        let (x, tag) = match (self.t, e.t) {
            (a, b) if a == b && a == I32 => (rd32(e.v) as i32 as i64 as u64, PLAIN),
            (a, b) if a == b => (rd64(e.v), PLAIN),
            (DOUBLE, I32) => ((rd32(e.v) as i32 as f64).to_bits(), SHORT),
            (I64, I32) => (rd32(e.v) as i32 as i64 as u64, SHORT),
            (_, MISSING) => (0, NONE),
            (_, NULL) => (0, NIL),
            _ => (0, OTHER),
        };
        self.vals[i] = x;
        self.set_tag(i, tag);
        if matches!(tag, PLAIN | SHORT) {
            self.note(i, x);
        }
    }
}
const EMPTY_F: (u64, u64) = (0x7FF0_0000_0000_0000, 0xFFF0_0000_0000_0000); // infinity to minus infinity
const EMPTY_I: (u64, u64) = (i64::MAX as u64, i64::MIN as u64);

/// Hashes begin with those for rows without a document, for those only the document can tell of, and for no value and null.
const NO_ROW: u32 = 0;
const ASK: u32 = 1;
const H_NONE: u32 = 2;
const H_NIL: u32 = 3;
pub fn hash32(e: &El) -> u32 {
    match e.t {
        MISSING => H_NONE,
        NULL => H_NIL,
        ARRAY | DOC | UNDEF | REGEX | CODEWS | DEC => ASK,
        _ => (e.hash() >> 32) as u32 | 4,
    }
}
enum Body {
    Dict(Dict),
    Num(Num),
    /// For fields with many different values: enough to pass over those that are not equal to one.
    Hash(Vec<u32>),
}
struct Column {
    /// For a field of the items of a list: the list's path, a zero byte and the path in an item. `segs` is only the latter.
    path: Path,
    rows: usize,
    /// How many places it has values for: a row each, or for a list an item each.
    slots: usize,
    /// Has it ever had all rows? Then queries use it, and it is not one in the making.
    made: bool,
    /// The thread that makes columns is at it, or will be. Queries do without meanwhile.
    wished: bool,
    body: Body,
    /// Rows of which only the document can tell.
    odd: usize,
    /// While it is made: which rows it has already from the files with fields of whole segments.
    got: Option<Vec<u64>>,
    /// When it was last asked for, in seconds().
    used: AtomicU64,
}
impl Column {
    fn new(p: &str) -> Column {
        let path = match p.split_once('\0') {
            Some((_, of)) => Path { s: p.into(), segs: Path::new(of).segs },
            None => Path::new(p),
        };
        Column { path, rows: 0, slots: 0, made: false, wished: false, body: Body::Dict(Dict::new()), odd: 0, got: None, used: AtomicU64::new(seconds()) }
    }
    /// The list whose items it is about.
    fn list(&self) -> Option<&str> {
        self.path.s.split_once('\0').map(|p| p.0)
    }
    /// Has places for `n` rows. When it has to grow, then for all `all` at once: for a moment both the old and the new list are there.
    fn room(&mut self, n: usize, all: usize) {
        fn grow<T: Clone>(v: &mut Vec<T>, n: usize, all: usize, none: T) {
            if v.capacity() < n {
                let more = if v.is_empty() { all } else { all.max(n + n / 8) };
                v.reserve_exact(more.next_multiple_of(WORD) - v.len());
            }
            v.resize(n, none);
        }
        let n = n.next_multiple_of(WORD);
        match &mut self.body {
            Body::Dict(d) if d.codes.len() < n => grow(&mut d.codes, n, all, ABSENT),
            Body::Num(x) if x.vals.len() < n => {
                grow(&mut x.vals, n, all, 0);
                if let Some(t) = &mut x.tags {
                    grow(t, n, all, PLAIN);
                }
            }
            Body::Hash(h) if h.len() < n => grow(h, n, all, NO_ROW),
            _ => {}
        }
    }
    /// The most bytes that it may have to ask for at once to have `all` rows, also if its values turn out to be numbers.
    fn wants(&self, all: usize) -> usize {
        let more = |have: usize, each: usize| if have < all { (all + all / 8 + WORD) * each } else { 0 };
        match &self.body {
            Body::Dict(d) => more(d.codes.capacity(), 2) + (all + WORD) * 9,
            Body::Num(x) => more(x.vals.capacity(), 9),
            Body::Hash(h) => more(h.capacity(), 4),
        }
    }
    fn is_odd(&self, i: usize) -> bool {
        match &self.body {
            Body::Dict(d) => d.codes[i] == ODD,
            Body::Num(n) => n.tag(i) == OTHER,
            Body::Hash(h) => h[i] == ASK,
        }
    }
    fn had(&self, i: usize) -> bool {
        self.got.as_ref().is_some_and(|g| g.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 != 0))
    }
    /// Has it looked at this row?
    fn knows(&self, i: usize) -> bool {
        i < self.slots || self.had(i)
    }
    /// The document of a row that it had early is another one now.
    fn forget(&mut self, i: usize) {
        if i >= self.slots && self.had(i) {
            self.odd -= self.is_odd(i) as usize;
            self.got.as_mut().unwrap()[i / 64] &= !(1 << (i % 64));
        }
    }
    /// Notes a row ahead of its turn. The column has room for it.
    fn early(&mut self, i: usize, e: &El) {
        if !self.knows(i) {
            self.take(i, Some(Got::Here(*e)));
            self.got.as_mut().unwrap()[i / 64] |= 1 << (i % 64);
        }
    }
    /// The same with a hash: so many different values that no column could number them. False: it holds numbers.
    fn hashed(&mut self) -> bool {
        if let Body::Dict(d) = &self.body {
            self.body = Body::Hash(d.hashes());
            self.odd = (0..self.span()).filter(|i| self.knows(*i) && self.is_odd(*i)).count();
        }
        matches!(self.body, Body::Hash(_))
    }
    fn early_hash(&mut self, i: usize, x: u32) {
        if self.knows(i) {
            return;
        }
        if let Body::Hash(h) = &mut self.body {
            h[i] = x;
            self.odd += (x == ASK) as usize;
            self.got.as_mut().unwrap()[i / 64] |= 1 << (i % 64);
        }
    }
    /// Rows that it has room for, or only those that it has looked at when it does so in order.
    fn span(&self) -> usize {
        match &self.body {
            _ if self.got.is_none() => self.slots,
            Body::Dict(d) => d.codes.len(),
            Body::Num(n) => n.vals.len(),
            Body::Hash(h) => h.len(),
        }
    }
    /// Notes what a row has; None: there is no document. True: the numbers of values have changed.
    fn put(&mut self, i: usize, doc: Option<&[u8]>) -> bool {
        let got = doc.map(|d| fetch(d, &self.path.segs));
        self.take(i, got)
    }
    /// The same with what the document has at the path.
    fn take(&mut self, i: usize, got: Option<Got>) -> bool {
        self.odd -= (self.knows(i) && self.is_odd(i)) as usize;
        let span = self.span();
        let mut anew = false;
        loop {
            match (&mut self.body, &got) {
                (Body::Dict(d), None) => d.codes[i] = ABSENT,
                (Body::Dict(d), Some(Got::Odd)) => d.codes[i] = ODD,
                (Body::Dict(d), Some(Got::Here(e))) => {
                    let c = d.code(e);
                    if let Some((c, _)) = c {
                        d.codes[i] = c;
                    }
                    // a look at all values now and then, as more of them come
                    let many = c.is_some_and(|c| c.1 && d.vals.len() % FEW == 0) && self.numbers();
                    if c.is_none() || many {
                        self.convert(i);
                        anew = true;
                        if c.is_none() {
                            continue;
                        }
                    }
                }
                (Body::Num(n), None) => {
                    n.vals[i] = 0;
                    n.set_tag(i, PLAIN);
                }
                (Body::Num(n), Some(Got::Odd)) => {
                    n.vals[i] = 0;
                    n.set_tag(i, OTHER);
                }
                (Body::Num(n), Some(Got::Here(e))) => n.put(i, e, span),
                (Body::Hash(h), None) => h[i] = NO_ROW,
                (Body::Hash(h), Some(Got::Odd)) => h[i] = ASK,
                (Body::Hash(h), Some(Got::Here(e))) => h[i] = hash32(e),
            }
            break;
        }
        self.odd += self.is_odd(i) as usize;
        anew
    }
    /// Keeps only these places, in this order. Those it has not come to yet are empty.
    fn gather(&mut self, from: &[u32]) {
        fn of<T: Clone>(v: &mut Vec<T>, from: &[u32], none: T) {
            let mut n = Vec::with_capacity((from.len() + from.len() / 8).next_multiple_of(WORD));
            n.extend(from.iter().map(|i| v.get(*i as usize).unwrap_or(&none).clone()));
            n.resize(from.len().next_multiple_of(WORD), none);
            *v = n;
        }
        self.slots = from.iter().rposition(|i| (*i as usize) < self.slots).map_or(0, |i| i + 1);
        match &mut self.body {
            Body::Dict(d) => of(&mut d.codes, from, ABSENT),
            Body::Num(n) => {
                of(&mut n.vals, from, 0);
                if let Some(t) = &mut n.tags {
                    of(t, from, PLAIN);
                }
                // each value may be in any zone now
                let less = |a: u64, b: u64, d: bool| if d { f64::from_bits(a) < f64::from_bits(b) } else { (a as i64) < b as i64 };
                let d = n.is_double();
                let all = n.zones.iter().fold(if d { EMPTY_F } else { EMPTY_I }, |a, z| (if less(z.0, a.0, d) { z.0 } else { a.0 }, if less(a.1, z.1, d) { z.1 } else { a.1 }));
                n.zones = vec![all; from.len().div_ceil(ZONE)];
            }
            Body::Hash(h) => of(h, from, NO_ROW),
        }
        self.odd = (0..self.slots).filter(|i| self.is_odd(*i)).count();
    }
    /// Are nearly all of the different values numbers, or nearly all dates?
    fn numbers(&self) -> bool {
        let Body::Dict(d) = &self.body else { return false };
        let of = |ts: &[u8]| d.vals.iter().filter(|v| ts.contains(&v.0)).count() * 10 >= d.vals.len() * 9;
        of(&[DOUBLE, I32, I64]) || of(&[DATE])
    }
    /// There are too many different values to number them. The row `at` is just being put in.
    #[cold]
    fn convert(&mut self, at: usize) {
        let (numbers, n) = (self.numbers(), self.span().max(at + 1));
        let Body::Dict(d) = &mut self.body else { return };
        if !numbers {
            d.compact();
            if d.vals.len() < MOST / 4 * 3 && d.bytes < ROOM / 4 * 3 {
                return;
            }
        }
        self.body = if numbers {
            // the type of most of them, though ints fit among longs and doubles: the few others are for the documents
            let many = |t: u8| d.vals.iter().skip(FIRST).filter(|v| v.0 == t).count();
            let most = |ts: [u8; 3]| ts.into_iter().max_by_key(|t| many(*t)).unwrap_or(DOUBLE);
            let t = match most([I32, DATE, if many(DOUBLE) > many(I64) { DOUBLE } else { I64 }]) {
                I32 if many(DOUBLE) + many(I64) > 0 => most([I64, DOUBLE, DOUBLE]),
                t => t,
            };
            let mut x = Num::new(t);
            x.vals = Vec::with_capacity(d.codes.capacity());
            x.vals.resize(d.codes.len(), 0);
            for i in 0..n {
                match d.codes[i] {
                    ABSENT => {}
                    ODD => x.set_tag(i, OTHER),
                    c => x.put(i, &d.el(c), n),
                }
            }
            Body::Num(x)
        } else {
            Body::Hash(d.hashes())
        };
        self.odd = (0..self.span()).filter(|i| *i != at && self.knows(*i) && self.is_odd(*i)).count();
    }
    fn size(&self) -> usize {
        match &self.body {
            Body::Dict(d) => d.lately.capacity() * 32 + d.codes.capacity() * 2 + d.bytes + d.find.capacity() * 16 + d.vals.len() * 6,
            Body::Num(n) => n.vals.capacity() * 8 + n.tags.as_ref().map_or(0, |t| t.capacity()) + n.zones.capacity() * 16,
            Body::Hash(h) => h.capacity() * 4,
        }
    }
    /// The value of a row that is neither absent nor odd. A hash has none.
    fn value(&self, i: usize) -> V<'_> {
        match &self.body {
            Body::Dict(d) => V::of(d.el(d.codes[i])),
            Body::Num(n) => n.value(i),
            Body::Hash(_) => V::missing(),
        }
    }
    /// Can it give the value of every row?
    fn tells(&self) -> bool {
        self.odd == 0 && !matches!(self.body, Body::Hash(_))
    }
}

/// Where the items of a list are in the columns of its fields. They lie one after another as the documents do, until a list grows:
/// then it gets new places at the end.
struct List {
    path: Path,
    rows: usize,
    first: Vec<u32>,
    len: Vec<u16>,
    /// How many places were given away, and how many of them are in use.
    next: usize,
    live: usize,
    /// Rows of which only the document can tell, for something in the list is no document, or there is an array on the way to it.
    odd: usize,
    /// No list has moved, so that the places of a row follow those of the row before it.
    neat: bool,
    /// Rows that have changed since. They are looked at when a query wants the list, so that other queries need not wait for that, and
    /// a row that changes again and again is looked at once. `bits`: is a row in it?
    late: Vec<u32>,
    bits: Vec<u64>,
}
/// The length of such a list.
const UNKNOWN: u16 = u16::MAX;
/// The items that $unwind makes of what a document has at a path. None: some are no documents, or it is hard to tell.
fn items<'a>(doc: &'a [u8], segs: &[Box<[u8]>], out: &mut Vec<&'a [u8]>) -> bool {
    out.clear();
    match fetch(doc, segs) {
        Got::Here(e) if e.t == ARRAY => {
            for x in iter(e.v) {
                if x.t != DOC || out.len() + 1 == UNKNOWN as usize {
                    return false;
                }
                out.push(x.v);
            }
        }
        Got::Here(e) if e.t == DOC => out.push(e.v),
        Got::Here(e) if e.t == MISSING || e.is_nullish() => {}
        _ => return false,
    }
    true
}
impl List {
    fn new(path: &str) -> List {
        List { path: Path::new(path), rows: 0, first: vec![], len: vec![], next: 0, live: 0, odd: 0, neat: true, late: vec![], bits: vec![] }
    }
    fn at(&self, i: usize) -> std::ops::Range<usize> {
        let n = if self.len[i] == UNKNOWN { 0 } else { self.len[i] as usize };
        self.first[i] as usize..self.first[i] as usize + n
    }
    /// Notes how many items a row has, None if that can't be told, and gives the places it had.
    fn put(&mut self, i: usize, n: Option<usize>) -> std::ops::Range<usize> {
        let new = i == self.rows;
        if new {
            self.first.push(self.next as u32);
            self.len.push(0);
            self.rows += 1;
        }
        let had = self.at(i);
        self.odd -= (self.len[i] == UNKNOWN) as usize;
        self.odd += n.is_none() as usize;
        let len = n.unwrap_or(0);
        if len > had.len() {
            self.neat &= new;
            self.first[i] = self.next as u32;
            self.next += len;
        } else {
            self.neat &= len == had.len();
        }
        self.live = self.live + len - had.len();
        self.len[i] = n.map_or(UNKNOWN, |n| n as u16);
        had
    }
    /// About how many places it needs for so many rows.
    fn guess(&self, all: usize) -> usize {
        if self.rows < STEP.min(all) { all.saturating_mul(4) } else { (self.next as u128 * all as u128 / self.rows.max(1) as u128) as usize / 32 * 33 + WORD }
    }
    fn size(&self) -> usize {
        (self.first.capacity() + self.late.capacity()) * 4 + self.len.capacity() * 2 + self.bits.capacity() * 8
    }
    fn is_in(&self, paths: &[&str]) -> bool {
        paths.iter().any(|p| p.split_once('\0').is_some_and(|p| p.0 == self.path.s))
    }
    fn later(&mut self, i: usize) {
        if self.bits.len() <= i / 64 {
            self.bits.resize(self.rows.div_ceil(64), 0);
        }
        if self.bits[i / 64] >> (i % 64) & 1 == 0 {
            self.bits[i / 64] |= 1 << (i % 64);
            self.late.push(i as u32);
        }
    }
    /// A document has changed, and so may its list have.
    fn anew<'a>(&mut self, i: usize, doc: Option<&'a [u8]>, cols: &mut [Column], all: usize, list: &mut Vec<&'a [u8]>) {
        let known = doc.is_none_or(|d| items(d, &self.path.segs, list));
        if doc.is_none() || !known {
            list.clear();
        }
        let had = self.put(i, known.then_some(list.len()));
        let mut of: Vec<_> = cols.iter_mut().filter(|c| i < c.rows && c.list() == Some(&self.path.s)).collect();
        put_items(self, i, had, list, &mut of, all);
    }
}
/// Puts what the items of a row have into the columns of their fields.
fn put_items(l: &List, i: usize, had: std::ops::Range<usize>, items: &[&[u8]], cols: &mut [&mut Column], all: usize) {
    let to = l.at(i);
    for c in cols {
        let end = c.slots;
        for k in had.clone().filter(|k| !to.contains(k) && *k < end) {
            c.take(k, None);
        }
        if to.is_empty() {
            continue;
        }
        // (the first few tell how many there will be)
        c.room(to.end, if l.rows < STEP { to.end * 2 } else { l.guess(all) });
        for (k, d) in to.clone().zip(items) {
            c.put(k, Some(d));
            c.slots = c.slots.max(k + 1);
        }
    }
}

/// How many documents were read for a field that has no column, and until when it gets none.
#[derive(Default)]
struct Heat(usize, u64);
#[derive(Default)]
pub struct Store {
    cols: Vec<Column>,
    /// Those that have columns for fields of their items.
    lists: Vec<List>,
    /// Rows that have a document, and how many rows have been looked at.
    live: Vec<u64>,
    rows: usize,
    heat: HashMap<String, Heat>,
    /// Fields with too many different values for a column to give them back, and until when this is taken for granted.
    dull: HashMap<String, u64>,
    /// How many documents were read because the columns were too far behind.
    spent: usize,
    /// What is counted in USED.
    held: usize,
}
impl Drop for Store {
    fn drop(&mut self) {
        USED.fetch_sub(self.held, Relaxed);
    }
}
const TINY: bool = cfg!(feature = "tiny-segments");
/// Values that columns got from the files with fields of whole segments.
pub static SEEDED: AtomicU64 = AtomicU64::new(0);
/// Do the files with fields of whole segments have most of what these columns need?
fn kept(c: &Coll, d: &Data, log: &Log, names: &[&str]) -> bool {
    let (all, with, of) = log.strips();
    // of a small collection as much would be read for each of them as for a large one
    if !TINY && (with < of / 2 || d.bytes < of / 16) {
        return false;
    }
    let rows: usize = all.iter().filter(|s| names.iter().all(|n| s.knows(c.id, n))).map(|s| s.rows(c.id)).sum();
    rows >= if TINY { 1 } else { d.ids.count / 2 }
}
/// Has new columns begin with what these files say.
fn seed(c: &Coll, log: &Log, names: &[&str], run: &mut Run) -> Res<()> {
    let new = {
        let d = c.look()?;
        if !kept(c, &d, log, names) {
            return Ok(());
        }
        let Some(mut s) = d.cols.write() else { return Ok(()) };
        if s.lost(&d) {
            return Ok(());
        }
        s.extend(&d);
        let n = s.rows;
        let mut new: Vec<String> = vec![];
        for col in s.cols.iter_mut().filter(|c| names.contains(&&*c.path.s) && c.list().is_none() && c.rows == 0 && !c.made) {
            col.room(n, n);
            col.got = Some(vec![0; n.div_ceil(64)]);
            new.push(col.path.s.clone());
        }
        new
    };
    let _first = crate::storage::log::urgent();
    for strip in log.strips().0 {
        if new.is_empty() || strip.rows(c.id) == 0 {
            continue;
        }
        // read with no lock held
        let vals: Vec<(&String, Vals)> = new.iter().filter_map(|n| Some((n, strip.vals(c.id, n)?))).collect();
        let Some(places) = strip.places(c.id).filter(|_| !vals.is_empty()) else { continue };
        for (name, vals) in &vals {
            let d = c.look()?;
            let Some(mut s) = d.cols.write() else { return Ok(()) };
            if s.lost(&d) || !log.is_at(&strip) {
                break;
            }
            let rows = s.rows;
            let Some(col) = s.col(name).map(|i| &mut s.cols[i]).filter(|c| c.got.is_some()) else { continue };
            // The document may have been changed or deleted since. One with a patch is where it was, and only the file has the old values.
            let row = |i: usize| places.get(i).filter(|(r, at)| (*r as usize) < rows && d.ids.off(*r) == Some(*at) && !d.patched.contains_key(r)).map(|p| p.0 as usize);
            SEEDED.fetch_add(places.len() as u64, Relaxed);
            match vals {
                Vals::None => (0..places.len()).filter_map(row).for_each(|i| col.early(i, &El::MISSING)),
                Vals::Hashes(h) => {
                    if col.hashed() {
                        h.iter().enumerate().for_each(|(i, x)| _ = row(i).map(|r| col.early_hash(r, *x)));
                    }
                }
                Vals::Some { .. } => vals.each(&mut |i, e| _ = row(i).map(|r| col.early(r, e))),
            }
        }
        run.tick(STEP as i64)?;
    }
    Ok(())
}
impl Store {
    fn col(&self, path: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.path.s == path)
    }
    fn ready(&self, path: &str) -> Option<usize> {
        self.col(path).filter(|i| self.cols[*i].rows == self.rows)
    }
    fn tally(&mut self) {
        let Store { cols, lists, .. } = self;
        lists.retain(|l| cols.iter().any(|c| c.list() == Some(&l.path.s)));
        let n = self.cols.iter().map(Column::size).sum::<usize>() + self.lists.iter().map(List::size).sum::<usize>() + self.live.capacity() * 8;
        USED.fetch_add(n, Relaxed);
        USED.fetch_sub(std::mem::replace(&mut self.held, n), Relaxed);
    }
    fn clear(&mut self) {
        (self.cols, self.lists, self.live, self.rows) = (vec![], vec![], vec![], 0);
        self.tally();
    }
    fn has(&self, i: usize) -> bool {
        self.live[i / WORD] >> (i % WORD) & 1 != 0
    }
    /// Has it seen all there is, for these fields?
    fn fresh(&self, d: &Data, paths: &[&str]) -> bool {
        let n = d.ids.len();
        d.ids.plain() && d.ids.marks.upto.load(Relaxed) as usize >= n && n > 0 && self.rows == n && !d.ids.marks.any() && paths.iter().all(|p| self.col(p).is_none_or(|i| self.cols[i].rows == n)) && self.late(paths) == 0
    }
    /// Rows of the lists of these fields that have changed since it looked at them.
    fn late(&self, paths: &[&str]) -> usize {
        self.lists.iter().filter(|l| l.is_in(paths)).map(|l| l.late.len()).sum()
    }
    /// How many documents it would have to look at to have seen all there is, for these fields.
    fn behind(&self, d: &Data, paths: &[&str]) -> usize {
        let n = d.ids.len();
        self.cols.iter().filter(|c| paths.contains(&&*c.path.s)).map(|c| n - c.rows.min(n)).max().unwrap_or(0) + self.late(paths) + d.ids.marks.changed.lock().unwrap().list.len()
    }
    /// Were the marks lost, or the collection emptied?
    fn lost(&self, d: &Data) -> bool {
        !d.ids.plain() || self.rows > 0 && (d.ids.marks.upto.load(Relaxed) as usize) < self.rows || self.rows > d.ids.len()
    }
    /// Takes note of which rows there are.
    fn extend(&mut self, d: &Data) {
        let (ids, n) = (&d.ids, d.ids.len());
        if self.rows < n {
            self.live.resize(n.div_ceil(WORD), 0);
            let mut offs = [0; WORD];
            while self.rows < n {
                let (from, k) = (self.rows, (WORD - self.rows % WORD).min(n - self.rows));
                ids.offs(from, false, &mut offs[..k]);
                for (j, o) in offs[..k].iter().enumerate() {
                    self.live[from / WORD] |= ((*o != 0) as u64) << ((from + j) % WORD);
                }
                self.rows += k;
            }
        }
        ids.marks.upto.store(self.rows as u32, Relaxed);
    }
    /// How many places a column needs for so many rows.
    fn places(&self, c: &Column, rows: usize) -> usize {
        match c.list() {
            Some(p) => self.lists.iter().find(|l| l.path.s == p).map_or(rows.saturating_mul(4), |l| l.guess(rows)),
            None => rows,
        }
    }
    /// Lists that moved have left places behind. When they are too many all move together again.
    fn tidy(&mut self) {
        let Store { lists, cols, .. } = self;
        for l in lists.iter_mut().filter(|l| l.next > l.live + l.live / 2 + STEP) {
            let was: Vec<_> = (0..l.rows).map(|i| l.at(i)).collect();
            l.next = 0;
            for (i, w) in was.iter().enumerate() {
                l.first[i] = l.next as u32;
                l.next += w.len();
            }
            l.neat = true;
            let from: Vec<u32> = was.into_iter().flat_map(|w| w.start as u32..w.end as u32).collect();
            for c in cols.iter_mut().filter(|c| c.list() == Some(&l.path.s)) {
                c.gather(&from);
            }
        }
    }
    /// Looks at up to `most` documents that have changed, or are new to the columns of these fields. False: there are more.
    fn follow(&mut self, d: &Data, log: &Log, paths: &[&str], mut most: usize) -> bool {
        if self.lost(d) {
            self.clear();
        }
        let ids = &d.ids;
        // A server that may have no more memory ends when it asks for some, but it can do without columns. What else goes on needs a part.
        let wants = self.cols.iter().filter(|c| paths.contains(&&*c.path.s) || c.rows > 0).map(|c| c.wants(self.places(c, ids.len()))).sum::<usize>();
        if wants > 0 && Vec::<u8>::new().try_reserve_exact(wants.saturating_add((work::machine() / 8).clamp(16 << 20, 1 << 30) as usize)).is_err() {
            FULL.store(seconds(), Relaxed);
            for c in self.cols.drain(..) {
                self.heat.entry(c.path.s).or_default().1 = seconds() + 60;
            }
            self.clear();
            self.tally();
            return false;
        }
        for p in self.cols.iter().filter_map(Column::list) {
            if !self.lists.iter().any(|l| l.path.s == p) {
                self.lists.push(List::new(p));
            }
        }
        let mut list = vec![];
        let mut c = ids.marks.changed.lock().unwrap();
        while let Some(rid) = c.list.pop() {
            c.bits[rid as usize / 64] &= !(1 << (rid % 64));
            let (i, off) = (rid as usize, ids.off(rid));
            if i < self.rows {
                let bit = 1 << (i % WORD);
                if off.is_some() { self.live[i / WORD] |= bit } else { self.live[i / WORD] &= !bit }
            }
            if let Some(o) = c.list.len().checked_sub(8).and_then(|k| ids.off(c.list[k])) {
                log.soon(o);
            }
            let doc = off.map(|o| d.at(log, rid, o));
            for col in self.cols.iter_mut().filter(|c| c.list().is_none()) {
                if i < col.rows { _ = col.put(i, doc) } else { col.forget(i) }
            }
            for l in self.lists.iter_mut().filter(|l| i < l.rows) {
                if l.is_in(paths) { l.anew(i, doc, &mut self.cols, ids.len(), &mut list) } else { l.later(i) }
            }
            most -= 1;
            if most == 0 {
                return false;
            }
        }
        if c.bits.len() > 1 << 16 {
            c.bits = vec![];
        }
        drop(c);
        for l in self.lists.iter_mut().filter(|l| l.is_in(paths)) {
            while let Some(rid) = l.late.pop() {
                l.bits[rid as usize / 64] &= !(1 << (rid % 64));
                if let Some(o) = l.late.len().checked_sub(8).and_then(|k| ids.off(l.late[k])) {
                    log.soon(o);
                }
                l.anew(rid as usize, ids.off(rid).map(|o| d.at(log, rid, o)), &mut self.cols, ids.len(), &mut list);
                most -= 1;
                if most == 0 {
                    return false;
                }
            }
            (l.late, l.bits) = (vec![], vec![]);
        }
        self.tidy();
        let n = ids.len();
        self.extend(d);
        // those that are the farthest behind first
        let mut offs = [0; WORD];
        let wanted = |c: &Column| paths.contains(&&*c.path.s);
        while let Some(from) = self.cols.iter().filter(|c| wanted(c)).map(|c| c.rows).filter(|r| *r < n).min() {
            if most == 0 {
                break;
            }
            let next = self.cols.iter().filter(|c| wanted(c)).map(|c| c.rows).filter(|r| *r > from).min().unwrap_or(n);
            let k = (next.min(n) - from).min(WORD).min(most);
            ids.offs(from, false, &mut offs[..k]);
            // fields of the document itself are found together, and the others one by one
            let (mut flat, mut deep): (Vec<&mut Column>, Vec<&mut Column>) = (vec![], vec![]);
            let mut lists: Vec<(&mut List, Vec<&mut Column>)> = self.lists.iter_mut().map(|l| (l, vec![])).collect();
            for c in self.cols.iter_mut().filter(|c| wanted(c) && c.rows == from) {
                if let Some(i) = c.list().and_then(|p| lists.iter().position(|l| l.0.path.s == p)) {
                    lists[i].1.push(c);
                    continue;
                }
                if c.path.segs.len() == 1 && flat.len() < Names::MOST { flat.push(c) } else { deep.push(c) }
            }
            let names: Vec<Box<[u8]>> = flat.iter().map(|c| c.path.segs[0].clone()).collect();
            let names = Names::new(names.iter().map(|n| &n[..]));
            let mut found = vec![El::MISSING; flat.len()];
            let listed = lists.iter().any(|l| !l.1.is_empty());
            let seeded = flat.iter().chain(&deep).any(|c| c.got.is_some());
            flat.iter_mut().chain(&mut deep).for_each(|c| c.room(from + k, n));
            for (j, &o) in offs[..k].iter().enumerate() {
                if let Some(&o) = offs[..k].get(j + 8).filter(|o| **o != 0 && !seeded) {
                    log.near(o, 4);
                }
                let i = from + j;
                // those that all columns have already need not be read
                let doc = (o != 0 && (listed || flat.iter().chain(&deep).any(|c| !c.had(i)))).then(|| d.at(log, ids.at(i as i64), o));
                if let Some(d) = doc
                    && flat.iter().any(|c| !c.had(i))
                {
                    names.get(d, &mut found);
                }
                for (c, e) in flat.iter_mut().zip(&found) {
                    if !c.had(i) {
                        c.take(i, doc.map(|_| Got::Here(*e)));
                    }
                    c.rows += 1;
                    c.slots = c.rows;
                }
                for c in &mut deep {
                    if !c.had(i) {
                        c.put(i, doc);
                    }
                    c.rows += 1;
                    c.slots = c.rows;
                }
                for (l, of) in lists.iter_mut().filter(|l| !l.1.is_empty()) {
                    let known = doc.is_none_or(|d| items(d, &l.path.segs, &mut list));
                    if doc.is_none() || !known {
                        list.clear();
                    }
                    if l.rows == from + j {
                        l.put(from + j, known.then_some(list.len()));
                    }
                    put_items(l, from + j, 0..0, &list, of, n);
                    of.iter_mut().for_each(|c| c.rows += 1);
                }
            }
            most -= k;
        }
        ids.marks.upto.store(self.rows as u32, Relaxed);
        self.tally();
        self.cols.iter_mut().filter(|c| c.rows == n).for_each(|c| (c.made, c.got) = (true, None));
        self.cols.iter().filter(|c| wanted(c)).all(|c| c.rows == n)
    }
    /// Drops columns that can't tell most of their rows, as when a field lies inside arrays: to ask them first only takes time.
    fn give_up(&mut self) {
        let odd = |c: &Column| c.list().is_some_and(|p| self.lists.iter().any(|l| l.path.s == p && l.odd > c.rows / 2));
        let vain: Vec<String> = self.cols.iter().filter(|c| c.rows >= 4 * STEP && (c.odd > c.slots / 2 || odd(c))).map(|c| c.path.s.clone()).collect();
        for p in vain {
            self.cols.retain(|c| c.path.s != p);
            *self.heat.entry(p).or_default() = Heat(0, seconds() + IDLE);
        }
    }
    /// Makes room for so many bytes among the columns of this collection that nobody has used for a while, but not these. False:
    /// that would not be enough, so all of them stay.
    fn yield_some(&mut self, but: &[&str], bytes: usize) -> bool {
        let (used, most) = held();
        let mut lacks = (used + bytes as u64).saturating_sub(most) as usize;
        let mut old: Vec<(u64, usize, String)> =
            (self.cols.iter()).filter(|c| !but.contains(&&*c.path.s) && c.used.load(Relaxed) + IDLE_FULL <= seconds()).map(|c| (c.used.load(Relaxed), c.size(), c.path.s.clone())).collect();
        if old.iter().map(|c| c.1).sum::<usize>() < lacks {
            return false;
        }
        old.sort_unstable();
        for (_, size, path) in old {
            if lacks == 0 {
                break;
            }
            self.cols.retain(|c| c.path.s != path);
            lacks = lacks.saturating_sub(size);
        }
        self.tally();
        true
    }
}

/// The columns of a collection.
#[derive(Default)]
pub struct Columns {
    store: RwLock<Store>,
    /// Held by who makes columns. Others go on without meanwhile.
    making: Mutex<()>,
    news: Arc<News>,
    pub vain: Vain,
}
/// What queries and the thread that makes columns tell each other without a lock.
#[derive(Default)]
struct News {
    /// How often that thread was done with some.
    turns: AtomicU64,
    /// How many queries wait for the lock. Whoever makes columns takes it again and again, and has to let them have it in between.
    queue: AtomicU32,
    /// So many nanoseconds of work are left for the thread, which has found that it shares a processor with others. 0: it has one for itself.
    left: AtomicU64,
    /// How many queries do nothing until it is done.
    wanted: AtomicU32,
}
impl News {
    /// Until nobody waits for the columns any more, though not for long. No lock may be held.
    fn give_way(&self) {
        for _ in 0..50 {
            if self.queue.load(Relaxed) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
}
/// Sees to it that the thread that makes columns takes little from the queries where there is no processor to spare.
struct Pace {
    /// How long it had worked after the first step, which takes longer, and the rows it had looked at.
    first: Option<(Duration, usize)>,
    rested: Duration,
    looked: Duration,
    at: Instant,
}
impl Pace {
    fn new() -> Pace {
        let now = crate::base::sys::worked();
        Pace { first: None, rested: now, looked: now, at: Instant::now() }
    }
    /// What went by since the last step was a wait for something else.
    fn waited(&mut self) {
        (self.looked, self.at) = (crate::base::sys::worked(), Instant::now());
    }
    /// After each step, with no lock held. `done` rows of `all` have been looked at.
    fn step(&mut self, news: &News, done: usize, all: usize) {
        /// Work in smaller bits takes far longer, as the processor's caches are cold after each rest.
        const LOOK: Duration = Duration::from_millis(4);
        /// It rests so many times as long as it has worked.
        const REST: u32 = 7;
        let now = crate::base::sys::worked();
        let (first, from) = *self.first.get_or_insert((now, done));
        let ran = now - self.looked;
        if ran < LOOK {
            return;
        }
        if self.at.elapsed().saturating_sub(ran) > ran / 2 {
            if done - from.min(done) >= 8 * STEP {
                let each = (now - first).as_nanos() as u64 / (done - from) as u64;
                news.left.store((each * all.saturating_sub(done) as u64).max(1), Relaxed);
            }
            let end = Instant::now() + ((now - self.rested) * REST).min(Duration::from_millis(35));
            while news.wanted.load(Relaxed) == 0 && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.rested = now;
        }
        self.waited();
    }
}
impl Columns {
    fn read(&self) -> Option<RwLockReadGuard<'_, Store>> {
        if let Ok(s) = self.store.try_read() {
            return Some(s);
        }
        self.news.queue.fetch_add(1, Relaxed);
        let s = self.store.read().ok();
        self.news.queue.fetch_sub(1, Relaxed);
        s
    }
    fn write(&self) -> Option<RwLockWriteGuard<'_, Store>> {
        self.news.queue.fetch_add(1, Relaxed);
        let s = self.store.write().ok();
        self.news.queue.fetch_sub(1, Relaxed);
        s
    }
    /// Forgets columns that nobody has asked for lately.
    pub fn rest(&self) {
        if self.read().is_some_and(|s| s.held == 0) {
            return;
        }
        // memory runs out, or the indexes want it
        let (used, most) = held();
        let idle = if used > most + most / 8 {
            0
        } else if seconds() < FULL.load(Relaxed) + 60 && FULL.load(Relaxed) > 0 {
            IDLE_FULL
        } else {
            IDLE
        };
        let Some(mut s) = self.write() else { return };
        s.cols.retain(|c| c.used.load(Relaxed) + idle > seconds());
        if s.cols.is_empty() {
            s.clear();
        }
        s.tally();
    }
    /// The columns as of the data that is locked. None: too much has changed.
    pub fn view(&self, d: &Data, log: &Log, paths: &[&str]) -> Option<RwLockReadGuard<'_, Store>> {
        for tries in 0..3 {
            let s = self.read()?;
            if s.fresh(d, paths) {
                READS.fetch_add(1, Relaxed);
                return Some(s);
            }
            if s.rows == 0 || tries == 2 {
                return None;
            }
            drop(s);
            let mut s = self.write()?;
            if s.lost(d) || !s.fresh(d, paths) && !s.follow(d, log, paths, BEHIND) {
                return None;
            }
        }
        None
    }
}
impl Columns {
    /// Can they say at once what a filter finds, and which values the first few of these fields have there? Not where they would first
    /// have to be made or to catch up, nor where a condition is asked for each number by itself, which takes about as long as an index.
    pub fn at_hand(&self, d: &Data, m: &M, paths: &[String], values: usize) -> bool {
        fn swift(s: &Store, m: &M) -> bool {
            match m {
                M::True => true,
                M::And(v) | M::Or(v) => v.iter().all(|m| swift(s, m)),
                M::Not(m) => swift(s, m),
                M::Path(p, x) => s.ready(&p.s).is_some_and(|i| match s.cols[i].body {
                    Body::Dict(_) => true,
                    Body::Num(_) => matches!(x, P::Cmp(..) | P::Exists),
                    Body::Hash(_) => false,
                }),
                _ => false,
            }
        }
        let Some(s) = self.read() else { return false };
        let names: Vec<&str> = paths.iter().map(|p| &p[..]).collect();
        s.rows > 0 && !s.lost(d) && s.behind(d, &names) <= BEHIND && names.iter().all(|p| s.ready(p).is_some()) && names[..values].iter().all(|p| s.field(p).is_some()) && swift(&s, m)
    }
}
/// Is it worth it for a query to begin again with columns, after it has read `done` of `all` documents?
pub fn early(done: u64, all: u64) -> bool {
    done <= all / 2
}
/// A query reads for so long before it tells from that how long it would take: the first documents are no measure.
const SOME: Duration = Duration::from_millis(8);
/// What a query waits for that has begun to read the documents, because the columns for it are still being made. Once they are there
/// it may be faster to begin again with them.
pub struct Wish {
    news: Arc<News>,
    seen: u64,
    names: Vec<String>,
    values: usize,
    /// How long this thread had worked when it began, and whether it has thought about waiting.
    began: Duration,
    since: Instant,
    thought: bool,
    /// How many documents the command had read by then.
    pub from: u64,
    /// The columns were already being made for an earlier query, so more of the kind are likely to come.
    again: bool,
    /// Columns are sure to do for the query, so that it may wait for them.
    pub sure: bool,
}
impl Wish {
    fn new(d: &Data, names: &[&str], values: usize, last: Option<Wish>, run: &Run) -> Wish {
        let news = d.cols.news.clone();
        if let Some(w) = last.filter(|w| Arc::ptr_eq(&w.news, &news) && w.names == names && w.values == values && w.seen == news.turns.load(Acquire)) {
            return w;
        }
        Wish { from: run.docs, again: !run.gave, seen: news.turns.load(Acquire), news, names: names.iter().map(|n| n.to_string()).collect(), values, began: crate::base::sys::worked(), since: Instant::now(), thought: false, sure: true }
    }
    /// Is there something new since the last look?
    #[inline]
    pub fn rings(&self) -> bool {
        self.news.turns.load(Relaxed) != self.seen || !self.thought && self.news.left.load(Relaxed) != 0 && self.since.elapsed() >= SOME
    }
    /// Where the query and the thread that makes the columns are in each other's way, the query waits if it would take half as long again
    /// by itself. If it is not the first to want them, it may also lose a quarter, once, for those that follow. It has read `done` documents of `all`. No lock may be held.
    pub fn wait(&mut self, done: u64, all: u64, run: &mut Run) -> Res<()> {
        let left = self.news.left.load(Relaxed);
        if self.thought || left == 0 || self.since.elapsed() < SOME || self.news.turns.load(Acquire) != self.seen {
            return Ok(());
        }
        self.thought = true;
        let mine = (crate::base::sys::worked() - self.began).as_nanos() as u64 / done.max(1) * all.saturating_sub(done);
        let most = if self.again { mine / 4 * 5 } else { mine / 3 * 2 };
        if !self.sure || most < left {
            return Ok(());
        }
        self.news.wanted.fetch_add(1, Relaxed);
        let end = Instant::now() + Duration::from_nanos(left * 2);
        let mut r = Ok(());
        while r.is_ok() && self.news.turns.load(Acquire) == self.seen && Instant::now() < end {
            std::thread::sleep(Duration::from_micros(500));
            r = run.tick(0);
        }
        self.news.wanted.fetch_sub(1, Relaxed);
        r
    }
    /// Are they there now, up to a few rows that whoever uses them adds?
    pub fn came(&mut self, d: &Data) -> bool {
        let turns = self.news.turns.load(Acquire);
        if std::mem::replace(&mut self.seen, turns) == turns {
            return false;
        }
        let Some(s) = d.cols.read() else { return false };
        let names: Vec<&str> = self.names.iter().map(|n| &n[..]).collect();
        let has = |(i, p): (usize, &&str)| s.col(p).is_some_and(|c| i >= self.values || !matches!(s.cols[c].body, Body::Hash(_)));
        s.rows > 0 && !s.lost(d) && s.behind(d, &names) <= STEP && names.iter().enumerate().all(has)
    }
}
/// The columns that queries of a database have asked for. A thread of its own makes them, so that queries need not wait for that.
#[derive(Default)]
pub struct Maker {
    jobs: Mutex<Jobs>,
    bell: Condvar,
}
#[derive(Default)]
struct Jobs {
    list: VecDeque<(Arc<Coll>, Vec<String>, usize)>,
    /// Is there a thread for them?
    open: bool,
    over: bool,
}
impl Maker {
    /// Is there a thread to leave a job to? Otherwise whoever asks has to do it.
    fn takes(&self) -> bool {
        // the tests are to try both ways
        static N: AtomicU32 = AtomicU32::new(0);
        if cfg!(feature = "tiny-segments") && N.fetch_add(1, Relaxed) % 2 == 0 {
            return false;
        }
        let j = self.jobs.lock().unwrap();
        j.open && !j.over
    }
    fn give(&self, c: &Arc<Coll>, names: &[&str], values: usize) {
        let mut j = self.jobs.lock().unwrap();
        j.list.push_back((c.clone(), names.iter().map(|n| n.to_string()).collect(), values));
        self.bell.notify_one();
    }
    /// Makes columns until stop() is called and `over` raised.
    pub fn run(db: &Db, over: &Arc<AtomicBool>) {
        let me = &db.maker;
        // it comes after those that answer clients, like the pool's
        crate::base::sys::patient(crate::network::net::NICE);
        me.jobs.lock().unwrap().open = true;
        loop {
            let (c, names, values) = {
                let mut j = me.bell.wait_while(me.jobs.lock().unwrap(), |j| j.list.is_empty() && !j.over).unwrap();
                if j.over {
                    j.list.clear();
                    return;
                }
                j.list.pop_front().unwrap()
            };
            work::begin(false, None, vec![over.clone()]);
            let mut run = Run { gone: Some(over.clone()), ..Run::default() };
            let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
            let done = make(&c, &db.log, &names, values, true, &mut run);
            let Ok(d) = c.look() else { continue };
            if let Some(mut s) = d.cols.write() {
                s.cols.iter_mut().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.wished = false);
                // nobody would go on with what was left half done
                if !matches!(done, Ok(true)) {
                    s.cols.retain(|c| c.made || c.wished);
                    if s.cols.is_empty() {
                        s.clear();
                    }
                    s.tally();
                }
            }
            d.cols.news.left.store(0, Relaxed);
            d.cols.news.turns.fetch_add(1, Release);
        }
    }
    /// Ends the thread, once `over` is raised.
    pub fn stop(&self) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).over = true;
        self.bell.notify_all();
    }
}
/// Were they turned off?
pub fn off() -> bool {
    held().1 == 0
}
/// Can these paths have columns? Names that are numbers may be places in arrays.
fn plain(p: &str) -> bool {
    if let Some((list, of)) = p.split_once('\0') {
        return plain(list) && plain(of);
    }
    !p.is_empty() && !p.starts_with(['$', '\0']) && p.split('.').all(|s| !s.is_empty() && crate::language::query::seg_index(s.as_bytes()).is_none())
}
/// Does it ask nothing of any field that could have a column?
pub fn blind(m: &M) -> bool {
    let mut f = vec![];
    fields(m, &mut f);
    f.is_empty()
}
/// Does it ask each document which shard it belongs to?
pub fn parted(m: &M) -> bool {
    match m {
        M::Part(p) => !p.all(),
        M::And(v) => v.iter().any(parted),
        _ => false,
    }
}
/// May it say something else when a document is asked again? Columns can turn out not to do after a part of the documents was
/// asked, and then all are asked anew.
pub fn fickle(m: &M) -> bool {
    m.any(&|m| match m {
        M::Sample(_) | M::Where(_) => true,
        M::Expr(e) => !crate::engine::gather::steady(e),
        _ => false,
    })
}
/// The fields that a filter asks something of.
pub fn fields(m: &M, out: &mut Vec<String>) {
    match m {
        M::And(v) | M::Or(v) => v.iter().for_each(|m| fields(m, out)),
        M::Not(m) => fields(m, out),
        M::Path(p, _) if plain(&p.s) && !out.contains(&p.s) => out.push(p.s.clone()),
        _ => {}
    }
}
/// Queries that were begun with columns, which then turned out to be of no use for them, and until when not to try again. It costs
/// twice the time.
#[derive(Default)]
pub struct Vain(Mutex<HashMap<u64, u64>>);
impl Vain {
    pub fn has(&self, query: impl FnOnce() -> u64) -> bool {
        let l = self.0.lock().unwrap();
        !l.is_empty() && l.get(&query()).is_some_and(|t| *t > seconds())
    }
    pub fn add(&self, query: u64) {
        let mut l = self.0.lock().unwrap();
        if l.len() >= KNOWN {
            l.clear();
        }
        l.insert(query, seconds() + IDLE);
    }
}
/// How many documents a query reads without columns: to make them must not cost more than what such queries take together.
#[derive(Clone, Copy)]
pub enum Reads {
    All,
    Some(usize),
    /// So many more since it said so last, and nobody knows how many will follow. Without `make`, the client waits for a part of
    /// the results, and only columns that are there are of use.
    More {
        docs: usize,
        make: bool,
    },
}
/// Are many of the documents not in memory?
fn away(d: &Data, log: &Log) -> bool {
    const LOOKS: usize = 64;
    let n = d.ids.len();
    let gone = (0..LOOKS).filter_map(|i| d.ids.off((n / LOOKS * i) as u32)).filter(|o| !log.look_for(*o)).count();
    gone > LOOKS / 4
}
/// Sees to it that the columns for these fields are there and nearly up to date, if they are worth it. False: do without.
/// `values`: so many of them, which come first, have to give the value of each row, and without all columns there is no point. 0: they
/// are only for a filter, to which each is of use. No lock may be held. What takes long is left to another thread: the query does without
/// then, and `run.wish` says what to look out for.
pub fn prepare(c: &Arc<Coll>, db: &Db, paths: &[String], values: usize, reads: Reads, run: &mut Run) -> Res<bool> {
    let must = values > 0;
    let last = run.wish.take();
    if paths.is_empty() || run.view.is_some() || c.capped.is_some() || crate::types::collation::current().is_some() || held().1 == 0 || must && !paths.iter().all(|p| plain(p)) {
        return Ok(false);
    }
    let names: Vec<&str> = paths.iter().map(|p| &p[..]).filter(|p| plain(p)).collect();
    let wide = db.log.is_wide() || TINY;
    if wide && run.stays() {
        db.log.find_strips();
    }
    {
        let d = c.look()?;
        if d.ids.count < LEAST || d.ids.up || !d.ids.plain() || d.ids.count < d.ids.len() / 8 {
            return Ok(false);
        }
        // a scan of all that is too long for this thread is not counted before it has moved to another
        let far = matches!(reads, Reads::All) && d.ids.len() > QUICK && !run.stays();
        let Some(s) = d.cols.read() else { return Ok(false) };
        if names[..values].iter().any(|p| s.col(p).map_or_else(|| s.dull.get(*p).is_some_and(|t| *t > seconds()), |i| matches!(s.cols[i].body, Body::Hash(_)))) {
            return Ok(false);
        }
        s.cols.iter().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.used.store(seconds(), Relaxed));
        if s.fresh(&d, &names) && names.iter().all(|p| s.ready(p).is_some()) {
            return Ok(true);
        }
        drop(s);
        if far {
            drop(d);
            run.heavy()?;
            return Ok(false);
        }
        let Some(mut s) = d.cols.write() else { return Ok(false) };
        if s.lost(&d) {
            s.clear();
        }
        if s.cols.iter().any(|c| c.wished && names.contains(&&*c.path.s)) {
            run.wish = Some(Wish::new(&d, &names, values, last, run));
            return Ok(false);
        }
        let now = seconds();
        if s.heat.len() > KNOWN {
            s.heat.clear();
        }
        let mut all = true;
        let n = d.ids.len();
        let (docs, make) = match reads {
            Reads::More { docs, make } => (docs, make),
            Reads::Some(docs) => (docs, true),
            Reads::All => (n, true),
        };
        // a command may ask more than once, but reads the documents once: that must not look like several that want a column
        let again = run.columned == Some(c.id);
        if !matches!(reads, Reads::More { .. }) {
            run.columned = Some(c.id);
        }
        // Where the disk has to read the documents, columns cost next to nothing beside that: the first query for a field has them made
        // while it reads. And if fields are kept in files of their own, it need not read the documents at all.
        let kept = wide && kept(c, &d, &db.log, &names);
        let cold = kept || db.log.is_wide() && away(&d, &db.log);
        let need = n * 3 * names.iter().filter(|p| s.col(p).is_none()).map(|p| if p.contains('\0') { 4 } else { 1 }).sum::<usize>();
        for p in &names {
            if s.col(p).is_some() {
                continue;
            }
            let h = s.heat.entry(p.to_string()).or_default();
            h.0 += if again { 0 } else { docs };
            all &= make && h.0 >= (if cold { n } else { ASKED * n }) - n / 4 && h.1 <= now;
        }
        if !all && must {
            return Ok(false);
        }
        // what takes long is for the thread that makes columns, or begins again in another thread before anything is settled here
        let here = kept || !db.maker.takes();
        if need > 0 && all && n > 4 * STEP && here && !run.stays() {
            drop(s);
            drop(d);
            run.heavy()?;
            return Ok(false);
        }
        if need > 0 && all {
            if !s.yield_some(&names, need) {
                FULL.store(now, Relaxed);
                names.iter().for_each(|p| _ = s.heat.get_mut(*p).map(|h| h.1 = now + 60));
                return Ok(false);
            }
            for p in &names {
                if s.col(p).is_none() {
                    s.heat.remove(*p);
                    s.cols.push(Column::new(p));
                }
            }
        }
        if !names.iter().any(|p| s.col(p).is_some()) {
            return Ok(false);
        }
        if need == 0 || !all {
            s.spent += docs;
            let behind = s.behind(&d, &names);
            if behind > s.spent || behind > 4 * STEP && !make {
                return Ok(false);
            }
        }
        s.spent = 0;
        if s.behind(&d, &names) > 4 * STEP {
            if !here {
                db.maker.give(c, &names, values);
                s.cols.iter_mut().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.wished = true);
                run.gave = true;
                run.wish = Some(Wish::new(&d, &names, values, None, run));
                return Ok(false);
            }
            if !run.stays() {
                drop(s);
                drop(d);
                run.heavy()?;
                return Ok(false);
            }
        }
    }
    make(c, &db.log, &names, values, false, run)
}
/// Has the columns for these fields look at all documents that are new to them. False: they are of no use, or others are at it.
fn make(c: &Coll, log: &Log, names: &[&str], values: usize, waits_its_turn: bool, run: &mut Run) -> Res<bool> {
    let (mut waits, away, mut asked, mut pace) = (0, !run.stays(), Asked::default(), Pace::new());
    if !away {
        seed(c, log, names, run)?;
    }
    loop {
        let d = c.look()?;
        if d.ids.up || c.drop.load(Acquire) {
            return Ok(false);
        }
        // whoever is at it holds this only for a moment, but a query has better things to do
        let making = match if waits_its_turn { d.cols.making.lock().ok() } else { d.cols.making.try_lock().ok() } {
            Some(m) => m,
            None => return Ok(false),
        };
        let (n, from) = {
            let Ok(s) = d.cols.store.read() else { return Ok(false) };
            if !names.iter().any(|p| s.col(p).is_some()) {
                return Ok(false); // others wanted the room
            }
            (s.behind(&d, names), s.cols.iter().filter(|c| names.contains(&&*c.path.s)).map(|c| c.rows).min().unwrap_or(0))
        };
        if n <= STEP {
            return Ok(true);
        }
        // A wait for the disk is for when no lock is held. It reads on meanwhile, as for a scan.
        let mut lacks = false;
        let had: Vec<bool> = {
            let Ok(s) = d.cols.store.read() else { return Ok(false) };
            let mut of = s.cols.iter().filter(|c| names.contains(&&*c.path.s) && c.rows <= from).peekable();
            if of.peek().is_some_and(|c| c.got.is_some()) { let of: Vec<_> = of.collect(); (from..d.ids.len()).take(STEP).map(|r| of.iter().all(|c| c.had(r))).collect() } else { vec![] }
        };
        let new = (from..d.ids.len()).take(STEP).filter(|r| !had.get(r - from).is_some_and(|h| *h));
        new.filter_map(|r| d.ids.off(r as u32)).for_each(|o| lacks |= asked.lacks(log, o, &mut run.cold));
        if waits < 3 && lacks {
            drop(making);
            drop(d);
            waits += 1;
            run.tick(1)?;
            pace.waited();
            continue;
        }
        if n > 4 * STEP && away {
            drop(making);
            drop(d);
            run.heavy()?;
            continue;
        }
        {
            let Ok(mut s) = d.cols.store.write() else { return Ok(false) };
            s.follow(&d, log, names, STEP);
            s.cols.iter().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.used.store(seconds(), Relaxed));
            s.give_up();
            // No use going on: the documents have to be read for these. A filter that asks for one gets its column all the same.
            let dull: Vec<String> = s.cols.iter().filter(|c| !c.made && names[..values].contains(&&*c.path.s) && matches!(c.body, Body::Hash(_))).map(|c| c.path.s.clone()).collect();
            if !dull.is_empty() {
                if s.dull.len() >= KNOWN {
                    s.dull.clear();
                }
                s.dull.extend(dull.into_iter().map(|p| (p, seconds() + IDLE)));
                s.cols.retain(|c| c.made || !names.contains(&&*c.path.s));
                if s.cols.is_empty() {
                    s.clear();
                }
                s.tally();
                return Ok(false);
            }
            if held().0 > held().1 && !s.yield_some(names, 0) {
                FULL.store(seconds(), Relaxed);
                // the ones that were still in the making
                let new: Vec<String> = s.cols.iter().filter(|c| !c.made).map(|c| c.path.s.clone()).collect();
                new.iter().for_each(|p| s.heat.entry(p.clone()).or_default().1 = seconds() + 60);
                s.cols.retain(|c| c.made);
                s.tally();
                return Ok(false);
            }
        }
        waits = 0;
        let (news, all) = (d.cols.news.clone(), d.ids.len());
        drop(making);
        drop(d);
        if waits_its_turn {
            pace.step(&news, from + STEP, all);
        }
        news.give_way();
        run.tick(STEP as i64 / 16)?;
        work::spend(STEP * 8)?;
    }
}

// ---- filters ----

/// What the columns can tell of a filter.
enum Test<'a> {
    /// Nothing: any row may match.
    Any,
    All,
    And(Vec<Test<'a>>),
    Or(Vec<Test<'a>>),
    Not(Box<Test<'a>>),
    /// Which numbers of values match, and the only ones that do when these are few.
    Codes(&'a [u16], Arc<Known>),
    /// The same, one bit for each number, when there are at most 256.
    Bits(&'a [u16], [u8; 32]),
    /// From the first to the second, both included; and which rows without a number match, by their tag.
    Whole(&'a Num, i64, i64, [bool; 5]),
    Real(&'a Num, f64, f64, [bool; 5]),
    Each(&'a Num, &'a P),
    /// All numbers match, and of the others those with these tags.
    There(&'a Num, [bool; 5]),
    Hashes(&'a [u32], Vec<u32>),
}
/// What a condition says of each of the values in a column, by their numbers.
#[derive(Default, Clone)]
struct Known {
    dict: u64,
    ok: Vec<u8>,
    /// The first four that match.
    few: Vec<u16>,
    /// It can't be told for all of them.
    unsure: bool,
}
/// The same for all conditions of one filter, by where these are in memory: for whoever looks at the columns part after part, with
/// the filter staying where it is. There may be thousands of values, so not to ask again for each part matters.
#[derive(Default)]
pub struct Told {
    known: HashMap<usize, Arc<Known>>,
    /// Not all values were asked: that is to go on after others had the collection.
    pub more: bool,
    took: Duration,
}
impl Told {
    /// To ask a column's values takes a few ms, but a costly pattern could take minutes, and the documents may only need it for a few.
    const LONG: Duration = Duration::from_millis(30);
}
/// Rows that match for certain, and rows that may match.
type Two = (u64, u64);
fn compile<'a>(s: &'a Store, m: &'a M, told: &mut Told) -> Res<Test<'a>> {
    let mut all = |v: &'a [M]| v.iter().map(|m| compile(s, m, told)).collect::<Res<Vec<_>>>();
    Ok(match m {
        M::True => Test::All,
        M::Part(p) if p.all() => Test::All,
        M::False => Test::Not(Box::new(Test::All)),
        // Those with an expression come last, and may fail: a row must not be passed over for what comes after them.
        M::And(v) if m.has_expr() => {
            let mut t = v.iter().filter(|m| !m.has_expr()).map(|m| compile(s, m, told)).collect::<Res<Vec<_>>>()?;
            t.push(Test::Any);
            Test::And(t)
        }
        _ if m.has_expr() => Test::Any,
        M::And(v) => Test::And(all(v)?),
        M::Or(v) => Test::Or(all(v)?),
        M::Not(m) => Test::Not(Box::new(compile(s, m, told)?)),
        M::Path(p, x) => match s.ready(&p.s) {
            Some(i) if plain(&p.s) => leaf(&s.cols[i], x, told)?,
            _ => Test::Any,
        },
        _ => Test::Any,
    })
}
fn leaf<'a>(c: &'a Column, p: &'a P, told: &mut Told) -> Res<Test<'a>> {
    Ok(match &c.body {
        Body::Dict(d) => {
            let known = told.known.entry(p as *const P as usize).or_default();
            if known.dict != d.id {
                *known = Arc::new(Known { dict: d.id, ok: vec![0; FIRST], ..Known::default() });
            }
            if !known.unsure && known.ok.len() < d.vals.len() {
                let (k, began) = (Arc::make_mut(known), Instant::now());
                for i in k.ok.len()..d.vals.len() {
                    if i % 4 == 0 && began.elapsed() > BRIEF {
                        told.more = true;
                        break;
                    }
                    work::spend(4)?;
                    let is = p.test(&d.el(i as u16));
                    // no document that it is asked for need have this value
                    if work::forgive_regex() {
                        k.unsure = true;
                        break;
                    }
                    k.ok.push(is as u8);
                    if is && k.few.len() < 4 {
                        k.few.push(i as u16);
                    }
                }
                told.took += began.elapsed();
                if told.took > Told::LONG && k.ok.len() < d.vals.len() {
                    (k.unsure, told.more) = (true, false);
                }
            }
            if known.unsure || told.more {
                return Ok(Test::Any);
            }
            let Known { ok, few, .. } = &**known;
            work::check()?;
            if few.len() == 4 && ok.len() <= 256 {
                let mut bits = [0; 32];
                ok.iter().enumerate().for_each(|(i, x)| bits[i / 8] |= x << (i % 8));
                return Ok(Test::Bits(&d.codes, bits));
            }
            Test::Codes(&d.codes, known.clone())
        }
        Body::Num(n) => {
            let tags = [false, p.test(&El::MISSING), p.test(&V::null().el()), false, false];
            let whole = |lo, hi| Test::Whole(n, lo, hi, tags);
            let real = |lo, hi| Test::Real(n, lo, hi, tags);
            const SAFE: f64 = (1u64 << 53) as f64;
            match p {
                P::Cmp(c, v) if n.t == DATE && v.t == DATE => {
                    let x = v.el().millis();
                    match c {
                        Cmp::Eq => whole(x, x),
                        Cmp::Gte => whole(x, i64::MAX),
                        Cmp::Lte => whole(i64::MIN, x),
                        Cmp::Gt if x < i64::MAX => whole(x + 1, i64::MAX),
                        Cmp::Lt if x > i64::MIN => whole(i64::MIN, x - 1),
                        _ => Test::Each(n, p),
                    }
                }
                P::Cmp(c, v) if n.t != DATE && matches!(v.t, I32 | I64 | DOUBLE) && v.el().as_f64().abs() < SAFE => {
                    let x = v.el().as_f64();
                    if n.is_double() {
                        match c {
                            Cmp::Eq => real(x, x),
                            Cmp::Gte => real(x, f64::INFINITY),
                            Cmp::Lte => real(f64::NEG_INFINITY, x),
                            Cmp::Gt => real(x.next_up(), f64::INFINITY),
                            Cmp::Lt => real(f64::NEG_INFINITY, x.next_down()),
                        }
                    } else {
                        let (lo, hi) = (x.floor() as i64, x.ceil() as i64);
                        match c {
                            Cmp::Eq if lo == hi => whole(lo, hi),
                            Cmp::Eq => whole(1, 0),
                            Cmp::Gte => whole(hi, i64::MAX),
                            Cmp::Lte => whole(i64::MIN, lo),
                            Cmp::Gt => whole(lo + 1, i64::MAX),
                            Cmp::Lt => whole(i64::MIN, hi - 1),
                        }
                    }
                }
                P::Exists => Test::There(n, tags),
                _ => Test::Each(n, p),
            }
        }
        Body::Hash(h) => {
            let one = |v: &V, to: &mut Vec<u32>| match hash32(&v.el()) {
                ASK => false,
                H_NIL => {
                    to.extend([H_NIL, H_NONE]);
                    true
                }
                x => {
                    to.push(x);
                    true
                }
            };
            let mut set = vec![ASK];
            let known = match p {
                P::Cmp(Cmp::Eq, v) => one(v, &mut set),
                P::In(v, r) => r.is_empty() && v.len() <= 16 && v.iter().all(|v| one(v, &mut set)),
                _ => false,
            };
            if known { Test::Hashes(h, set) } else { Test::Any }
        }
    })
}
impl Test<'_> {
    /// Does it know nothing of any row?
    fn blind(&self) -> bool {
        match self {
            Test::Any => true,
            Test::And(v) => v.iter().all(Test::blind),
            Test::Or(v) => v.iter().any(Test::blind),
            Test::Not(t) => t.blind(),
            _ => false,
        }
    }
    /// Does it know of every row whether it matches?
    fn certain(&self, s: &Store) -> bool {
        match self {
            Test::Any | Test::Hashes(..) => false,
            Test::All => true,
            Test::And(v) | Test::Or(v) => v.iter().all(|t| t.certain(s)),
            Test::Not(t) => t.certain(s),
            Test::Codes(..) | Test::Bits(..) | Test::Whole(..) | Test::Real(..) | Test::Each(..) | Test::There(..) => s.cols.iter().all(|c| c.odd == 0),
        }
    }
    /// What it says of the 64 rows of a word.
    fn word(&self, w: usize) -> Two {
        let at = w * WORD;
        match self {
            Test::Any => (0, !0),
            Test::All => (!0, !0),
            Test::And(v) => {
                let mut r = (!0, !0);
                for t in v {
                    let x = t.word(w);
                    r = (r.0 & x.0, r.1 & x.1);
                    if r.1 == 0 {
                        break;
                    }
                }
                r
            }
            Test::Or(v) => {
                let mut r = (0, 0);
                for t in v {
                    let x = t.word(w);
                    r = (r.0 | x.0, r.1 | x.1);
                    if r.0 == !0 {
                        break;
                    }
                }
                r
            }
            Test::Not(t) => {
                let x = t.word(w);
                (!x.1, !x.0)
            }
            Test::Codes(codes, known) => {
                let Known { ok, few, .. } = &**known;
                let c: &[u16; WORD] = codes[at..at + WORD].try_into().unwrap();
                let mut sure = 0;
                if few.len() < 4 {
                    few.iter().for_each(|x| sure |= simd::eq16(c, *x));
                } else {
                    c.iter().enumerate().for_each(|(i, c)| sure |= (ok[*c as usize] as u64) << i);
                }
                (sure, sure | simd::eq16(c, ODD))
            }
            Test::Bits(codes, bits) => {
                let c: &[u16; WORD] = codes[at..at + WORD].try_into().unwrap();
                let sure = simd::among(c, bits);
                (sure, sure | simd::eq16(c, ODD))
            }
            Test::Whole(n, lo, hi, tags) => {
                let (a, b) = n.zones.get(at / ZONE).copied().unwrap_or(EMPTY_I);
                let x = if (a as i64) > *hi || (b as i64) < *lo {
                    0
                } else if a as i64 >= *lo && b as i64 <= *hi {
                    !0
                } else {
                    simd::whole(n.vals[at..at + WORD].try_into().unwrap(), *lo, *hi)
                };
                tagged(n, at, x, tags)
            }
            Test::Real(n, lo, hi, tags) => {
                let (a, b) = n.zones.get(at / ZONE).copied().unwrap_or(EMPTY_F);
                // (a zone does not know of NaN, so that it can only say no)
                let x = if f64::from_bits(a) > *hi || f64::from_bits(b) < *lo { 0 } else { simd::real(n.vals[at..at + WORD].try_into().unwrap(), *lo, *hi) };
                tagged(n, at, x, tags)
            }
            Test::Each(n, p) => {
                let (mut sure, mut odd) = (0, 0);
                for i in 0..WORD {
                    if n.tag(at + i) == OTHER {
                        odd |= 1 << i;
                    } else {
                        sure |= (p.test(&n.value(at + i).el()) as u64) << i;
                    }
                }
                (sure, sure | odd)
            }
            Test::There(n, tags) => tagged(n, at, !0, tags),
            Test::Hashes(h, set) => {
                let h = h[at..at + WORD].try_into().unwrap();
                (0, set.iter().fold(0, |m, x| m | simd::eq32(h, *x)))
            }
        }
    }
}
/// Corrects what was found for the numbers of 64 rows where these have no plain number.
#[inline]
fn tagged(n: &Num, at: usize, x: u64, ok: &[bool; 5]) -> Two {
    let Some(t) = &n.tags else { return (x, x) };
    let t: &[u8; WORD] = t[at..at + WORD].try_into().unwrap();
    let is = |tag| simd::eq8(t, tag);
    let (none, nil, other) = (is(NONE), is(NIL), is(OTHER));
    let put = |on: bool, m: u64| if on { m } else { 0 };
    let sure = x & !(none | nil | other) | put(ok[NONE as usize], none) | put(ok[NIL as usize], nil);
    (sure, sure | other)
}

/// Looks for equal values and for those in a range, 64 at a time: one bit for each.
mod simd {
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;
    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn can() -> bool {
        std::arch::is_x86_feature_detected!("avx2")
    }
    /// Asks each value.
    #[inline(always)]
    fn each<T: Copy>(v: &[T; 64], is: impl Fn(T) -> bool) -> u64 {
        v.iter().enumerate().fold(0, |m, (i, x)| m | (is(*x) as u64) << i)
    }
    /// The 32 bytes at i times 32.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn load<T>(v: &[T; 64], i: usize) -> __m256i {
        assert!((i + 1) * 32 <= size_of_val(v));
        // SAFETY: they are there, see above, and need not be aligned.
        unsafe { _mm256_loadu_si256(v.as_ptr().cast::<__m256i>().add(i)) }
    }
    pub fn eq8(v: &[u8; 64], want: u8) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if can() {
            #[target_feature(enable = "avx2")]
            fn fast(v: &[u8; 64], want: u8) -> u64 {
                let w = _mm256_set1_epi8(want as i8);
                let half = |i| _mm256_movemask_epi8(_mm256_cmpeq_epi8(load(v, i), w)) as u32 as u64;
                half(0) | half(1) << 32
            }
            // SAFETY: the processor has these instructions.
            return unsafe { fast(v, want) };
        }
        each(v, |x| x == want)
    }
    pub fn eq16(v: &[u16; 64], want: u16) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if can() {
            #[target_feature(enable = "avx2")]
            fn fast(v: &[u16; 64], want: u16) -> u64 {
                let w = _mm256_set1_epi16(want as i16);
                let half = |i| {
                    let (a, b) = (_mm256_cmpeq_epi16(load(v, i), w), _mm256_cmpeq_epi16(load(v, i + 1), w));
                    // packing goes by halves of 16 bytes
                    _mm256_movemask_epi8(_mm256_permute4x64_epi64(_mm256_packs_epi16(a, b), 0b11_01_10_00)) as u32 as u64
                };
                half(0) | half(2) << 32
            }
            // SAFETY: the processor has these instructions.
            return unsafe { fast(v, want) };
        }
        each(v, |x| x == want)
    }
    /// Those whose bit is set, of numbers below 256.
    pub fn among(v: &[u16; 64], bits: &[u8; 32]) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if can() {
            #[target_feature(enable = "avx2")]
            fn fast(v: &[u16; 64], bits: &[u8; 32]) -> u64 {
                let half = |i: usize| {
                    let (lo, hi) = (u128::from_le_bytes(bits[..16].try_into().unwrap()), u128::from_le_bytes(bits[16..].try_into().unwrap()));
                    let both = |x: u128| _mm256_set_epi64x((x >> 64) as i64, x as i64, (x >> 64) as i64, x as i64);
                    // the upper five bits of a number say which byte, the lower three which bit of it
                    let c = _mm256_permute4x64_epi64(_mm256_packus_epi16(load(v, i), load(v, i + 1)), 0b11_01_10_00);
                    let byte = _mm256_and_si256(_mm256_srli_epi16(c, 3), _mm256_set1_epi8(31));
                    let second = _mm256_cmpgt_epi8(byte, _mm256_set1_epi8(15));
                    let have = _mm256_blendv_epi8(_mm256_shuffle_epi8(both(lo), byte), _mm256_shuffle_epi8(both(hi), byte), second);
                    let bit = _mm256_shuffle_epi8(_mm256_set1_epi64x(0x8040_2010_0804_0201_u64 as i64), _mm256_and_si256(c, _mm256_set1_epi8(7)));
                    _mm256_movemask_epi8(_mm256_cmpeq_epi8(_mm256_and_si256(have, bit), bit)) as u32 as u64
                };
                half(0) | half(2) << 32
            }
            // SAFETY: the processor has these instructions.
            return unsafe { fast(v, bits) };
        }
        each(v, |x| bits[x as usize / 8] >> (x % 8) & 1 != 0)
    }
    pub fn eq32(v: &[u32; 64], want: u32) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if can() {
            #[target_feature(enable = "avx2")]
            fn fast(v: &[u32; 64], want: u32) -> u64 {
                let w = _mm256_set1_epi32(want as i32);
                (0..8).fold(0, |m, i| m | (_mm256_movemask_ps(_mm256_castsi256_ps(_mm256_cmpeq_epi32(load(v, i), w))) as u64) << (8 * i))
            }
            // SAFETY: the processor has these instructions.
            return unsafe { fast(v, want) };
        }
        each(v, |x| x == want)
    }
    /// Whole numbers from lo to hi.
    pub fn whole(v: &[u64; 64], lo: i64, hi: i64) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if can() {
            #[target_feature(enable = "avx2")]
            fn fast(v: &[u64; 64], lo: i64, hi: i64) -> u64 {
                let (lo, hi) = (_mm256_set1_epi64x(lo), _mm256_set1_epi64x(hi));
                let out = (0..16).fold(0, |m, i| {
                    let x = load(v, i);
                    let out = _mm256_or_si256(_mm256_cmpgt_epi64(lo, x), _mm256_cmpgt_epi64(x, hi));
                    m | (_mm256_movemask_pd(_mm256_castsi256_pd(out)) as u64) << (4 * i)
                });
                !out
            }
            // SAFETY: the processor has these instructions.
            return unsafe { fast(v, lo, hi) };
        }
        each(v, |x| (lo..=hi).contains(&(x as i64)))
    }
    /// Doubles from lo to hi, given as their bits. NaN is never among them.
    pub fn real(v: &[u64; 64], lo: f64, hi: f64) -> u64 {
        #[cfg(target_arch = "x86_64")]
        if can() {
            #[target_feature(enable = "avx2")]
            fn fast(v: &[u64; 64], lo: f64, hi: f64) -> u64 {
                let (lo, hi) = (_mm256_set1_pd(lo), _mm256_set1_pd(hi));
                (0..16).fold(0, |m, i| {
                    let x = _mm256_castsi256_pd(load(v, i));
                    let is = _mm256_and_pd(_mm256_cmp_pd::<_CMP_GE_OQ>(x, lo), _mm256_cmp_pd::<_CMP_LE_OQ>(x, hi));
                    m | (_mm256_movemask_pd(is) as u64) << (4 * i)
                })
            }
            // SAFETY: the processor has these instructions.
            return unsafe { fast(v, lo, hi) };
        }
        each(v, |x| (lo..=hi).contains(&f64::from_bits(x)))
    }
}

// ---- what queries do with them ----

/// The part of a word's rows that lies from `from` up to `to`.
fn within(w: usize, from: usize, to: usize) -> u64 {
    let at = w * WORD;
    let low = if from > at { !0 << (from - at) } else { !0 };
    let high = if to < at + WORD { !(!0 << (to - at)) } else { !0 };
    low & high
}
/// A filter over the columns of a collection that is locked.
pub struct Pick<'a> {
    pub s: &'a Store,
    test: Test<'a>,
    m: &'a M,
    exact: bool,
    d: &'a Data,
    log: &'a Log,
}
impl<'a> Pick<'a> {
    /// None: the columns say nothing about the filter, or not yet if there is `more` to ask.
    pub fn new(s: &'a Store, d: &'a Data, log: &'a Log, m: &'a M, told: &mut Told) -> Res<Option<Pick<'a>>> {
        told.more = false;
        let test = compile(s, m, told)?;
        Ok((!told.more && !test.blind()).then(|| Pick { s, test, m, exact: m.has_expr(), d, log }))
    }
    pub fn rows(&self) -> usize {
        self.s.rows
    }
    /// Where a record is.
    pub fn off(&self, rid: u32) -> Option<u64> {
        self.d.version(rid)
    }
    /// The records in this part of the rows of which the columns can't tell whether they match. None: they are too many.
    pub fn unsure(&self, from: usize, to: usize) -> Option<Vec<u32>> {
        let mut l = vec![];
        if self.test.certain(self.s) {
            return Some(l);
        }
        for w in from / WORD..to.div_ceil(WORD) {
            let (sure, may) = self.test.word(w);
            push(w, self.s.live[w] & within(w, from, to) & may & !sure, &mut l);
            if l.len() > UNSURE {
                return None;
            }
        }
        Some(l)
    }
    /// Gives the words of the rows from `from` up to `to`, with a bit for each match. The document decides where the columns can't.
    /// Gives the number of documents there.
    fn matches(&self, from: usize, to: usize, f: &mut dyn FnMut(usize, u64) -> Res<()>) -> Res<u64> {
        let mut docs = 0;
        for w in from / WORD..to.div_ceil(WORD) {
            let live = self.s.live[w] & within(w, from, to);
            docs += live.count_ones() as u64;
            let (sure, may) = self.test.word(w);
            let (mut hits, mut ask) = (live & sure, live & may & !sure);
            while ask != 0 {
                let i = ask.trailing_zeros() as usize;
                ask &= ask - 1;
                let Some(doc) = self.d.doc(self.log, (w * WORD + i) as u32) else { continue };
                work::spend(2)?;
                hits |= ((if self.exact { self.m.check(doc)? } else { self.m.matches(doc) }) as u64) << i;
            }
            work::spend(4)?;
            if hits != 0 {
                f(w, hits)?;
            }
        }
        work::check()?;
        Ok(docs)
    }
    /// How many match, and how many documents there are.
    pub fn count(&self, from: usize, to: usize) -> Res<(u64, u64)> {
        let mut n = 0;
        let docs = self.matches(from, to, &mut |_, bits| {
            n += bits.count_ones() as u64;
            Ok(())
        })?;
        Ok((n, docs))
    }
    /// The records that match.
    pub fn list(&self, from: usize, to: usize, out: &mut Vec<u32>) -> Res<u64> {
        self.matches(from, to, &mut |w, bits| {
            push(w, bits, out);
            Ok(())
        })
    }
    /// Is there a document in each of these rows, and does each match for certain?
    pub fn all(&self, from: usize, to: usize) -> bool {
        matches!(self.test, Test::All) && (from / WORD..to.div_ceil(WORD)).all(|w| self.s.live[w] & within(w, from, to) == within(w, from, to))
    }
    /// The records that may match, for whoever reads their documents, each with the number of documents up to it. Gives that of all.
    pub fn maybe(&self, from: usize, to: usize, out: &mut Vec<(u32, u32)>) -> Res<u32> {
        let mut docs = 0;
        for w in from / WORD..to.div_ceil(WORD) {
            let live = self.s.live[w] & within(w, from, to);
            let mut bits = live & self.test.word(w).1;
            while bits != 0 {
                let i = bits.trailing_zeros();
                out.push(((w * WORD) as u32 + i, docs + (live << (63 - i)).count_ones()));
                bits &= bits - 1;
            }
            docs += live.count_ones();
        }
        work::spend((to - from) / 16 + 1)?;
        Ok(docs)
    }
}
#[inline]
fn push(w: usize, mut bits: u64, out: &mut Vec<u32>) {
    out.reserve(WORD);
    while bits != 0 {
        out.push((w * WORD) as u32 + bits.trailing_zeros());
        bits &= bits - 1;
    }
}

/// A number whose order is that of the values in a sort, except that some different values may have the same.
fn order(n: &Num, i: usize) -> u64 {
    if matches!(n.tag(i), NONE | NIL) {
        return 0;
    }
    if !n.is_double() {
        return n.vals[i] ^ 1 << 63;
    }
    let x = f64::from_bits(n.vals[i]);
    let b = (if x == 0.0 { 0.0 } else { x }).to_bits();
    match b >> 63 {
        _ if x.is_nan() => 1,
        1 => !b,
        _ => b | 1 << 63,
    }
}
/// Could a value be taken for null in that order?
fn low(n: &Num) -> bool {
    !n.is_double() && n.tags.is_some() && n.zones.iter().any(|z| z.0 as i64 == i64::MIN)
}
/// Of these rows the first `top` records in the order of a field, and all others that may be among these, in the order of the collection.
/// `more`: other fields decide between equal ones, so all of them are wanted. None: the columns can't tell.
pub fn first(p: &Pick, part: std::ops::Range<usize>, path: &str, down: bool, top: usize, more: bool) -> Res<Option<(Vec<u32>, u64)>> {
    let Some(c) = p.s.ready(path).map(|i| &p.s.cols[i]).filter(|c| c.tells()) else { return Ok(None) };
    let of: Box<dyn Fn(usize) -> u64> = match &c.body {
        Body::Num(n) if low(n) => return Ok(None),
        Body::Num(n) => Box::new(move |i| order(n, i)),
        Body::Dict(d) => {
            let o = d.order();
            if o.odd {
                return Ok(None);
            }
            Box::new(move |i| o.of[d.codes[i] as usize] as u64)
        }
        Body::Hash(_) => return Ok(None),
    };
    // the least first
    let of = |i: usize| if down { !of(i) } else { of(i) };
    // how equal ones are told apart: not at all, or by their place
    let place = |rid: u32| if more { 0 } else { rid };
    let (mut best, mut worst): (Vec<(u64, u32, u32)>, _) = (vec![], (u64::MAX, u32::MAX));
    // the value of the worst of the best so far: most rows are passed over because theirs is worse
    let mut edge = None::<u64>;
    let (mut full, mut many) = (top * 2 + 64, false);
    let docs = p.matches(part.start, part.end, &mut |w, mut bits| {
        if many {
            return Ok(());
        }
        if let (Some(x), Body::Num(n)) = (edge, &c.body) {
            let v: &[u64; WORD] = n.vals[w * WORD..(w + 1) * WORD].try_into().unwrap();
            let (real, whole) = (f64::from_bits(x), x as i64);
            // others than plain numbers come first in one direction, and last in the other
            bits &= match (n.is_double(), down) {
                (true, true) => simd::real(v, real, f64::INFINITY),
                (true, false) => simd::real(v, f64::NEG_INFINITY, real) | !simd::real(v, f64::NEG_INFINITY, f64::INFINITY),
                (false, true) => simd::whole(v, whole, i64::MAX),
                (false, false) => simd::whole(v, i64::MIN, whole),
            };
        }
        while bits != 0 {
            let rid = (w * WORD) as u32 + bits.trailing_zeros();
            bits &= bits - 1;
            let k = (of(rid as usize), place(rid));
            if k <= worst {
                best.push((k.0, k.1, rid));
            }
        }
        if best.len() >= full {
            let (_, at, _) = best.select_nth_unstable(top - 1);
            worst = (at.0, at.1);
            let row = at.2 as usize;
            best.retain(|b| (b.0, b.1) <= worst);
            work::spend(best.len())?;
            // when many are equal to the last one, to read them all is no better than the usual way
            many = best.len() > top + (part.len() / 8).max(1024);
            full = best.len() * 2 + 64;
            if let Body::Num(n) = &c.body
                && (down || n.tags.is_none())
                && matches!(n.tag(row), PLAIN | SHORT)
                && !(n.is_double() && f64::from_bits(n.vals[row]).is_nan())
            {
                edge = Some(n.vals[row]);
            }
        }
        Ok(())
    })?;
    if many {
        return Ok(None);
    }
    if best.len() > top {
        let (_, at, _) = best.select_nth_unstable(top - 1);
        worst = (at.0, at.1);
        best.retain(|b| (b.0, b.1) <= worst);
    }
    let mut l: Vec<u32> = best.into_iter().map(|b| b.2).collect();
    l.sort_unstable();
    Ok(Some((l, docs)))
}
/// Gives each value of a field in the documents of these rows that match, those of equal ones that came first. None: the columns can't tell.
pub fn values(p: &Pick, part: std::ops::Range<usize>, path: &str, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<Option<u64>> {
    let Some(c) = p.s.ready(path).map(|i| &p.s.cols[i]).filter(|c| c.tells()) else { return Ok(None) };
    let mut met = std::collections::HashSet::new();
    let mut seen = if let Body::Dict(d) = &c.body { vec![false; d.vals.len()] } else { vec![] };
    let mut go = true;
    let docs = p.matches(part.start, part.end, &mut |w, mut bits| {
        while bits != 0 && go {
            let i = w * WORD + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let new = match &c.body {
                Body::Dict(d) => !std::mem::replace(&mut seen[d.codes[i] as usize], true),
                Body::Num(n) => met.insert((n.vals[i], n.tag(i))),
                Body::Hash(_) => false,
            };
            if new {
                go = f(&c.value(i).el())?;
            }
        }
        Ok(())
    })?;
    Ok(Some(docs))
}

// ---- for those that group ----

/// The dates of a field, in milliseconds.
pub enum Moments<'a> {
    /// One for each row, and whether it has another value: anything but zero is none.
    Rows(&'a [u64], Option<&'a [u8]>),
    Codes(&'a [u16], Vec<Option<i64>>),
}
/// Is a date so near that the difference of two such can't overflow?
fn near(ms: i64) -> bool {
    ms.unsigned_abs() < 1 << 61
}
impl Moments<'_> {
    #[inline(always)]
    pub fn of(&self, row: usize) -> Option<i64> {
        match self {
            Moments::Rows(v, tags) => tags.is_none_or(|t| t[row] == PLAIN).then_some(v[row] as i64),
            Moments::Codes(c, of) => of[c[row] as usize],
        }
    }
    pub fn held(&self) -> usize {
        if let Moments::Codes(_, of) = self { of.len() * 16 } else { 0 }
    }
}
/// A column that can give every row's value.
#[derive(Clone, Copy)]
pub struct Field<'a>(&'a Column);
impl<'a> Field<'a> {
    pub fn value(&self, i: usize) -> V<'a> {
        self.0.value(i)
    }
    /// Another one when the numbers of its values, or their bits, may stand for others than before.
    pub fn id(&self) -> u64 {
        match &self.0.body {
            Body::Dict(d) => d.id,
            Body::Num(n) => u64::MAX - n.t as u64,
            Body::Hash(_) => 0,
        }
    }
    /// Its values are numbered, from 0 up to this.
    pub fn numbered(&self) -> Option<usize> {
        if let Body::Dict(d) = &self.0.body { Some(d.vals.len()) } else { None }
    }
    pub fn codes(&self) -> Option<&'a [u16]> {
        if let Body::Dict(d) = &self.0.body { Some(&d.codes) } else { None }
    }
    pub fn of_code(&self, c: usize) -> V<'a> {
        if let Body::Dict(d) = &self.0.body { V::of(d.el(c as u16)) } else { V::missing() }
    }
    /// The bits of doubles, when all rows have one.
    pub fn reals(&self) -> Option<&'a [u64]> {
        if let Body::Num(n) = &self.0.body { (n.is_double() && n.tags.is_none()).then_some(&n.vals[..]) } else { None }
    }
    /// Whole numbers, when all rows have one of the same type, and whether they are longs.
    pub fn wholes(&self) -> Option<(&'a [u64], bool)> {
        if let Body::Num(n) = &self.0.body { (matches!(n.t, I32 | I64) && n.tags.is_none()).then_some((&n.vals[..], n.t == I64)) } else { None }
    }
    /// The least and the greatest of its whole numbers, when all rows have one of the same type.
    pub fn range(&self) -> Option<(i64, i64)> {
        self.wholes()?;
        let Body::Num(n) = &self.0.body else { return None };
        let (lo, hi) = n.zones.iter().fold((i64::MAX, i64::MIN), |a, z| (a.0.min(z.0 as i64), a.1.max(z.1 as i64)));
        (lo <= hi).then_some((lo, hi))
    }
    /// Dates, when all rows have one, with the least and the greatest.
    pub fn dates(&self) -> Option<(&'a [u64], i64, i64)> {
        let Body::Num(n) = &self.0.body else { return None };
        let (lo, hi) = n.zones.iter().fold(EMPTY_I, |a, z| ((a.0 as i64).min(z.0 as i64) as u64, (a.1 as i64).max(z.1 as i64) as u64));
        (n.t == DATE && n.tags.is_none() && lo as i64 <= hi as i64).then_some((&n.vals[..], lo as i64, hi as i64))
    }
    /// Dates, in rows that may also have none or null, and no others.
    pub fn moments(&self) -> Option<Moments<'a>> {
        match &self.0.body {
            Body::Num(n) => (n.t == DATE && n.zones.iter().all(|z| *z == EMPTY_I || near(z.0 as i64) && near(z.1 as i64))).then_some(Moments::Rows(&n.vals, n.tags.as_deref())),
            Body::Dict(d) => {
                let of = d.vals.iter().map(|(t, v)| match *t {
                    MISSING | NULL => Some(None),
                    DATE => Some(Some(rd64(v) as i64)).filter(|x| x.is_some_and(near)),
                    _ => None,
                });
                Some(Moments::Codes(&d.codes, of.collect::<Option<_>>()?))
            }
            Body::Hash(_) => None,
        }
    }
    /// No number of it is farther from zero. NaN is not looked at.
    pub fn size(&self) -> f64 {
        match &self.0.body {
            Body::Num(n) => {
                let real = |x: u64| if n.is_double() { f64::from_bits(x) } else { x as i64 as f64 };
                let empty = if n.is_double() { EMPTY_F } else { EMPTY_I };
                n.zones.iter().filter(|z| **z != empty).fold(0.0, |m, z| m.max(real(z.0).abs()).max(real(z.1).abs()))
            }
            Body::Dict(d) => d.vals.iter().filter(|v| matches!(v.0, I32 | I64 | DOUBLE)).fold(0.0, |m, v| m.max(El { t: v.0, key: b"", v: &v.1 }.as_f64().abs())),
            Body::Hash(_) => 0.0,
        }
    }
    /// For the numbers of its values: numbers in the same order, with 0 for no value and null. None: different values are equal, and
    /// it matters which one is taken.
    pub fn ranks(&self, matters: bool) -> Option<Arc<Order>> {
        let Body::Dict(d) = &self.0.body else { return None };
        let o = d.order();
        (!matters || !o.equals).then_some(o)
    }
    /// What tells a row's number from others.
    pub fn bits(&self, i: usize) -> (u64, u8) {
        if let Body::Num(n) = &self.0.body { (n.vals[i], n.tag(i)) } else { (0, 0) }
    }
}
/// The name of a column for a field that the items of a list have. `path` is that after an $unwind. None: it is not in the items.
pub fn in_list(list: &str, path: &str) -> Option<String> {
    path.strip_prefix(list)?.strip_prefix('.').map(|of| format!("{list}\0{of}"))
}
/// The documents of a collection, or the items of a list that they have, as $unwind gives them.
#[derive(Clone, Copy)]
pub struct Table<'a>(&'a Store, Option<&'a List>);
impl<'a> Table<'a> {
    pub fn field(&self, path: &str) -> Option<Field<'a>> {
        match self.1 {
            Some(l) => self.0.field(&in_list(&l.path.s, path)?),
            None => self.0.field(path),
        }
    }
    pub fn rows(&self) -> usize {
        self.1.map_or(self.0.rows, |l| l.live)
    }
    /// The places of all items that so many rows from one on have, if they lie side by side.
    pub fn span(&self, from: usize, n: usize) -> Option<(usize, usize)> {
        let l = self.1.filter(|l| l.neat && n > 0)?;
        let (a, b) = (l.first[from] as usize, l.at(from + n - 1).end);
        Some((a, b - a))
    }
    /// The places of a row's items.
    pub fn items(&self, row: usize) -> std::ops::Range<u32> {
        let at = self.1.map_or(0..0, |l| l.at(row));
        at.start as u32..at.end as u32
    }
}
impl Store {
    pub fn field(&self, path: &str) -> Option<Field<'_>> {
        self.ready(path).map(|i| &self.cols[i]).filter(|c| c.tells()).map(Field)
    }
    pub fn all(&self) -> Table<'_> {
        Table(self, None)
    }
    /// None: for some documents it can't tell what the list has.
    pub fn unwound(&self, list: &str) -> Option<Table<'_>> {
        self.lists.iter().find(|l| l.path.s == list && l.odd == 0 && l.late.is_empty() && l.rows == self.rows).map(|l| Table(self, Some(l)))
    }
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn there(&self, i: usize) -> bool {
        i < self.rows && self.has(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::chance::random;

    fn some<T>(f: impl Fn(u64) -> T) -> [T; 64] {
        std::array::from_fn(|_| f((random() * 1e15) as u64))
    }
    /// Fields found together are those found one by one, whatever the names are like and where they stand.
    #[test]
    fn fields_are_found_together() {
        let names = ["a", "b", "ab", "", "eightlet", "eightletters", "eightlett", "ü", "long name of a field"];
        for _ in 0..3000 {
            let mut o = vec![];
            let d = o.begin();
            for _ in 0..(random() * 8.0) as usize {
                let v = [V::i32(5), V::null(), V::str("text"), V::array(vec![V::i32(1)])][(random() * 4.0) as usize].clone();
                o.raw(v.t, names[(random() * 9.0) as usize].as_bytes(), &v.b);
            }
            o.end(d);
            let want: Vec<&[u8]> = names.iter().filter(|_| random() < 0.4).map(|n| n.as_bytes()).collect();
            let mut out = vec![El::MISSING; want.len()];
            if !want.is_empty() {
                Names::new(want.iter().copied()).get(&o, &mut out);
            }
            for (n, e) in want.iter().zip(&out) {
                let one = get(&o, n).unwrap_or(El::MISSING);
                assert_eq!((one.t, one.v.as_ptr_range()), (e.t, if e.t == MISSING { one.v.as_ptr_range() } else { e.v.as_ptr_range() }));
            }
        }
    }
    #[test]
    fn rows_are_found_64_at_a_time() {
        let bit = |i: usize, is: bool| (is as u64) << i;
        for _ in 0..500 {
            let b = some(|r| (r % 5) as u8);
            assert_eq!(simd::eq8(&b, 3), (0..64).fold(0, |m, i| m | bit(i, b[i] == 3)));
            let c = some(|r| (r % 300) as u16);
            assert_eq!(simd::eq16(&c, c[9]), (0..64).fold(0, |m, i| m | bit(i, c[i] == c[9])));
            let (c, set) = (some(|r| (r % 256) as u16), std::array::from_fn(|_| (random() * 256.0) as u8));
            assert_eq!(simd::among(&c, &set), (0..64).fold(0, |m, i| m | bit(i, set[c[i] as usize / 8] >> (c[i] % 8) & 1 != 0)));
            let h = some(|r| (r % 3) as u32 * 0x4000_0001);
            assert_eq!(simd::eq32(&h, h[5]), (0..64).fold(0, |m, i| m | bit(i, h[i] == h[5])));
            let w = some(|r| [r % 9, u64::MAX - r % 9, i64::MIN as u64, i64::MAX as u64][r as usize / 9 % 4]);
            let (lo, hi) = (w[1] as i64, w[2] as i64);
            assert_eq!(simd::whole(&w, lo, hi), (0..64).fold(0, |m, i| m | bit(i, lo <= w[i] as i64 && w[i] as i64 <= hi)));
            let x = some(|r| [r as f64 % 7.0 - 3.0, f64::NAN, -0.0, f64::INFINITY, -f64::INFINITY][r as usize / 9 % 5].to_bits());
            let (lo, hi) = (f64::from_bits(x[1]), f64::from_bits(x[2]));
            assert_eq!(simd::real(&x, lo, hi), (0..64).fold(0, |m, i| m | bit(i, lo <= f64::from_bits(x[i]) && f64::from_bits(x[i]) <= hi)));
        }
    }
    /// Values of every type have the places that they have when documents are sorted, or it is known that they may not.
    #[test]
    fn values_have_the_order_of_a_sort() {
        let text = |t: u8, s: &str| V { t, b: [&(s.len() as u32 + 1).to_le_bytes()[..], s.as_bytes(), b"\0"].concat().into() };
        let mut all = vec![
            V::null(),
            V::i32(-3),
            V::i64(-3),
            V::f64(-3.0),
            V::f64(f64::NAN),
            V::f64(0.0),
            V::f64(-0.0),
            V::i64(1 << 53 | 1),
            V::f64((1u64 << 53) as f64),
            V::f64(f64::INFINITY),
            V::date(-5),
            V::date(7),
            V::bool(false),
            V::bool(true),
        ];
        all.extend(["", "a", "B", "b", "ab"].iter().flat_map(|s| [text(STR, s), text(SYMBOL, s), text(CODE, s)]));
        all.extend([(MAXKEY, 0, 0), (TS, 8, 1), (TS, 8, 200), (OID, 12, 0), (OID, 12, 9), (DEC, 16, 0), (REGEX, 2, 0)].map(|(t, n, x)| V { t, b: vec![x; n].into() }));
        all.push(V { t: DOC, b: EMPTY.to_vec().into() });
        all.push(V { t: BIN, b: vec![1, 0, 0, 0, 0, 9].into() });
        let sort = |v: &V, down: bool| {
            let (mut o, mut k) = (vec![], vec![]);
            let d = o.begin();
            if v.t != MISSING {
                o.raw(v.t, "a".as_bytes(), &v.b);
            }
            o.end(d);
            crate::engine::exec::sort_key(&o, &[(Path::new("a"), down)], &mut k).unwrap();
            k
        };
        for odd in [V::null(), V { t: MINKEY, b: vec![].into() }, V { t: UNDEF, b: vec![].into() }, V::array(vec![V::i32(1)])] {
            let mut d = Dict::new();
            all.iter().chain([&odd]).for_each(|v| _ = d.code(&v.el()));
            let o = d.order();
            assert_eq!(o.odd, odd.t != NULL);
            let of = |c: usize| if c < FIRST { V::missing() } else { V::of(d.el(c as u16)).owned() };
            for (a, b) in (1..d.vals.len()).flat_map(|a| (1..d.vals.len()).map(move |b| (a, b))).filter(|_| !o.odd) {
                assert_eq!(o.of[a].cmp(&o.of[b]), sort(&of(a), false).cmp(&sort(&of(b), false)), "{:?} {:?}", d.vals[a], d.vals[b]);
                assert_eq!(o.of[b].cmp(&o.of[a]), sort(&of(a), true).cmp(&sort(&of(b), true)), "{:?} {:?}", d.vals[a], d.vals[b]);
            }
        }
    }
    /// Whatever comes into a column and in which order: it gives it back, or knows that it can't.
    #[test]
    fn a_column_gives_back_what_went_in() {
        let kinds: [fn(f64) -> V<'static>; 8] = [
            |r| V::i32((r * 20.0) as i32),
            |r| V::f64(r),
            |r| V::i64((r * 1e18) as i64),
            |r| V::date((r * 1e12) as i64),
            |r| V::i32((r * 2e9) as i32),
            |r| V::str(&format!("{}", (r * 1e5) as u32)),
            |r| if r < 0.5 { V::null() } else { V::missing() },
            |r| V::array(vec![V::f64(r)]),
        ];
        for round in 0..60 {
            let mut c = Column::new("a");
            let (n, own, other) = ((random() * 9000.0) as usize + 1, kinds[round % 8], kinds[(random() * 8.0) as usize]);
            let mut rows: Vec<Option<Vec<u8>>> = vec![];
            for i in 0..n + n / 2 {
                let v = if random() < [0.0, 0.01][round / 8 % 2] { other(random()) } else { own(random()) };
                let doc = (random() > 0.02).then(|| {
                    let mut o = vec![];
                    let d = o.begin();
                    if v.t != MISSING {
                        o.raw(v.t, "a".as_bytes(), &v.b);
                    }
                    o.end(d);
                    o
                });
                let row = if i < n { i } else { (random() * n as f64) as usize };
                c.room(row + 1, row + 1);
                c.put(row, doc.as_deref());
                if i < n {
                    c.rows += 1;
                    c.slots = c.rows;
                    rows.push(doc);
                } else {
                    rows[row] = doc;
                }
            }
            assert_eq!(c.odd, (0..n).filter(|i| c.is_odd(*i)).count());
            for (i, doc) in rows.iter().enumerate().filter(|(i, _)| !c.is_odd(*i)) {
                let (have, want) = (c.value(i), doc.as_ref().and_then(|d| get(d, b"a")).unwrap_or(El::MISSING));
                match &c.body {
                    Body::Hash(h) => assert_eq!(h[i], if doc.is_some() { hash32(&want) } else { NO_ROW }),
                    _ if doc.is_some() => assert_eq!((have.t, &have.b[..]), (want.t, want.v), "round {round}, row {i}"),
                    _ => {}
                }
            }
        }
    }
}
