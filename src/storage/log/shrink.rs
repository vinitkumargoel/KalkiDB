//! Packs the data files: all of them with `--compress`, and else those that hold mostly time series. Their readings differ so little that
//! they become a tenth of what they were, and MongoDB always compresses them. A segment is written as always, and packed once it is full and on disk, into a file of its own
//! that then takes the place of the old one. So a crash costs nothing, and backups keep the file they have. See packed.rs.
use super::pack;
use crate::base::{fail, sys};
use crate::base::sys::{FileExt, private};
use crate::types::bson::{rd32, rd64};
use std::io;
use std::collections::HashSet;
use std::fs::File;
use std::time::{Duration, Instant};
use super::{Log, RHDR, SEG, SHDR, SLOTS, SegInfo, rec_size};
use super::recover::header;
use std::sync::atomic::Ordering::*;
use crate::base::report::say;
use std::ffi::CStr;

/// The file that is being written.
pub(super) const NEW: &str = "packed.new";
/// Notes on a file that it would hardly get smaller: the number of its segment, as a file can be used again.
const DONE: &CStr = c"user.kalkidb.dense";
/// Places looked at to tell whether compressing is worth it, and the size of each.
const LOOKS: u64 = 16;
const LOOK: usize = 16 << 10;
const PAUSE: Duration = Duration::from_secs(1);
/// With so many full segments that are not packed (4 GB), it takes all threads even while clients write.
const BEHIND: usize = 64;

/// When nobody has written for so long, the newest segment ends early, so that it can be packed too: a small database would else
/// never get smaller. Not one that is nearly empty, and only while there are few that ended early, as each takes a slot of SLOTS.
const IDLE: Duration = if cfg!(feature = "tiny-segments") { Duration::from_secs(2) } else { Duration::from_secs(10) };
const LEAST: u64 = SEG / 16;
const EARLY: usize = 32;

/// How much of a segment is looked at to tell whose documents it holds.
const HEAD: usize = 1 << 20;
/// Gives the numbers of the collections whose segments are to be packed.
pub type Which<'a> = &'a dyn Fn() -> HashSet<u32>;

