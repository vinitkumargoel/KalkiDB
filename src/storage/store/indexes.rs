//! Changes to the indexes of a collection that is locked: they take effect together with what the catalog says, or not at all.
use super::{Catalog, Coll, Data, Db};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::storage::index::{Def, Index};
use crate::storage::log::Log;
use crate::storage::oplog;
use crate::types::bson::opt_str;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Relaxed, Release};

/// What can be changed of an index without building it again. None: it stays.
#[derive(Default)]
pub struct Altered {
    pub ttl: Option<i64>,
    pub hidden: Option<bool>,
    pub prepare: Option<bool>,
    pub unique: Option<bool>,
}

fn name_of(def: &[u8]) -> &str {
    opt_str(def, "name").unwrap_or("")
}

impl Coll {
    /// Takes back indexes that a command has built which failed after all. Those that others count on by now stay: gives what defines them.
    pub fn take_back(&self, names: &[String]) -> Vec<Vec<u8>> {
        let mut d = self.write();
        let mut stay = vec![];
        d.0.idx.retain(|i| {
            let mine = i.done() && names.contains(&i.def.name);
            if mine && i.told {
                stay.push(i.def.to_doc());
            }
            !mine || i.told
        });
        self.note(&d);
        stay
    }
    /// Gives a collection that is new and empty its indexes.
    pub(super) fn start_with(&self, defs: &[Vec<u8>]) -> Res<()> {
        let mut d = self.write_new();
        for x in defs {
            d.0.idx.push(Index::new(Def::parse(x)?));
        }
        self.note(&d);
        Ok(())
    }
    /// Has only the indexes of this list left, and with what it says of them. Those that are missing have to be built.
    pub(super) fn keep_only(&self, d: &mut Data, defs: &[Vec<u8>]) -> Res<()> {
        d.0.idx.retain(|i| defs.iter().any(|x| name_of(x) == i.def.name));
        for i in &mut d.0.idx {
            let new = defs.iter().find(|x| name_of(x) == i.def.name).unwrap();
            if i.def.to_doc() != **new {
                i.def = Def::parse(new)?; // collMod changes only what does not touch the keys
            }
        }
        self.note(d);
        Ok(())
    }
    /// Builds all its indexes again from the documents.
    pub fn rebuild(&self, log: &Log, d: &mut Data, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        d.0.idx = d.idx.iter().map(|i| d.build(log, Def::parse(&i.def.to_doc())?, &self.ns, tick)).collect::<Res<_>>()?;
        d.0.by_id = None;
        self.set_altered(log.last().ts);
        Ok(())
    }
}
impl Db {
    /// Makes a collection what a note in the log of the primary says of it, under the id both have: `new`, still empty, and the
    /// indexes it is to have. `here`: the one that has the id now, and its data. Returns the one that has it from then on.
    pub fn follow(&self, cat: &mut Catalog, here: Option<(&Arc<Coll>, &mut Data)>, new: Coll, defs: &[Vec<u8>], ts: u64) -> Res<Arc<Coll>> {
        let Some((c, d)) = here else {
            new.start_with(defs)?;
            new.set_born(ts);
            let new = Arc::new(new);
            cat.colls.insert(new.ns.clone(), new.clone());
            return Ok(new);
        };
        c.keep_only(d, defs)?;
        let options = new.options();
        if new.ns == c.ns && new.capped == c.capped {
            c.choosy.store(options.choosy(), Release);
            c.set_options(options);
            return Ok(c.clone());
        }
        // a query here may be building its _id order; the other indexes the applier builds itself, one after another
        d.drop_half_by_id();
        let to = Arc::new(Coll::new(c.id, &new.ns, c.uuid, options, std::mem::take(d)));
        to.set_born(if new.ns == c.ns { c.born() } else { ts });
        to.set_altered(c.altered());
        if cat.colls.get(&c.ns).is_some_and(|x| Arc::ptr_eq(x, c)) {
            cat.colls.remove(&c.ns);
        }
        cat.colls.insert(new.ns.clone(), to.clone());
        c.drop.store(true, Release);
        self.was_called(&c.ns, ts);
        Ok(to)
    }
    /// Drops finished indexes by their names. Says whether there was any.
    pub fn drop_indexes(&self, c: &Coll, d: &mut Data, names: &[String]) -> Res<bool> {
        let before = c.read_defs();
        // with their places, as they come back when the catalog can't be written
        let (mut out, mut i) = (vec![], 0);
        // (one that is being built is in no catalog yet. Whoever builds it sees that it is gone)
        d.0.idx.retain(|i| i.done() || !names.contains(&i.def.name));
        while i < d.idx.len() {
            if d.idx[i].done() && names.contains(&d.idx[i].def.name) {
                out.push((i, d.0.idx.remove(i)));
            } else {
                i += 1;
            }
        }
        c.note(d);
        if out.is_empty() {
            return Ok(false);
        }
        let after = c.read_defs();
        before.iter().filter(|x| !after.contains(x)).for_each(|x| oplog::unindexed(c, x));
        if let Err(e) = self.save(&self.change_catalog()) {
            out.into_iter().rev().for_each(|(i, x)| d.0.idx.insert(i, x));
            c.note(d);
            return Err(e);
        }
        c.set_altered(self.log.last().ts);
        Ok(true)
    }
    /// Changes what does not touch the keys of an index. Says whether there is one of this name.
    pub fn alter_index(&self, c: &Coll, d: &mut Data, name: &str, to: &Altered) -> Res<bool> {
        let Some(at) = d.idx.iter().position(|i| i.def.name == name) else { return Ok(false) };
        let ix = &mut d.0.idx[at];
        let was = (ix.def.ttl, ix.def.hidden, ix.def.prepare, ix.def.unique);
        ix.def.ttl = to.ttl.or(ix.def.ttl);
        if let Some(h) = to.hidden {
            ix.def.hidden = h;
            // what is told of its use begins anew
            ix.uses.store(0, Relaxed);
            ix.since = now_ms();
        }
        ix.def.prepare = to.prepare.unwrap_or(ix.def.prepare);
        ix.def.unique = to.unique.unwrap_or(ix.def.unique);
        c.note(d);
        if let Err(e) = self.save(&self.change_catalog()) {
            let def = &mut d.0.idx[at].def;
            (def.ttl, def.hidden, def.prepare, def.unique) = was;
            c.note(d);
            return Err(e);
        }
        c.set_altered(self.log.last().ts);
        Ok(true)
    }
}
