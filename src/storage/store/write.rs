//! Changing the documents of a collection: what has to hold, and keeping the indexes right.
use super::build::chooses;
use super::ident::id_def;
use super::open::Was;
use super::{Coll, Data, Made};
use crate::base::err::*;
use crate::base::work;
use crate::storage::index::{Index, Keys};
use crate::storage::log::{DEL, Edit, Hashed, Log, PUT, Place, rec_size};
use crate::storage::mvcc::{Extra, id_key_of, only_id, unique_key};
use crate::storage::oplog;
use crate::storage::spec::Kind;
use crate::types::bson::*;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::*;

impl Data {
    /// After a start: remembers again what was replaced while snapshots that are still wanted were open.
    pub(super) fn recall(&mut self, log: &Log, was: Vec<Was>) {
        if was.is_empty() {
            return;
        }
        let mut x = Box::<Extra>::default();
        for w in was {
            x.replaced(w.rid, w.until, w.old, true);
            if w.old == 0 {
                continue;
            }
            let old = log.rec(w.old).data;
            let new = (w.new != 0).then(|| log.rec(w.new).data);
            for i in self.idx.iter().filter(|i| i.def.unique) {
                let now = new.and_then(|d| i.keys(d).ok()).unwrap_or_default();
                let lost = i.keys(old).unwrap_or_default().v.into_iter().filter(|k| !now.v.contains(k));
                lost.for_each(|k| x.freed(unique_key(&i.def.name, &k), w.until));
            }
            if new.is_none() {
                let id = get(old, b"_id").unwrap_or(El::MISSING);
                let (hash, key) = self.by_rule(|| (id.hash(), id_key_of(&id)));
                x.removed(hash, w.rid, w.until);
                x.freed(key, w.until);
            }
        }
        self.0.extra = Some(x);
    }
    /// Forgets some of the versions no snapshot needs any more. True when there are more of them.
    pub fn trim(&mut self, log: &Log) -> bool {
        let Some(x) = &mut self.0.extra else { return false };
        let oldest = log.oldest();
        if x.trim(oldest) {
            self.0.extra = None;
            return false;
        }
        x.stale(oldest)
    }
    /// Remembers what a record held until now, for the snapshots that are open.
    #[cold]
    pub(super) fn remember(&mut self, log: &Log, f: impl FnOnce(&mut Extra)) {
        let x = self.0.extra.get_or_insert_default();
        // what came before an index was complete has not been compared with its keys
        self.0.idx.iter_mut().chain(self.0.by_id.as_deref_mut()).filter(|i| i.done() && i.from == u64::MAX).for_each(|i| i.from = x.last());
        f(x);
        if x.long() {
            self.trim(log);
        }
    }
    /// Has a transaction other than `me` claimed the record?
    pub(super) fn claimed(&self, rid: u32, me: u64) -> Res<()> {
        match &self.extra {
            Some(x) if x.claims.get(&rid).is_some_and(|t| *t != me) => err(WAIT, ""),
            _ => Ok(()),
        }
    }
    /// Has another transaction given this key to a document (`added`), or changed it in any way?
    pub(super) fn key_claimed(x: &Option<Box<Extra>>, me: u64, added: bool, k: impl FnOnce() -> Vec<u8>) -> Res<()> {
        match x {
            Some(x) if !x.keys.is_empty() && x.keys.get(&k()).is_some_and(|t| t.0 != me && (t.1 || !added)) => err(WAIT, ""),
            _ => Ok(()),
        }
    }
    /// See [Ids::next_rids].
    pub fn next_rids(&mut self) -> Option<impl Fn(usize) -> u32 + use<>> {
        self.0.ids.next_rids()
    }
    /// Stores a new document, which must have an _id. WAIT: a transaction is in the way.
    pub fn insert(&mut self, log: &Log, c: &Coll, doc: &[u8]) -> Res<u32> {
        self.insert_hashed(log, c, doc, None)
    }
    /// insert() of a document whose hash is known.
    pub fn insert_hashed(&mut self, log: &Log, c: &Coll, doc: &[u8], hashed: Hashed) -> Res<u32> {
        if log.replicated() {
            oplog::describe(c, None, Some(doc), false);
        }
        self.insert_by(log, c, doc, 0, None, |k, r, d| log.put_hashed(k, c.id, r, d, hashed))
    }
    /// insert() on behalf of transaction `me` (0: none), with its own way into the log. `at`: the record id another member chose.
    pub fn insert_by(&mut self, log: &Log, c: &Coll, doc: &[u8], me: u64, at: Option<u32>, mut put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<u32> {
        let (rid, hash, keys) = self.look(log, c, doc, me, at)?;
        let p = put(PUT, rid, doc)?;
        self.enter(log, rid, hash, keys, doc, p);
        // another member says itself what it lets go of
        if at.is_none() {
            self.evict(log, c)?;
        }
        Ok(rid)
    }
    /// What a new document needs to get in: its record id, the hash of its _id and its keys. An error: it cannot.
    pub(super) fn look(&mut self, log: &Log, c: &Coll, doc: &[u8], me: u64, at: Option<u32>) -> Res<(u32, u64, Vec<Keys>)> {
        let id = get(doc, b"_id").unwrap();
        let find = || {
            let hash = id.hash();
            (hash, if self.loose { None } else { self.ids.find(log, &id, hash) })
        };
        let (hash, there) = self.by_rule(find);
        if self.extra.is_some() {
            Self::key_claimed(&self.extra, me, there.is_some(), || self.by_rule(|| id_key_of(&id)))?;
        }
        if there.is_some() {
            return Err(self.taken(&c.ns, doc));
        }
        // what another member has, or a transaction has been promised, gets in all the same
        if at.is_none() && me == 0 {
            c.room()?;
            if doc.len() > 1 << 20 && !self.idx.is_empty() {
                work::fits(doc.len() * 4)?; // it may be one array, and each element a key
            }
        }
        self.0.ids.up = c.capped.is_some();
        let Some(rid) = at.or_else(|| self.0.ids.next_rid(None)) else { return err(INTERNAL_ERROR, "the collection has reached 4 billion documents") };
        let mut keys = Vec::with_capacity(self.idx.len() + 1);
        let extra = std::mem::take(&mut self.0.extra);
        let r: Res<()> = self.trees(rid).try_for_each(|i| {
            let k = i.keys(doc)?;
            let claimed = |added| if i.def.unique && extra.is_some() { k.v.iter().try_for_each(|k| Self::key_claimed(&extra, me, added, || unique_key(&i.def.name, k))) } else { Ok(()) };
            claimed(true)?;
            Self::check_unique(i, &k, rid, &c.ns, doc)?;
            claimed(false)?;
            keys.push(k);
            Ok(())
        });
        self.0.extra = extra;
        r?;
        if at.is_none() && me == 0 {
            c.room_for(keys.iter())?;
        }
        self.fits(&id)?;
        Self::storable(doc)?;
        work::change()?;
        Ok((rid, hash, keys))
    }
    /// Makes a document in the log part of the collection.
    pub(super) fn enter(&mut self, log: &Log, rid: u32, hash: u64, keys: Vec<Keys>, doc: &[u8], p: Place) {
        self.0.busy = true;
        self.0.ids.note(rid, &get(doc, b"_id").unwrap());
        self.0.ids.add(rid, hash, p.off);
        work::keyed(1, 0); // of _id
        for (i, k) in self.trees(rid).zip(keys) {
            work::keyed(k.v.len(), 0);
            i.put(k, rid);
        }
        self.0.busy = false;
        self.0.bytes += doc.len() as u64;
        self.0.ver += 1;
        if p.keep {
            self.remember(log, |x| x.replaced(rid, p.ts, 0, false));
        }
    }
    /// Forgets an ordered _id index that is still being built, before the data moves to another Coll: nobody would fill it
    /// there, and who wants _id order would wait for it for ever.
    pub fn drop_half_by_id(&mut self) {
        if self.by_id.as_ref().is_some_and(|i| !i.done()) {
            self.0.by_id = None;
        }
    }
    /// Stores several documents at the same moment and says when that was. None: something is in the way of one of them, or
    /// may be, and nothing was done.
    pub fn insert_together(&mut self, log: &Log, c: &Coll, docs: &[Made]) -> Option<u64> {
        // (an _id index that is being built takes its documents one by one, in the order of their places)
        if self.idx.iter().chain(self.by_id.as_deref()).any(|i| !i.done()) || docs.len() >= self.ids.room() {
            return None;
        }
        let mut found = Vec::with_capacity(docs.len());
        // what no two of them may share
        let mut own = Vec::with_capacity(docs.len());
        let mut size = 0;
        for m in docs {
            let (_, hash, keys) = self.look(log, c, &m.doc, 0, None).ok()?;
            own.push(hash);
            for (n, (i, k)) in self.trees(0).zip(&keys).enumerate() {
                if i.def.unique {
                    own.extend(k.v.iter().map(|k| std::hash::BuildHasher::hash_one(&std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(), (n, k))));
                }
            }
            found.push((hash, keys));
            size += rec_size(m.doc.len() + m.extras.len() + 24);
        }
        own.sort_unstable();
        if own.windows(2).any(|w| w[0] == w[1]) {
            return None;
        }
        let mut g = log.group(size, 1).ok()?;
        for (n, (m, (hash, keys))) in docs.iter().zip(found).enumerate() {
            let rid = self.0.ids.next_rid(None).unwrap(); // there is room, see above
            let p = g.put(PUT, c.id, rid, &m.doc, 0, m.flags, &m.extras, n + 1 == docs.len());
            self.enter(log, rid, hash, keys, &m.doc, p);
        }
        Some(g.last)
    }
    /// Takes the oldest documents out of a capped collection until it is within its limits.
    pub fn evict(&mut self, log: &Log, c: &Coll) -> Res<()> {
        if let Some((size, max)) = c.capped {
            while self.ids.count > 1 && (self.bytes as i64 > size || max > 0 && self.ids.count as i64 > max) {
                let oldest = self.0.ids.oldest().unwrap();
                oplog::hidden(true);
                let r = self.remove(log, c, oldest);
                oplog::hidden(false);
                r?;
            }
        }
        Ok(())
    }
    /// The version of a document at `off` has been replaced. `keep`: a snapshot may still read it.
    fn unpatch(&mut self, log: &Log, rid: u32, off: u64, keep: bool) {
        if self.patched.is_empty() {
            return;
        }
        match self.0.patched.remove(&rid) {
            Some(p) if keep => log.dead(p),
            Some(p) => log.unpatch(off, p),
            None => {}
        }
    }
    /// Changes a few bytes of a document in place. `paths`: the fields that they belong to. False: that is not possible here, nothing
    /// was done, and the document has to be written whole.
    pub fn tweak(&mut self, log: &Log, c: &Coll, rid: u32, edits: &[Edit], paths: &[&[Box<[u8]>]]) -> Res<bool> {
        // whoever follows the log wants whole documents, and snapshots want the old one
        if log.replicated() || self.extra.is_some() || c.capped.is_some() {
            return Ok(false);
        }
        if !self.trees(rid).all(|i| i.def.apart(paths)) {
            let mut new = self.doc(log, rid).unwrap().to_vec();
            edits.iter().for_each(|(at, b)| new[*at as usize..][..b.len()].copy_from_slice(b));
            return self.replace_how(log, c, rid, &new, 0, edits, |k, r, d| log.put(k, c.id, r, d)).map(|_| true);
        }
        let off = self.ids.off(rid).unwrap();
        work::check()?;
        work::change()?;
        let Some(p) = log.patch(c.id, rid, off, self.patched.get(&rid).copied(), edits)? else { return Ok(false) };
        if let Some(old) = self.0.patched.insert(rid, p) {
            log.dead(old);
        }
        self.0.ids.changed(rid, off);
        self.0.ver += 1;
        Ok(true)
    }
    /// Swaps a document for its new version (same _id).
    pub fn replace(&mut self, log: &Log, c: &Coll, rid: u32, doc: &[u8]) -> Res<()> {
        self.claimed(rid, 0)?;
        if log.replicated() {
            oplog::describe(c, self.doc(log, rid), Some(doc), c.images());
        }
        self.replace_by(log, c, rid, doc, 0, |k, r, d| log.put(k, c.id, r, d))
    }
    pub fn replace_by(&mut self, log: &Log, c: &Coll, rid: u32, doc: &[u8], me: u64, put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<()> {
        self.replace_how(log, c, rid, doc, me, &[], put)
    }
    /// The same. If `edits` say all that is new in it, the log gets only those where that is possible.
    #[allow(clippy::too_many_arguments)]
    fn replace_how(&mut self, log: &Log, c: &Coll, rid: u32, doc: &[u8], me: u64, edits: &[Edit], mut put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<()> {
        let old_off = self.ids.off(rid).unwrap();
        let old = log.rec(old_off).data;
        let mut change = vec![];
        if doc.len() > 1 << 20 && !self.idx.is_empty() && me == 0 && chooses(log) {
            work::fits(doc.len() * 4)?;
        }
        let extra = std::mem::take(&mut self.0.extra);
        let r: Res<()> = self.trees(rid).enumerate().try_for_each(|(n, i)| {
            // untouched fields mean untouched keys
            if i.def.partial.is_none()
                && matches!(i.def.kind, Kind::Plain | Kind::Hashed)
                && i.def.key.iter().all(|(p, _)| {
                    let f = |d| get(d, &p.segs[0]).map(|e| (e.t, e.v));
                    f(old) == f(doc)
                })
                || i.def.untouched(old, doc)
            {
                return Ok(());
            }
            let (a, b) = (i.keys(old)?, i.keys(doc)?);
            if a.v == b.v {
                i.note(&b);
                return Ok(());
            }
            let fresh = || b.v.iter().filter(|k| a.v.binary_search(k).is_err());
            let claimed = |added| if i.def.unique && extra.is_some() { fresh().try_for_each(|k| Self::key_claimed(&extra, me, added, || unique_key(&i.def.name, k))) } else { Ok(()) };
            claimed(true)?;
            Self::check_unique(i, &b, rid, &c.ns, doc)?;
            claimed(false)?;
            change.push((n, a, b));
            Ok(())
        });
        self.0.extra = extra;
        r?;
        if me == 0 && work::crowded() && chooses(log) {
            let size = |k: &Keys| k.v.iter().map(|k| k.len() + 6).sum::<usize>();
            if change.iter().map(|(_, a, _)| size(a)).sum::<usize>() < change.iter().map(|(_, _, b)| size(b)).sum::<usize>() {
                c.room()?;
            }
        }
        if me == 0 && chooses(log) && change.iter().any(|(_, a, b)| b.v.len() > a.v.len()) {
            c.room_for(change.iter().map(|x| &x.2))?;
        }
        Self::storable(doc)?;
        work::change()?;
        let had = old.len();
        let patch = if edits.is_empty() { None } else { log.patch(c.id, rid, old_off, self.patched.get(&rid).copied(), edits)? };
        let p = if patch.is_some() { Place { off: old_off, ts: 0, keep: false } } else { put(PUT, rid, doc)? };
        self.0.busy = true;
        self.0.ids.changed(rid, p.off);
        let moves = !change.is_empty();
        let mut change = change.into_iter().peekable();
        let mut freed = vec![];
        for (n, i) in self.trees(rid).enumerate() {
            let Some((_, a, b)) = change.next_if(|x| x.0 == n) else { continue };
            i.note(&b);
            let full = |k: &Vec<u8>| [&k[..], &rid.to_be_bytes()].concat();
            for k in a.v.iter().filter(|k| b.v.binary_search(k).is_err()) {
                work::keyed(0, 1);
                i.cut_out(&full(k));
                if p.keep && i.def.unique {
                    freed.push(unique_key(&i.def.name, k));
                }
            }
            for k in b.v.iter().filter(|k| a.v.binary_search(k).is_err()) {
                work::keyed(1, 0);
                i.add(&full(k));
            }
        }
        self.0.busy = false;
        self.0.bytes = self.bytes + doc.len() as u64 - had as u64;
        self.0.ver += 1;
        if let Some(at) = patch {
            if let Some(was) = self.0.patched.insert(rid, at) {
                log.dead(was);
            }
            return Ok(());
        }
        log.dead(old_off);
        self.unpatch(log, rid, old_off, p.keep);
        if p.keep {
            self.remember(log, |x| {
                x.replaced(rid, p.ts, old_off, moves);
                freed.into_iter().for_each(|k| x.freed(k, p.ts));
            });
        }
        Ok(())
    }
    pub fn remove(&mut self, log: &Log, c: &Coll, rid: u32) -> Res<()> {
        self.claimed(rid, 0)?;
        if !log.replicated() {
            return self.remove_by(log, rid, &[], |k, r, d| log.put(k, c.id, r, d));
        }
        let old = self.doc(log, rid).unwrap();
        oplog::describe(c, Some(old), None, c.images());
        self.remove_by(log, rid, &only_id(&get(old, b"_id").unwrap()), |k, r, d| log.put(k, c.id, r, d))
    }
    /// `what` goes into the log: {_id: ...} where others need to know, or nothing.
    pub fn remove_by(&mut self, log: &Log, rid: u32, what: &[u8], mut put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<()> {
        let keys = self.keys_of(log, rid)?;
        work::check()?;
        work::change()?;
        let p = put(DEL, rid, what)?;
        self.leave(log, rid, keys, p);
        Ok(())
    }
    /// Removes several documents at the same moment, in this order. WAIT: a transaction is in the way, and nothing was done.
    pub fn remove_together(&mut self, log: &Log, c: &Coll, rids: &[u32]) -> Res<()> {
        let mut all = Vec::with_capacity(rids.len());
        let mut size = 0;
        for &rid in rids {
            self.claimed(rid, 0)?;
            let old = self.doc(log, rid).unwrap();
            let what = only_id(&get(old, b"_id").unwrap());
            oplog::describe(c, Some(old), None, false);
            let (flags, extras) = oplog::noted(DEL, |f, e| (f, e.to_vec()));
            size += rec_size(what.len() + extras.len() + 24);
            all.push((rid, what, flags, extras, self.keys_of(log, rid)?));
        }
        work::check()?;
        work::change()?;
        let mut g = log.group(size, 1)?;
        let n = all.len();
        for (i, (rid, what, flags, extras, keys)) in all.into_iter().enumerate() {
            let p = g.put(DEL, c.id, rid, &what, 0, flags, &extras, i + 1 == n);
            self.leave(log, rid, keys, p);
        }
        oplog::wrote(g.last, 0);
        Ok(())
    }
    pub(super) fn keys_of(&mut self, log: &Log, rid: u32) -> Res<Vec<Keys>> {
        let old = self.doc(log, rid).unwrap();
        self.trees(rid).map(|i| i.keys(old)).collect()
    }
    /// Takes a document out of the collection, now that the log says so.
    pub(super) fn leave(&mut self, log: &Log, rid: u32, keys: Vec<Keys>, p: Place) {
        let off = self.ids.off(rid).unwrap();
        let old = log.rec(off).data;
        self.0.busy = true;
        let mut freed = vec![];
        work::keyed(0, 1); // of _id
        for (i, k) in self.trees(rid).zip(keys) {
            work::keyed(0, k.v.len());
            for mut k in k.v {
                if p.keep && i.def.unique {
                    freed.push(unique_key(&i.def.name, &k));
                }
                k.extend_from_slice(&rid.to_be_bytes());
                i.cut_out(&k);
            }
        }
        self.0.bytes -= old.len() as u64;
        let id = get(old, b"_id").unwrap_or(El::MISSING);
        let hash = self.by_rule(|| id.hash());
        self.0.ids.remove(rid, hash, p.ts);
        let id_key = if p.keep { self.by_rule(|| id_key_of(&id)) } else { vec![] };
        self.0.busy = false;
        if self.ids.count == 0 {
            // an empty index can forget what it once held
            for i in self.trees(0).filter(|i| i.late.is_none()) {
                let def = std::mem::replace(&mut i.def, id_def());
                let (uses, since, upto, born, from) = (i.uses.load(Relaxed), i.since, i.upto, i.born, i.from);
                *i = Index { uses: AtomicU64::new(uses), since, upto, born, from, ..Index::new(def) };
            }
        }
        self.0.ver += 1;
        log.dead(off);
        self.unpatch(log, rid, off, p.keep);
        if p.keep {
            self.remember(log, |x| {
                x.replaced(rid, p.ts, off, true);
                x.removed(hash, rid, p.ts);
                freed.into_iter().chain([id_key]).for_each(|k| x.freed(k, p.ts));
            });
        }
    }
}
