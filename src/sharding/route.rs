//! Where the documents of a sharded cluster are: each database has a home shard, and the documents of a sharded collection
//! are in chunks, which are ranges of its shard key.
use crate::types::bson::*;
use crate::types::collation;
use crate::base::err::*;
use crate::base::hash::Md5;
use crate::types::bson::doc;
use crate::engine::plan;
use crate::language::query::{M, Path};
use crate::storage::index::bounds;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;


#[derive(Clone)]
pub struct Home {
    pub primary: String,
    pub uuid: Vec<u8>,
    pub ver: i64,
    /// When it came to its shard; 0: it has always been there.
    pub since: u64,
}
#[derive(Clone)]
pub struct Chunk {
    /// Its lower bound as a key; the next chunk's is its upper one.
    pub lo: Vec<u8>,
    pub min: Vec<u8>,
    pub max: Vec<u8>,
    pub shard: Arc<str>,
    /// The version it got when it last changed.
    pub at: u64,
    /// When it came to its shard. What was there before cannot be read there.
    pub since: u64,
    /// From when on it was where before, the newest first.
    pub before: Vec<(u64, Arc<str>)>,
}
#[derive(Clone)]
pub struct Table {
    /// Its document in config.collections.
    pub doc: Vec<u8>,
    pub uuid: Vec<u8>,
    pub epoch: Vec<u8>,
    /// Goes up with each move of a chunk.
    pub version: u64,
    pub key: Key,
    pub unique: bool,
    /// It is not sharded, but does not live on the database's home shard.
    pub whole: bool,
    /// The collection's own collation. Another one can only come with another epoch.
    pub rule: collation::Rule,
    pub chunks: Vec<Chunk>,
}
#[derive(Clone)]
pub struct Route {
    pub ns: String,
    pub home: Option<Home>,
    pub table: Option<Table>,
    /// Documents that it gives to this shard are being removed here. Who still reads by it may miss some.
    pub gone: Arc<AtomicBool>,
}

