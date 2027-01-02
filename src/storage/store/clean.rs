//! Space: the cleaner that rewrites the emptiest segments, and what it remembers of damage.
use super::open::older_catalogs;
use super::{Coll, Data, Db, FOR_COPIES, FOR_PAST, MARKERS, REST, SILENT, VAIN};
use crate::base::err::*;
use crate::base::fail;
use crate::base::{waits, work};
use crate::storage::{gate, mvcc};
use crate::storage::log::{DEL, Log, PATCH, PUT, Rec};
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// How far the cleaner is in a segment.
struct Round {
    /// The next record, and where the last one ends.
    off: u64,
    end: u64,
    /// No other segment is older, so there is nothing that a deletion in this one would have to keep deleted.
    oldest: bool,
    /// The first damaged record.
    bad: Option<u64>,
    /// Records, by collection, whose deletion was copied: one is enough.
    marked: HashSet<(u32, u32)>,
}
impl Db {
    // ---- space ----

    /// Accounts for dropped collections, then rewrites the emptiest segments while a third of the space is dead.
    pub fn tidy(&self) -> Res<()> {
        self.tidy_for(Duration::MAX).map(|_| ())
    }
    /// The same for about so long, for a thread that has other things to do. Is there more to clean?
    pub fn tidy_for(&self, most: Duration) -> Res<bool> {
        let _busy = self.tidying.lock().unwrap();
        fail::check()?;
        if gate::shut() { Ok(false) } else { gate::free(|| self.tidy_up(most)) }
    }
    /// The same for a server that stops, if it has damage: once nothing uses that any more it can go, and else would keep the server
    /// from starting again.
    pub fn mend(&self) -> Res<()> {
        for c in self.colls() {
            self.mend_changes(&c)?;
        }
        if self.hurt.lock().unwrap().is_empty() { Ok(()) } else { self.tidy() }
    }
    /// What a dropped collection had is no longer of use.
    pub(super) fn account_for(&self, d: Data) {
        let mut asked = crate::storage::log::Asked::default();
        for off in d.ids.all().filter_map(|r| d.ids.off(r)) {
            asked.ask(&self.log, off);
            self.log.dead(off);
        }
        for (rid, p) in &d.patched {
            match d.grown.get(rid) {
                Some(x) => {
                    self.log.holds_more(-(x.capacity() as i64));
                    self.log.dead(*p);
                }
                None => _ = d.ids.off(*rid).map(|off| self.log.unpatch(off, *p)),
            }
        }
    }
    pub(super) fn tidy_up(&self, most: Duration) -> Res<bool> {
        if self.log.gone() {
            return Ok(false);
        }
        let gone: Vec<Arc<Coll>> = {
            let oldest = self.log.oldest();
            self.moved.lock().unwrap().retain(|m| m.1 > oldest);
            let mut d = self.dropped.lock().unwrap();
            let (gone, keep) = std::mem::take(&mut *d).into_iter().partition(|c| c.gone() <= oldest);
            *d = keep;
            gone
        };
        let accounted = !gone.is_empty();
        for c in gone {
            self.account_for(std::mem::take(&mut *c.write()));
            self.unsave(&c);
        }
        if self.behind.load(Acquire) {
            let cat = self.cat.read(None).unwrap();
            _ = self.store(&cat, self.log.last().ts); // else the next round tries again
        }
        self.log.drop_retired(self.settled_to())?;
        if self.log.replicated() {
            let floor = self.log.floor().1;
            self.forget_names(floor);
            let all = self.colls();
            let mut held = 0;
            for c in all {
                if c.read().extra.is_some() {
                    while c.write().trim(&self.log) {
                        std::thread::sleep(Duration::from_micros(200)); // lets those in who wait for the collection
                    }
                    held += c.read().extra.as_ref().map_or(0, |x| x.mem());
                }
            }
            if mvcc::ALWAYS.load(Relaxed) {
                self.window.follow(&self.log, &self.dir);
            }
            self.window.trim(held, || self.too_much_past(), &self.dir);
            // catalogs no rollback can need: all but the newest from before the commit point
            let old = older_catalogs(&self.dir)?;
            let n = old.partition_point(|x| x.0 <= self.committed.load(Acquire));
            old[..n.saturating_sub(1)].iter().try_for_each(|x| std::fs::remove_file(&x.1))?;
        }
        self.fold()?;
        let mut stuck = self.stuck.lock().unwrap();
        if accounted || self.dropped.lock().unwrap().is_empty() {
            stuck.clear();
        }
        if !self.log.replicated() && self.healed(self.log.active_slot()) == Some(true) {
            self.log.turn()?;
        }
        let start = Instant::now();
        let mut rest = self.rest.lock().unwrap();
        if rest.is_some_and(|t| t > start) {
            return Ok(false);
        }
        *rest = None;
        let mut vain = 0;
        while let Some(slot) = self.victim(&stuck) {
            let (used, before) = (self.log.segs[slot].used.load(Relaxed) as u64, self.log.written());
            if !self.clean(slot)? {
                stuck.push(slot);
            }
            // What victim() takes for waste may turn out to be needed. Copying that round and round would never end. (what others
            // write meanwhile counts too, so it takes several in a row)
            vain = if self.log.written() - before < used / 10 * 9 { 0 } else { vain + 1 };
            if vain == VAIN {
                *rest = Some(Instant::now() + REST);
                return Ok(false);
            }
            if start.elapsed() > most {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Do snapshots keep more than they may of what the oplog has let go of? Else one such read would make the files grow by all that is
    /// written in the next minutes, and the next start read all of it. On a disk that fills up they get nothing.
    fn too_much_past(&self) -> bool {
        const SEG: u64 = crate::storage::log::SEG;
        let past: u64 = self.log.all_retired().iter().map(|&i| self.log.segs[i].used.load(Relaxed) as u64).sum();
        past > (2 * self.oplog.load(Relaxed)).max(FOR_PAST * SEG) || past > 0 && self.log.tight_for(4 * SEG)
    }
    /// When small changes take up most of the memory they may have: writes documents whole that have not been changed for the longest
    /// time, so that there is room for those that are changed now.
    fn fold(&self) -> Res<()> {
        if !self.log.full_of_patches(false) {
            return Ok(());
        }
        let now = self.log.segs[self.log.active_slot()].seq.load(Relaxed);
        let all = self.colls();
        let mut old: Vec<(u64, u64, usize, u32)> = vec![];
        for (n, c) in all.iter().enumerate() {
            let seq = |p: u64| self.log.info(p).seq.load(Relaxed);
            // what is in one of the newest segments may well change again
            old.extend(c.read().patched.iter().map(|(rid, p)| (seq(*p), *p, n, *rid)).filter(|x| x.0 + 2 <= now));
        }
        old.sort_unstable();
        for (_, p, n, rid) in old {
            if !self.log.full_of_patches(true) || self.log.tight() {
                break;
            }
            let c = &all[n];
            let mut d = c.write();
            if c.is_dropped() || d.patched.get(&rid) != Some(&p) {
                continue;
            }
            self.write_whole(c, &mut d, rid)?;
            drop(d);
            c.give_way();
        }
        Ok(())
    }
    /// Writes a document whole that the log has in two parts.
    fn write_whole(&self, c: &Coll, d: &mut Data, rid: u32) -> Res<()> {
        let Some(off) = d.ids.off(rid).filter(|off| self.log.intact(*off)) else { return Ok(()) }; // else the copy would pass for intact
        let to = self.log.keep(PUT, c.id, rid, d.at(&self.log, rid, off))?;
        d.0.ids.moved(rid, to);
        d.0.moved += 1;
        self.log.dead(off);
        d.unpatch(&self.log, rid, off, false);
        Ok(())
    }
    /// Damage in what the log has of a small change does no harm as long as the server runs, as the document is right in memory. The next start
    /// would be without it: so the document is written whole. Gives where such damage was.
    pub fn mend_changes(&self, c: &Coll) -> Res<Vec<u64>> {
        let bad: Vec<(u32, u64)> = c.read().patched.iter().map(|(rid, p)| (*rid, *p)).filter(|x| !self.log.intact(x.1)).collect();
        for (rid, p) in &bad {
            self.found_hurt(*p); // (before, as its file may go once this is no longer in use)
            let mut d = c.write();
            if !c.is_dropped() && d.patched.get(rid) == Some(p) {
                self.write_whole(c, &mut d, *rid)?;
            }
        }
        Ok(bad.into_iter().map(|x| x.1).collect())
    }
    /// The optime up to which nobody needs what the log has: no rollback goes there, and the catalog's file has it.
    pub(super) fn settled_to(&self) -> u64 {
        self.committed.load(Acquire).min(if self.behind.load(Acquire) { self.filed.load(Acquire) } else { u64::MAX })
    }
    /// The segment with the oldest changes that are kept for their age.
    pub(super) fn recent(&self) -> u64 {
        match self.hours.load(Relaxed) {
            0 => u64::MAX,
            h => self.log.seek(((crate::base::clock::as_logged() / 1000).max(0) as u64).saturating_sub(h) << 32).0.saturating_sub(1),
        }
    }
    /// A member begins its first copy, or goes on with it, and will need the log from this segment on.
    pub fn copying(&self, member: i64, seq: u64) {
        self.copying.lock().unwrap().insert(member, (seq, Instant::now()));
    }
    /// The same for one that asks for records, if it is known to copy. `there`: it has all there are, and needs no more help.
    pub fn copies_on(&self, member: i64, seq: u64, there: bool) {
        let mut all = self.copying.lock().unwrap();
        if there {
            all.remove(&member);
        } else if let Some(c) = all.get_mut(&member) {
            *c = (seq, Instant::now());
        }
    }
    /// The newest segment that no member needs for its first copy, given the oldest one of the oplog. Nobody may hold on to too
    /// much, or to anything when the disk fills up: it has to start over then.
    pub(super) fn uncopied(&self, oplog: u64) -> u64 {
        let least = oplog.saturating_sub(FOR_COPIES);
        match self.wanted(least) {
            Some(q) if q <= oplog && !self.log.tight_for(4 * crate::storage::log::SEG) => q.saturating_sub(1).max(least),
            _ => u64::MAX,
        }
    }
    /// The oldest segment that another member still has to read, not looking further back than `least`.
    fn wanted(&self, least: u64) -> Option<u64> {
        let copies = {
            let mut all = self.copying.lock().unwrap();
            all.retain(|_, c| c.1.elapsed() < SILENT);
            all.values().map(|c| c.0.max(least)).min()
        };
        // for one that is too far back already nothing need be kept any more
        let bottom = self.log.bottom().0.max(least);
        let away = self.away.lock().unwrap().iter().map(|&ts| self.log.seek(ts).0).filter(|&q| q >= bottom).min();
        copies.into_iter().chain(away).min()
    }
    /// Up to which segment the oplog may go when the disk is nearly full and nothing older is left to clean: an eighth of it stays, and
    /// what other members have yet to read, what may be rolled back, and what is kept for its age.
    fn at_worst(&self, newest: u64, kept: u64) -> u64 {
        // (it may be meant to be larger than the disk is)
        let there = self.log.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).count() as u64;
        let few = ((self.oplog.load(Relaxed) / crate::storage::log::SEG).min(there) / 8).max(2);
        let sure = self.log.seek(self.settled_to()).0;
        let wanted = self.wanted(kept).unwrap_or(u64::MAX);
        newest.saturating_sub(few).min(sure.min(wanted).saturating_sub(1)).min(self.recent()).max(kept)
    }
    /// Where the logs of the other members end, as far as is known. Those that are down or behind will want what follows.
    pub fn wait_for(&self, ends: Vec<u64>) {
        *self.away.lock().unwrap() = ends;
    }
    /// Have damaged records been found?
    pub fn is_hurt(&self) -> bool {
        !self.hurt.lock().unwrap().is_empty()
    }
    /// `stuck`: segments that cannot be emptied for now.
    pub(super) fn victim(&self, stuck: &[usize]) -> Option<usize> {
        let active = self.log.active_slot();
        // The log may begin another segment while this looks around. That one is as good as empty then, and would seem the best to delete,
        // with what is just being written to it.
        let begun = self.log.segs[active].seq.load(Acquire);
        // the newest segments are the oplog
        let kept = if self.log.replicated() {
            let oplog = self.log.segs[active].seq.load(Relaxed).saturating_sub(self.oplog.load(Relaxed) / crate::storage::log::SEG);
            let noted = if self.behind.load(Acquire) { self.log.seek(self.filed.load(Acquire)).0.saturating_sub(1) } else { u64::MAX };
            let kept = oplog.min(self.recent()).min(self.uncopied(oplog)).min(noted);
            // what small changes in the oplog were made to, for whoever asks how the whole document was
            let reached = self.log.reached_from(kept + 1).min(kept);
            if reached < kept && self.log.tight_for(4 * crate::storage::log::SEG) { kept } else { reached }
        } else {
            u64::MAX
        };
        // Emptied segments that a snapshot or a dropped collection still needs go when it closes. Counting them as waste would only
        // make copies of the rest.
        let mut held = if self.log.replicated() { self.log.all_retired() } else { vec![] };
        held.extend(stuck);
        let (used, live) = self.log.usage(&held);
        // one marker for each unused record id is enough
        let markers: u64 = self.log.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).map(|s| s.tomb.load(Relaxed) as u64).sum();
        let needed = if markers > MARKERS {
            // (without the catalog: whoever renames a collection has that locked and waits for the catalog)
            let all = self.colls();
            all.iter().map(|c| c.read().ids.spare() as u64 * crate::storage::log::MARKER).sum()
        } else {
            u64::MAX
        };
        let mut best: Option<(f64, usize)> = None;
        let mut oldest = (u64::MAX, 0);
        for (i, s) in self.log.segs.iter().enumerate() {
            let q = s.seq.load(Relaxed);
            if q != 0 && q < oldest.0 {
                oldest = (q, i);
            }
        }
        let in_use = |i: usize| {
            let s = &self.log.segs[i];
            let markers = if i == oldest.1 { 0 } else { (s.tomb.load(Relaxed) as u64).min(needed) };
            (s.live.load(Relaxed) as f64 + markers as f64) / s.used.load(Relaxed) as f64
        };
        for (i, s) in self.log.segs.iter().enumerate() {
            if s.seq.load(Acquire) == 0 || s.seq.load(Relaxed) >= begun || s.seq.load(Relaxed) > kept || held.contains(&i) {
                continue;
            }
            match self.healed(i) {
                Some(true) => return Some(i),
                Some(false) => continue,
                None => {}
            }
            let f = in_use(i);
            if best.is_none_or(|b| f < b.0) {
                best = Some((f, i));
            }
        }
        if self.log.replicated() && best.is_none_or(|b| b.0 >= 0.9) && self.log.tight_for(4 * crate::storage::log::SEG) {
            // what was deleted is still in the oplog: its oldest part goes, one segment at a time, until there is room again
            let most = self.at_worst(begun, kept);
            let some = self.log.segs.iter().enumerate().map(|(i, s)| (s.seq.load(Acquire), i)).filter(|x| x.0 > kept && x.0 <= most && !held.contains(&x.1));
            return some.filter(|x| self.healed(x.1) != Some(false) && in_use(x.1) < 0.9).min().map(|x| x.1);
        }
        let dead = used.saturating_sub(live);
        // entirely dead segments go at once; the rest only when it is worth the copying, or the disk is filling up
        best.filter(|b| b.0 < 0.001 || b.0 < 0.9 && dead > crate::storage::log::SEG / 2 && (dead * 3 > used || self.log.tight())).map(|b| b.1)
    }
    /// Copies what is still in use to the end of the log and deletes the segment. A damaged record is not copied, as its copy
    /// would pass for intact: the segment stays then.
    pub(super) fn clean(&self, slot: usize) -> Res<bool> {
        let _work = waits::work(waits::Work::Clean);
        let by_id: HashMap<u32, Arc<Coll>> = self.cat.read(None).unwrap().colls.values().map(|c| (c.id, c.clone())).collect();
        let my_seq = self.log.segs[slot].seq.load(Relaxed);
        let oldest = self.is_oldest(my_seq);
        let mut round = Round { off: Log::first(slot), end: self.log.end(slot), oldest, bad: None, marked: HashSet::new() };
        // With hundreds of clients somebody always waits. When the files fill up faster than this goes on, they have to wait a little.
        let (used, live) = self.log.usage(&[]);
        let calm = used < live * 2 + 4 * crate::storage::log::SEG;
        if !calm {
            crate::base::lock::begin(); // it stands in line with the others
        }
        // where no document is in use any more, only the deletions are looked at, and nobody's lock is needed for the rest
        let dead = self.log.segs[slot].live.load(Acquire) == 0;
        let mut ready = round.off;
        while round.off < round.end {
            // from the disk while nothing is locked, a megabyte at a time
            while ready < round.end && ready < round.off + (256 << 10) {
                crate::storage::log::fetch(&mut vec![self.log.part(ready, (1 << 20).min(round.end - ready))]);
                ready += 1 << 20;
            }
            let Some(r) = self.log.step(round.off) else {
                round.bad.get_or_insert(round.off);
                break;
            };
            if dead && matches!(r.kind, PUT | PATCH) && r.data.len() >= 5 && self.log.intact(round.off) {
                round.off += r.size;
                continue;
            }
            let coll = r.coll;
            let Some(c) = by_id.get(&coll) else {
                // of a dropped collection, unless that number is what is damaged
                if !self.log.intact(round.off) {
                    round.bad.get_or_insert(round.off);
                }
                round.off += r.size;
                continue;
            };
            // a run of records of one collection per lock
            let mut d = c.write();
            // Renamed or capped anew since the list was made: its data is with another Coll now, and to this one everything looks
            // dead. A later round takes it. The lock goes first, as a rename holds it while it waits for the catalog.
            if c.is_dropped() {
                drop(d);
                if self.cat.read(None).unwrap().colls.values().any(|x| x.id == coll) {
                    return Ok(false);
                }
                d = c.write();
            }
            let whole = self.move_run(c, &mut d, &mut round)?;
            drop(d);
            if !whole {
                break;
            }
            if calm {
                c.give_way();
            }
        }
        // (after a damaged length, also of one that is not in use any more, the walk goes on at a wrong place, and passes others over)
        if round.bad.is_some() {
            self.move_known(slot)?;
        }
        let live = || self.log.segs[slot].live.load(Acquire);
        // a damaged number makes a document look unused
        let bad = round.bad.or_else(|| if live() != 0 { self.log.damage(slot) } else { None });
        if bad.is_some() && live() != 0 && self.unused(slot) {
            // (what a damaged record took up is not known, so the count was not right)
            self.log.segs[slot].live.store(0, Release);
        }
        let live = live();
        // in the oldest segment nothing but documents counts
        if let Some(off) = bad.filter(|_| live != 0 || !oldest) {
            self.keep_hurt(off, Hurt { seq: my_seq, live, oldest });
            return Ok(true);
        }
        // A collection created since the list was made cannot have records here, its id is newer. One renamed since and
        // come upon again has ended this above.
        if live != 0 && !self.log.replicated() {
            return Ok(false); // something was renamed or dropped meanwhile; a later round takes it
        }
        self.empty(slot, my_seq)?;
        Ok(true)
    }
    /// Is nothing in this segment in use any more? It is not the one that is written to, so nothing new comes to be in it.
    fn unused(&self, slot: usize) -> bool {
        let here = |off: u64| (off / crate::storage::log::SEG) as usize == slot;
        self.dropped.lock().unwrap().is_empty()
            && self.colls().iter().all(|c| {
                let d = c.read();
                // (one that was renamed since is with another Coll now)
                !c.is_dropped() && !d.ids.all().filter_map(|r| d.ids.off(r)).any(here) && !d.patched.values().any(|p| here(*p))
            })
    }
    /// Reads documents that tell what is to be done with others, or that are stored again: a damaged one is an error.
    pub fn carefully<T>(&self, f: impl FnOnce() -> Res<T>) -> Res<T> {
        let _careful = work::Careful::on();
        let before = work::hurt();
        let r = f();
        let Some(off) = work::hurt() else {
            before.into_iter().for_each(work::met_hurt);
            return r;
        };
        self.found_hurt(off);
        err(DAMAGED, self.told(off))
    }
    /// Copies what is in use of the next records, as long as they are of this collection and not too many for one lock. Says if the
    /// segment goes on after them, as far as anyone can read.
    fn move_run(&self, c: &Coll, d: &mut Data, round: &mut Round) -> Res<bool> {
        for _ in 0..64 {
            if round.off >= round.end {
                break;
            }
            let Some(r) = self.log.step(round.off) else {
                round.bad.get_or_insert(round.off);
                return Ok(false);
            };
            if r.coll != c.id {
                break;
            }
            let off = round.off;
            let live = r.kind == PUT && d.ids.off(r.rid) == Some(off);
            let patch = r.kind == PATCH && d.patched.get(&r.rid) == Some(&off);
            let gone = || !round.oldest && d.ids.off(r.rid).is_none() && !c.is_dropped();
            if !self.log.intact(off) {
                // A document that has been replaced may be damaged, as long as it doesn't hide what comes after it. What looks like one may
                // have been a deletion, so that is written again.
                if live || patch || !matches!(r.kind, PUT | PATCH) || r.data.len() < 5 || !self.log.goes_on(off, &r) {
                    round.bad.get_or_insert(off);
                } else if gone() && round.marked.insert((c.id, r.rid)) {
                    self.log.keep(DEL, c.id, r.rid, &[])?;
                }
            } else if live || patch {
                self.move_one(c, d, off, &r)?;
            } else if r.kind == DEL && gone() && round.marked.insert((c.id, r.rid)) {
                self.log.keep(DEL, c.id, r.rid, &[])?;
            }
            round.off += r.size;
        }
        Ok(true)
    }
    /// Copies what is still in use of a segment that nobody can walk through, as the length of a record can't be right. The collections know where theirs are.
    fn move_known(&self, slot: usize) -> Res<()> {
        let here = |off: u64| (off / crate::storage::log::SEG) as usize == slot;
        for c in self.colls() {
            let mut left: Vec<(u64, u32)> = {
                let d = c.read();
                let patched = d.patched.iter().map(|(rid, p)| (*p, *rid));
                d.ids.all().filter_map(|r| Some((d.ids.off(r)?, r))).chain(patched).filter(|x| here(x.0)).collect()
            };
            left.sort_unstable();
            for some in left.chunks(64) {
                let mut d = c.write();
                if c.is_dropped() {
                    break; // (a later round finds them in the one that it is now)
                }
                for &(off, rid) in some {
                    let Some(r) = self.log.step(off).filter(|r| r.coll == c.id && r.rid == rid && self.log.intact(off)) else { continue };
                    self.move_one(&c, &mut d, off, &r)?;
                }
                drop(d);
                c.give_way();
            }
        }
        Ok(())
    }
    /// Copies a record if it is in use. Says whether it is.
    fn move_one(&self, c: &Coll, d: &mut Data, off: u64, r: &Rec) -> Res<bool> {
        if r.kind == PUT && d.ids.off(r.rid) == Some(off) {
            let to = self.log.keep(PUT, c.id, r.rid, d.at(&self.log, r.rid, off))?;
            d.0.ids.moved(r.rid, to);
            d.0.moved += 1;
            self.log.dead(off);
            // the copy has its small changes in it
            d.unpatch(&self.log, r.rid, off, false);
        } else if r.kind == PATCH && d.patched.get(&r.rid) == Some(&off) {
            let to = self.log.keep_patch(c.id, r.rid, r.patch())?;
            d.0.patched.insert(r.rid, to);
            d.0.moved += 1; // what is saved of the collection has the old place
            self.log.dead(off);
        } else {
            return Ok(false);
        }
        Ok(true)
    }
    /// Lets go of a segment that nothing in use is in any more.
    fn empty(&self, slot: usize, seq: u64) -> Res<()> {
        self.log.sync();
        fail::check()?;
        if self.log.replicated() {
            // what is left belongs to dropped collections, which a snapshot from before may still read. It goes with that snapshot,
            // not with those that begin until then.
            self.sessions.keep(&self.dir, |ts| self.log.seek(ts - 1).0 <= seq)?;
            self.log.retire(slot);
            self.log.drop_retired(self.settled_to())?;
        } else {
            self.log.release(slot)?;
        }
        self.hurt.lock().unwrap().retain(|h| h.seq != seq);
        self.cleaned.fetch_add(1, Relaxed);
        Ok(())
    }
    pub(super) fn is_oldest(&self, seq: u64) -> bool {
        self.log.segs.iter().all(|s| s.seq.load(Relaxed) == 0 || s.seq.load(Relaxed) >= seq)
    }
    /// None: the cleaner knows of no damage in this segment. Else whether something has changed since that may let it go.
    pub(super) fn healed(&self, slot: usize) -> Option<bool> {
        let s = &self.log.segs[slot];
        let (seq, live) = (s.seq.load(Relaxed), s.live.load(Relaxed));
        self.hurt.lock().unwrap().iter().find(|h| h.seq == seq).map(|h| h.live != live || h.oldest != self.is_oldest(seq))
    }
    /// Someone has come upon a damaged record.
    pub fn found_hurt(&self, off: u64) {
        let s = self.log.info(off);
        let seq = s.seq.load(Relaxed);
        if !self.hurt.lock().unwrap().iter().any(|h| h.seq == seq) {
            self.keep_hurt(off, Hurt { seq, live: s.live.load(Acquire), oldest: self.is_oldest(seq) });
        }
    }
    /// What is to be said of damage that nothing may use any more, but that is still in the files.
    pub fn still_hurt(&self) -> Option<String> {
        let n = self.hurt.lock().unwrap().len();
        let then = if self.log.replicated() {
            "In a replica set, stop this member, empty its folder and start it again, or else save the data with --repairTo <new directory>"
        } else {
            "Once the documents concerned are replaced or deleted by their _id, or all of the collection is deleted, the server removes them within seconds, and this warning goes away"
        };
        (n > 0).then(|| format!("{n} data files have damaged records, and the server does not start again before those are gone. {then}. The log says which they are"))
    }
    /// Remembers that a segment has a damaged record at `off`, and tells the operator the first time.
    pub(super) fn keep_hurt(&self, off: u64, h: Hurt) {
        let mut all = self.hurt.lock().unwrap();
        let live = h.live != 0;
        let known = all.iter().any(|x| x.seq == h.seq);
        all.retain(|x| x.seq != h.seq);
        all.push(h);
        drop(all);
        if !known {
            let way = match live {
                _ if self.log.replicated() => "as long as it is there. Empty this member's folder and let it copy the data from the others, or save what can be read with --repairTo <new directory>",
                true => "until the document is replaced or deleted by its _id, or all of the collection is deleted, after which the file is removed within seconds, or the data is repaired with --repairTo <new directory>",
                false => "until the data is repaired with --repairTo <new directory>",
            };
            let msg = format!("{} The cleaner leaves the file as it is. The server will not start again from these files {way}", self.told(off));
            crate::base::report::say('E', "STORAGE", &msg);
        }
    }
    /// Says which record is damaged, as far as that can be read.
    pub fn told(&self, off: u64) -> String {
        let at = format!("data file {:05}.seg is damaged at byte {}", off / crate::storage::log::SEG, off % crate::storage::log::SEG);
        let Some(r) = self.log.step(off) else { return at + "." };
        let ns = self.cat.read(None).unwrap().colls.values().find(|c| c.id == r.coll).map(|c| c.ns.clone());
        let id = readable_id(r.data);
        match (ns, id) {
            (Some(ns), Some(id)) => format!("{at}: a document of {ns}, probably the one with _id {id}."),
            (Some(ns), None) => format!("{at}: a record of {ns}."),
            _ => format!("{at}."),
        }
    }
}
/// The _id of a document that may be damaged.
pub(super) fn readable_id(doc: &[u8]) -> Option<String> {
    validate(doc).ok()?;
    get(doc, b"_id").map(|e| crate::types::show::json(&e))
}
/// A segment that could not be cleaned because of a damaged record.
pub(super) struct Hurt {
    pub(super) seq: u64,
    /// What was in use of it, and whether it was the oldest. It is looked at again when one of them has changed.
    pub(super) live: u32,
    pub(super) oldest: bool,
}
