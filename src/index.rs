//! Per-collection indexes: record ids to log offsets, _id to record id, and ordered secondary indexes.
use crate::bson::*;
use crate::btree::Tree;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::log::Log;
use crate::query::{M, Path, seg_index};
use crate::spec::{self, Kind};
use std::sync::atomic::{AtomicU8, AtomicU64};

pub const NO_RID: u32 = u32::MAX;
const OFF_BITS: u32 = 36;
const OFF_MASK: u64 = (1 << OFF_BITS) - 1;
const PARTS: usize = 64;
const GONE: u8 = 1; // a deleted slot; 0 is an empty one, full ones have the top bit set

/// One of 64 open-addressing tables, each growing on its own so no insert pays for the whole index.
#[derive(Default)]
struct Part {
    ctrl: Box<[u8]>,
    rids: Box<[u32]>,
    used: u32,
    count: u32,
}
/// Where each record is, by record id. Ids go up from `base`; in a capped collection they are never used twice, and go on at 0
/// when they reach LIMIT, so that their order from `base` on is always the order of insertion.
/// `loc[place]` is 28 bits of _id hash << 36 | offset / 8, or 0 when the id is unused.
#[derive(Default)]
pub struct Ids {
    loc: Vec<u64>,
    /// The id at place 0. It is 0 unless the collection is capped.
    base: u32,
    /// Places at the front that are known to be unused (capped collections only).
    skip: usize,
    /// The collection is capped.
    pub up: bool,
    free: Vec<u32>,
    /// Another member chose the record ids, so `free` has yet to be worked out.
    loose: bool,
    parts: Vec<Part>,
    pub count: usize,
}
/// Record ids are below this.
const LIMIT: u32 = crate::mvcc::FIRST_NEW;
fn split(hash: u64) -> (u64, usize) {
    (hash >> OFF_BITS, (hash >> 28) as usize % PARTS)
}
fn ctrl(tag: u64) -> u8 {
    0x80 | (tag >> 21) as u8
}
impl Ids {
    /// How many places there are; some may be unused.
    #[inline]
    pub fn len(&self) -> usize {
        self.loc.len()
    }
    /// A record's place. Beyond len() when it has none.
    #[inline]
    pub fn place(&self, rid: u32) -> usize {
        if rid >= LIMIT {
            usize::MAX
        } else if rid >= self.base {
            (rid - self.base) as usize
        } else {
            rid as usize + (LIMIT - self.base) as usize
        }
    }
    /// The record id at a place, which may lie before the first one or after the last.
    #[inline]
    pub fn at(&self, place: i64) -> u32 {
        (self.base as i64 + place).rem_euclid(LIMIT as i64) as u32
    }
    /// place(), but negative for what went out of a capped collection.
    pub fn from_start(&self, rid: u32) -> i64 {
        let p = self.place(rid);
        if self.up && p < usize::MAX && p > self.len() && LIMIT as usize - p < p - self.len() { p as i64 - LIMIT as i64 } else { p.min(i64::MAX as usize) as i64 }
    }
    /// All record ids in order, those of unused places too.
    pub fn all(&self) -> impl DoubleEndedIterator<Item = u32> + use<> {
        let (base, n) = (self.base as u64, self.len() as u64);
        (base..base + n).map(|r| if r >= LIMIT as u64 { (r - LIMIT as u64) as u32 } else { r as u32 })
    }
    /// Has the processor fetch the entry of a record that is needed soon.
    #[inline]
    pub fn soon(&self, rid: u32) {
        if let Some(l) = self.loc.get(self.place(rid)) {
            crate::log::prefetch(l);
        }
    }
    #[inline]
    pub fn off(&self, rid: u32) -> Option<u64> {
        match self.loc.get(self.place(rid)) {
            Some(&l) if l != 0 => Some((l & OFF_MASK) << 3),
            _ => None,
        }
    }
    pub fn find(&self, log: &Log, id: &El, hash: u64) -> Option<u32> {
        let (tag, p) = split(hash);
        let p = self.parts.get(p)?;
        if p.ctrl.is_empty() {
            return None;
        }
        let mask = p.ctrl.len() - 1;
        let want = ctrl(tag);
        let mut i = tag as usize & mask;
        loop {
            let c = p.ctrl[i];
            if c == 0 {
                return None;
            }
            if c == want {
                let rid = p.rids[i];
                let l = self.loc[self.place(rid)];
                if l >> OFF_BITS == tag && get(log.rec((l & OFF_MASK) << 3).data, b"_id").is_some_and(|e| e.same(id)) {
                    return Some(rid);
                }
            }
            i = (i + 1) & mask;
        }
    }
    /// The record id the next new document will get. Freed ids are reused only once they are plentiful, so that small
    /// collections list in insertion order. None: there are none left.
    pub fn next_rid(&mut self) -> Option<u32> {
        if self.loose && !self.up {
            self.loose = false;
            self.free = (0..self.loc.len() as u32).rev().filter(|&r| self.loc[r as usize] == 0).collect();
        }
        match self.free.last() {
            Some(&r) if self.free.len() > 1024 + self.count / 4 => Some(r),
            _ => (self.loc.len() < LIMIT as usize - 1).then(|| self.at(self.loc.len() as i64)),
        }
    }
    /// How many more documents there is certainly room for.
    pub fn room(&self) -> usize {
        LIMIT as usize - 1 - self.loc.len()
    }
    /// The oldest document of a capped collection.
    pub fn oldest(&mut self) -> Option<u32> {
        while *self.loc.get(self.skip)? == 0 {
            self.skip += 1;
        }
        Some(self.at(self.skip as i64))
    }
    /// Forgets the unused places at the front of a capped collection, once they are many.
    fn trim(&mut self, least: usize) {
        if self.oldest().is_none() || self.skip > least.max(self.loc.len() / 2) {
            self.base = self.at(self.skip as i64);
            self.loc.drain(..std::mem::take(&mut self.skip));
        }
    }
    /// Makes room for a record id chosen elsewhere, and returns its place.
    fn widen(&mut self, rid: u32) -> usize {
        let p = self.place(rid);
        if p < self.loc.len() {
            self.skip = self.skip.min(p);
            return p;
        }
        let (on, back) = (p - self.loc.len(), LIMIT as usize - p);
        if back < on {
            // before the first one
            self.loc.splice(..0, std::iter::repeat_n(0, back));
            (self.base, self.skip) = (rid, 0);
            return 0;
        }
        if on > 1 << 20 {
            // the log still has some of the first ones of a capped collection, long gone, beside the newest
            self.trim(0);
            if self.loc.is_empty() {
                self.base = rid;
            }
        }
        let p = self.place(rid);
        self.loc.resize(p + 1, 0);
        p
    }
    /// Adds a document stored at off, under next_rid() or an id chosen elsewhere.
    pub fn add(&mut self, rid: u32, hash: u64, off: u64) {
        let p = self.place(rid);
        let p = if p == self.loc.len() {
            self.loc.push(0);
            p
        } else if self.free.last() == Some(&rid) {
            self.free.pop();
            p
        } else {
            self.loose = true;
            self.free = vec![];
            self.widen(rid)
        };
        self.loc[p] = split(hash).0 << OFF_BITS | off >> 3;
        self.link(rid, split(hash).1);
    }
    fn link(&mut self, rid: u32, part: usize) {
        if self.parts.is_empty() {
            self.parts.resize_with(PARTS, Part::default);
        }
        if self.parts[part].tight() {
            let mut p = std::mem::take(&mut self.parts[part]);
            p.grow(|rid| self.loc[self.place(rid)] >> OFF_BITS);
            self.parts[part] = p;
        }
        let tag = self.loc[self.place(rid)] >> OFF_BITS;
        self.parts[part].put(tag, rid);
        self.count += 1;
    }
    /// The document moved to a new place in the log.
    pub fn moved(&mut self, rid: u32, off: u64) {
        let p = self.place(rid);
        let l = &mut self.loc[p];
        *l = *l & !OFF_MASK | off >> 3;
    }
    pub fn remove(&mut self, rid: u32, hash: u64) {
        let at = self.place(rid);
        let (tag, p) = split(hash);
        let p = &mut self.parts[p];
        let mask = p.ctrl.len() - 1;
        let mut i = tag as usize & mask;
        while p.ctrl[i] & 0x80 == 0 || p.rids[i] != rid {
            i = (i + 1) & mask;
        }
        // an empty neighbour means no probe passes through here
        if p.ctrl[(i + 1) & mask] == 0 {
            p.ctrl[i] = 0;
            p.used -= 1;
        } else {
            p.ctrl[i] = GONE;
        }
        p.count -= 1;
        self.loc[at] = 0;
        self.count -= 1;
        if self.count == 0 {
            *self = if self.up { Ids { base: self.at(self.len() as i64), up: true, ..Ids::default() } } else { Ids::default() };
        } else if self.up {
            self.trim(1024);
        } else if !self.loose {
            self.free.push(rid);
        }
    }
    /// Recovery: remembers where rid's newest version is, before any lookup table exists.
    pub fn recover(&mut self, rid: u32, at: Option<(u64, u64)>) -> Option<u64> {
        let old = self.off(rid);
        if at.is_some() || old.is_some() {
            let p = self.widen(rid);
            self.loc[p] = at.map_or(0, |(hash, off)| split(hash).0 << OFF_BITS | off >> 3);
        }
        old
    }
    /// Recovery: builds the lookup tables once every record has been read.
    pub fn recovered(&mut self, log: &Log, capped: bool) {
        self.up = capped;
        while self.loc.last() == Some(&0) {
            self.loc.pop();
        }
        if capped {
            self.trim(0);
        } else {
            self.loc.splice(..0, std::iter::repeat_n(0, std::mem::take(&mut self.base) as usize));
        }
        for rid in self.all() {
            match self.off(rid) {
                Some(off) => {
                    let h = get(log.rec(off).data, b"_id").map_or(0, |e| e.hash());
                    self.link(rid, split(h).1);
                }
                None if capped => {}
                None => self.free.push(rid),
            }
        }
    }
    pub fn mem(&self) -> usize {
        self.loc.capacity() * 8 + self.free.capacity() * 4 + self.parts.iter().map(|p| p.ctrl.len() * 5).sum::<usize>()
    }
}
impl Part {
    fn tight(&self) -> bool {
        (self.used + 1) as usize * 5 > self.ctrl.len() * 4
    }
    fn grow(&mut self, tag: impl Fn(u32) -> u64) {
        let mut cap = 8usize;
        while (self.count + 1) as usize * 8 > cap * 5 {
            cap *= 2;
        }
        let old = std::mem::replace(self, Part { ctrl: vec![0; cap].into(), rids: vec![0; cap].into(), used: 0, count: 0 });
        for (i, &c) in old.ctrl.iter().enumerate() {
            if c & 0x80 != 0 {
                self.put(tag(old.rids[i]), old.rids[i]);
            }
        }
    }
    fn put(&mut self, tag: u64, rid: u32) {
        let mask = self.ctrl.len() - 1;
        let mut i = tag as usize & mask;
        while self.ctrl[i] & 0x80 != 0 {
            i = (i + 1) & mask;
        }
        self.used += (self.ctrl[i] == 0) as u32;
        self.count += 1;
        self.ctrl[i] = ctrl(tag);
        self.rids[i] = rid;
    }
}

