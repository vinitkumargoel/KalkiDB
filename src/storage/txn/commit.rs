//! What a transaction claimed and wrote: finding its collections, and making its changes real at commit.
use super::{LOCK_WAIT, SessionPart, TXN};
use crate::base::err::*;
use crate::base::{fail, work};
use crate::storage::log::{NOTE, rec_size};
use crate::storage::mvcc::{Change, Changes};
use crate::storage::oplog;
use crate::storage::store::{Changing, Coll, Db};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// As good as forever, for a wait.
const LIFE: Duration = Duration::from_secs(3600);
/// Size at which a transaction's oplog entry ends and another begins.
const ENTRY: usize = 15 << 20;

impl Changes {
    /// Finds a collection for the transaction, which keeps it from being dropped until the end.
    pub fn coll(&self, db: &Db, ns: &str, ts: u64) -> Res<Option<Arc<Coll>>> {
        if let Some(c) = self.made.lock().unwrap().get(ns) {
            return Ok(Some(c.clone()));
        }
        let mut patience = None;
        loop {
            let Some(c) = db.coll_at(ns, ts)? else { return Ok(None) };
            if c.drop.load(Acquire) {
                return Ok(Some(c)); // as it was
            }
            if self.used.lock().unwrap().contains_key(&c.id) {
                return Ok(Some(c));
            }
            let _still = c.look()?;
            if c.drop.load(Acquire) {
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
            c.users.fetch_add(1, AcqRel);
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
        if let Some(x) = &mut d.extra {
            x.claims.retain(|_, t| *t != self.id);
            x.keys.retain(|_, t| t.0 != self.id);
            d.trim(&db.log);
        }
    }
    fn free(&self, db: &Db, used: &HashMap<u32, Arc<Coll>>) {
        used.values().for_each(|c| _ = c.users.fetch_sub(1, AcqRel));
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
            if c.drop.load(Acquire) {
                return err(WRITE_CONFLICT, format!("collection {} was dropped", c.ns));
            }
            if at.is_none() && c.altered.load(Acquire) > ts && !self.made.lock().unwrap().contains_key(&c.ns) {
                return err(WRITE_CONFLICT, format!("Caused by :: the indexes of {} have changed :: Please retry your operation or multi-document transaction.", c.ns));
            }
        }
        let place: HashMap<u32, usize> = colls.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let ops = self.ops.lock().unwrap();
        // indexes being built now have not been asked about these documents yet
        for op in ops.iter() {
            if let Change::Insert(doc) | Change::Replace(doc) = &op.kind {
                let d = &mut data[place[&op.coll]].1;
                let bad = |i: &crate::storage::index::Index| !i.done() && i.keys(doc).map_or(true, |k| i.def.unique && k.v.iter().any(|k| i.holders(k).iter().any(|r| *r != op.rid)));
                d.idx.retain(|i| !bad(i)); // the build notices and fails
            }
        }
        work::check()?; // here nothing is to be taken back yet
        let mut cat = None;
        let mut note = vec![];
        if !made.is_empty() {
            let mut c = db.change_catalog();
            if let Some(m) = made.iter().find(|m| c.colls.contains_key(&m.ns)) {
                return err(WRITE_CONFLICT, format!("Caused by :: Collection namespace '{}' is already in use. :: Please retry your operation or multi-document transaction.", m.ns));
            }
            for m in &made {
                c.colls.insert(m.ns.clone(), m.clone());
                oplog::after_writes(begun.get(&m.id).map_or(0, |x| x.0));
                oplog::created(m);
                m.read_defs().iter().for_each(|d| oplog::indexed(m, d));
            }
            oplog::after_writes(0);
            note = db.note(&c).unwrap_or_default();
            cat = Some(c);
        }
        // Sizes first: once the first record is written there is no way back.
        let (mut size, mut entries, mut fill) = (rec_size(note.len() + who.len() + 24), 1u32, note.len());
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
        let mut g = match db.log.group(size, entries) {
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
                    let place = at.and_then(|_| d.ids.next_rid(at));
                    let r = sure(d.insert_by(&db.log, c, doc, self.id, place, &mut put));
                    real.insert((op.coll, op.rid), r);
                }
                Change::Replace(doc) => _ = sure(d.replace_by(&db.log, c, rid, doc, self.id, &mut put).map(|_| 0)),
                Change::Remove(what) => _ = sure(d.remove_by(&db.log, rid, what, &mut put).map(|_| 0)),
            }
        }
        drop(g);
        if let Some(c) = cat {
            made.iter().for_each(|m| m.born.store(ts, Release));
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
