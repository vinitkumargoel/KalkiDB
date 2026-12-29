//! What a member does with the records it gets from another: it writes them into its own log and changes its data the same way.
//! Only one thread does this, and nobody else writes to replicated collections meanwhile.
use crate::base::err::*;
use crate::storage::log::{DEL, NOTE, PATCH, PUT, Place, Rec, splice::Steps};
use crate::storage::options::Options;
use crate::storage::store::{Catalog, Changing, Coll, Data, Db, Role, User};
use crate::types::bson::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// Records of one collection that are applied before others get a turn at its lock.
const RUN: usize = 256;

#[derive(Default)]
pub struct Applier {
    colls: HashMap<u32, Arc<Coll>>,
    version: u64,
    /// Settings kept in ordinary collections have changed.
    pub settings: bool,
    /// Indexes that take long are built beside what follows, so that writes that wait for this member don't wait for them.
    pub beside: Option<Arc<Db>>,
}
/// Collections with more documents get their indexes in this way.
const LARGE: usize = if cfg!(feature = "tiny-segments") { 5_000 } else { 50_000 };
/// There is no way back once the log has the record. A restart brings the data in line with the log.
fn sure<T>(r: Res<T>) -> T {
    r.unwrap_or_else(|e| crate::base::fail::stop(format_args!("a change made by another member could not be carried out: {}", e.msg)))
}
fn change(db: &Db, c: &Coll, d: &mut Changing, r: &Rec, p: Place) {
    let go = |d: &mut Changing| {
        let put = |_, _, _: &[u8]| Ok(p);
        match (r.kind, d.ids.off(r.rid).is_some()) {
            (PUT, true) => d.replace_by(&db.log, c, r.rid, r.data, 0, put),
            (PUT, false) => d.insert_by(&db.log, c, r.data, 0, Some(r.rid), put).map(|_| ()),
            (DEL, true) => d.remove_by(&db.log, r.rid, r.data, put),
            _ => Ok(()),
        }
    };
    if go(d).is_err() {
        d.yield_to(r.rid, r.data);
        sure(go(d));
    }
}
/// change() for a record that tells only what is new in a document, and which this member may write down in its own way.
fn follow(db: &Db, c: &Coll, d: &mut Data, r: &Rec) -> Res<()> {
    let steps = Steps::read(r.data).filter(|s| d.doc(&db.log, r.rid).is_some_and(|doc| s.fit(doc)));
    let Some(steps) = steps else {
        let id = crate::types::show::json(&get(r.doc(), b"_id").unwrap_or(El::MISSING));
        return err(
            INTERNAL_ERROR,
            format!("a change to the document of {} with _id {id} does not fit the document that is here. This member's data differs from the others': empty its folder, and it copies the data again", c.ns),
        );
    };
    d.follow(&db.log, c, r, &steps.edits)
}
/// The catalog's part of a note.
struct Delta {
    colls: BTreeMap<u32, (Coll, Vec<Vec<u8>>)>,
    drop: HashSet<u32>,
    users: Option<Vec<User>>,
    roles: Option<Vec<Role>>,
    next: u32,
}
impl Delta {
    fn parse(d: &[u8]) -> Res<Option<Delta>> {
        if get(d, b"next").is_none() {
            return Ok(None);
        }
        let list = |k: &[u8]| get(d, k).map(|e| e.items().map(|x| x.v).collect::<Vec<_>>());
        let mut colls = BTreeMap::new();
        for e in list(b"colls").into_iter().flatten() {
            let (c, _) = Coll::from_entry(e)?;
            colls.insert(c.id, (c, get(e, b"idx").iter().flat_map(|i| i.items()).map(|i| i.v.to_vec()).collect()));
        }
        Ok(Some(Delta {
            colls,
            drop: get(d, b"drop").iter().flat_map(|a| a.items()).filter_map(|i| i.as_i64()).map(|i| i as u32).collect(),
            users: list(b"users").map(|v| v.into_iter().map(User::from_entry).collect()).transpose()?,
            roles: list(b"roles").map(|v| v.into_iter().map(Role::from_entry).collect()).transpose()?,
            next: opt_int(d, "next", 1) as u32,
        }))
    }
}
fn name_of(def: &[u8]) -> &str {
    opt_str(def, "name").unwrap_or("")
}
/// Gives a collection the indexes that the entry lists, but builds none.
fn set_defs(c: &Coll, d: &mut Data, defs: &[Vec<u8>]) -> Res<()> {
    d.idx.retain(|i| defs.iter().any(|x| name_of(x) == i.def.name));
    for i in &mut d.idx {
        let new = defs.iter().find(|x| name_of(x) == i.def.name).unwrap();
        if i.def.to_doc() != **new {
            i.def = crate::storage::index::Def::parse(new)?; // collMod changes only what does not touch the keys
        }
    }
    c.note(d);
    Ok(())
}