/// Longest key stored whole; longer ones end in a hash of the rest, which keeps equality but not order.
pub const MAX_KEY: usize = 1024;

#[derive(Default)]
pub struct Def {
    pub name: String,
    pub key: Vec<(Path, bool)>,
    pub key_doc: Vec<u8>,
    pub unique: bool,
    /// Refuses new duplicates, while old ones may remain: the way to a unique index.
    pub prepare: bool,
    pub sparse: bool,
    pub partial: Option<(Vec<u8>, M)>,
    pub ttl: Option<i64>,
    pub hidden: bool,
    /// How strings compare in it.
    pub rule: Rule,
    pub kind: Kind,
    /// The version it was asked for in, which changes nothing here.
    pub v: i32,
    /// Options without a meaning here, for listings.
    pub extra: Vec<u8>,
}
impl Def {
    pub fn parse(d: &[u8]) -> Res<Def> {
        let Some(k) = get(d, b"key").filter(|k| k.t == DOC && !is_empty(k.v)) else { return err(67, format!("Error in specification {} :: caused by :: Index keys cannot be empty.", crate::expr::json(&El { t: DOC, key: b"", v: d }))) };
        let (key, kind) = spec::fields(d, k.v)?;
        let auto = || iter(k.v).map(|e| format!("{}_{}", String::from_utf8_lossy(e.key), crate::expr::to_string(&e).unwrap_or_default())).collect::<Vec<_>>().join("_");
        let name = opt_str(d, "name").map(str::to_string).unwrap_or_else(auto).replace('\0', "");
        let rule = match get(d, b"collation") {
            None => None,
            Some(c) if c.t == DOC => collation::read(c.v)?,
            Some(c) => return err(TYPE, format!("The field 'collation' must be an object, but got {}", type_name(c.t))),
        };
        let partial = spec::filter(d, rule)?;
        let sparse = opt_bool(d, "sparse", false);
        if sparse && partial.is_some() {
            return err(67, "cannot mix \"partialFilterExpression\" and \"sparse\" options");
        }
        let ttl = spec::ttl(d, iter(k.v).count())?;
        let text = matches!(kind, Kind::Text(_));
        let key_doc = match &kind {
            Kind::Text(t) => t.spec.key.clone(),
            // the index on _id, however its 1 is written
            _ if iter(k.v).count() == 1 && get(k.v, b"_id").is_some_and(|e| e.is_num() && e.as_f64() == 1.0) => crate::store::id_key(),
            _ => k.v.to_vec(),
        };
        let flag = |k| opt_bool(d, k, false);
        Ok(Def { name, key, key_doc, unique: flag("unique"), prepare: flag("prepareUnique"), sparse, partial, ttl, hidden: flag("hidden"), rule, kind, v: opt_int(d, "v", 2) as i32, extra: spec::extras(d, text) })
    }
    /// Equal for indexes with the same keys: the pattern, whatever type its numbers have, and what the kind adds to it.
    /// Is this its key pattern? 1 and 1.0 are the same.
    pub fn keyed(&self, key: &[u8]) -> bool {
        let flat = |k: &[u8]| {
            let mut o = vec![];
            encode(&El { t: DOC, key: b"", v: k }, &mut o);
            o
        };
        self.key_doc == key || flat(&self.key_doc) == flat(key)
    }
    pub fn shape(&self) -> Vec<u8> {
        let mut o = vec![];
        encode(&El { t: DOC, key: b"", v: &self.key_doc }, &mut o);
        match &self.kind {
            Kind::Wild(w) => {
                let mut all: Vec<_> = w.proj.iter().flat_map(|p| spec::flat(&p.0)).collect();
                if all.len() > 1 {
                    all.retain(|(p, yes)| *yes || *p != *"_id"); // it is left out unless named
                }
                o.extend(all.into_iter().flat_map(|(p, yes)| [p.as_bytes(), &[0, yes as u8]].concat()));
            }
            _ => {}
        }
        o
    }
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = Vec::new();
        let d = o.begin();
        if self.unique && self.name != "_id_" {
            o.bool("unique", true);
        }
        if self.prepare {
            o.bool("prepareUnique", true);
        }
        if self.sparse {
            o.bool("sparse", true);
        }
        if let Some((p, _)) = &self.partial {
            o.doc("partialFilterExpression", p);
        }
        if self.hidden {
            o.bool("hidden", true);
        }
        if let Some(t) = self.ttl {
            o.int("expireAfterSeconds", t);
        }
        if let Kind::Geo(g) = &self.kind {
            crate::geokeys::write(g, &mut o);
        }
        if let Some(c) = self.rule {
            o.doc("collation", &c.to_doc());
        }
        iter(&self.extra).for_each(|e| o.el(&e));
        match &self.kind {
            Kind::Text(t) => t.spec.write(&mut o),
            Kind::Wild(w) => {
                if let Some((p, _)) = w.proj.as_ref().filter(|p| !p.0.is_empty()) {
                    o.doc("wildcardProjection", p);
                }
            }
            _ => {}
        }
        o.end(d);
        // MongoDB lists the options in this order, whatever order they were given in
        const ORDER: [&[u8]; 21] = [
            b"background", b"unique", b"hidden", b"partialFilterExpression", b"sparse", b"expireAfterSeconds", b"storageEngine", b"weights", b"default_language", b"language_override", b"textIndexVersion", b"2dsphereIndexVersion",
            b"bits", b"min", b"max", b"bucketSize", b"collation", b"coarsestIndexedLevel", b"finestIndexedLevel", b"wildcardProjection", b"prepareUnique",
        ];
        let mut all: Vec<El> = iter(&o).collect();
        all.sort_by_key(|e| ORDER.iter().position(|k| *k == e.key));
        let mut o = Vec::with_capacity(o.len() + 64);
        let d = o.begin();
        o.i32("v", self.v.max(1));
        o.doc("key", &self.key_doc);
        o.str("name", &self.name);
        all.iter().for_each(|e| o.el(e));
        o.end(d);
        o
    }
}

