//! Small changes to large documents that come in while a new member copies everything.
use crate::base::err::*;
use crate::storage::log::{DEL, LEAST, Log, PATCH, PUT, Patched, Rec, Tells, splice};
use std::collections::HashMap;

/// Bytes of documents that are kept at hand during a first copy because small changes to them come in.
const HOT: usize = 64 << 20;
/// What the log calls a document: its collection and its record id.
type Name = (u32, u32);

/// The large documents of a first copy, for records that tell only what is new in one: what they belong to has to be known then.
#[derive(Default)]
pub(super) struct Copied {
    /// Where each is, and its latest patch.
    at: HashMap<Name, (u64, Option<u64>)>,
    /// Documents that came with all changes up to an optime which the log has not reached yet.
    early: HashMap<Name, u64>,
    /// Those with patches as they are now, some of them, and how large these are.
    now: HashMap<Name, Vec<u8>>,
    size: usize,
    /// How large all documents with patches are.
    patched: u64,
}
impl Copied {
    /// The log is here up to this optime.
    pub(super) fn reached(&mut self, ts: u64) {
        self.early.retain(|_, t| *t > ts);
    }
    /// There is a new version of a document. `asof`: the other member had it at that time, and it may be ahead of the log here.
    pub(super) fn document(&mut self, log: &Log, r: &Rec, off: u64, asof: Option<u64>) {
        self.gone(log, r);
        if r.data.len() >= LEAST {
            self.at.insert((r.coll, r.rid), (off, None));
            asof.map(|ts| self.early.insert((r.coll, r.rid), ts));
        }
    }
    fn gone(&mut self, log: &Log, r: &Rec) {
        let key = (r.coll, r.rid);
        if let Some((off, Some(_))) = self.at.remove(&key) {
            self.patched -= log.rec(off).data.len() as u64;
        }
        self.early.remove(&key);
        self.size -= self.now.remove(&key).map_or(0, |d| d.len());
    }
    /// Writes down a group of records.
    pub(super) fn records(&mut self, log: &Log, g: &[Rec]) -> Res<()> {
        g.iter().try_for_each(Rec::sound)?;
        if let [r] = g
            && r.kind == PATCH
        {
            return self.small(log, r);
        }
        if g.iter().any(|r| r.kind == PATCH) {
            return err(INTERNAL_ERROR, "a record is not known to this version");
        }
        for (r, p) in g.iter().zip(log.copy_all(g)?) {
            match r.kind {
                PUT => self.document(log, r, p.off, None),
                DEL => self.gone(log, r),
                _ => {}
            }
        }
        Ok(())
    }
    fn small(&mut self, log: &Log, r: &Rec) -> Res<()> {
        let key = (r.coll, r.rid);
        // what has not been copied yet will come with this change, and what has been may have it
        let there = self.at.get(&key).copied().filter(|_| self.early.get(&key).is_none_or(|ts| *ts < r.stamp().unwrap().ts));
        let Some((off, was)) = there else { return log.copy_patch(r, &[]).map(|_| ()) };
        if self.size > HOT {
            (self.now, self.size) = Default::default();
        }
        let mut doc = match self.now.remove(&key) {
            Some(d) => {
                self.size -= d.len();
                d
            }
            None => log.version(off, was.unwrap_or(0)).into_owned(),
        };
        let Some(steps) = splice::Steps::read(r.data).filter(|s| s.fit(&doc)) else { return err(INTERNAL_ERROR, "a change does not fit the document that has been copied") };
        let base = log.rec(off).data.len() as u64;
        // (all of these will be in memory when the copy is opened)
        let room = was.is_some() || log.has_room((self.patched + base) as usize * 2);
        let small = if room { log.patch(r.coll, r.rid, off, was, &doc, true, &steps.edits, Tells::Copy(r))? } else { None };
        splice::apply(&mut doc, &steps.edits);
        if let Some(Patched::Elsewhere(p) | Patched::Here(p)) = small {
            self.at.insert(key, (off, Some(p.off)));
            self.patched += if was.is_none() { base } else { 0 };
        } else {
            let p = log.copy(&Rec { kind: PUT, data: &doc, ..*r })?;
            self.document(log, &Rec { kind: PUT, data: &doc, ..*r }, p.off, None);
        }
        self.size += doc.len();
        self.now.insert(key, doc);
        Ok(())
    }
}
