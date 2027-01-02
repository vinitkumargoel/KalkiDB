//! Taking back the space of blobs that nobody needs.
//!
//! Each volume has a count of what it holds that is needed: pieces of whole blobs, and those of blobs that are still being written. A
//! volume goes when both are nothing, and for no other reason. One that is more than half dead, or less on a full disk, gets there by having its living pieces
//! written once more, at the end of the newest volume. The order makes that safe: the copies are on disk first, then the places change
//! in memory, all at once, and then the old volume goes. After a crash in between a piece is there twice, and a start takes one of them.
//!
//! All this is known in memory alone. A blob that was dropped comes back with a restart, as long as its volume is there, and the next
//! keep() finds it.
use super::volume::{HEAD, HEADER, PIECE, SIZE, Volume, record_size, sum};
use super::walk::Found;
use super::write::spare;
use super::{Blobs, Id, Known, Spot, packing};
use crate::base::report::say;
use crate::base::sys;
use crate::storage::gate;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// What keep() has done.
#[derive(Default, Debug, Clone, Copy)]
pub struct Kept {
    pub dropped: u64,
}
/// What volumes hold that is needed, and which of them takes new records.
#[derive(Default)]
pub(super) struct Needs {
    /// By volume. None: not counted yet, as after a start.
    vols: Option<HashMap<u64, Use>>,
    /// The volume at the end, which is never cleaned while it is that. None: nobody has written since the start, and the newest one
    /// may become it.
    pub(super) tail: Option<Option<u64>>,
    /// The highest id there was. A new one is higher, also when that volume is gone and the clock has been set back.
    pub(super) highest: u64,
    /// Blobs whose id doesn't tell when they were done: an upload that took long, or a blob that another member began. In the order in
    /// which they were done.
    late: VecDeque<(Instant, Id)>,
    /// A backup is on its way: so many bytes of each volume are in it (`hold`).
    saved: Option<HashMap<u64, u64>>,
    /// An upload waits for space.
    wanted: bool,
    /// Volumes with living pieces that can't be read. They stay, for whoever can still get something out of them.
    pub(super) stuck: HashSet<u64>,
    /// Since when there are some (drives.rs).
    pub(super) stuck_at: Option<Instant>,
    /// When volumes of which not all could be read were looked at once more (drives.rs).
    pub(super) doubted_at: Option<Instant>,
    /// Volumes that would hardly get smaller by compressing what is in them.
    pub(super) dense: HashSet<u64>,
    /// The volume at the end, and where it ended when that was looked at last.
    quiet: (u64, u64),
}
#[derive(Default, Clone, Copy)]
struct Use {
    /// Bytes of records that belong to whole blobs.
    live: u64,
    /// Records of blobs that are being written, or moved here.
    open: u32,
}
/// A blob is `late` when its id is older than this many seconds at its end. (In builds for tests, where an hour may last seconds: always.)
const LATE: u32 = if cfg!(debug_assertions) { 0 } else { 600 };
/// So long is a late one remembered. A scan of all cards takes less, and few members of a set are kept further behind.
pub const REMEMBERED: Duration = Duration::from_secs(8 * 86_400);
/// So many bytes are moved between two flushes. An upload that ends meanwhile waits for no more than that.
pub(super) const STEP: u64 = 4 * PIECE as u64;