/// What one value of an index field is, while its key is being worked out.
#[derive(Clone, Copy)]
struct Part2<'a> {
    e: El<'a>,
    rest: &'a [Box<[u8]>],
}

pub struct Index {
    pub def: Def,
    pub tree: Tree,
    /// Some document has an array at an indexed path.
    pub multikey: bool,
    /// Per field: after how many steps of its path some document has an array, a bit for each. Empty: nowhere.
    pub arrays: Vec<u64>,
    /// Keys cut short exist, so the order of the tree is not exact.
    pub cut: bool,
    /// In a wildcard index: the paths that have an array in some document.
    pub paths: Vec<Box<str>>,
    /// Per field: which types it has held. Tells whether values can be read back from keys.
    pub seen: Vec<AtomicU8>,
    pub uses: AtomicU64,
    pub since: i64,
    /// While being built: documents from this record id on are not in it yet.
    pub upto: u32,
}
pub const SEEN_I32: u8 = 1;
pub const SEEN_I64: u8 = 2;
pub const SEEN_F64: u8 = 4;
pub const SEEN_OTHER: u8 = 8; // cannot be read back
pub const SEEN_NULL: u8 = 16;
pub const SEEN_MISSING: u8 = 32; // looks like null in a key

/// Keys (without record id) of one document, sorted and distinct.
#[derive(Default)]
pub struct Keys {
    /// Bytes the keys take together.
    size: usize,
    pub v: Vec<Vec<u8>>,
    pub multikey: bool,
    /// As in Index.
    pub arrays: Vec<u64>,
    pub cut: bool,
    pub seen: Vec<u8>,
    /// Paths with arrays, in a wildcard index.
    pub paths: Vec<Box<str>>,
    /// A key to look out for, and the values it was made of.
    want: Option<(Vec<u8>, Vec<u8>)>,
}

