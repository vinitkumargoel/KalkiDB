//! Ordered secondary indexes.
use crate::types::bson::*;
use crate::storage::btree::Tree;
use crate::types::collation::{self, Rule};
use crate::base::err::*;
use crate::engine::plan::{Range, Seek, Test, after};
use crate::language::query::{Cmp, M, P, Path, seg_index};
use crate::storage::sorted::Run;
use crate::storage::spec::{self, Kind};
use std::sync::atomic::{AtomicU8, AtomicU64};

pub const NO_RID: u32 = u32::MAX;
/// Longest key stored whole; longer ones end in a hash of the rest, which keeps equality but not order.
pub const MAX_KEY: usize = 1024;

/// Refuses the keys of one index for one document once they are too many to hold.
pub fn too_large(size: usize, name: &str) -> Res<()> {
    if size > 100 << 20 {
        return err(EXCEEDED_MEMORY_LIMIT, format!("the keys of index '{name}' for one document take more than 100 MB"));
    }
    Ok(())
}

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
/// An index as listIndexes shows it, for createIndexes on a copy of its collection. That one takes an index without a collation to
/// have the collection's, so an index that has none must say so. One of the old version can't, and never takes the collection's.
pub fn to_copy(d: &[u8]) -> Vec<u8> {
    if get(d, b"collation").is_some() || opt_int(d, "v", 2) == 1 {
        return d.to_vec();
    }
    let mut o = vec![];
    let all = o.begin();
    iter(d).for_each(|e| o.el(&e));
    let c = o.begin_el(DOC, b"collation");
    o.str("locale", "simple");
    o.end(c);
    o.end(all);
    o
}
impl Def {
    pub fn parse(d: &[u8]) -> Res<Def> {
        let Some(k) = get(d, b"key").filter(|k| k.t == DOC && !is_empty(k.v)) else { return err(CANNOT_CREATE_INDEX, format!("Error in specification {} :: caused by :: Index keys cannot be empty.", crate::types::show::json(&El { t: DOC, key: b"", v: d }))) };
        let (key, kind) = spec::fields(d, k.v)?;
        let auto = || iter(k.v).map(|e| format!("{}_{}", String::from_utf8_lossy(e.key), crate::types::show::to_string(&e).unwrap_or_default())).collect::<Vec<_>>().join("_");
        let name = opt_str(d, "name").map(str::to_string).unwrap_or_else(auto).replace('\0', "");
        let rule = match get(d, b"collation") {
            None => None,
            Some(c) if c.t == DOC => collation::read(c.v)?,
            Some(c) => return err(TYPE, format!("The field 'collation' must be an object, but got {}", type_name(c.t))),
        };
        let partial = spec::filter(d, rule)?;
        let sparse = opt_bool(d, "sparse", false);
        if sparse && partial.is_some() {
            return err(CANNOT_CREATE_INDEX, "cannot mix \"partialFilterExpression\" and \"sparse\" options");
        }
        let ttl = spec::ttl(d, iter(k.v).count())?;
        let text = matches!(kind, Kind::Text(_));
        let key_doc = match &kind {
            Kind::Text(t) => t.spec.key.clone(),
            // the index on _id, however its 1 is written
            _ if iter(k.v).count() == 1 && get(k.v, b"_id").is_some_and(|e| e.is_num() && e.as_f64() == 1.0) => crate::storage::store::id_key(),
            _ => k.v.to_vec(),
        };
        let flag = |k| opt_bool(d, k, false);
        Ok(Def { name, key, key_doc, unique: flag("unique"), prepare: flag("prepareUnique"), sparse, partial, ttl, hidden: flag("hidden"), rule, kind, v: opt_int(d, "v", 2) as i32, extra: spec::extras(d, text) })
    }
    /// Another one that is the same.
    pub fn again(&self) -> Res<Def> {
        Def::parse(&self.to_doc())
    }
    /// Is this its key pattern? 1 and 1.0 are the same.
    pub fn keyed(&self, key: &[u8]) -> bool {
        let flat = |k: &[u8]| {
            let mut o = vec![];
            encode(&El { t: DOC, key: b"", v: k }, &mut o);
            o
        };
        self.key_doc == key || flat(&self.key_doc) == flat(key)
    }
    /// Equal for indexes with the same keys: the pattern, whatever type its numbers have, and what the kind adds to it.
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
            crate::storage::geokeys::write(g, &mut o);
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
    /// No other index has this number, also none made later under the same name.
    pub born: u64,
    /// Of whatever a snapshot at this optime or later sees in another version, Extra::replaced() was told if its keys here changed.
    /// Known from the first change on that is remembered while the index is complete.
    pub from: u64,
    /// Its tree is being made from all documents at once: what changes meanwhile.
    pub late: Option<Late>,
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
    pub(crate) size: usize,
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

impl Keys {
    /// Takes over what another says about types and shape, not its keys.
    pub fn merge(&mut self, k: Keys) {
        self.multikey |= k.multikey;
        self.cut |= k.cut;
        self.seen.iter_mut().zip(&k.seen).for_each(|(a, b)| *a |= b);
        if !k.arrays.is_empty() {
            self.arrays.resize(k.arrays.len(), 0);
            self.arrays.iter_mut().zip(&k.arrays).for_each(|(a, b)| *a |= b);
        }
        let had = self.paths.len();
        self.paths.extend(k.paths.into_iter().filter(|p| self.paths[..had].binary_search(p).is_err()).collect::<Vec<_>>());
        if self.paths.len() > had {
            self.paths.sort();
        }
    }
}
/// What came to an index while its first keys were gathered, in order: a key with its record id, and whether it was added.
pub type Late = Vec<(bool, Vec<u8>)>;

impl Index {
    /// Adds a key with its record id, which must be new, or notes it for later.
    pub fn add(&mut self, key: &[u8]) {
        match &mut self.late {
            Some(l) => l.push((true, key.to_vec())),
            None => self.tree.insert(key),
        }
    }
    /// Takes a key out.
    pub fn cut_out(&mut self, key: &[u8]) {
        match &mut self.late {
            Some(l) => l.push((false, key.to_vec())),
            None => _ = self.tree.remove(key),
        }
    }
    pub fn new(def: Def) -> Index {
        let seen = def.key.iter().map(|_| AtomicU8::new(0)).collect();
        static BORN: AtomicU64 = AtomicU64::new(0);
        Index { def, tree: Tree::default(), multikey: false, arrays: vec![], cut: false, paths: vec![], seen, uses: AtomicU64::new(0), since: crate::language::expr::now(), upto: NO_RID, born: BORN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, from: u64::MAX, late: None }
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
            self.add(key);
        }
    }
    /// Do all documents with a key from lo up to hi match the filter, so that they need not be looked at? True only for the
    /// simplest: fields that have to equal a value each, all of them at the beginning of the key.
    pub fn implies(&self, m: &M, lo: &[u8], hi: &[u8]) -> bool {
        let all = m.conjuncts();
        if self.multikey || self.cut || self.def.rule.is_some() || collation::current().is_some() || !matches!(self.def.kind, Kind::Plain) || all.is_empty() || all.len() > self.def.key.len() {
            return false;
        }
        let mut k = Vec::with_capacity(64);
        for (i, (path, desc)) in self.def.key[..all.len()].iter().enumerate() {
            let is = |m: &&M| matches!(m, M::Path(p, P::Cmp(Cmp::Eq, v)) if p == path && matches!(v.t, I32 | STR | OID | DATE | BOOL));
            let Some(M::Path(_, P::Cmp(_, v))) = all.iter().find(is) else { return false };
            if self.seen[i].load(std::sync::atomic::Ordering::Relaxed) & SEEN_OTHER != 0 {
                return false; // such as decimals
            }
            encode_dir(&v.el(), *desc, &mut k);
        }
        // everything in between then begins with it too
        lo < hi && lo.starts_with(&k) && (hi.starts_with(&k) || hi <= &after(&k)[..])
    }
    /// Does each key from lo up to hi stand for one document that matches the filter, so that counting the keys counts those?
    /// Anything that is not certain is a no.
    pub fn tells(&self, m: &M, lo: &[u8], hi: &[u8]) -> bool {
        !self.multikey && self.leads(m, lo, hi)
    }
    /// The same where arrays give documents several keys: does each of those keys stand for a match, though maybe not for another one?
    pub fn leads(&self, m: &M, lo: &[u8], hi: &[u8]) -> bool {
        self.done()
            && (!self.multikey || self.itemwise(m))
            && !self.cut
            && self.def.rule.is_none()
            && collation::current().is_none()
            && matches!(self.def.kind, Kind::Plain)
            && !matches!(m, M::True)
            && !self.def.key.iter().any(|(p, _)| p.numbered())
            && crate::engine::plan::tests(self, m, lo, hi).is_some_and(|t| t.is_empty())
    }
    /// Does one key of a document tell whether it matches? Items of an array may meet two conditions between them, and what no item
    /// may be takes all of them to tell.
    fn itemwise(&self, m: &M) -> bool {
        let all = m.conjuncts();
        let single = |p: &Path| self.def.key.iter().position(|(q, _)| q.s == p.s).is_some_and(|n| self.single(n));
        self.arrays.len() == self.def.key.len() && all.iter().all(|m| matches!(m, M::Path(..))) && all.iter().filter(|m| !matches!(m, M::Path(p, _) if single(p))).count() < 2
    }
    /// How much of a key its first `n` fields take. None where the key alone does not tell.
    pub fn first_fields(&self, key: &[u8], n: usize) -> Option<usize> {
        let key = &key[..key.len() - 4];
        self.def.key[..n].iter().try_fold(0, |at, (_, desc)| Some(at + encoded_len(&key[at..], *desc)?))
    }
    /// The next keys to read, when `ranges` say what may follow the first `n` fields, whatever these are. `last` are the keys
    /// that this gave before. A range with nothing in it means that there may be more behind it, None that there isn't.
    pub fn hop(&self, n: usize, ranges: &[Range], last: Option<&Range>, back: bool) -> Option<Range> {
        let mut end = match last {
            None if back => vec![255; 8],
            None => vec![],
            Some((lo, hi)) => if back { lo } else { hi }.clone(),
        };
        let mut key = vec![];
        for _ in 0..2 {
            let t = &self.tree;
            if !t.read(if back { t.seek_back(&end) } else { t.seek(&end) }, &mut key) {
                return None;
            }
            // a key that came after planning may not tell where its fields end: then all the rest is read
            let Some(len) = self.first_fields(&key, n).filter(|_| !self.cut) else { return Some(if back { (vec![], end) } else { (end, vec![255; 8]) }) };
            let (first, rest) = key.split_at(len);
            if back {
                if let Some((lo, hi)) = ranges[..ranges.partition_point(|r| r.0[..] <= *rest)].last() {
                    return Some(([first, lo].concat(), [first, hi].concat().min(end)));
                }
                end = first.to_vec();
            } else {
                if let Some((lo, hi)) = ranges[ranges.partition_point(|r| r.1[..] <= *rest)..].first() {
                    return Some(([first, lo].concat().max(end), [first, hi].concat()));
                }
                end = after(first);
            }
        }
        Some((end.clone(), end))
    }
    /// Has no document an array in this field?
    pub fn single(&self, field: usize) -> bool {
        self.arrays.get(field).is_none_or(|a| *a == 0)
    }
    /// Can a key (without record id) match, by what `ways` say? Else `to` is where the next that can may be: at it or behind it,
    /// or before it when going back. That is always past this key.
    pub fn can(&self, ways: &Seek, key: &[u8], back: bool, to: &mut Vec<u8>) -> bool {
        to.clear();
        let mut one = vec![];
        for (n, way) in ways.iter().enumerate() {
            if self.passes(way, key, back, &mut one) {
                return true;
            }
            if n == 0 || (one < *to) != back {
                std::mem::swap(to, &mut one);
            }
        }
        false
    }
    fn passes(&self, way: &[Test], key: &[u8], back: bool, to: &mut Vec<u8>) -> bool {
        let (mut at, mut n) = (0, 0);
        for (field, ranges) in way {
            while n < *field {
                // where a field ends that is a document, say, only its document tells
                let Some(len) = encoded_len(&key[at..], self.def.key[n].1) else { return true };
                (at, n) = (at + len, n + 1);
            }
            let (first, rest) = key.split_at(at);
            let next = if back { ranges[..ranges.partition_point(|r| r.0[..] <= *rest)].last() } else { ranges[ranges.partition_point(|r| r.1[..] <= *rest)..].first() };
            if next.is_some_and(|(lo, hi)| *rest >= lo[..] && *rest < hi[..]) {
                continue;
            }
            to.clear();
            match next {
                Some((lo, hi)) => to.extend([first, if back { hi } else { lo }].concat()),
                None if back => to.extend_from_slice(first),
                None => *to = after(first),
            }
            return false;
        }
        true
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
        // most often none of them is new, and nothing is allocated
        let new: Vec<&Box<str>> = k.paths.iter().filter(|p| self.paths.binary_search(p).is_err()).collect();
        if new.len() <= 64 {
            for p in new {
                if let Err(at) = self.paths.binary_search(p) {
                    self.paths.insert(at, p.clone());
                }
            }
        } else {
            // one by one, each moves all that come after it. Two sorted runs are merged in one pass by sort().
            self.paths.extend(new.into_iter().cloned());
            self.paths.sort();
        }
        for (a, b) in self.seen.iter_mut().zip(&k.seen) {
            *a.get_mut() |= b;
        }
    }
    /// Do the values of field i that are numbers, strings, ids, dates or booleans have keys that compare just as they do?
    pub fn simple(&self, i: usize) -> bool {
        self.seen[i].load(std::sync::atomic::Ordering::Relaxed) & SEEN_OTHER == 0
    }
    /// Has field i only numbers whose keys tell all but their type, and there are several types? One with a fraction is a double even so.
    pub fn mixed(&self, i: usize) -> bool {
        self.simple(i) && self.readable(i, true).is_none()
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
    /// Is all that the keys of a text or a place are made of the same in a document's new version? Making them takes far longer
    /// than comparing. False also where that is not certain, and for other kinds of index, where the keys are soon made.
    pub fn untouched(&self, old: &[u8], new: &[u8]) -> bool {
        let mut names: Vec<&[u8]> = self.key.iter().map(|(p, _)| &*p.segs[0]).collect();
        match &self.kind {
            Kind::Text(t) if !t.spec.wildcard => {
                // a document inside a field can name its language too, but then it is a part of that field
                names.push(t.spec.language_override.as_bytes());
                names.extend(t.spec.weights.iter().filter_map(|(p, _)| p.as_bytes().split(|b| *b == b'.').next()));
            }
            Kind::Geo(_) => {}
            _ => return false,
        }
        if self.partial.as_ref().is_some_and(|(_, m)| !tops(m, &mut names)) {
            return false;
        }
        names.sort_unstable();
        names.dedup();
        // a name can be there twice, and a text index reads both; it also takes names that are not UTF-8 for what they look like
        let reads = |e: &El| names.contains(&e.key) || !e.key.is_ascii() && names.iter().any(|n| *n == String::from_utf8_lossy(e.key).as_bytes());
        let read = |d| iter(d).filter(reads).map(|e| (e.key, e.t, e.v));
        read(old).eq(read(new))
    }
    /// Can changes to these fields alone, which leave all others as they are, not change any key? False also where that is not certain.
    pub fn apart(&self, paths: &[&[Box<[u8]>]]) -> bool {
        // two paths lead to different places if they part at names, as a number may be left out or stand for a place in an array
        let part = |a: &[Box<[u8]>], b: &[Box<[u8]>]| a.iter().zip(b).find(|(x, y)| x != y || x[0].is_ascii_digit()).is_some_and(|(x, y)| !x[0].is_ascii_digit() && !y[0].is_ascii_digit());
        self.partial.is_none() && matches!(self.kind, Kind::Plain | Kind::Hashed) && self.key.iter().all(|(p, _)| paths.iter().all(|q| part(&p.segs, q)))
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
        // under the index's own rule, whatever the query's is: else no key made here is the one asked for
        if collation::same(self.rule, collation::current()) { self.source(doc, key) } else { collation::under(self.rule, || self.source(doc, key)) }
    }
    fn source(&self, doc: &[u8], key: &[u8]) -> Option<Vec<u8>> {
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
                            let (name, items) = (String::from_utf8_lossy(s), crate::types::show::json(&El { t: DOC, ..p.e }));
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
                            return err(CANNOT_INDEX_PARALLEL_ARRAYS, format!("cannot index parallel arrays [{}] [{}]", String::from_utf8_lossy(p.e.key), String::from_utf8_lossy(array.unwrap().key)));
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
                k.seen[i] |= type_seen(&p.e, self.rule.is_some());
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
            too_large(k.size, &self.name)?;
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
/// Gathers the keys of many documents, one behind the other in one piece of memory. What most documents are like goes a short way,
/// and all else by Def::make().
pub struct Gather<'d> {
    def: &'d Def,
    /// The first parts of the fields' paths, each once, and which of them each field begins with. None: always the long way.
    quick: Option<(Names<'d>, Vec<usize>)>,
    /// What the documents have said about types and shape; no keys.
    pub told: Keys,
    pub run: Run,
    /// Each field has a path of one part, and no two are the same.
    short: bool,
    /// How far into the documents it had to read, at most, if that is to be found out.
    pub measures: bool,
    pub reach: usize,
    reader: Option<crate::language::text::Reader>,
}
/// An index with more fields than this goes the long way.
const FIELDS: usize = 8;
impl<'d> Gather<'d> {
    pub fn new(def: &'d Def, run: Run) -> Gather<'d> {
        let plain = matches!(def.kind, Kind::Plain | Kind::Hashed | Kind::Geo(_)) && def.key.len() <= FIELDS && !def.key.iter().any(|(p, _)| p.numbered() || p.segs.is_empty());
        let quick = plain.then(|| {
            let mut names: Vec<&[u8]> = vec![];
            let nth = def.key.iter().map(|(p, _)| {
                names.iter().position(|n| **n == *p.segs[0]).unwrap_or_else(|| {
                    names.push(&p.segs[0]);
                    names.len() - 1
                })
            });
            let nth = nth.collect();
            (Names::new(names.into_iter()), nth)
        });
        let short = quick.as_ref().is_some_and(|(names, _)| names.len() == def.key.len()) && def.key.iter().all(|(p, _)| p.segs.len() == 1);
        Gather { def, quick, short, measures: false, told: Keys { seen: vec![0; def.key.len()], ..Keys::default() }, run, reach: 0, reader: None }
    }
    /// Adds the keys of a document. The collation has to be the index's, see collation::under().
    pub fn add(&mut self, doc: &[u8], rid: u32) -> Res<()> {
        let def = self.def;
        self.run.of(rid);
        if def.partial.as_ref().is_some_and(|(_, m)| !m.matches(doc)) {
            return Ok(());
        }
        let done = match &def.kind {
            Kind::Geo(g) => self.place(g, doc)?,
            Kind::Text(t) => {
                let reader = self.reader.get_or_insert_with(|| t.reader());
                t.gather(def, doc, reader, &mut self.told, &mut self.run)?;
                true
            }
            Kind::Wild(w) => w.gather(def, doc, &mut self.told, &mut self.run)?,
            _ => self.values(doc)?,
        };
        if !done {
            self.run.back();
            let k = def.make(doc)?;
            for key in &k.v {
                self.run.add(&def.name, |o| o.extend_from_slice(key))?;
            }
            self.told.merge(k);
        }
        if self.measures && (self.quick.is_none() || matches!(def.kind, Kind::Geo(_))) {
            self.reach = self.reach.max(doc.len());
        }
        self.run.keep();
        Ok(())
    }
    /// The first point of a document, alone in its index and in no array.
    fn place(&mut self, g: &crate::storage::geokeys::Geo, doc: &[u8]) -> Res<bool> {
        let [(path, _)] = &self.def.key[..] else { return Ok(false) };
        let mut e = El { t: DOC, key: b"", v: doc };
        for s in &path.segs {
            if e.t != DOC {
                return Ok(false);
            }
            let Some(x) = get(e.v, s) else { return Ok(false) };
            e = x;
        }
        let Some(cell) = g.one(&e) else { return Ok(false) };
        self.told.seen[0] = SEEN_OTHER;
        self.run.add(&self.def.name, |o| crate::storage::geokeys::key_of(cell, o))?;
        Ok(true)
    }
    /// Values that are in no array, or all in the items of one. False: it is not that simple.
    fn values(&mut self, doc: &[u8]) -> Res<bool> {
        let Some((names, nth)) = &self.quick else { return Ok(false) };
        let (def, n) = (self.def, nth.len());
        let (mut at, mut left) = ([El::MISSING; FIELDS], [0; FIELDS]);
        // the array, and a bit for each field that goes through it
        let (mut array, mut on) = (None::<El>, 0u32);
        names.get(doc, &mut at[..names.len()]);
        if !self.short {
            let first = at;
            for i in 0..n {
                (at[i], left[i]) = down(first[nth[i]], &def.key[i].0.segs[1..]);
            }
        }
        for (i, e) in at[..n].iter().enumerate() {
            if e.t == ARRAY {
                if array.is_some_and(|a| a.v.as_ptr() != e.v.as_ptr()) {
                    return Ok(false);
                }
                (array, on) = (Some(*e), on | 1 << i);
            }
            if self.measures {
                self.reach = self.reach.max(if e.t == MISSING { doc.len() } else { (e.v.as_ptr() as usize + e.v.len()).wrapping_sub(doc.as_ptr() as usize).min(doc.len()) });
            }
        }
        let Some(a) = array else { return self.key(&at[..n]).map(|_| true) };
        if matches!(def.kind, Kind::Hashed) || is_empty(a.v) {
            return Ok(false);
        }
        for x in iter(a.v) {
            for i in (0..n).filter(|i| on >> i & 1 != 0) {
                at[i] = match (left[i], x.t) {
                    (0, _) => x,
                    (r, DOC) => {
                        let segs = &def.key[i].0.segs;
                        let (e, _) = down(x, &segs[segs.len() - r..]);
                        if e.t == ARRAY {
                            return Ok(false);
                        }
                        e
                    }
                    _ => El::MISSING,
                };
            }
            self.key(&at[..n])?;
        }
        let k = &mut self.told;
        k.multikey = true;
        k.arrays.resize(n, 0);
        for i in (0..n).filter(|i| on >> i & 1 != 0) {
            k.arrays[i] |= 1 << (def.key[i].0.segs.len() - left[i]).min(63);
        }
        Ok(true)
    }
    /// Adds the key that these values make.
    #[inline]
    fn key(&mut self, v: &[El]) -> Res<()> {
        let def = self.def;
        if def.sparse && v.iter().all(|e| e.t == MISSING) {
            return Ok(());
        }
        let cut = self.run.add(&def.name, |o| v.iter().zip(&def.key).for_each(|(e, (_, desc))| encode_dir(e, *desc, o)))?;
        self.told.cut |= cut;
        for (s, e) in self.told.seen.iter_mut().zip(v) {
            *s |= type_seen(e, def.rule.is_some());
        }
        Ok(())
    }
}
/// Follows a path through documents, up to an array or its end: what is there, and how many steps are left at an array.
#[inline]
fn down<'a>(mut e: El<'a>, segs: &[Box<[u8]>]) -> (El<'a>, usize) {
    for (i, s) in segs.iter().enumerate() {
        match e.t {
            DOC => e = get(e.v, s).unwrap_or(El::MISSING),
            ARRAY => return (e, segs.len() - i),
            _ => return (El::MISSING, 0),
        }
    }
    (e, 0)
}
/// What a value in a key says of its field, one of SEEN_...
#[inline]
fn type_seen(e: &El, ruled: bool) -> u8 {
    match e.t {
        I32 => SEEN_I32,
        I64 => SEEN_I64,
        DOUBLE if e.as_f64() == 0.0 && e.as_f64().is_sign_negative() => SEEN_OTHER,
        DOUBLE => SEEN_F64,
        NULL => SEEN_NULL,
        MISSING => SEEN_MISSING,
        STR if ruled => SEEN_OTHER,
        STR | OID | BOOL | DATE | MINKEY | MAXKEY => 0,
        _ => SEEN_OTHER,
    }
}
/// Adds the fields of a document that a filter reads, without what follows in their paths. False: it may read others too.
fn tops<'a>(m: &'a M, names: &mut Vec<&'a [u8]>) -> bool {
    match m {
        M::True | M::False => true,
        M::And(v) | M::Or(v) => v.iter().all(|m| tops(m, names)),
        M::Not(m) => tops(m, names),
        M::Path(p, _) => p.segs.first().map(|s| names.push(s)).is_some(),
        _ => false,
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
mod tests {
    use super::*;
    use crate::types::bson::doc;
    /// The paths stay sorted and single, whether they come a few or many at a time: they are searched.
    #[test]
    fn noted_paths_stay_sorted() {
        let mut i = Index::new(defs().remove(0));
        let mut all = std::collections::BTreeSet::new();
        for (from, n, step) in [(1, 100, 2), (0, 3, 2), (0, 150, 1), (0, 150, 1)] {
            let paths: Vec<Box<str>> = (0..n).map(|x| format!("p{:04}", from + x * step).into()).collect();
            all.extend(paths.iter().cloned());
            i.note(&Keys { paths, ..Keys::default() });
            assert!(i.paths.iter().eq(all.iter()));
        }
    }
    /// Indexes on texts and places; the last two are over all fields.
    fn defs() -> Vec<Def> {
        let def = |key: &[(&str, &str)], more: &dyn Fn(&mut Vec<u8>)| {
            let key = doc(|o| key.iter().for_each(|(k, v)| if v.is_empty() { o.i32(k, 1) } else { o.str(k, v) }));
            let d = doc(|o| {
                o.doc("key", &key);
                more(o);
            });
            Def::parse(&d).unwrap_or_else(|e| panic!("{}", e.msg))
        };
        let some = doc(|o| o.doc("p", &doc(|o| o.i32("$gt", 1))));
        let b = doc(|o| o.doc("a.b", &doc(|o| o.bool("$exists", true))));
        let either = doc(|o| {
            let v = doc(|o| [&some, &b].iter().zip(["0", "1"]).for_each(|(d, k)| o.doc(k, d)));
            o.raw(ARRAY, b"$or", &v);
        });
        let only = |d: &Vec<u8>| {
            let d = d.clone();
            move |o: &mut Vec<u8>| o.doc("partialFilterExpression", &d)
        };
        vec![
            def(&[("a", "text")], &|_| {}),
            def(&[("a.b", "text"), ("p", "")], &|o| o.doc("weights", &doc(|o| o.i32("d.b", 3)))),
            def(&[("p", ""), ("a", "text")], &|o| o.str("language_override", "d")),
            def(&[("a", "text"), ("d.b", "text")], &|o| o.i32("textIndexVersion", 1)),
            def(&[("\u{fffd}", "text")], &|_| {}),
            def(&[("a", "text")], &only(&some)),
            def(&[("g", "2dsphere")], &|_| {}),
            def(&[("g", "2dsphere"), ("a.b", "")], &only(&some)),
            def(&[("g", "2d"), ("d", "")], &|_| {}),
            def(&[("d.b", "text")], &only(&either)),
            def(&[("$**", "text")], &|_| {}),
            def(&[("$**", "")], &|_| {}),
        ]
    }
    /// Every key that is passed over must be one that no way lets through, in both directions.
    #[test]
    fn passing_over_keys_misses_none() {
        let mut seed = 11u64;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let value = |n: usize, desc: bool| {
            let (mut o, text) = (vec![], V::str(["", "a", "ab"][n % 3]));
            let e = match n {
                0 => El { t: NULL, key: b"", v: b"" },
                1..=5 => El { t: I32, key: b"", v: &[[255; 4], [0; 4], [1, 0, 0, 0], [2, 0, 0, 0], [0, 1, 0, 0]][n - 1] },
                _ => text.el(),
            };
            encode_dir(&e, desc, &mut o);
            o
        };
        let mut far = 0;
        for _ in 0..3000 {
            let desc: Vec<bool> = (0..3).map(|_| rnd(2) == 0).collect();
            let key = doc(|o| ["a", "b", "c"].iter().zip(&desc).for_each(|(k, d)| o.i32(k, if *d { -1 } else { 1 })));
            let mut ix = Index::new(Def::parse(&doc(|o| o.doc("key", &key))).unwrap_or_else(|e| panic!("{}", e.msg)));
            for rid in 0..120u32 {
                let k: Vec<u8> = desc.iter().flat_map(|d| value(rnd(9), *d)).collect();
                ix.put(Keys { v: vec![k], ..Default::default() }, rid);
            }
            let ways: Seek = (0..1 + rnd(3))
                .map(|_| {
                    let mut way: Vec<Test> = vec![];
                    for (n, d) in desc.iter().enumerate() {
                        if rnd(3) == 0 {
                            continue;
                        }
                        // single values and spans that do not touch
                        let mut v: Vec<Vec<u8>> = (0..rnd(6)).map(|_| value(rnd(9), *d)).collect();
                        v.sort();
                        v.dedup();
                        way.push((n, v.chunks(2).map(|x| (x[0].clone(), x.get(1).cloned().unwrap_or_else(|| after(&x[0])))).collect()));
                    }
                    way
                })
                .collect();
            let mut all = vec![];
            let (mut p, mut b) = (ix.tree.seek(&[]), vec![]);
            while ix.tree.read(p, &mut b) {
                all.push(b.clone());
                p = ix.tree.next(p);
            }
            let good = |k: &[u8]| {
                ways.iter().any(|w| {
                    w.iter().all(|(n, r)| {
                        let rest = &k[ix.first_fields(k, *n).unwrap()..k.len() - 4];
                        r.iter().any(|(lo, hi)| rest >= &lo[..] && rest < &hi[..])
                    })
                })
            };
            let mut to = vec![];
            for back in [false, true] {
                for (n, k) in all.iter().enumerate() {
                    let can = ix.can(&ways, &k[..k.len() - 4], back, &mut to);
                    assert_eq!(can, good(k));
                    if !can {
                        assert!(if back { to <= *k } else { to > *k });
                        let over: Vec<_> = if back { all[..n].iter().filter(|x| **x >= to).collect() } else { all[n..].iter().filter(|x| **x < to).collect() };
                        assert!(!over.iter().any(|x| good(x)), "{ways:?} {k:?} {to:?}");
                        far += over.len();
                    }
                }
            }
        }
        assert!(far > 100_000, "{far}");
    }
    #[test]
    fn an_unrelated_change_needs_no_keys() {
        let of = |views| {
            doc(|o| {
                o.str("a", "some words");
                o.i32("views", views);
                o.str("language", "spanish");
            })
        };
        let defs = defs();
        for (i, d) in defs.iter().enumerate() {
            assert_eq!(d.untouched(&of(1), &of(2)), i < defs.len() - 2, "{i}");
        }
    }
    /// Documents get fields in any order, some of them twice, and lose, change and swap them.
    #[test]
    fn what_counts_as_untouched_has_the_same_keys() {
        let mut seed = 7u64;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let field = |rnd: &mut dyn FnMut(usize) -> usize| {
            const TEXTS: [&str; 5] = ["running dogs", "la casa", "the running", "spanish", "none"];
            const NAMES: [&[u8]; 9] = [b"a", b"d", b"p", b"g", b"language", b"views", b"a.b", b"\xff", b"\xfe"];
            let (key, mut o) = (NAMES[rnd(NAMES.len())], vec![]);
            let text = |s: &str| doc(|o| o.str("", s))[6..].split_last().unwrap().1.to_vec();
            match if key == b"g" { 0 } else { rnd(4) } {
                0 => o.raw(ARRAY, key, &doc(|o| ["0", "1"].iter().for_each(|k| o.f64(k, rnd(3) as f64)))),
                1 => o.raw(I32, key, &(rnd(4) as i32).to_le_bytes()),
                2 => o.raw(STR, key, &text(TEXTS[rnd(5)])),
                _ => {
                    let inside = doc(|o| {
                        o.str("language", TEXTS[3 + rnd(2)]);
                        o.str("b", TEXTS[rnd(5)]);
                    });
                    o.raw(DOC, key, &inside)
                }
            }
            o
        };
        let whole = |f: &[Vec<u8>]| doc(|o| f.iter().for_each(|f| o.extend_from_slice(f)));
        let defs = defs();
        let (mut same, mut kept) = (vec![0; defs.len()], vec![0; defs.len()]);
        for _ in 0..40_000 {
            let mut fields: Vec<Vec<u8>> = (0..1 + rnd(6)).map(|_| field(&mut rnd)).collect();
            let old = whole(&fields);
            let (i, j) = (rnd(fields.len()), rnd(fields.len()));
            match rnd(4) {
                0 => _ = fields.remove(i),
                1 => fields.swap(i, j),
                2 => fields[i] = field(&mut rnd),
                _ => fields.insert(i, field(&mut rnd)),
            }
            let new = whole(&fields);
            for (n, d) in defs.iter().enumerate() {
                let Ok(a) = d.keys(&old) else { continue };
                let all = |k: Keys| (k.v, k.multikey, k.arrays, k.cut, k.seen, k.paths);
                let b = d.keys(&new).ok().map(all);
                let equal = b == Some(all(a));
                same[n] += usize::from(equal);
                if d.untouched(&old, &new) {
                    kept[n] += 1;
                    assert!(equal, "index {n}: {old:?} {new:?}");
                }
            }
        }
        // it was put to use, and there were changes that it must see
        assert!(kept[..defs.len() - 2].iter().zip(&same).all(|(k, s)| *k > 1000 && k < s) && same.iter().all(|s| *s < 40_000), "{kept:?} {same:?}");
    }
}