impl Log {
    /// Compresses full segments until the server stops. `which`: only those that mostly belong to these collections.
    pub fn shrink_loop(&self, which: Option<Which>) {
        // as long as there is nothing to do, nothing is taken for it
        while which.is_some_and(|w| w().is_empty()) {
            if self.stop.load(Relaxed) || self.gone() {
                return;
            }
            std::thread::sleep(PAUSE);
        }
        // Before the next line, as those who unpack for clients must not be as patient. An error comes again with the first segment.
        _ = self.packs.begin();
        if which.is_none() {
            self.drop_copies();
        }
        // Whoever serves a client goes first. The threads that this one starts are as patient.
        sys::patient(19);
        let (mut done, mut told) = (HashSet::new(), false);
        let busy = crate::storage::gate::counter();
        let mut quiet = (self.written(), Instant::now());
        while !self.stop.load(Relaxed) && !fail::failed() && !self.gone() {
            let next = self.next_to_shrink(&done);
            self.packing.store(next.is_some(), Relaxed);
            let Some((slot, seq, waiting)) = next else {
                let n = self.written();
                if n != quiet.0 {
                    quiet = (n, Instant::now());
                } else if quiet.1.elapsed() >= IDLE && self.may_end_early() && which.is_none_or(|_| self.is_to_pack(self.active_slot(), which)) {
                    // Whoever shuts the gate to copy the files waits for this. An error is one for whoever writes next to tell of.
                    crate::storage::gate::swift(&busy, || _ = (!crate::storage::gate::shut()).then(|| self.turn()));
                    // only what is on disk is packed, and nobody else will ask for that now
                    self.sync();
                    quiet.1 = Instant::now();
                }
                std::thread::sleep(PAUSE);
                continue;
            };
            if which.is_some() && !self.is_to_pack(slot, which) {
                done.insert(seq);
                continue;
            }
            match self.shrink(slot, seq, waiting > BEHIND) {
                Ok(true) => _ = done.insert(seq),
                Ok(false) => {}
                // there is little left: it goes on when some is free
                Err(e) if sys::no_space(&e) => (0..10).for_each(|_| self.nap(PAUSE)),
                // the cleaner was faster
                Err(e) if e.kind() == io::ErrorKind::NotFound => std::thread::sleep(PAUSE),
                Err(e) => {
                    // nothing is lost: the file is as it was
                    if !std::mem::replace(&mut told, true) {
                        say('W', "STORAGE", &format!("a data file could not be compressed and stays as it is: {slot:05}.seg: {e}"));
                    }
                    done.insert(seq);
                }
            }
            if done.len() > 2 * SLOTS {
                done.retain(|s| self.holds(*s));
            }
        }
    }
    fn nap(&self, time: Duration) {
        if !self.stop.load(Relaxed) {
            std::thread::sleep(time);
        }
    }
    /// Does more than half of what comes first in this segment belong to these collections?
    pub(super) fn is_to_pack(&self, slot: usize, which: Option<Which>) -> bool {
        let which = which.map(|w| w()).unwrap_or_default();
        if which.is_empty() {
            return false;
        }
        let mut b = vec![0; HEAD];
        let Ok(n) = File::open(self.path(slot)).and_then(|f| f.read_at(&mut b, SHDR)) else { return false };
        let (mut at, mut theirs, mut all) = (0, 0, 0);
        while let Some(h) = b[..n].get(at..at + RHDR) {
            let size = rec_size((rd32(h) & 0xFFF_FFFF) as usize) as usize;
            if rd32(h) == 0 {
                break;
            }
            all += size;
            theirs += if which.contains(&rd32(&h[4..])) { size } else { 0 };
            at += size;
        }
        theirs > all / 2
    }
    fn may_end_early(&self) -> bool {
        let newest = self.active_slot();
        let used = |s: &SegInfo| s.used.load(Relaxed) as u64;
        let few = |i: usize, s: &SegInfo| i != newest && s.seq.load(Acquire) != 0 && used(s) < SEG / 2;
        used(&self.segs[newest]) >= LEAST && self.segs.iter().enumerate().filter(|(i, s)| few(*i, s)).count() < EARLY
    }
    /// The oldest segment that is full, on disk and not about to be cleaned away, and how many there are.
    pub(super) fn next_to_shrink(&self, done: &HashSet<u64>) -> Option<(usize, u64, usize)> {
        let sure = self.listed.lock().unwrap().0;
        let all = self.segs.iter().enumerate().map(|(i, s)| (i, s, s.seq.load(Acquire)));
        let full = all.filter(|(i, s, seq)| *seq != 0 && *seq < sure && !done.contains(seq) && !self.packs.is_packed(*i) && s.live.load(Relaxed) > s.used.load(Relaxed) / 2);
        let mut n = 0;
        full.inspect(|_| n += 1).min_by_key(|x| x.2).map(|(i, _, seq)| (i, seq, n))
    }
    /// False: the server stops. `behind`: many more are waiting.
    pub(super) fn shrink(&self, slot: usize, seq: u64, behind: bool) -> io::Result<bool> {
        // not while a copy of it is made beside it
        let _alone = self.making.lock().unwrap();
        if self.packs.is_packed(slot) {
            return Ok(true);
        }
        let file = File::open(self.path(slot))?;
        if rd64(&header(&file)?[8..]) != seq || noted(&file) == Some(seq) {
            return Ok(true);
        }
        let len = file.metadata()?.len();
        let (mut size, mut out) = (0, vec![]);
        for i in 0..LOOKS {
            let at = len / LOOKS * i;
            let mut b = vec![0; LOOK.min((len - at) as usize)];
            file.read_exact_at(&mut b, at)?;
            out.clear();
            crate::base::compress::compress(crate::base::compress::ZSTD, &b, &mut out);
            size += out.len();
        }
        // not pictures and the like
        if size < LOOKS as usize * LOOK / 100 * 85 {
            let _work = crate::base::waits::work(crate::base::waits::Work::Compress);
            let new = self.dir.join(NEW);
            let threads = (std::thread::available_parallelism().map_or(1, |n| n.get()) - 1).clamp(1, 8);
            let stop = || self.stop.load(Relaxed) || self.gone();
            // Clients who write need the processor more. Unless so much waits that it would fill the disk.
            let mut last = self.written();
            let mut since = None;
            let now = || {
                let n = self.written();
                if n != std::mem::replace(&mut last, n) {
                    since = Some(Instant::now());
                }
                if !behind && since.is_some_and(|t: Instant| t.elapsed() < PAUSE) { 1 } else { threads }
            };
            let done = private(&new).and_then(|to| pack::write(&file, &to, stop, threads, now, &self.packs.last, true));
            let mut failed = None;
            match done {
                Ok(Some(pack)) => {
                    let format = header(&file)?[25];
                    // The cleaner must not delete the old file and use its slot again meanwhile.
                    let _still = self.reading.read().unwrap();
                    // Nor may a document in it be patched just now: what is new in it goes over the blocks from here on.
                    let _patches = self.patches.lock();
                    if self.segs[slot].seq.load(Acquire) == seq {
                        std::fs::rename(&new, self.path(slot))?;
                        self.packs.lay(slot, pack, format)?;
                        self.shrunk.fetch_add(1, Relaxed);
                        return Ok(true);
                    }
                }
                Ok(None) => {}
                Err(e) => failed = Some(e),
            }
            _ = std::fs::remove_file(&new);
            if let Some(e) = failed {
                return Err(e);
            }
            if stop() {
                return Ok(false);
            }
        }
        _ = note(&file, seq); // else it is looked at again after the next start
        Ok(true)
    }
}
fn noted(file: &File) -> Option<u64> {
    sys::noted(file, DONE).map(u64::from_le_bytes)
}
fn note(file: &File, seq: u64) -> io::Result<()> {
    sys::note(file, DONE, seq.to_le_bytes())
}
