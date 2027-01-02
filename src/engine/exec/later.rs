//! Documents that are tested or used when the collection is no longer locked: one expression can go on for days, and whoever writes does not
//! wait for it.
use crate::base::err::*;
use crate::base::work::{self, Mem};
use crate::engine::exec::cursor::Cursor;
use crate::engine::exec::document::key_met;
use crate::engine::exec::find::matches;
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::language::meta;
use crate::language::query::M;
use crate::storage::store::{Coll, Db};
use std::collections::VecDeque;

/// So many documents are copied each time the collection is locked, or so many bytes of them.
const MOST: usize = 256;
const BYTES: usize = 256 << 10;

/// What a cursor does without the lock.
pub struct Later {
    /// The conditions that can take long.
    slow: M,
    /// The whole filter.
    filter: M,
    /// It gives index keys, see Query::keys.
    keys: bool,
    /// What is passed over, and how many are still wanted. -1: all.
    skip: i64,
    left: i64,
    /// Those that were copied and not looked at yet: the record, the document and what `$meta` knows of it.
    held: VecDeque<(u32, Vec<u8>, Vec<u8>)>,
    mem: Mem,
    /// There are no more to copy.
    dry: bool,
}
impl Later {
    /// Takes out of a query what can take long for a single document. None: there is no such thing. What is left of the query gives whole
    /// documents, and all of them, as they are counted once they are known to match.
    /// A filter that is long only because the collection has large documents stays with the query, for the indexes that it leads to: then
    /// `all` is set, and nothing is to be tested under the lock.
    pub(super) fn of(q: &mut Query, c: &Coll, all: &mut bool) -> Res<Option<Box<Later>>> {
        let filter = q.filter.clone();
        let slow = if filter.is_slow() {
            q.filter.take_slow()
        } else {
            *all = filter.is_long(c.look()?.largest) && filter.near().is_none() && !filter.has_text();
            all.then(|| filter.clone())
        };
        let Some(slow) = slow else { return Ok(None) };
        let (limit, skip) = (std::mem::take(&mut q.limit), std::mem::take(&mut q.skip));
        q.fields = None;
        Ok(Some(Box::new(Later { slow, filter, keys: std::mem::take(&mut q.keys), skip, left: if limit > 0 { limit } else { -1 }, held: VecDeque::new(), mem: Mem::default(), dry: false })))
    }
    /// For whoever takes long with the documents that it is given.
    fn using(q: &Query) -> Box<Later> {
        Box::new(Later { slow: M::True, filter: q.filter.clone(), keys: false, skip: 0, left: -1, held: VecDeque::new(), mem: Mem::default(), dry: false })
    }
    /// Cursor::each(), with nothing locked while a document is tested or used.
    fn each(&mut self, cu: &mut Cursor, db: &Db, run: &mut Run, f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<()> {
        let mut go = true;
        while go {
            if self.left == 0 || self.held.is_empty() && self.dry {
                self.held.clear();
                cu.done = !cu.follows(); // that cursor stays, though it gives nothing more
                break;
            }
            if self.held.is_empty() {
                self.copy(cu, db, run)?;
                if self.held.is_empty() && !self.dry {
                    break; // it waits for more
                }
                continue;
            }
            while go
                && self.left != 0
                && let Some((rid, doc, what)) = self.held.pop_front()
            {
                work::spend(1)?;
                go = meta::with(what, || self.give(cu, rid, &doc, f))?;
            }
            cu.done = !cu.follows() && (self.left == 0 || self.held.is_empty() && self.dry);
            go &= !cu.done;
        }
        if self.held.is_empty() {
            self.mem.set(0)?;
        }
        Ok(())
    }
    /// Copies the next documents, under the lock.
    fn copy(&mut self, cu: &mut Cursor, db: &Db, run: &mut Run) -> Res<()> {
        run.tick(0)?;
        let (held, mut size) = (&mut self.held, 0);
        cu.each_locked(db, run, &mut |rid, doc| {
            size += doc.len();
            held.push_back((rid, doc.to_vec(), meta::now()));
            Ok(held.len() < MOST && size < BYTES)
        })?;
        self.dry = std::mem::take(&mut cu.done);
        self.mem.set(size)
    }
    /// Tests a document, and passes it on if it is one of those that are asked for.
    fn give(&mut self, cu: &Cursor, rid: u32, doc: &[u8], f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<bool> {
        if !matches!(self.slow, M::True) && !matches(&self.slow, doc)? {
            return Ok(true);
        }
        if self.skip > 0 {
            self.skip -= 1;
            return Ok(true);
        }
        if self.left > 0 {
            self.left -= 1;
        }
        if !self.keys {
            return f(rid, doc);
        }
        let key = key_met(&*cu.c.look()?, &cu.q, &cu.scan.access, doc);
        f(rid, &key)
    }
}
impl Cursor {
    /// Gives matching documents to f until it says stop or the query ends (then `done` is set).
    pub fn each(&mut self, db: &Db, run: &mut Run, f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<()> {
        let Some(mut l) = self.later.take() else { return self.each_locked(db, run, f) };
        let _as_begun = self.as_begun();
        let r = l.each(self, db, run, f);
        self.later = Some(l);
        r
    }
    /// What gets the documents takes long with each, so they are to be copied for it.
    pub fn used_slowly(&mut self) {
        let Cursor { later, q, .. } = self;
        later.get_or_insert_with(|| Later::using(q));
    }
    /// Is something done with the documents that it finds when nothing is locked any more? Then what it reads by is not all of its filter.
    pub fn is_late(&self) -> bool {
        self.later.is_some()
    }
    /// The filter that was asked for.
    pub fn filter(&self) -> &M {
        self.later.as_ref().map_or(&self.q.filter, |l| &l.filter)
    }
}
