//! Making, altering, renaming and dropping collections.
use super::names::{check_ns, valid_ns};
use super::{Catalog, Changing, Coll, Data, Db};
use crate::base::err::*;
use crate::base::work;
use crate::storage::oplog;
use crate::storage::options::Options;
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

thread_local! {
    /// The UUID that the next collection this thread makes has to get, for applyOps.
    pub static NEXT_UUID: std::cell::Cell<Option<[u8; 16]>> = const { std::cell::Cell::new(None) };
}

/// Counts one waiting for a collection.
struct Waits<'a>(&'a AtomicUsize);
impl<'a> Waits<'a> {
    fn new(n: &'a AtomicUsize) -> Waits<'a> {
        n.fetch_add(1, AcqRel);
        Waits(n)
    }
}
impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, AcqRel);
    }
}
/// A collection whose indexes are being built keeps its name and its limits until that is done: their builder would lose all that it has.
fn unbuilt(c: &Coll, d: &Data) -> Res<()> {
    match d.idx.iter().find(|i| !i.done()) {
        Some(i) => err(BACKGROUND_OPERATION_IN_PROGRESS_FOR_NAMESPACE, format!("cannot perform operation: an index build is currently running for collection '{}': {}", c.ns, i.def.name)),
        None => Ok(()),
    }
}
impl Db {
    /// A new collection, or the one that has this name already.
    pub fn create(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        self.create_or(ns, options, |c| Ok(c.clone()))
    }
    /// A new collection, for who is going to fill it: never one that somebody else has made.
    pub fn create_new(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        self.create_or(ns, options, |_| err(NAMESPACE_EXISTS, format!("a collection {ns} already exists")))
    }
    fn create_or(&self, ns: &str, options: Options, there: impl FnOnce(&Arc<Coll>) -> Res<Arc<Coll>>) -> Res<Arc<Coll>> {
        check_ns(ns).or_else(|e| err(INVALID_NAMESPACE, e))?;
        if work::movable() {
            return err(OFFLOAD, ""); // this waits for the disk
        }
        let mut cat = self.change_catalog();
        if let Some(c) = cat.colls.get(ns) {
            return there(c);
        }
        cat.other_case(ns)?;
        let view = options.view.is_some();
        let c = self.alloc(&mut cat, ns, options);
        cat.colls.insert(ns.into(), c.clone());
        oplog::created(&c);
        // the first view of a database brings the collection that lists them
        let list = format!("{}.system.views", c.db_name());
        let listed = !view || cat.colls.contains_key(&list);
        if !listed {
            let v = self.alloc(&mut cat, &list, Options::default());
            cat.colls.insert(list.clone(), v);
        }
        // On disk before any document that names it.
        if let Err(e) = self.save(&cat) {
            cat.colls.remove(ns);
            if !listed {
                cat.colls.remove(&list);
            }
            return Err(e);
        }
        c.set_born(self.log.last().ts);
        Ok(c)
    }
    /// A collection only one transaction knows.
    pub fn alloc_private(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        if !valid_ns(ns) {
            return err(INVALID_NAMESPACE, format!("Invalid namespace specified '{ns}'"));
        }
        Ok(self.alloc(&mut self.change_catalog(), ns, options))
    }
    /// Locks a collection for a change to the catalog, once no open transaction uses it.
    pub fn take<'c>(&self, c: &'c Coll) -> Res<Changing<'c>> {
        self.take_if(c, |c| !c.has_late())
    }
    /// The same for changes of documents only, which an index can be built beside.
    pub fn take_docs<'c>(&self, c: &'c Coll) -> Res<Changing<'c>> {
        self.take_if(c, |_| true)
    }
    /// A new collection that is not in the catalog yet.
    fn alloc(&self, cat: &mut Catalog, ns: &str, options: Options) -> Arc<Coll> {
        let uuid = NEXT_UUID.take().unwrap_or_else(new_uuid);
        let own = ns.starts_with("local.") || ns.ends_with(".system.profile");
        let next = if own && self.log.replicated() { &mut cat.next_local } else { &mut cat.next };
        let c = Arc::new(Coll::new(*next, ns, uuid, Arc::new(options), Data::default()));
        *next += 1;
        c
    }
    fn take_if<'c>(&self, c: &'c Coll, fit: impl Fn(&Coll) -> bool) -> Res<Changing<'c>> {
        let mut waits = None;
        loop {
            let d = c.write();
            if c.pins() == 0 && fit(c) {
                return Ok(d);
            }
            drop(d);
            waits.get_or_insert_with(|| Waits::new(&c.wanted));
            self.wait()?;
        }
    }
    /// Gives a collection or view other options.
    pub fn alter(&self, c: &Coll, change: impl FnOnce(&mut Options) -> Res<()>) -> Res<()> {
        let cat = self.change_catalog();
        if c.is_dropped() {
            return err(crate::base::err::MOVED, "");
        }
        let old = c.options();
        let mut new = (*old).clone();
        change(&mut new)?;
        // (members of a set write down every collMod, for change streams)
        if !self.log.replicated() && new.to_doc() == old.to_doc() && self.has_filed(c) {
            return Ok(());
        }
        c.choosy.store(new.choosy(), Release);
        *c.options.write().unwrap() = Arc::new(new);
        self.save(&cat).inspect_err(|_| {
            c.choosy.store(old.choosy(), Release);
            *c.options.write().unwrap() = old;
        })
    }
    pub fn drop_coll(&self, ns: &str) -> Res<Option<usize>> {
        self.drop_one(ns, None)
    }
    /// The same, but only if it is the one with this id: the name may belong to another one by now.
    pub fn drop_one(&self, ns: &str, uuid: Option<&[u8]>) -> Res<Option<usize>> {
        loop {
            let Some(c) = self.catalog()?.colls.get(ns).cloned() else { return Ok(None) };
            if uuid.is_some_and(|u| u != c.uuid) {
                return err(COLLECTION_UUID_MISMATCH, format!("{ns} is another collection by now"));
            }
            let d = self.take(&c)?;
            let mut cat = self.change_catalog();
            if c.is_dropped() {
                continue; // renamed or dropped meanwhile
            }
            cat.colls.remove(ns);
            let mut views = vec![];
            if c.name() == "system.views" {
                let all: Vec<String> = cat.colls.values().filter(|v| v.is_view() && v.db_name() == c.db_name()).map(|v| v.ns.clone()).collect();
                views.extend(all.iter().filter_map(|n| cat.colls.remove(n)));
            }
            oplog::dropped(&c, d.ids.count);
            if let Err(e) = self.save(&cat) {
                cat.colls.insert(ns.into(), c.clone());
                cat.colls.extend(views.into_iter().map(|v| (v.ns.clone(), v)));
                return Err(e);
            }
            let n = c.defs.lock().unwrap().len() + !(c.is_view() || c.series || c.options().clustered.is_some()) as usize;
            self.discard(c.clone());
            if self.log.replicated() && !cat.colls.values().any(|x| x.db_name() == c.db_name()) {
                self.emptied.lock().unwrap().insert(c.db_name().into());
            }
            return Ok(Some(n));
        }
    }
    pub fn drop_db(&self, db: &str) -> Res<bool> {
        let pre = format!("{db}.");
        let list = |cat: &Catalog| cat.colls.keys().filter(|k| k.starts_with(&pre)).cloned().collect::<Vec<_>>();
        if self.log.replicated() {
            // one entry in the oplog for each, as others follow them one by one
            let names = list(&*self.catalog()?);
            for n in &names {
                self.drop_coll(n)?;
            }
            // MongoDB knows a database until it is dropped, also when it has no collections any more
            let known = self.emptied.lock().unwrap().remove(db);
            if known || !names.is_empty() {
                oplog::dropped_db(db);
                self.save(&self.change_catalog())?;
            }
            return Ok(known || !names.is_empty());
        }
        let mut cat = self.change_catalog();
        let names = list(&cat);
        let gone: Vec<Arc<Coll>> = names.iter().filter_map(|n| cat.colls.remove(n)).collect();
        if gone.is_empty() {
            return Ok(false);
        }
        if let Err(e) = self.save(&cat) {
            cat.colls.extend(gone.into_iter().map(|c| (c.ns.clone(), c)));
            return Err(e);
        }
        gone.into_iter().for_each(|c| self.discard(c));
        Ok(true)
    }
    pub fn rename(&self, from: &str, to: &str, replace: bool) -> Res<()> {
        self.rename_when(from, to, replace, &|_, _| Ok(()))
    }
    /// The same where the collection, and the one that is replaced, have to be what `may` expects. Nothing changes them meanwhile.
    pub fn rename_when(&self, from: &str, to: &str, replace: bool, may: &dyn Fn(&Coll, Option<(&Coll, &Data)>) -> Res<()>) -> Res<()> {
        for (what, n) in [("source", from), ("target", to)] {
            if n.split_once('.').is_none_or(|(_, c)| c.is_empty() || c.starts_with('.')) {
                return err(INVALID_NAMESPACE, format!("Invalid {what} namespace: {n}"));
            }
            check_ns(n).or_else(|e| err(ILLEGAL_OPERATION, format!("error with {what} namespace: {e}")))?;
        }
        if from == to {
            return err(ILLEGAL_OPERATION, "Can't rename a collection to itself");
        }
        loop {
            let Some(c) = self.catalog()?.colls.get(from).cloned() else { return err(NS_NOT_FOUND, format!("Source collection {from} does not exist")) };
            if c.is_view() {
                return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("cannot rename view: {from}"));
            }
            if self.catalog()?.colls.get(to).is_some_and(|c| c.is_view()) {
                return err(NAMESPACE_EXISTS, format!("a view already exists with that name: {to}"));
            }
            self.catalog()?.other_case(to)?;
            let mut d = self.take(&c)?;
            let old = self.catalog()?.colls.get(to).cloned();
            // Held until the target counts as dropped, or a write to it could get into the log behind the rename. The wait has an
            // end, as who has the target locked may want the source.
            let lock = match &old {
                Some(o) => match o.data.write(Some(Duration::from_millis(100))) {
                    None => {
                        drop(d);
                        work::look()?;
                        continue;
                    }
                    lock => lock,
                },
                None => None,
            };
            if old.as_ref().is_some_and(|o| o.pins() > 0) {
                drop(lock);
                drop(d);
                self.wait()?;
            } else if !c.is_dropped() {
                may(&c, old.as_deref().zip(lock.as_deref()))?;
                match self.move_to(&c, &mut d, to, None, replace, old.as_deref().zip(lock.as_deref().map(|d| d.ids.count as i64))) {
                    Err(e) if e.code == crate::base::err::MOVED => {} // the target is another one by now
                    r => return r,
                }
            }
        }
    }
    /// Puts a collection in the place of another one, under its name. Both are locked, and no open transaction uses them.
    pub fn take_place(&self, (new, n): (&Coll, &mut Data), (old, o): (&Coll, &Data)) -> Res<()> {
        self.move_to(new, n, &old.ns, None, true, Some((old, o.ids.count as i64)))
    }
    /// Gives a collection new limits. Without `indexes` it loses all but the one on _id.
    pub fn limit(&self, c: &Coll, capped: (i64, i64), indexes: bool) -> Res<()> {
        let mut d = self.take(c)?;
        unbuilt(c, &d)?;
        let idx = if indexes { vec![] } else { std::mem::take(&mut d.0.idx) };
        let r = self.move_to(c, &mut d, &c.ns, Some(capped), true, Some((c, 0)));
        if r.is_ok()
            && indexes
            && let Some(now) = self.coll(&c.ns)?
        {
            _ = c.heir.set(now);
        }
        if r.is_err() && !indexes {
            d.0.idx = idx;
        }
        r
    }
    /// Gives a collection's data to a new one with another name or other limits (`capped`). `there`: what has the name `to` now, locked by the
    /// caller, and how many documents it has. If that is another one by then, MOVED.
    fn move_to(&self, c: &Coll, d: &mut Data, to: &str, capped: Option<(i64, i64)>, replace: bool, there: Option<(&Coll, i64)>) -> Res<()> {
        let mut cat = self.change_catalog();
        if c.is_dropped() || cat.colls.get(to).map(Arc::as_ptr) != there.map(|t| std::ptr::from_ref(t.0)) {
            return err(crate::base::err::MOVED, "");
        }
        if cat.colls.contains_key(to) && !replace {
            return err(NAMESPACE_EXISTS, "target namespace exists");
        }
        unbuilt(c, d)?;
        // (they can change until the catalog is locked)
        let mut options = c.options();
        if capped.is_some() {
            Arc::make_mut(&mut options).capped = capped;
        }
        d.drop_half_by_id();
        let here = cat.colls.remove(&c.ns);
        let old = cat.colls.remove(to);
        let new = Arc::new(Coll::new(c.id, to, c.uuid, options, std::mem::take(d)));
        cat.colls.insert(to.into(), new.clone());
        if c.ns != to {
            oplog::renamed(c, to, there);
        }
        if let Err(e) = self.save(&cat) {
            cat.colls.remove(to);
            cat.colls.extend(old.map(|o| (to.to_string(), o)));
            cat.colls.extend(here.map(|h| (c.ns.clone(), h)));
            std::mem::swap(d, &mut new.write_new());
            return Err(e);
        }
        // under a new name it is there from now on: who reads at an earlier time must not find it
        new.set_born(if c.ns == to { c.born() } else { self.log.last().ts });
        new.set_altered(c.altered());
        c.drop.store(true, Release);
        if self.log.replicated() {
            self.moved.lock().unwrap().push((c.ns.clone(), self.log.last().ts));
        }
        if let Some(o) = old {
            self.discard(o);
        }
        Ok(())
    }
    pub fn discard(&self, c: Arc<Coll>) {
        if self.log.replicated() {
            c.gone.store(self.log.last().ts, Release);
        }
        c.drop.store(true, Release);
        self.dropped.lock().unwrap().push(c);
    }
}