/// A piece that has been written once more.
pub(super) struct Move {
    pub(super) id: Id,
    pub(super) n: u32,
    pub(super) from: Spot,
    pub(super) to: Spot,
}
impl Use {
    /// Bytes that go when this volume is written anew. Not the list at its end: its records need one there too.
    fn dead(&self, v: &Volume) -> u64 {
        (end_of(v) - HEADER).saturating_sub(self.live)
    }
}
impl Known {
    fn uses(&mut self) -> &mut HashMap<u64, Use> {
        self.needs.vols.get_or_insert_with(|| {
            let mut all: HashMap<u64, Use> = HashMap::new();
            for s in self.blobs.values().flat_map(|b| b.spots.iter()) {
                all.entry(s.vol).or_default().live += s.size();
            }
            all
        })
    }
    /// Bytes of all records that belong to whole blobs. The first time it counts them.
    pub(super) fn needed(&mut self) -> u64 {
        self.uses().values().fold(0, |a, u| a.wrapping_add(u.live))
    }
    /// The same and `bytes`, from the blobs themselves.
    pub(super) fn recount(&self) -> (u64, u64) {
        self.blobs.values().fold((0, 0), |a, b| (a.0 + b.spots.iter().map(Spot::size).sum::<u64>(), a.1 + b.len))
    }
    /// A record of a blob that is not whole yet has been written.
    pub(super) fn opened(&mut self, s: &Spot) {
        self.uses().entry(s.vol).or_default().open += 1;
    }
    /// These records belong to a whole blob now (`live`), or to none and never will.
    pub(super) fn settle(&mut self, spots: &[Spot], live: bool) {
        for s in spots {
            let u = self.uses().entry(s.vol).or_default();
            // (were a count ever wrong, it should wrap: then the volume stays, instead of going too early)
            u.open = u.open.wrapping_sub(1);
            u.live = u.live.wrapping_add(if live { s.size() } else { 0 });
        }
    }
    /// A whole blob doesn't need these any more.
    pub(super) fn release(&mut self, spots: &[Spot]) {
        for s in spots {
            let u = self.uses().entry(s.vol).or_default();
            u.live = u.live.wrapping_sub(s.size());
        }
    }
    /// Remembers when a blob was done, if its id doesn't say it.
    pub(super) fn done(&mut self, id: Id) {
        let now = Instant::now();
        if (crate::base::clock::now_ms() / 1000).abs_diff(second_of(&id) as i64) >= LATE as u64 {
            self.needs.late.push_back((now, id));
        }
        while self.needs.late.front().is_some_and(|x| now - x.0 > REMEMBERED) {
            self.needs.late.pop_front();
        }
    }
    /// Living bytes and open records in all volumes.
    #[cfg(test)]
    pub(super) fn counted(&mut self) -> (u64, u32) {
        self.uses().values().fold((0, 0), |a, u| (a.0 + u.live, a.1 + u.open))
    }
    /// The volume at the end, or the one that will be.
    pub(super) fn tail(&self) -> Option<u64> {
        self.needs.tail.unwrap_or_else(|| self.volumes.keys().max().copied())
    }
    /// The volumes that could be written anew, whether or not that wins anything, and how many bytes in each live.
    pub(super) fn movable(&mut self) -> Vec<(Arc<Volume>, u64)> {
        let tail = self.tail();
        let all: Vec<_> = self.volumes.values().filter(|v| Some(v.id) != tail && !v.doubt && !v.unsure.load(Acquire) && !self.needs.stuck.contains(&v.id) && !self.has_twins(v.id)).cloned().collect();
        all.into_iter().filter_map(|v| self.uses().get(&v.id).copied().filter(|u| u.open == 0 && u.live > 0).map(|u| (v, u.live))).collect()
    }
    fn dead(&mut self, vol: u64) -> bool {
        let u = self.uses().get(&vol).copied().unwrap_or_default();
        let dead = u.live == 0 && u.open == 0 && !self.has_twins(vol) && self.volumes.get(&vol).is_none_or(|v| !v.doubt && !v.unsure.load(Acquire));
        debug_assert!(!dead || !self.blobs.values().any(|b| b.spots.iter().any(|s| s.vol == vol)), "a volume counts as dead, but a blob lies in it");
        dead
    }
    /// Takes out those of these volumes that nobody needs. Their files are to be deleted.
    pub(super) fn take_dead(&mut self, vols: impl IntoIterator<Item = u64>) -> Vec<Arc<Volume>> {
        self.take_all_dead(vols, false)
    }
    /// The same. `now`: also those that a backup has still to fetch.
    fn take_all_dead(&mut self, vols: impl IntoIterator<Item = u64>, now: bool) -> Vec<Arc<Volume>> {
        let tail = self.tail();
        let dead: Vec<u64> = vols.into_iter().filter(|v| Some(*v) != tail && (now || self.is_saved(*v)) && self.volumes.contains_key(v) && self.dead(*v)).collect();
        dead.iter().filter_map(|v| self.take_out(*v)).collect()
    }
    /// Does no backup wait for this volume?
    fn is_saved(&self, vol: u64) -> bool {
        let Some(saved) = &self.needs.saved else { return true };
        self.volumes.get(&vol).is_none_or(|v| saved.get(&vol).is_some_and(|n| *n >= end_of(v)))
    }
    fn take_out(&mut self, vol: u64) -> Option<Arc<Volume>> {
        self.uses().remove(&vol);
        self.needs.stuck.remove(&vol);
        self.needs.dense.remove(&vol);
        self.needs.highest = self.needs.highest.max(vol);
        self.volumes.remove(&vol)
    }
    /// Are these records on disk?
    pub(super) fn safe(&self, spots: &[Spot]) -> bool {
        spots.iter().all(|s| self.volumes.get(&{ s.vol }).is_some_and(|v| v.synced() >= s.off as u64 + s.size()))
    }
}
impl Spot {
    /// Bytes of the whole record.
    pub(super) fn size(&self) -> u64 {
        record_size(self.stored as usize)
    }
}
/// Where the last record of a volume ends.
fn end_of(v: &Volume) -> u64 {
    if v.full() { v.records_end() } else { v.end() }
}
fn second_of(id: &Id) -> u32 {
    u32::from_be_bytes(id[..4].try_into().unwrap())
}
/// The volumes of these places, each once.
pub(super) fn volumes_of(spots: &[Spot]) -> HashSet<u64> {
    spots.iter().map(|s| s.vol).collect()
}
impl Blobs {
    /// How many blobs there are.
    pub fn count(&self) -> usize {
        self.known(|k| k.blobs.len())
    }
    /// Forgets blobs. Who reads one of them now may go on.
    pub fn remove(&self, ids: &[Id]) {
        self.not_lost(ids);
        self.forget(ids, |_, _| true);
    }
    /// Forgets those of these blobs that `f` allows, and deletes volumes in which nothing is left. How many blobs went.
    fn forget(&self, ids: &[Id], f: impl Fn(&Known, &Id) -> bool) -> u64 {
        let mut n = 0;
        // (not all at once, or readers would wait for long)
        for ids in ids.chunks(1000) {
            let (dead, tail) = self.known(|k| {
                let mut touched = HashSet::new();
                k.uses(); // counted while they are still there
                for id in ids {
                    if f(k, id)
                        && let Some(b) = k.blobs.remove(id)
                    {
                        k.bytes -= b.len;
                        k.release(&b.spots);
                        touched.extend(volumes_of(&b.spots));
                        n += 1;
                    }
                }
                let tail = k.tail().is_some_and(|t| touched.contains(&t));
                (k.take_dead(touched), tail)
            });
            _ = self.delete(dead); // tidy() tries again, and tells
            if tail {
                _ = self.delete_tail(PIECE as u64, false);
            }
        }
        n
    }
    /// Whoever knows the cards says that every blob that one of them names is here. So what can't be made out in the volumes was nobody's.
    pub fn all_there(&self) {
        self.known(|k| {
            k.volumes.values().for_each(|v| v.unsure.store(false, Release));
            k.rest.clear();
        });
        self.drives().iter().for_each(|d| d.all_there());
    }
    /// Forgets all blobs begun before `second` (since 1970), and done before it, that nobody needs. Those being written stay.
    pub fn keep(&self, needed: &dyn Fn(&Id) -> bool, second: u32) -> Kept {
        let age = Duration::from_secs((crate::base::clock::now_ms() / 1000 - second as i64).max(0) as u64);
        let (all, late) = self.known(|k| {
            let late: HashSet<Id> = k.needs.late.iter().rev().take_while(|x| x.0.elapsed() < age).map(|x| x.1).collect();
            (k.blobs.keys().copied().collect::<Vec<Id>>(), late)
        });
        let old: Vec<Id> = all.into_iter().filter(|id| second_of(id) < second && !late.contains(id) && !needed(id)).collect();
        Kept { dropped: self.forget(&old, |k, id| !k.open.contains(id)) }
    }
    /// Deletes the files of volumes that have been taken out. One that can't be deleted now comes back as a dead one.
    pub(super) fn delete(&self, dead: Vec<Arc<Volume>>) -> io::Result<()> {
        let (mut r, mut gone_now) = (Ok(()), vec![]);
        for v in dead {
            // (while somebody copies the data directory, nothing in it goes)
            let gone = if gate::shut() { Err(None) } else { v.file.remove(&v.path).map_err(Some) };
            match gone {
                Err(Some(e)) if e.kind() != io::ErrorKind::NotFound => {
                    self.known(|k| k.volumes.insert(v.id, v));
                    r = Err(e);
                }
                Err(None) => _ = self.known(|k| k.volumes.insert(v.id, v)),
                // (who still reads it has the file open, and closes it in the end)
                _ => gone_now.extend(Arc::try_unwrap(v).ok().and_then(|v| v.file.alone())),
            }
        }
        // where every byte is wanted, or a fork may have the same files open, all goes at once
        if !gone_now.is_empty() && !cfg!(any(feature = "embed", feature = "tiny-segments")) && !self.tight() {
            let work = move || gone_now.into_iter().for_each(sys::let_go_slowly);
            _ = std::thread::Builder::new().name("let-go".into()).stack_size(256 << 10).spawn(work);
        }
        r
    }
    /// Deletes the volume at the end too, if nothing in it is needed and it has so many bytes. The next upload begins a new one. Whoever
    /// writes to it at this moment keeps it. `now`: also if a backup has still to fetch it.
    fn delete_tail(&self, least: u64, now: bool) -> io::Result<()> {
        let Ok(mut t) = self.tail.try_lock() else { return Ok(()) };
        self.look(&mut t)?;
        let Some(v) = t.vol.clone().filter(|v| v.end() >= HEADER + least) else { return Ok(()) };
        let dead = self.known(|k| {
            let v = if (now || k.is_saved(v.id)) && k.dead(v.id) { k.take_out(v.id) } else { None };
            if v.is_some() {
                k.needs.tail = Some(None);
            }
            v
        });
        if dead.is_some() {
            t.vol = None;
        }
        drop(t);
        self.delete(dead.into_iter().collect())
    }
    /// For a backup of all changes, which comes some time behind them: `saved` says how many bytes of each volume it has. From here on, a
    /// volume that is not in it whole stays, also when nothing in it lives any more. Else a moment could not be restored at which one of
    /// its files was still there. On a full disk it goes all the same: uploads are worth more then. None: nobody waits.
    pub fn hold(&self, saved: Option<HashMap<u64, u64>>) {
        self.known(|k| k.needs.saved = saved);
    }
    /// Is there so little room that uploads are refused, or will be soon?
    pub fn tight(&self) -> bool {
        self.disk().is_ok_and(|d| d.is_some_and(|(all, free)| free < spare(all) + SIZE))
    }
    /// Wins space back, if there is enough to win: from one volume at the most. True: another call may find more. Called now and then
    /// from a thread of its own, by one at a time.
    pub fn tidy(&self) -> io::Result<bool> {
        self.known(|k| k.needs.wanted = false);
        let tight = self.tight();
        self.delete(self.known(|k| k.take_all_dead(k.volumes.keys().copied().collect::<Vec<_>>(), tight)))?;
        self.delete_tail(1, tight)?;
        if tight {
            self.end_tail()?;
        }
        packing::rest();
        let Some(v) = self.easiest(tight).map_or_else(|| self.loose(), |v| Ok(Some(v)))?.or_else(|| self.misplaced()) else { return Ok(false) };
        self.empty(&v, !tight)?;
        Ok(true)
    }
    /// The volume to write anew that takes the least writing. (If the disk was too full in the middle of one, that is the one to go on
    /// with.) On a full disk even a little is worth the work.
    fn easiest(&self, tight: bool) -> Option<Arc<Volume>> {
        let room = self.room_to_clean();
        let worth = |v: &Volume, u: Use| !v.doubt && !v.unsure.load(Acquire) && u.open == 0 && u.live > 0 && u.live <= room && u.dead(v) > if tight { u.live / 8 } else { u.live };
        self.known(|k| {
            let tail = k.tail();
            let all: Vec<_> = k.volumes.values().filter(|v| Some(v.id) != tail && !k.needs.stuck.contains(&v.id) && !k.has_twins(v.id)).cloned().collect();
            all.into_iter().map(|v| (k.uses().get(&v.id).copied().unwrap_or_default(), v)).filter(|(u, v)| worth(v, *u)).min_by_key(|(u, _)| u.live).map(|x| x.1)
        })
    }
    /// With `--compress`, the oldest volume that would get smaller now: it is from before, or there was no dictionary yet for what is in
    /// it. All of it is written anew then, just as if some were dead. The newest one only if nobody has written to it since the last call.
    fn loose(&self) -> io::Result<Option<Arc<Volume>>> {
        if !self.packs() {
            return Ok(None);
        }
        if self.learn() {
            self.known(|k| k.needs.dense.clear());
        }
        let room = self.room_to_clean();
        let quiet = self.known(|k| {
            let end = k.tail().and_then(|t| k.volumes.get(&t)).map_or((0, 0), |v| (v.id, v.end()));
            std::mem::replace(&mut k.needs.quiet, end) == end
        });
        loop {
            let (next, tail) = self.known(|k| {
                let tail = k.tail();
                let all: Vec<_> = k
                    .volumes
                    .values()
                    .filter(|v| !v.doubt && !v.unsure.load(Acquire) && (quiet || Some(v.id) != tail) && !k.needs.stuck.contains(&v.id) && !k.needs.dense.contains(&v.id) && !k.has_twins(v.id))
                    .cloned()
                    .collect();
                let fits = |v: &Arc<Volume>| k.uses().get(&v.id).is_some_and(|u| u.open == 0 && u.live > 0 && u.live <= room);
                (all.into_iter().filter(fits).min_by_key(|v| v.id), tail)
            });
            let Some(v) = next else { return Ok(None) };
            if !self.shrinks(&v) {
                self.known(|k| k.needs.dense.insert(v.id));
                continue;
            }
            // nothing more is added to it
            if tail == Some(v.id) {
                let mut t = self.tail.lock().unwrap();
                self.look(&mut t)?;
                if t.vol.as_ref().is_some_and(|t| t.id == v.id) {
                    self.close(&mut t)?;
                }
            }
            // (somebody has written to it at this moment: later)
            let still = self.known(|k| k.tail() != Some(v.id) && k.uses().get(&v.id).is_some_and(|u| u.open == 0));
            return Ok(still.then_some(v));
        }
    }
    /// Would the pieces in this volume take less room if they were written now? Some from all over it tell.
    fn shrinks(&self, v: &Volume) -> bool {
        const LOOKS: usize = 24;
        let Some(all) = self.pieces(v.id, 0, end_of(v), false) else { return false };
        let (mut was, mut is) = (0, 0);
        for p in all.iter().step_by(all.len().div_ceil(LOOKS).max(1)) {
            if let Ok(d) = v.piece(p.at, &p.id) {
                was += p.stored as usize;
                is += self.pack(&d, packing::FAST, false).0.map_or(d.len(), |z| z.len() - HEAD).min(p.stored as usize);
            }
        }
        is < was / 100 * 85
    }
    /// The disk is full for an upload. True: tidy() can win space, and has been asked to.
    pub(super) fn wants_room(&self) -> bool {
        if gate::shut() {
            return false;
        }
        let some = self.easiest(true).is_some();
        self.known(|k| {
            let (tail, all) = (k.tail(), k.volumes.keys().copied().collect::<Vec<_>>());
            k.needs.wanted = some || all.into_iter().any(|v| Some(v) != tail && k.dead(v));
            k.needs.wanted
        })
    }
    /// Does an upload wait for tidy()?
    pub fn wanted(&self) -> bool {
        self.known(|k| k.needs.wanted)
    }
    /// On a full disk nothing is added to the last volume, so what is dead in it would stay for ever. It ends here if that is much, and
    /// is cleaned like the others then.
    fn end_tail(&self) -> io::Result<()> {
        let mut t = self.tail.lock().unwrap();
        self.look(&mut t)?;
        let Some(v) = &t.vol else { return Ok(()) };
        let u = self.known(|k| k.uses().get(&v.id).copied().unwrap_or_default());
        if u.open == 0 && u.dead(v) > SIZE / 8 { self.close(&mut t) } else { Ok(()) }
    }
    /// Writes what lives in a volume once more, and deletes it. `gently`: so that others hardly notice.
    fn empty(&self, v: &Arc<Volume>, gently: bool) -> io::Result<()> {
        let mut off = HEADER;
        loop {
            let start = Instant::now();
            let mut moved = vec![];
            let more = self.copy_some(v, &mut off, &mut moved);
            // (what has been copied counts, also if the next piece could not be)
            self.change_places(moved)?;
            if !more? {
                break;
            }
            if gate::shut() {
                return Ok(());
            }
            if gently {
                std::thread::sleep((start.elapsed() * 2).min(Duration::from_secs(1)));
            }
        }
        let left = self.known(|k| k.volumes.contains_key(&v.id) && !k.dead(v.id) && k.needs.stuck.insert(v.id));
        if left {
            say('W', "STORAGE", &format!("{} has damaged parts. What could be read has been moved, and the file stays as it is", v.path.display()));
        }
        Ok(())
    }
    /// Copies the next living pieces from `off` on. False: there are no more. (What can't be read stays where it is, and keeps its volume.)
    fn copy_some(&self, v: &Arc<Volume>, off: &mut u64, moved: &mut Vec<Move>) -> io::Result<bool> {
        let (mut found, mut bytes) = (vec![], 0);
        let end = end_of(v);
        *off = v.walk(*off, end, false, &mut |f| {
            if let Found::Good(at, h) = f {
                let from = Spot::of(v.id, at, &h);
                if self.known(|k| k.blobs.get(&h.id).is_some_and(|b| b.spots.get(h.n as usize) == Some(&from))) {
                    found.push((h, from));
                    bytes += h.size();
                }
            }
            bytes < STEP
        });
        for (h, from) in found {
            // (one with a dictionary gets that of the volume it goes to)
            if let Ok((mut h, mut b)) = v.portable(from.off as u64, &h.id) {
                let mut with = None;
                // (the old one goes, so the new one is compared with it)
                if self.packs()
                    && let Ok(d) = if h.raw == 0 { Ok(b.clone()) } else { v.piece(from.off as u64, &h.id) }
                    && let (Some(z), s) = self.pack(&d, packing::WELL, true)
                    && z.len() - HEAD < b.len()
                {
                    (h.raw, h.len, h.sum) = (d.len() as u32, (z.len() - HEAD) as u32, sum(&z[HEAD..]));
                    (b, with) = (z[HEAD..].to_vec(), s);
                }
                moved.push(Move { id: h.id, n: h.n, from, to: self.append_record(h, &mut [&[0; HEAD][..], &b].concat(), true, with.as_deref())? });
            }
        }
        Ok(*off < end)
    }
    /// From here on the copies count, once they are on disk. Whoever reads the old ones has their volume open.
    pub(super) fn change_places(&self, mut moved: Vec<Move>) -> io::Result<()> {
        if moved.is_empty() {
            return Ok(());
        }
        moved.sort_by_key(|m| m.id);
        let r = self.flush();
        let (dead, safe) = self.known(|k| {
            let safe = r.is_ok() && k.safe(&moved.iter().map(|m| m.to).collect::<Vec<_>>());
            for all in moved.chunk_by(|a, b| a.id == b.id) {
                let mut spots = k.blobs.get(&all[0].id).map_or(vec![], |b| b.spots.to_vec());
                for m in all {
                    // (it may have been deleted meanwhile)
                    let live = safe && spots.get(m.n as usize) == Some(&m.from);
                    k.settle(&[m.to], live);
                    if live {
                        k.release(&[m.from]);
                        spots[m.n as usize] = m.to;
                    }
                }
                if let Some(b) = k.blobs.get_mut(&all[0].id) {
                    b.spots = spots.into();
                }
            }
            (k.take_dead(volumes_of(&moved.iter().flat_map(|m| [m.from, m.to]).collect::<Vec<_>>())), safe)
        });
        self.delete(dead)?;
        r?;
        if safe { Ok(()) } else { Err(unsafe_volume()) }
    }
}
/// A volume could not be flushed. What was written to it since may be gone, even if a second flush says that all is well.
pub(super) fn unsafe_volume() -> io::Error {
    io::Error::other("a volume of files could not be written to disk")
}