/// A shard key: fields, and which of them is hashed.
#[derive(Clone)]
pub struct Key {
    pub doc: Vec<u8>,
    pub fields: Arc<[(Path, bool)]>,
}
/// The number MongoDB puts in place of a value in a hashed index or shard key.
pub fn hash_of(e: &El) -> i64 {
    fn go(h: &mut Md5, e: &El, named: bool) {
        let kind: i32 = match e.t {
            MINKEY => -1,
            MISSING | NULL => 5,
            UNDEF => 0,
            t => class(t) as i32,
        };
        h.add(&kind.to_le_bytes());
        if named {
            h.add(e.key);
            h.add(&[0]);
        }
        match e.t {
            DOC | ARRAY => {
                iter(e.v).for_each(|x| go(h, &x, true));
                h.add(&[0; 4]); // the end of a document counts as an element without a type
            }
            _ if e.is_num() => {
                let n = e.as_f64();
                let n = if e.is_int() { e.as_i64().unwrap_or(0) } else if n.is_nan() { 0 } else { n as i64 };
                h.add(&n.to_le_bytes());
            }
            _ => h.add(e.v),
        }
    }
    let mut h = Md5::new();
    h.add(&0i32.to_le_bytes());
    go(&mut h, e, false);
    i64::from_le_bytes(h.done()[..8].try_into().unwrap())
}
impl Key {
    pub fn parse(d: &[u8]) -> Key {
        Key { doc: d.to_vec(), fields: iter(d).map(|e| (Path::new(&String::from_utf8_lossy(e.key)), e.t == STR)).collect() }
    }
    pub fn hashed(&self) -> bool {
        self.fields.iter().any(|f| f.1)
    }
    /// The key's values in a document.
    pub fn values<'a>(&self, d: &'a [u8]) -> Res<Vec<El<'a>>> {
        let mut out = vec![];
        for (p, _) in self.fields.iter() {
            let mut e = El { t: DOC, key: b"", v: d };
            for s in &p.segs {
                e = if e.t == DOC { get(e.v, s).unwrap_or(El::MISSING) } else { El::MISSING };
                if e.t == ARRAY {
                    return err(SHARD_KEY_NOT_FOUND, format!("Shard key cannot contain array values or array descendants, but {} has them in {}", p.s, crate::types::show::json(&El { t: DOC, key: b"", v: d })));
                }
            }
            out.push(e);
        }
        Ok(out)
    }
    fn put(&self, i: usize, e: &El, o: &mut Vec<u8>) {
        if self.fields[i].1 { encode(&V::i64(hash_of(e)).el(), o) } else { encode(e, o) }
    }
    /// The place of a document in the order of the shard key.
    pub fn of(&self, d: &[u8]) -> Res<Vec<u8>> {
        let v = self.values(d)?;
        Ok(collation::under(None, || {
            let mut o = Vec::with_capacity(32);
            v.iter().enumerate().for_each(|(i, e)| self.put(i, e, &mut o));
            o
        }))
    }
    /// The same for the bound of a chunk, which has the hash in place of a value.
    pub fn bound(&self, d: &[u8]) -> Vec<u8> {
        collation::under(None, || {
            let mut o = vec![];
            iter(d).for_each(|e| encode(&e, &mut o));
            o
        })
    }
    /// The same for an upper bound, which documents stay below. The highest one of all has nothing above it, so that a document with a
    /// MaxKey in each field is still below it.
    pub fn below(&self, d: &[u8]) -> Vec<u8> {
        let mut b = self.bound(d);
        if self.is_top(d) {
            b.push(0xff);
        }
        b
    }
    /// Is this the highest bound of all?
    pub fn is_top(&self, d: &[u8]) -> bool {
        iter(d).count() == self.fields.len() && iter(d).all(|e| e.t == MAXKEY)
    }
    /// A query for the documents with a MaxKey in each field of the key.
    pub fn at_top(&self) -> Vec<u8> {
        doc(|o| self.fields.iter().for_each(|(p, _)| o.raw(MAXKEY, p.s.as_bytes(), b"")))
    }
    /// The bound of a chunk that begins with this document's key.
    pub fn bound_of(&self, d: &[u8]) -> Res<Vec<u8>> {
        let v = self.values(d)?;
        Ok(doc(|o| {
            for ((p, h), e) in self.fields.iter().zip(&v) {
                match e.t {
                    _ if *h => o.i64(&p.s, hash_of(e)),
                    MISSING => o.raw(NULL, p.s.as_bytes(), b""),
                    t => o.raw(t, p.s.as_bytes(), e.v),
                }
            }
        }))
    }
    /// The fields of the key, as far as the document has them, and its _id.
    pub fn names(&self, d: &[u8]) -> Vec<u8> {
        crate::storage::oplog::document_key(&self.fields, d)
    }
    /// The bound below or above everything.
    pub fn end(&self, max: bool) -> Vec<u8> {
        doc(|o| self.fields.iter().for_each(|(p, _)| o.raw(if max { MAXKEY } else { MINKEY }, p.s.as_bytes(), b"")))
    }
    /// The parts of its order a filter can match in. None: all of it.
    pub fn ranges(&self, m: &M) -> Option<Vec<bounds::Range>> {
        let same = collation::same(None, collation::current());
        let mut pre: Vec<Vec<u8>> = vec![vec![]];
        for (n, (p, hashed)) in self.fields.iter().enumerate() {
            let points = plan::values_of(m, &p.s).filter(|v| v.iter().all(|v| v.t != ARRAY && (same || !bounds::worded(v))));
            if let Some(v) = points
                && v.len() * pre.len() <= 1000
            {
                pre = pre
                    .iter()
                    .flat_map(|b| {
                        v.iter().map(|v| {
                            let mut b = b.clone();
                            collation::under(None, || self.put(n, &v.el(), &mut b));
                            b
                        })
                    })
                    .collect();
                continue;
            }
            let r = if *hashed { None } else { plan::ranges_of(m, &p.s) };
            return match r {
                Some(r) if r.len() * pre.len() <= 1000 => Some(pre.iter().flat_map(|b| r.iter().map(|(lo, hi)| ([&b[..], lo].concat(), [&b[..], hi].concat()))).collect()),
                _ if n == 0 => None,
                _ => Some(pre.into_iter().map(|b| (b.clone(), bounds::after(&b))).collect()),
            };
        }
        Some(pre.into_iter().map(|b| (b.clone(), bounds::after(&b))).collect())
    }
}
/// A range of a shard key's order: where it begins and where it ends, as keys and as the bounds of chunks.
#[derive(Clone)]
pub struct Span {
    pub lo: Vec<u8>,
    pub hi: Vec<u8>,
    min: Vec<u8>,
    max: Vec<u8>,
}
impl Span {
    pub fn meets(&self, o: &Span) -> bool {
        self.lo < o.hi && o.lo < self.hi
    }
    pub fn to_v(&self) -> V<'static> {
        V::own(DOC, doc(|o| {
            o.doc("min", &self.min);
            o.doc("max", &self.max);
        }))
    }
    /// What is left of some ranges when others are taken out. Both are in order.
    pub fn without(all: Vec<Span>, out: &[Span]) -> Vec<Span> {
        let mut left: Vec<Span> = vec![];
        let mut first = 0;
        for mut s in all {
            first += out[first..].partition_point(|o| o.hi <= s.lo);
            for o in out[first..].iter().take_while(|o| o.lo < s.hi) {
                if s.lo < o.lo {
                    left.push(Span { hi: o.lo.clone(), max: o.min.clone(), ..s.clone() });
                }
                (s.lo, s.min) = (o.hi.clone(), o.max.clone());
                if s.lo >= s.hi {
                    break;
                }
            }
            if s.lo < s.hi {
                left.push(s);
            }
        }
        left
    }
}
impl Table {
    /// Its chunks, in order, each with its range.
    pub fn spans(&self) -> impl Iterator<Item = (&Chunk, Span)> {
        self.chunks.iter().map(|c| (c, Span { lo: c.lo.clone(), hi: self.key.below(&c.max), min: c.min.clone(), max: c.max.clone() }))
    }
    pub fn at(&self, key: &[u8]) -> &Chunk {
        &self.chunks[self.chunks.partition_point(|c| *c.lo <= *key).max(1) - 1]
    }
    /// When the last of its chunks came to a shard.
    pub fn since(&self, shard: &str) -> u64 {
        self.chunks.iter().filter(|c| *c.shard == *shard).map(|c| c.since).max().unwrap_or(0)
    }
    /// Has a chunk changed its shard after that time?
    pub fn newer(&self, ts: u64) -> bool {
        self.chunks.iter().any(|c| c.since > ts)
    }
    /// The shards that have chunks, in order.
    pub fn owners(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.chunks.iter().map(|c| &*c.shard).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
    /// The shards that can have documents a filter matches.
    pub fn aim(&self, m: &M) -> Vec<&str> {
        let Some(r) = self.key.ranges(m) else { return self.owners() };
        let mut v: Vec<&str> = vec![];
        for (lo, hi) in &r {
            let i = self.chunks.partition_point(|c| c.lo <= *lo).max(1) - 1;
            v.extend(self.chunks[i..].iter().enumerate().take_while(|(n, c)| *n == 0 || c.lo < *hi).map(|(_, c)| &*c.shard));
        }
        v.sort_unstable();
        v.dedup();
        if v.is_empty() {
            v.push(&self.chunks[0].shard); // it says that there is nothing
        }
        v
    }
    /// Does the filter say which one document it is about, as far as finding its shard goes? A text that a collation takes for
    /// others does not.
    pub fn pinned(&self, m: &M) -> bool {
        let same = collation::current().is_none();
        self.key.fields.iter().all(|(p, _)| plan::values_of(m, &p.s).is_some_and(|v| v.len() == 1 && (same || !bounds::worded(&v[0]))))
    }
}
impl Route {
    /// The shards as they were at an earlier time, for who reads what there was then.
    pub fn at_time(&self, ts: u64) -> Res<Route> {
        let mut r = self.clone();
        for c in r.table.iter_mut().flat_map(|t| &mut t.chunks).filter(|c| c.since > ts) {
            let Some(old) = c.before.iter().find(|x| x.0 <= ts) else {
                return err(SNAPSHOT_UNAVAILABLE, format!("Unable to read from a snapshot of {}: it is not known any more where all of its data was at that time", self.ns));
            };
            (c.since, c.shard) = old.clone();
        }
        Ok(r)
    }
    /// When the last of what this shard has of it came there.
    pub fn since(&self, shard: &str) -> u64 {
        match &self.table {
            Some(t) => t.since(shard),
            None => self.home.as_ref().filter(|h| h.primary == shard).map_or(0, |h| h.since),
        }
    }
    /// Reads the answer to _routing.
    pub fn read(ns: &str, d: &[u8]) -> Res<Route> {
        let home = get(d, b"db").filter(|e| e.t == DOC).map(|e| {
            let v = opt_doc(e.v, "version");
            Home { primary: opt_str(e.v, "primary").unwrap_or("").into(), uuid: get(v, b"uuid").map_or(vec![], |u| u.v.to_vec()), ver: opt_int(v, "lastMod", 1), since: {
                let time = |d, k| get(d, k).filter(|t| t.t == TS).map_or(0, |t| rd64(t.v));
                // (something in it got its data and its name here later than that)
                time(e.v, b"since").max(if opt_int(v, "lastMod", 1) > 1 { time(v, b"timestamp") } else { 0 })
            } }
        });
        let table = match get(d, b"coll").filter(|e| e.t == DOC) {
            None => None,
            Some(c) => {
                let key = Key::parse(opt_doc(c.v, "key"));
                let mut names: Vec<Arc<str>> = vec![];
                let mut chunks = vec![];
                for e in get(d, b"chunks").iter().flat_map(|a| a.items()) {
                    let mut named = |d| {
                        let s = opt_str(d, "shard").unwrap_or("");
                        names.iter().find(|n| ***n == *s).cloned().unwrap_or_else(|| {
                            names.push(s.into());
                            names.last().unwrap().clone()
                        })
                    };
                    let shard = named(e.v);
                    let old = get(e.v, b"history");
                    let old = old.iter().flat_map(|h| h.items()).skip(1);
                    let before = old.filter_map(|h| Some((get(h.v, b"validAfter").filter(|t| t.t == TS).map(|t| rd64(t.v))?, named(h.v)))).collect();
                    let time = |k: &str| get(e.v, k.as_bytes()).filter(|t| t.t == TS).map_or(0, |t| rd64(t.v));
                    let (min, max) = (opt_doc(e.v, "min").to_vec(), opt_doc(e.v, "max").to_vec());
                    chunks.push(Chunk { lo: key.bound(&min), min, max, shard, at: time("lastmod"), since: time("onCurrentShardSince"), before });
                }
                chunks.sort_by(|a, b| a.lo.cmp(&b.lo));
                // read while they changed, two of them may overlap or leave a gap
                let whole = chunks.first().is_some_and(|c| iter(&c.min).all(|e| e.t == MINKEY)) && chunks.last().is_some_and(|c| iter(&c.max).all(|e| e.t == MAXKEY)) && chunks.windows(2).all(|w| w[0].max == w[1].min);
                if !whole {
                    return err(STALE_CONFIG, format!("no chunks are known of {ns}"));
                }
                let version = chunks.iter().map(|c| c.at >> 32).max().unwrap();
                let flag = |k| opt_bool(c.v, k, false);
                Some(Table { uuid: get(c.v, b"uuid").map_or(vec![], |u| u.v.to_vec()), epoch: get(c.v, b"lastmodEpoch").map_or(vec![], |u| u.v.to_vec()), version, key, unique: flag("unique"), whole: flag("unsplittable"), rule: collation::in_options(opt_doc(c.v, "defaultCollation"))?, chunks, doc: c.v.to_vec() })
            }
        };
        Ok(Route { ns: ns.into(), home, table, gone: Arc::default() })
    }
    /// Says in a command which state of things the router went by.
    pub fn stamp(&self, o: &mut Vec<u8>) {
        if self.home.as_ref().is_some_and(|h| h.uuid.is_empty()) {
            return; // the config servers move nothing
        }
        if let Some(t) = &self.table {
            let d = o.begin_el(DOC, b"shardVersion");
            o.raw(OID, b"e", &t.epoch);
            o.i64("v", t.version as i64);
            o.end(d);
        } else if let Some(h) = &self.home {
            let d = o.begin_el(DOC, b"databaseVersion");
            o.raw(BIN, b"uuid", &h.uuid);
            o.i64("lastMod", h.ver);
            o.end(d);
        }
    }
    /// Is the collection split over shards, so that it has a shard key?
    pub fn sharded(&self) -> Option<&Table> {
        self.table.as_ref().filter(|t| !t.whole)
    }
    /// The collation of a sharded collection. Of others only their shard knows it.
    pub fn rule(&self) -> collation::Rule {
        self.sharded().and_then(|t| t.rule)
    }
    /// The one shard that has all of a collection that is not sharded.
    pub fn seat(&self) -> &str {
        match &self.table {
            Some(t) => &t.chunks[0].shard,
            None => self.home.as_ref().map_or("", |h| &h.primary),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// The values are those of convertShardKeyToHashed.
    #[test]
    fn hashes_like_mongodb() {
        assert_eq!(hash_of(&V::i32(1).el()), 5902408780260971510);
        assert_eq!(hash_of(&V::i64(1).el()), 5902408780260971510);
        assert_eq!(hash_of(&V::f64(1.7).el()), 5902408780260971510);
        assert_eq!(hash_of(&V::str("abc").el()), 8478485326885698097);
        assert_eq!(hash_of(&V::null().el()), 2338878944348059895);
    }
}