impl Index {
    pub fn new(def: Def) -> Index {
        let seen = def.key.iter().map(|_| AtomicU8::new(0)).collect();
        Index { def, tree: Tree::default(), multikey: false, arrays: vec![], cut: false, paths: vec![], seen, uses: AtomicU64::new(0), since: crate::expr::now(), upto: NO_RID }
    }
    pub fn keys(&self, doc: &[u8]) -> Res<Keys> {
        self.def.keys(doc)
    }
    /// The documents that share a key, for each such key, until `more` has seen enough.
    pub fn repeats(&self, mut more: impl FnMut(&[u32]) -> Res<bool>) -> Res<()> {
        let (mut p, mut last, mut b, mut group) = (self.tree.seek(&[]), vec![], vec![], vec![]);
        while self.tree.read(p, &mut b) {
            let rid = u32::from_be_bytes(b[b.len() - 4..].try_into().unwrap());
            b.truncate(b.len() - 4);
            if b != last {
                if group.len() > 1 && !more(&group)? {
                    return Ok(());
                }
                group.clear();
                std::mem::swap(&mut b, &mut last);
            }
            group.push(rid);
            p = self.tree.next(p);
        }
        if group.len() > 1 {
            more(&group)?;
        }
        Ok(())
    }
    pub fn done(&self) -> bool {
        self.upto == NO_RID
    }
    /// Adds a document's keys to the tree.
    pub fn put(&mut self, mut k: Keys, rid: u32) {
        self.note(&k);
        for key in &mut k.v {
            key.extend_from_slice(&rid.to_be_bytes());
            self.tree.insert(key);
        }
    }
    /// Records under a key.
    pub fn holders(&self, key: &[u8]) -> Vec<u32> {
        let (mut b, mut p, mut v) = (vec![], self.tree.seek(key), vec![]);
        while self.tree.read(p, &mut b) && b.starts_with(key) && b.len() == key.len() + 4 {
            v.push(u32::from_be_bytes(b[key.len()..].try_into().unwrap()));
            p = self.tree.next(p);
        }
        v
    }
    /// Folds in what a document's keys said about types and shape.
    pub fn note(&mut self, k: &Keys) {
        self.multikey |= k.multikey;
        if !k.arrays.is_empty() {
            self.arrays.resize(k.arrays.len(), 0);
            self.arrays.iter_mut().zip(&k.arrays).for_each(|(a, b)| *a |= b);
        }
        self.cut |= k.cut;
        for p in &k.paths {
            if let Err(at) = self.paths.binary_search(p) {
                self.paths.insert(at, p.clone());
            }
        }
        for (a, b) in self.seen.iter_mut().zip(&k.seen) {
            *a.get_mut() |= b;
        }
    }
    /// How to turn field i's part of a key back into a value, or None when that cannot be done: the type of its numbers,
    /// and whether an empty key stands for a missing field (else for null).
    /// With `nulls` a missing field may be given as null.
    pub fn readable(&self, i: usize, nulls: bool) -> Option<(u8, bool)> {
        let s = self.seen[i].load(std::sync::atomic::Ordering::Relaxed);
        if s & SEEN_NULL != 0 && s & SEEN_MISSING != 0 && !nulls {
            return None;
        }
        let num = match s & 15 {
            0 | SEEN_I32 => I32,
            SEEN_I64 => I64,
            SEEN_F64 => DOUBLE,
            _ => return None,
        };
        Some((num, s & SEEN_MISSING != 0))
    }
}
impl Def {
    pub fn keys(&self, doc: &[u8]) -> Res<Keys> {
        if collation::same(self.rule, collation::current()) { self.make(doc) } else { collation::under(self.rule, || self.make(doc)) }
    }
    fn make(&self, doc: &[u8]) -> Res<Keys> {
        let mut k = Keys { seen: vec![0; self.key.len()], ..Default::default() };
        if self.partial.as_ref().is_some_and(|(_, m)| !m.matches(doc)) {
            return Ok(k);
        }
        match &self.kind {
            Kind::Text(t) => t.keys(self, doc, &mut k)?,
            Kind::Wild(w) => w.keys(self, doc, &mut k)?,
            Kind::Geo(g) => g.keys(self, doc, &mut k)?,
            _ => self.plain_keys(doc, &mut k)?,
        }
        if k.v.len() > 1 {
            k.v.sort_unstable();
            k.v.dedup();
        }
        Ok(k)
    }
    fn plain_keys(&self, doc: &[u8], k: &mut Keys) -> Res<()> {
        let root = El { t: DOC, key: b"", v: doc };
        let parts: Vec<Part2> = self.key.iter().map(|(p, _)| Part2 { e: root, rest: &p.segs }).collect();
        self.expand(parts, k)
    }
    /// The values of a document's fields that gave this key, as a document.
    pub fn values_of(&self, doc: &[u8], key: &[u8]) -> Option<Vec<u8>> {
        match &self.kind {
            Kind::Text(t) => return t.values_of(self, doc, key),
            Kind::Wild(w) => return w.values_of(self, doc, key),
            Kind::Geo(g) => return g.values_of(self, doc, key),
            _ => {}
        }
        let mut k = Keys { seen: vec![0; self.key.len()], want: Some((key.to_vec(), vec![])), ..Default::default() };
        let root = El { t: DOC, key: b"", v: doc };
        self.expand(self.key.iter().map(|(p, _)| Part2 { e: root, rest: &p.segs }).collect(), &mut k).ok()?;
        k.want.map(|w| w.1).filter(|v| !v.is_empty())
    }
    /// Walks every field down to its value; when some meet an array, continues once per item.
    fn expand(&self, mut parts: Vec<Part2>, k: &mut Keys) -> Res<()> {
        let mut array: Option<El> = None;
        for p in &mut parts {
            loop {
                match (p.e.t, p.rest.split_first()) {
                    (DOC, Some((s, rest))) => {
                        p.e = get(p.e.v, s).unwrap_or(El::MISSING);
                        p.rest = rest;
                        if p.e.t == MISSING {
                            p.rest = &[];
                        }
                    }
                    (ARRAY, Some((s, rest))) if seg_index(s).is_some_and(|i| iter(p.e.v).nth(i).is_some()) => {
                        if iter(p.e.v).any(|x| x.t == DOC && get(x.v, s).is_some()) {
                            let (name, items) = (String::from_utf8_lossy(s), crate::expr::json(&El { t: DOC, ..p.e }));
                            return err(16746, format!("Ambiguous field name found in array (do not use numeric field names in embedded elements in an array), field: '{name}' for array: {items}"));
                        }
                        // key b"\0": taken by its place, and so not expanded again
                        p.e = El { key: b"\0", ..iter(p.e.v).nth(seg_index(s).unwrap()).unwrap() };
                        p.rest = rest;
                        if rest.is_empty() && p.e.t == ARRAY && is_empty(p.e.v) {
                            p.e = El { t: UNDEF, key: b"", v: b"" };
                        }
                    }
                    // key b"\0" marks an array's own item, or one taken by its place: not expanded again
                    (ARRAY, _) if p.e.key != b"\0" || !p.rest.is_empty() => {
                        if array.is_some_and(|a| a.v.as_ptr() != p.e.v.as_ptr()) {
                            return err(171, format!("cannot index parallel arrays [{}] [{}]", String::from_utf8_lossy(p.e.key), String::from_utf8_lossy(array.unwrap().key)));
                        }
                        array = Some(p.e);
                        break;
                    }
                    (_, Some(_)) => {
                        p.e = El::MISSING;
                        p.rest = &[];
                    }
                    _ => break,
                }
            }
        }
        let Some(a) = array else {
            if self.sparse && parts.iter().all(|p| p.e.t == MISSING) {
                return Ok(());
            }
            let mut o = Vec::with_capacity(32);
            for (i, (p, (_, desc))) in parts.iter().zip(&self.key).enumerate() {
                encode_dir(&p.e, *desc, &mut o);
                k.seen[i] |= match p.e.t {
                    I32 => SEEN_I32,
                    I64 => SEEN_I64,
                    DOUBLE if p.e.as_f64() == 0.0 && p.e.as_f64().is_sign_negative() => SEEN_OTHER,
                    DOUBLE => SEEN_F64,
                    NULL => SEEN_NULL,
                    MISSING => SEEN_MISSING,
                    STR if self.rule.is_some() => SEEN_OTHER,
                    STR | OID | BOOL | DATE | MINKEY | MAXKEY => 0,
                    _ => SEEN_OTHER,
                };
            }
            if o.len() > MAX_KEY {
                cut_key(&mut o);
                k.cut = true;
            }
            if let Some((want, values)) = k.want.as_mut().filter(|w| w.0 == o && w.1.is_empty()) {
                let d = values.begin();
                for (p, (path, _)) in parts.iter().zip(&self.key) {
                    values.raw(if p.e.t == MISSING { NULL } else { p.e.t }, path.s.as_bytes(), p.e.v);
                }
                values.end(d);
                want.clear();
            }
            k.size += o.len() + 24;
            if k.size > 100 << 20 {
                return err(146, format!("the keys of index '{}' for one document take more than 100 MB", self.name));
            }
            k.v.push(o);
            return Ok(());
        };
        if let Kind::Hashed = self.kind {
            let deep = parts.iter().zip(&self.key).find(|(p, _)| p.e.t == ARRAY).map_or(String::new(), |(p, (path, _))| path.s.split('.').take(path.segs.len() - p.rest.len()).collect::<Vec<_>>().join("."));
            return err(16766, format!("Error: hashed indexes do not currently support array values. Found array at path: {deep}"));
        }
        k.multikey = true;
        let on = |p: &Part2| p.e.t == ARRAY && p.e.key != b"\0" && p.e.v.as_ptr() == a.v.as_ptr() || p.e.t == ARRAY && !p.rest.is_empty();
        k.arrays.resize(self.key.len(), 0);
        for (i, p) in parts.iter().enumerate().filter(|(_, p)| on(p)) {
            k.arrays[i] |= 1 << (self.key[i].0.segs.len() - p.rest.len()).min(63);
        }
        let mut none = true;
        for x in iter(a.v) {
            none = false;
            let next = parts.iter().map(|p| {
                if !on(p) {
                    *p
                } else if p.rest.is_empty() {
                    Part2 { e: El { key: b"\0", ..x }, rest: &[] }
                } else if x.t == DOC {
                    Part2 { e: x, rest: p.rest }
                } else {
                    Part2 { e: El::MISSING, rest: &[] }
                }
            });
            self.expand(next.collect(), k)?;
        }
        if none {
            let undef = El { t: UNDEF, key: b"", v: b"" };
            self.expand(parts.iter().map(|p| if !on(p) { *p } else { Part2 { e: if p.rest.is_empty() { undef } else { El::MISSING }, rest: &[] } }).collect(), k)?;
        }
        Ok(())
    }
}
/// Cuts a long key, keeping it unique with a hash of all of it.
pub fn cut_key(k: &mut Vec<u8>) {
    let (a, b) = (hash_bytes(1, k), hash_bytes(2, k));
    k.truncate(MAX_KEY - 16);
    k.extend_from_slice(&a.to_be_bytes());
    k.extend_from_slice(&b.to_be_bytes());
}