impl Applier {
    fn coll(&mut self, db: &Db, id: u32) -> Option<Arc<Coll>> {
        let v = db.version.load(Acquire);
        if v != self.version {
            self.colls = db.catalog().ok()?.colls.values().map(|c| (c.id, c.clone())).collect();
            self.version = v;
        }
        self.colls.get(&id).cloned()
    }
    /// Applies whole groups of records, in order. After an error, those from its group on have not been.
    pub fn run(&mut self, db: &Db, recs: &[Rec]) -> Res<()> {
        let alone = |i: usize| recs[i].kind != NOTE && !recs[i].part && (i == 0 || !recs[i - 1].part);
        let mut i = 0;
        while i < recs.len() {
            let mut end = i + 1;
            if !alone(i) {
                while recs[end - 1].part {
                    end += 1;
                }
                self.group(db, &recs[i..end])?;
            } else {
                let id = recs[i].coll;
                while end < recs.len() && end - i < RUN && recs[end].coll == id && alone(end) {
                    end += 1;
                }
                self.single(db, id, &recs[i..end])?;
            }
            i = end;
        }
        Ok(())
    }
    fn single(&mut self, db: &Db, id: u32, recs: &[Rec]) -> Res<()> {
        let c = self.coll(db, id);
        let mut d = c.as_ref().map(|c| c.write());
        for r in recs {
            if r.kind == PATCH {
                match (&c, &mut d) {
                    (Some(c), Some(d)) => follow(db, c, d, r)?,
                    _ => db.log.dead(db.log.copy_patch(r, &[])?.off),
                }
                db.sessions.saw(&r.stamp().unwrap(), r.extras());
                continue;
            }
            let p = db.log.copy(r)?;
            match (&c, &mut d) {
                (Some(c), Some(d)) => change(db, c, d, r, p),
                _ if r.kind == PUT => db.log.dead(p.off), // of a collection that is gone by now
                _ => {}
            }
            db.sessions.saw(&r.stamp().unwrap(), r.extras());
        }
        self.settings |= c.as_ref().is_some_and(|c| c.db_name() == "config");
        Ok(())
    }
    fn group(&mut self, db: &Db, g: &[Rec]) -> Res<()> {
        if g.iter().any(|r| r.kind == PATCH) {
            return err(INTERNAL_ERROR, "a record from another member is not known to this version");
        }
        let mut delta = None;
        for r in g.iter().filter(|r| r.kind == NOTE) {
            if let Some(d) = Delta::parse(r.data)? {
                delta = Some((d, r.data));
            }
        }
        // indexes first: that takes long, and reads go on meanwhile
        let mut late: Vec<(Arc<Coll>, Vec<Vec<u8>>)> = vec![];
        if let Some((d, _)) = &delta {
            for (id, (_, defs)) in &d.colls {
                let Some(c) = self.coll(db, *id) else { continue };
                let has: Vec<String> = c.read().ready().map(|i| i.def.name.clone()).collect();
                let new: Vec<&Vec<u8>> = defs.iter().filter(|x| !has.iter().any(|h| h == name_of(x))).collect();
                // (a unique one may be what a later record needs to be gone, see yield_to)
                let plain = |x: &[u8]| !opt_bool(x, "unique", false) && !opt_bool(x, "prepareUnique", false);
                if self.beside.is_some() && c.read().ids.count > LARGE && !new.is_empty() && new.iter().all(|x| plain(x)) {
                    late.push((c, new.into_iter().cloned().collect()));
                    continue;
                }
                for x in new {
                    c.build_index(&db.log, crate::storage::index::Def::parse(x)?, |a, b| Ok(a.name == b.name), &mut || Ok(()))?;
                }
            }
        }
        let mut ids: Vec<u32> = g.iter().filter(|r| r.kind != NOTE).map(|r| r.coll).collect();
        ids.extend(delta.iter().flat_map(|(d, _)| d.colls.keys().chain(&d.drop)));
        ids.sort_unstable();
        ids.dedup();
        let old: Vec<Arc<Coll>> = ids.iter().filter_map(|&id| self.coll(db, id)).collect();
        let mut data: HashMap<u32, Changing> = HashMap::new();
        for c in &old {
            data.insert(c.id, if delta.is_some() { db.take(c)? } else { db.take_docs(c)? });
        }
        let mut cat = delta.as_ref().map(|_| db.change_catalog());
        let places = db.log.copy_all(g)?;
        let ts = places[0].ts;
        late.iter().for_each(|(c, defs)| c.set_late(defs));
        let mut now: HashMap<u32, Arc<Coll>> = old.iter().map(|c| (c.id, c.clone())).collect();
        if let (Some((delta, _)), Some(cat)) = (&mut delta, &mut cat) {
            sure(self.catalog(db, delta, cat, &mut data, &mut now, ts));
        }
        let mut fresh: HashMap<u32, Changing> = HashMap::new();
        for (r, p) in g.iter().zip(&places) {
            if r.kind != NOTE {
                match now.get(&r.coll) {
                    Some(c) if !c.drop.load(Acquire) => {
                        // a collection that is new or has a new name has a lock of its own
                        let same = old.iter().any(|o| Arc::ptr_eq(o, c));
                        if !same && !fresh.contains_key(&r.coll) {
                            // SAFETY: `now` keeps the collection until after `fresh` is dropped, and is not changed any more.
                            let c: &Coll = unsafe { &*Arc::as_ptr(c) };
                            fresh.insert(r.coll, c.write());
                        }
                        change(db, c, if same { &mut data } else { &mut fresh }.get_mut(&r.coll).unwrap(), r, *p);
                    }
                    _ if r.kind == PUT => db.log.dead(p.off),
                    _ => {}
                }
                self.settings |= now.get(&r.coll).is_some_and(|c| c.db_name() == "config");
            }
            db.sessions.saw(&r.stamp().unwrap(), r.extras());
        }
        if let (Some((_, note)), Some(cat)) = (&delta, &cat) {
            db.checkpoint(cat, note, ts);
        }
        drop(fresh);
        drop((data, cat));
        for (c, _) in late {
            let db = self.beside.clone().unwrap();
            let run = move || c.build_late(&db.log);
            sure(std::thread::Builder::new().name("index".into()).stack_size(8 << 20).spawn(run).map_err(|e| e.into()));
        }
        Ok(())
    }
    fn catalog(&mut self, db: &Db, delta: &mut Delta, cat: &mut Catalog, data: &mut HashMap<u32, Changing>, now: &mut HashMap<u32, Arc<Coll>>, ts: u64) -> Res<()> {
        cat.next = cat.next.max(delta.next);
        for id in &delta.drop {
            if let Some(c) = now.get(id) {
                cat.colls.remove(&c.ns);
                db.discard(c.clone());
            }
        }
        for (id, (new, defs)) in std::mem::take(&mut delta.colls) {
            let Some(c) = now.get(&id).cloned() else {
                let mut d = new.write();
                for x in &defs {
                    d.idx.push(crate::storage::index::Index::new(crate::storage::index::Def::parse(x)?));
                }
                new.note(&d);
                drop(d);
                new.born.store(ts, Release);
                let new = Arc::new(new);
                cat.colls.insert(new.ns.clone(), new.clone());
                now.insert(id, new);
                continue;
            };
            let d = data.get_mut(&id).unwrap();
            set_defs(&c, d, &defs)?;
            let options: Arc<Options> = new.options();
            if new.ns == c.ns && new.capped == c.capped {
                c.choosy.store(options.choosy(), Release);
                c.set_options(options);
                continue;
            }
            // a query here may be building its _id order; the other indexes the applier builds itself, one after another
            d.drop_half_by_id();
            let to = Arc::new(Coll::new(id, &new.ns, c.uuid, options, std::mem::take(&mut **d)));
            to.born.store(if new.ns == c.ns { c.born.load(Acquire) } else { ts }, Release);
            to.altered.store(c.altered.load(Acquire), Release);
            if cat.colls.get(&c.ns).is_some_and(|x| Arc::ptr_eq(x, &c)) {
                cat.colls.remove(&c.ns);
            }
            cat.colls.insert(new.ns.clone(), to.clone());
            c.drop.store(true, Release);
            db.moved.lock().unwrap().push((c.ns.clone(), ts));
            now.insert(id, to);
        }
        if let Some(u) = delta.users.take() {
            cat.users = u;
        }
        if let Some(r) = delta.roles.take() {
            cat.roles = r;
        }
        Ok(())
    }
}
