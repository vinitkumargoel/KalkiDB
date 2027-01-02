//! The documents of a collection and the indexes made from them, and how they are read. write.rs changes them.
use super::ident::{dup, id_def, id_key};
use crate::base::err::*;
use crate::base::fail;
use crate::base::lock::{Mutex, Writing};
use crate::base::work;
use crate::storage::ids::Ids;
use crate::storage::index::{Def, Index};
use crate::storage::log::{Log, PUT};
use crate::storage::mvcc::Extra;
use crate::storage::spec::Kind;
use crate::types::bson::*;
use crate::types::collation::Rule;
use crate::types::collation;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::Ordering::*;

/// The documents of a collection and what is made from them. Everybody may read the parts, but only storage changes them, as
/// records, indexes and the log have to change together: the others have insert(), replace() and remove().
#[derive(Default)]
pub struct Data(pub(in crate::storage) Parts);
impl std::ops::Deref for Data {
    type Target = Parts;
    #[inline]
    fn deref(&self) -> &Parts {
        &self.0
    }
}
#[derive(Default)]
pub struct Parts {
    pub ids: Ids,
    /// Records with small changes since they were last written whole, and where the log has these. See log/patch.rs.
    pub(in crate::storage) patched: HashMap<u32, u64>,
    /// Those of them that have changed their size, or that may not change in the log: the documents as they are now.
    pub(super) grown: HashMap<u32, Vec<u8>>,
    pub idx: Vec<Index>,
    /// Size of all documents.
    pub bytes: u64,
    /// Ordered _id index, built the first time a query wants _id order or a range of _ids.
    pub by_id: Option<Box<Index>>,
    /// How _ids compare.
    pub rule: Rule,
    /// Several documents may have the same _id: those of a time series.
    pub loose: bool,
    /// Documents are read in the order of their _ids.
    pub clustered: Option<String>,
    /// Counts changes, so work done under a read lock can tell whether it is stale.
    pub ver: u64,
    /// Counts documents that the cleaner has moved.
    pub(super) moved: u64,
    /// What is saved on disk of the indexes.
    pub(in crate::storage) kept: Mutex<crate::storage::saved::Kept>,
    /// What open snapshots and transactions need to know. None on a server that has none.
    pub(in crate::storage) extra: Option<Box<Extra>>,
    /// What documents were like that sorts still have to give.
    pub(in crate::storage) earlier: std::sync::Arc<crate::storage::earlier::Earlier>,
    /// Values of fields that queries go through again and again.
    pub cols: crate::storage::cols::Columns,
    /// What searches for near vectors look at first.
    pub vectors: crate::storage::vectors::Vectors,
    /// Set while records and indexes disagree.
    pub(super) busy: bool,
}
/// The data of a collection, for changing it.
pub struct Changing<'a> {
    pub(super) lock: Writing<'a, Data>,
}
impl std::ops::Deref for Changing<'_> {
    type Target = Data;
    #[inline]
    fn deref(&self) -> &Data {
        &self.lock
    }
}
impl std::ops::DerefMut for Changing<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Data {
        &mut self.lock
    }
}
impl Drop for Changing<'_> {
    #[inline]
    fn drop(&mut self) {
        // The log on disk is sound, so a restart puts right what is in memory.
        if self.lock.busy && std::thread::panicking() {
            fail::mark(format_args!("a change to a collection failed halfway; stopping, a restart recovers"));
        }
    }
}
/// A new document on its way into the log, with what its record says besides.
pub struct Made<'a> {
    pub doc: Cow<'a, [u8]>,
    pub flags: u32,
    pub extras: Vec<u8>,
}
impl Data {
    /// How many documents have been written, removed or moved.
    pub fn changes(&self) -> u64 {
        self.ver.wrapping_add(self.moved)
    }
    /// The indexes that hold (or should hold) this record.
    pub(super) fn trees(&mut self, rid: u32) -> impl Iterator<Item = &mut Index> {
        self.0.idx.iter_mut().chain(self.0.by_id.iter_mut().map(|b| &mut **b)).filter(move |i| rid < i.upto)
    }
    /// All that may still lie in files.
    pub(super) fn tables(&self) -> impl Iterator<Item = &dyn crate::storage::lazy::Fetch> {
        self.ids.tables().into_iter().chain(self.idx.iter().chain(self.by_id.as_deref()).map(|i| i.tree.table()))
    }
    /// The index of this name, _id_ too, whether it is finished or not.
    pub fn index(&self, name: &str) -> Option<&Index> {
        self.idx.iter().chain(self.by_id.as_deref()).find(|i| i.def.name == name)
    }
    /// Indexes queries may use.
    pub fn ready(&self) -> impl Iterator<Item = &Index> {
        self.idx.iter().filter(|i| i.done())
    }
    /// Does a hint name an index that surely has every document? False also where that takes more than a look: for what is not an
    /// index, for several with the same keys, and for the kinds that may leave documents out. Notes that the index was used.
    pub fn hint_holds_all(&self, h: &El) -> bool {
        if self.loose || self.clustered.is_some() {
            return false;
        }
        let name = h.as_str();
        if name == Some("_id_") || h.t == DOC && h.same(&El { t: DOC, key: b"", v: &id_key() }) {
            return true;
        }
        let mut all = self.ready().filter(|i| !i.def.hidden && (name == Some(&i.def.name) || h.t == DOC && h.same(&El { t: DOC, key: b"", v: &i.def.key_doc })));
        let (Some(i), None) = (all.next(), all.next()) else { return false };
        let full = matches!(i.def.kind, Kind::Plain) && !i.def.sparse && i.def.partial.is_none();
        if full {
            i.uses.fetch_add(1, Relaxed);
        }
        full
    }
    /// After a start: brings the documents up to their latest small changes. Returns how much longer that makes them. None: one belongs
    /// to another document, or there is too little memory. `whole`: then they are written whole instead, for the collection with this number.
    pub(super) fn patch_again(&mut self, log: &Log, whole: Option<u32>) -> io::Result<Option<i64>> {
        let mut more = 0;
        for (rid, p) in self.patched.iter().map(|x| (*x.0, *x.1)).collect::<Vec<_>>() {
            let Some(off) = self.ids.off(rid) else { return Ok(None) };
            let Some(new) = log.patch_again(off, p)? else { return Ok(None) };
            let Some(doc) = new else { continue };
            more += doc.len() as i64 - log.rec(off).data.len() as i64;
            // there may be less memory than on the machine that wrote it
            if !log.has_room(doc.len()) {
                let Some(id) = whole else { return Ok(None) };
                if let Ok(to) = log.keep(PUT, id, rid, &doc) {
                    self.0.ids.moved(rid, to);
                    self.0.patched.remove(&rid);
                    log.dead(off);
                    log.dead(p);
                    continue;
                }
            }
            log.holds_more(doc.capacity() as i64);
            self.0.grown.insert(rid, doc);
        }
        Ok(Some(more))
    }
    /// Where the newest version of a record was written. Another version is at another place.
    pub fn version(&self, rid: u32) -> Option<u64> {
        if self.patched.is_empty() { self.ids.off(rid) } else { self.patched.get(&rid).copied().or_else(|| self.ids.off(rid)) }
    }
    pub fn doc<'a>(&self, log: &'a Log, rid: u32) -> Option<&'a [u8]> {
        self.ids.off(rid).map(|o| self.at(log, rid, o))
    }
    /// The same for whoever knows already where it was written.
    #[inline]
    pub fn at<'a>(&self, log: &'a Log, rid: u32, off: u64) -> &'a [u8] {
        if self.grown.is_empty() {
            return log.data(off);
        }
        match self.grown.get(&rid) {
            // SAFETY: as in Log::rec(), whoever reads a document holds the lock of its collection, and is done with it when it changes it.
            Some(d) => {
                // what it was made of may turn out to be damaged
                if log.is_hurt(off) {
                    crate::base::work::met_hurt(off);
                }
                unsafe { std::slice::from_raw_parts(d.as_ptr(), d.len()) }
            }
            None => log.data(off),
        }
    }
    /// The usual size of a document here.
    pub fn usual(&self) -> usize {
        self.bytes as usize / self.ids.count.max(1) + 64
    }
    /// Is the first of these records not in memory? Then `want` gets all of them that are not.
    pub fn lacks(&self, log: &Log, rids: impl Iterator<Item = u32>, want: &mut crate::storage::log::Want) -> bool {
        if !log.is_cold() {
            return false;
        }
        let mut all = rids.filter_map(|r| self.ids.off(r));
        let size = || self.usual();
        if !all.next().is_some_and(|off| log.lacks(off, size(), want)) {
            return false;
        }
        all.for_each(|off| _ = log.lacks(off, size(), want));
        true
    }
    /// The same for what find_id() will look at.
    pub fn lacks_id(&self, log: &Log, id: &El, want: &mut crate::storage::log::Want) -> bool {
        if !log.is_cold() {
            return false;
        }
        let mut lacks = false;
        self.by_rule(|| self.ids.among(id, id.hash(), |_, off| lacks |= log.lacks(off, self.usual(), want)));
        lacks
    }
    /// Compares _ids the way this collection does.
    pub fn by_rule<T>(&self, f: impl FnOnce() -> T) -> T {
        if collation::same(self.rule, collation::current()) { f() } else { collation::under(self.rule, f) }
    }
    pub(super) fn id_def(&self) -> Def {
        Def { unique: !self.loose, rule: self.rule, ..id_def() }
    }
    /// The document with this _id.
    pub fn find_id(&self, log: &Log, id: &El) -> Option<u32> {
        self.by_rule(|| self.ids.find(log, id, id.hash()))
    }
    /// Is there a document of these very bytes? Several may have its _id.
    pub fn holds(&self, log: &Log, doc: &[u8]) -> bool {
        let mut is_there = false;
        if let Some(id) = get(doc, b"_id") {
            self.by_rule(|| self.ids.among(&id, id.hash(), |rid, off| is_there = is_there || self.at(log, rid, off) == doc));
        }
        is_there
    }
    /// The documents of these very bytes.
    pub fn copies(&self, log: &Log, doc: &[u8]) -> Vec<u32> {
        let mut all = vec![];
        if let Some(id) = get(doc, b"_id") {
            self.by_rule(|| self.ids.among(&id, id.hash(), |rid, off| if self.at(log, rid, off) == doc { all.push(rid) }));
        }
        all
    }
    /// Does its _id lead to this document? It may lead to others too.
    pub fn leads_to(&self, id: &El, rid: u32) -> bool {
        let mut is_there = false;
        self.by_rule(|| self.ids.among(id, id.hash(), |r, _| is_there |= r == rid));
        is_there
    }
    /// Drops the indexes that cannot take this document. Another member wrote it after it had dropped them, and only the record
    /// that says so is still to come.
    pub fn yield_to(&mut self, rid: u32, doc: &[u8]) {
        self.0.idx.retain(|i| i.keys(doc).is_ok_and(|k| Self::check_unique(i, &k.v, rid, "", EMPTY).is_ok()));
    }
    /// Refuses keys another document already has in a unique index.
    pub(super) fn check_unique<'k>(i: &Index, keys: impl IntoIterator<Item = &'k Vec<u8>>, me: u32, ns: &str, doc: &[u8]) -> Res<()> {
        // (while its tree is made nobody can tell: that is looked at in the end)
        if !i.def.refuses_equals() || i.late.is_some() {
            return Ok(());
        }
        let mut b = Vec::new();
        for key in keys {
            let mut p = i.tree.seek(key);
            while i.tree.read(p, &mut b) && b.starts_with(key) {
                if b[b.len() - 4..] != me.to_be_bytes() {
                    return Err(dup(ns, &i.def, doc, key));
                }
                p = i.tree.next(p);
            }
        }
        Ok(())
    }
    /// Can any collection store this document?
    pub fn acceptable(doc: &[u8]) -> Res<()> {
        if doc.len() > MAX_DOC + 16384 {
            return err(BSON_OBJECT_TOO_LARGE, format!("BSONObj size: {} is invalid. Size must be between 0 and 16793600(16MB)", doc.len()));
        }
        if too_deep(doc) {
            return err(OVERFLOW, format!("cannot insert document :: caused by :: object exceeds {MAX_DEPTH} levels of nesting"));
        }
        Ok(())
    }
    /// The last look at a document before it is stored.
    pub fn storable(doc: &[u8]) -> Res<()> {
        Self::acceptable(doc)?;
        work::check() // a filter that gave up may have led here
    }
    /// Refuses an _id too long for the records of a clustered collection.
    pub fn fits(&self, id: &El) -> Res<()> {
        // a record's id is the type, the value and what ends it
        let size = match id.t {
            STR => id.v.len() - 3,
            BIN => id.v.len() + 2,
            _ => id.v.len(),
        };
        if self.clustered.is_some() && size > 8 << 20 {
            return err(5894900, format!("Size of RecordId ({size}) is above limit of 8388608 bytes"));
        }
        Ok(())
    }
    /// The error for an _id that is taken.
    pub fn taken(&self, ns: &str, doc: &[u8]) -> Err {
        let mut e = dup(ns, &self.id_def(), doc, b"");
        if self.clustered.is_some() {
            e.msg = e.msg.replacen(" index: _id_", "", 1) + " found value: {}";
            e.extra.doc("foundValue", EMPTY);
        }
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_by_name() {
        let mut d = Data::default();
        assert!(d.index("_id_").is_none());
        let def = Def { name: "a_1".into(), ..d.id_def() };
        d.0.idx.push(Index { upto: 0, ..Index::new(def) });
        d.0.by_id = Some(Box::new(Index::new(d.id_def())));
        assert!(d.index("a_1").is_some_and(|i| !i.done()));
        assert_eq!(d.index("_id_").unwrap().def.name, "_id_");
        assert!(d.index("b_1").is_none());
    }
}