/// Every key a compound sort could give a document whose sort fields share an array.
pub fn sort_keys(doc: &[u8], sort: &[(Path, bool)]) -> Res<Vec<Vec<u8>>> {
    let d = Def { key: sort.to_vec(), rule: collation::current(), ..Default::default() };
    Ok(d.keys(doc)?.v)
}
#[cfg(test)]
mod ids_tests {
    use super::*;
    /// A capped collection's ids stay in order while its oldest go, also when they begin again at 0.
    #[test]
    fn in_order_for_ever() {
        for start in [0, LIMIT - 3000] {
            let mut d = Ids { base: start, up: true, ..Ids::default() };
            let mut want = std::collections::VecDeque::new();
            for n in 0..20_000u64 {
                let rid = d.next_rid().unwrap();
                assert_eq!(rid, ((start as u64 + n) % LIMIT as u64) as u32);
                d.add(rid, n.wrapping_mul(0x9E37_79B9_7F4A_7C15), (n + 1) * 8);
                want.push_back((rid, n));
                if want.len() > 700 {
                    let (rid, n) = want.pop_front().unwrap();
                    assert_eq!(d.oldest(), Some(rid));
                    d.remove(rid, n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    assert_eq!(d.off(rid), None);
                    assert!(d.from_start(rid) <= 1024);
                }
            }
            let have: Vec<(u32, u64)> = d.all().filter_map(|r| Some((r, d.off(r)? / 8 - 1))).collect();
            assert_eq!(have, want.iter().copied().collect::<Vec<_>>());
            assert!(d.len() < 3000);
            // read back in any order, with ids long gone in between
            let mut e = Ids::default();
            e.recover(5, Some((1, 8)));
            e.recover(5, None);
            for (rid, n) in want.iter().rev().chain(want.iter()) {
                e.recover(*rid, Some((0, (n + 1) * 8)));
            }
            assert!(e.len() < 1 << 21 && want.iter().all(|(rid, n)| e.off(*rid) == Some((n + 1) * 8)));
        }
    }
}
