//! Building indexes, over all there is at once or a few records per lock.
use super::*;

impl Data {
    /// Builds an index over the documents there are. `tick` can stop it.
    pub fn build(&self, log: &Log, def: Def, ns: &str, tick: &mut dyn FnMut() -> Res<()>) -> Res<Index> {
        let mut ix = Index::new(def);
        // keys back to back in one buffer, then an order over them
        let mut buf: Vec<u8> = Vec::new();
        // with little memory left they go into the tree in several parts, which takes longer
        let most = (work::spare() / 4).max(4 << 20);
        let mut at: Vec<(u64, u32, u32)> = Vec::with_capacity(self.ids.count.min(most / 32)); // first 8 bytes, start / 4, length
        let (mut parts, mut asked) = (false, crate::log::Asked::default());
        for (i, &rid) in self.ids.order(log).iter().enumerate() {
            if i % 4096 == 0 {
                tick()?;
            }
            if buf.len() + at.len() * 16 > most {
                self.put_part(log, &mut ix, ns, &buf, &mut at)?;
                buf.clear();
                parts = true;
            }
            let Some(off) = self.ids.off(rid) else { continue };
            asked.ask(log, off);
            let k = ix.keys(log.rec(off).data)?;
            ix.note(&k, rid);
            for key in &k.v {
                buf.resize(buf.len().div_ceil(4) * 4, 0);
                let start = buf.len();
                buf.extend_from_slice(key);
                buf.extend_from_slice(&rid.to_be_bytes());
                let mut h = [0u8; 8];
                let n = key.len().min(8);
                h[..n].copy_from_slice(&key[..n]);
                let Ok(s) = u32::try_from(start / 4) else { return err(292, "the index is too large to build in memory") };
                at.push((u64::from_be_bytes(h), s, (buf.len() - start) as u32));
            }
        }
        if parts {
            self.put_part(log, &mut ix, ns, &buf, &mut at)?;
            return Ok(ix);
        }
        let key = |x: &(u64, u32, u32)| &buf[x.1 as usize * 4..x.1 as usize * 4 + x.2 as usize];
        at.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| key(a).cmp(key(b))));
        tick()?;
        if ix.def.unique {
            for w in at.windows(2) {
                let (a, b) = (key(&w[0]), key(&w[1]));
                if a[..a.len() - 4] == b[..b.len() - 4] {
                    let rid = u32::from_be_bytes(b[b.len() - 4..].try_into().unwrap());
                    return Err(dup(ns, &ix.def, self.doc(log, rid).unwrap(), &b[..b.len() - 4]));
                }
            }
        }
        ix.tangled = ix.cut && at.windows(2).any(|w| tangle(key(&w[0]), key(&w[1])));
        ix.tree = Tree::build(&mut at.iter().map(key));
        Ok(ix)
    }
    /// Adds some of the keys that build() has collected, in order, and forgets them.
    pub(super) fn put_part(&self, log: &Log, ix: &mut Index, ns: &str, buf: &[u8], at: &mut Vec<(u64, u32, u32)>) -> Res<()> {
        let key = |x: &(u64, u32, u32)| &buf[x.1 as usize * 4..x.1 as usize * 4 + x.2 as usize];
        at.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| key(a).cmp(key(b))));
        for x in at.drain(..) {
            let k = key(&x);
            let (k0, rid) = k.split_at(k.len() - 4);
            if ix.def.unique && !ix.holders(k0).is_empty() {
                let rid = u32::from_be_bytes(rid.try_into().unwrap());
                return Err(dup(ns, &ix.def, self.doc(log, rid).unwrap(), k0));
            }
            ix.add(k);
        }
        Ok(())
    }
}
/// May this server refuse a change? Not one that another member has made.
pub(super) fn chooses(log: &Log) -> bool {
    !log.replicated() || log.can_write()
}
/// Finds the index being built again after the lock was let go.
pub(super) type Pick = for<'a> fn(&'a mut Data, &str) -> Option<&'a mut Index>;
impl Coll {
    /// Fills an index that is already in place, a few records per lock, while reads and writes go on.
    pub(super) fn fill(&self, log: &Log, name: &str, pick: Pick, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let mut seen = u32::MAX;
        let (mut asked, mut want) = (crate::log::Asked::default(), vec![]);
        loop {
            // what it reads next, from the disk while nothing is locked
            {
                let d = self.read();
                let from = d.idx.iter().chain(d.by_id.as_deref()).filter(|i| !i.done()).map(|i| i.upto).min().unwrap_or(0);
                let next: Vec<u64> = (0..1024).filter_map(|n| d.ids.off(d.ids.at(from as i64 + n))).collect();
                let (low, high) = (next.iter().min().unwrap_or(&0), next.iter().max().unwrap_or(&0));
                if log.is_wide() && high - low > (next.len() * d.usual() * 4) as u64 {
                    // they lie far apart, and what was read around those before them may be gone again
                    next.iter().for_each(|&off| _ = log.lacks(off, d.usual(), &mut want));
                } else {
                    next.iter().for_each(|&off| _ = asked.lacks(log, off, &mut want));
                }
            }
            crate::log::fetch(&mut want);
            let mut d = self.write();
            let end = d.ids.len() as u32;
            let gone = || err(27, format!("index {name} was dropped while it was built"));
            let Some(i) = pick(&mut d, name) else { return gone() };
            let from = i.upto;
            let def = std::mem::replace(&mut i.def, id_def());
            // twice what was added since the last round, at least: whoever is let in may add more, and the end has to come
            let least = end.saturating_sub(seen).saturating_mul(2);
            seen = end;
            // the front of a capped collection may go between two rounds, so that takes one
            let (mut to, mut step) = (if d.ids.up { end } else { end.min(from.saturating_add(least.max(1024))) }, Step::new());
            let (mut keys, mut many) = (vec![], 0);
            let mut r = Ok(());
            for p in from..to {
                let rid = d.ids.at(p as i64);
                if let Some(off) = d.ids.off(rid + 8) {
                    log.soon(off);
                }
                let Some(doc) = d.doc(log, rid) else { continue };
                match def.keys(doc) {
                    Ok(k) => {
                        many += k.v.len();
                        keys.push((rid, k));
                    }
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
                if (step.over(doc.len()) || many > 2000) && p + 1 - from >= least && !d.ids.up {
                    to = p + 1;
                    break;
                }
            }
            keys.sort_unstable_by(|a, b| a.1.v.first().cmp(&b.1.v.first())); // neighbours go to the same part of the tree
            let i = pick(&mut d, "_id_").unwrap(); // under its stand-in name
            i.def = def;
            let mut clash = None;
            for (rid, k) in keys {
                if i.def.unique && Data::check_unique(i, &k, rid, "", EMPTY).is_err() {
                    clash = Some((rid, k));
                    break;
                }
                i.put(k, rid);
            }
            i.upto = to;
            if let Some((rid, k)) = clash {
                let doc = d.doc(log, rid).unwrap();
                r = Data::check_unique(pick(&mut d, name).unwrap(), &k, rid, &self.ns, doc);
            }
            if r.is_ok() && to == end {
                pick(&mut d, name).unwrap().upto = NO_RID;
                self.note(&d);
                return Ok(());
            }
            drop(d);
            r?;
            tick()?;
            self.give_way();
        }
    }
    /// Adds an index, unless it is there already (false). `compare` says whether an existing one is the same (true) or clashes (an error).
    pub fn build_index(&self, log: &Log, def: Def, compare: fn(&Def, &Def) -> Res<bool>, tick: &mut dyn FnMut() -> Res<()>) -> Res<bool> {
        let name = def.name.clone();
        let mut tick = || {
            if chooses(log) {
                self.room()?;
            }
            tick()
        };
        let tick: &mut dyn FnMut() -> Res<()> = &mut tick;
        let failed = |e: Err| {
            note(Event::BuildFailed, (e.code == DUP) as u64);
            e
        };
        let _work;
        loop {
            let mut d = self.write();
            if self.drop.load(Acquire) {
                return err(crate::exec::MOVED, "");
            }
            let mut wait = self.promised.load(Acquire) > 0;
            for i in &d.idx {
                if compare(&i.def, &def)? {
                    if i.done() {
                        return Ok(false);
                    }
                    wait = true; // someone else is building it
                }
            }
            if !wait {
                note(Event::Build, 1);
                _work = waits::work(waits::Work::Index);
                if d.ids.count <= SMALL.0 && d.bytes <= SMALL.1 {
                    let i = d.build(log, def, &self.ns, tick).map_err(failed)?;
                    note(Event::KeysSorted, i.tree.len as u64);
                    note(Event::BytesSorted, i.tree.mem() as u64);
                    d.idx.push(i);
                    self.note(&d);
                    return Ok(true);
                }
                d.idx.push(Index { upto: 0, ..Index::new(def) });
                break;
            }
            drop(d);
            tick()?;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let pick: Pick = |d, n| d.idx.iter_mut().find(|i| i.def.name == n);
        let r = self.fill(log, &name, pick, tick).map_err(failed);
        if r.is_err() {
            self.write().idx.retain(|i| i.def.name != name || i.done());
        }
        r.map(|_| true)
    }
    /// Makes sure the ordered _id index exists.
    pub fn need_by_id(&self, log: &Log, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        loop {
            let mut d = self.write();
            match &d.by_id {
                Some(i) if i.done() => return Ok(()),
                Some(_) => {}
                None if d.ids.count <= SMALL.0 && d.bytes <= SMALL.1 => {
                    d.by_id = Some(Box::new(d.build(log, d.id_def(), "", tick)?));
                    return Ok(());
                }
                None => {
                    let def = d.id_def();
                    d.by_id = Some(Box::new(Index { upto: 0, ..Index::new(def) }));
                    drop(d);
                    let r = self.fill(log, "_id_", |d, _| d.by_id.as_deref_mut(), tick);
                    if r.is_err() {
                        self.write().by_id = None;
                    }
                    return r;
                }
            }
            drop(d);
            tick()?;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
