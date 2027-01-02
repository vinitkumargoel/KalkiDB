//! What a transaction claimed and wrote: finding its collections, and making its changes real at commit.
use super::{LOCK_WAIT, SessionPart, TXN};
use crate::base::err::*;
use crate::base::{fail, work};
use crate::storage::index::Index;
use crate::storage::log::{Log, NOTE, rec_size};
use crate::storage::mvcc::{Change, Changes, Op};
use crate::storage::oplog;
use crate::storage::store::{Catalog, Changing, Coll, Data, Db};
use crate::types::bson::{El, get};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// As good as forever, for a wait.
const LIFE: Duration = Duration::from_secs(3600);
/// Size at which a transaction's oplog entry ends and another begins.
const ENTRY: usize = 15 << 20;

/// An index that is being built has not been asked about the new documents yet. One that would refuse any of them goes, and its build fails.
fn stop_builds(log: &Log, c: &Coll, d: &mut Data, ops: &[Op]) {
    let bad: Vec<u64> = d.idx.iter().filter(|i| !i.done() && !takes(log, c, d, i, ops).unwrap_or(false)).map(|i| i.born).collect();
    d.0.idx.retain(|i| !bad.contains(&i.born));
}
/// Goes through the changes of one collection as commit will, and refuses them if an index would not take one of them. The statements have
/// looked at all that before, and their claims keep others away from it. But a commit that fails half way through ends the server, so
/// nothing that they may have missed, such as an index that came in the meantime, must get that far.
fn rehearse(log: &Log, c: &Coll, d: &Data, ops: &[Op], ts: u64) -> Res<()> {
    let refuse = || err(WRITE_CONFLICT, format!("Caused by :: an index of {} does not take what the transaction has written :: Please retry your operation or multi-document transaction.", c.ns));
    // what was damaged since the statement: the commit could not go on once it meets that
    let mut changed = HashSet::new();
    for op in ops.iter().filter(|op| op.coll == c.id) {
        if let Change::Insert(doc) = &op.kind {
            d.is_free(log, &get(doc, b"_id").unwrap_or(El::MISSING), |r| changed.contains(&r))?;
        }
        changed.insert(op.rid);
    }
    for i in d.idx.iter().filter(|i| i.done() && (i.def.refuses_equals() || i.made >= ts)) {
        if !takes(log, c, d, i, ops)? {
            return refuse();
        }
    }
    Ok(())
}
/// Would this index take these changes, one after the other?
fn takes(log: &Log, c: &Coll, d: &Data, i: &Index, ops: &[Op]) -> Res<bool> {
    // what the transaction has made of documents so far, and who has a key then
    let mut docs: HashMap<u32, Option<&[u8]>> = HashMap::new();
    let mut has: HashMap<Vec<u8>, Option<u32>> = HashMap::new();
    for op in ops.iter().filter(|op| op.coll == c.id) {
        let was = docs.get(&op.rid).copied().unwrap_or_else(|| d.doc(log, op.rid));
        let now = if let Change::Insert(doc) | Change::Replace(doc) = &op.kind { Some(&doc[..]) } else { None };
        docs.insert(op.rid, now);
        // (one that is not finished may have yet to meet a document that it can't hold)
        let was = match was.map(|d| i.keys(d)).transpose() {
            Err(_) if !i.done() => None,
            was => was?,
        };
        let was = was.unwrap_or_default();
        let Ok(now) = now.map(|d| i.keys(d)).transpose() else { return Ok(false) };
        if !i.def.refuses_equals() {
            continue;
        }
        let now = now.unwrap_or_default();
        for k in now.v.iter().filter(|k| !was.v.contains(k)) {
            let taken = has.get(k).map_or_else(|| i.holders(k).iter().any(|r| *r != op.rid), |r| r.is_some_and(|r| r != op.rid));
            if taken {
                return Ok(false);
            }
            has.insert(k.clone(), Some(op.rid));
        }
        for k in was.v.into_iter().filter(|k| !now.v.contains(k)) {
            // (while the index may still hold equal ones from before, another may have it too)
            let still = |r: &u32| docs.get(r).is_none_or(|d| d.is_some_and(|d| i.keys(d).is_ok_and(|x| x.v.contains(&k))));
            let left = i.holders(&k).into_iter().find(|r| *r != op.rid && still(r));
            has.insert(k, left);
        }
    }
    Ok(true)
}
/// Puts the collections a transaction has made into the catalog. Returns what the log has to say of that.
fn announce(db: &Db, cat: &mut Catalog, made: &[Arc<Coll>], begun: &HashMap<u32, (usize, usize)>) -> Res<Vec<u8>> {
    if let Some(m) = made.iter().find(|m| cat.colls.contains_key(&m.ns)) {
        return err(WRITE_CONFLICT, format!("Caused by :: Collection namespace '{}' is already in use. :: Please retry your operation or multi-document transaction.", m.ns));
    }
    for m in made {
        cat.colls.insert(m.ns.clone(), m.clone());
        oplog::after_writes(begun.get(&m.id).map_or(0, |x| x.0));
        oplog::created(m);
        m.read_defs().iter().for_each(|d| oplog::indexed(m, d));
    }
    oplog::after_writes(0);
    Ok(db.note(cat).unwrap_or_default())
}
/// The size of all records of a transaction, how many entries of the oplog they make, and in which of those each change is. `note`:
/// the size of what comes before them.
fn sizes(ops: &[Op], note: usize, who: &SessionPart) -> (u64, u32, Vec<u32>) {
    let (mut size, mut entries, mut fill) = (rec_size(note + who.len() + 24), 1u32, note);
    let mut entry = vec![];
    for op in ops.iter() {
        let n = match &op.kind {
            Change::Insert(d) | Change::Replace(d) => d.len(),
            Change::Remove(d) => d.len(),
        } + op.extras.len();
        size += rec_size(n + 24);
        if fill > 0 && fill + n + 200 > ENTRY {
            (entries, fill) = (entries + 1, 0);
        }
        fill += n + 200;
        entry.push(entries - 1);
    }
    (size, entries, entry)
}
impl Changes {
    /// Finds a collection for the transaction, which keeps it from being dropped until the end.
    pub fn coll(&self, db: &Db, ns: &str, ts: u64) -> Res<Option<Arc<Coll>>> {
        if let Some(c) = self.made.lock().unwrap().get(ns) {
            return Ok(Some(c.clone()));
        }
        let mut patience = None;
        loop {
            let Some(c) = db.coll_at(ns, ts)? else { return Ok(None) };
            if c.is_dropped() {
                return Ok(Some(c)); // as it was
            }
            if self.used.lock().unwrap().contains_key(&c.id) {
                return Ok(Some(c));
            }
            let _still = c.look()?;
            if c.is_dropped() {
                continue;
            }
            if c.wanted.load(Acquire) > 0 {
                // a drop or rename waits for the transactions that are here already, and new ones would keep it waiting
                let most = LOCK_WAIT.load(Relaxed);
                let until = *patience.get_or_insert_with(|| Instant::now() + if most < 0 { LIFE } else { Duration::from_millis(most as u64) });
                if Instant::now() >= until {
                    return err(LOCK_TIMEOUT, format!("Unable to acquire IX lock on '{{Collection : {ns}}}' within {most}ms."));
                }
                drop(_still);
                db.wait()?;
                continue;
            }
            c.pin();
            self.used.lock().unwrap().insert(c.id, c.clone());
            return Ok(Some(c.clone()));
        }
    }
    /// Makes a collection that only this transaction sees until it commits.
    pub fn make(&self, db: &Db, ns: &str, options: crate::storage::options::Options) -> Res<Arc<Coll>> {
        let c = db.alloc_private(ns, options)?;
        self.made.lock().unwrap().insert(ns.into(), c.clone());
        let mut b = self.begun.lock().unwrap();
        let n = b.len();
        b.insert(c.id, (self.ops.lock().unwrap().len(), n));
        Ok(c)
    }
    /// The collections it has changed.
    pub fn changed(&self) -> Vec<Arc<Coll>> {
        let over = self.over.lock().unwrap();
        self.used.lock().unwrap().values().filter(|c| over.contains_key(&c.id)).cloned().collect()
    }
    /// Lets go of everything the transaction has claimed.
    pub fn settle(&self, db: &Db) {
        let used = std::mem::take(&mut *self.used.lock().unwrap());
        let over = std::mem::take(&mut *self.over.lock().unwrap());
        for (id, c) in &used {
            if over.contains_key(id) {
                self.unclaim(&mut c.write(), db);
            }
        }
        self.free(db, &used);
    }
    fn unclaim(&self, d: &mut Changing, db: &Db) {
        if let Some(x) = &mut d.0.extra {
            x.claims.retain(|_, t| *t != self.id);
            x.keys.retain(|_, t| t.0 != self.id);
            d.trim(&db.log);
        }
    }
    fn free(&self, db: &Db, used: &HashMap<u32, Arc<Coll>>) {
        used.values().for_each(|c| _ = c.unpin());
        self.ops.lock().unwrap().clear();
        *self.held.lock().unwrap() = Default::default();
        db.one_ended();
    }
    /// Makes the changes real, all at one optime. Nothing has changed when it fails.
    /// `at`: the time all shards agreed on. This transaction has promised that nothing here would be in the way.
    pub fn commit(&self, db: &Db, ts: u64, who: &SessionPart, at: Option<u64>) -> Res<u64> {
        let mut made: Vec<Arc<Coll>> = self.made.lock().unwrap().values().cloned().collect();
        let begun = self.begun.lock().unwrap().clone();
        made.sort_by_key(|m| begun.get(&m.id).copied());
        if self.ops.lock().unwrap().is_empty() && made.is_empty() {
            self.settle(db);
            return Ok(0);
        }
        if !made.is_empty() && work::movable() {
            return err(OFFLOAD, ""); // this waits for the disk
        }
        let used = self.used.lock().unwrap().clone();
        let over = self.over.lock().unwrap().clone();
        let mut colls: Vec<&Arc<Coll>> = used.values().chain(&made).filter(|c| over.contains_key(&c.id)).collect();
        colls.sort_by_key(|c| c.id);
        let mut data: Vec<(u32, Changing)> = vec![];
        for c in &colls {
            data.push((c.id, c.change()?));
            if c.is_dropped() {
                return err(WRITE_CONFLICT, format!("collection {} was dropped", c.ns));
            }
            if at.is_none() && c.altered() > ts && !self.made.lock().unwrap().contains_key(&c.ns) {
                return err(WRITE_CONFLICT, format!("Caused by :: the indexes of {} have changed :: Please retry your operation or multi-document transaction.", c.ns));
            }
        }
        let place: HashMap<u32, usize> = colls.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let ops = self.ops.lock().unwrap();
        for (c, (_, d)) in colls.iter().zip(&mut data) {
            stop_builds(&db.log, c, d, &ops);
        }
        for (c, (_, d)) in colls.iter().zip(&data) {
            match rehearse(&db.log, c, d, &ops, ts) {
                Err(e) if at.is_none() => return Err(e),
                _ => {}
            }
        }
        work::check()?; // here nothing is to be taken back yet
        let mut cat = None;
        let mut note = vec![];
        if !made.is_empty() {
            let mut c = db.change_catalog();
            note = announce(db, &mut c, &made, &begun)?;
            cat = Some(c);
        }
        // Sizes first: once the first record is written there is no way back.
        let (size, entries, entry) = sizes(&ops, note.len(), who);
        let deletes = note.is_empty() && ops.iter().all(|op| matches!(op.kind, Change::Remove(_)));
        let mut g = match db.log.group(size, entries, deletes) {
            Ok(g) => g,
            Err(e) => {
                if let Some(mut c) = cat {
                    made.iter().for_each(|m| _ = c.colls.remove(&m.ns));
                }
                return Err(e);
            }
        };
        let ts = g.last;
        work::begin(false, None, vec![]); // nothing may stop it now
        let sure = |r: Res<u32>| {
            r.unwrap_or_else(|e| fail::stop(format_args!("a transaction could not be carried out after it was checked: {}", e.msg)))
        };
        if !note.is_empty() {
            g.put(NOTE, 0, 0, &note, 0, oplog::COMMAND as u32 | TXN | oplog::SESSION, who, ops.is_empty());
        }
        let mut real: HashMap<(u32, u32), u32> = HashMap::new();
        for (n, op) in ops.iter().enumerate() {
            let i = place[&op.coll];
            let (c, d) = (colls[i], &mut data[i].1);
            let rid = real.get(&(op.coll, op.rid)).copied().unwrap_or(op.rid);
            let mut put = |k: u32, r: u32, p: &[u8]| {
                let p = g.put(k, c.id, r, p, entry[n], op.flags | TXN, &op.extras, n + 1 == ops.len());
                Ok(crate::storage::log::Place { ts: at.unwrap_or(p.ts), ..p })
            };
            match &op.kind {
                Change::Insert(doc) => {
                    let place = at.and_then(|_| d.0.ids.next_rid(at));
                    let r = sure(d.insert_by(&db.log, c, doc, self.id, place, &mut put));
                    real.insert((op.coll, op.rid), r);
                }
                Change::Replace(doc) => _ = sure(d.replace_by(&db.log, c, rid, doc, self.id, &mut put).map(|_| 0)),
                Change::Remove(what) => _ = sure(d.remove_by(&db.log, rid, what, &mut put).map(|_| 0)),
            }
        }
        drop(g);
        if let Some(c) = cat {
            made.iter().for_each(|m| m.set_born(ts));
            db.checkpoint(&c, &note, ts);
        }
        drop(ops);
        data.iter_mut().for_each(|(_, d)| self.unclaim(d, db));
        drop(data);
        self.used.lock().unwrap().clear();
        self.free(db, &used);
        Ok(ts)
    }
}
