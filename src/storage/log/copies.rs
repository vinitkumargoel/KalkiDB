//! Compressed copies for disks with an arm. Once the data has outgrown memory, most documents that a query wants from all over cost such a
//! disk a move of its arm, a hundredth of a second each. What is compressed stays in memory whole, or several times as much of it.
//! So full segments get a copy as `--compress` would write it (packed.rs), "<slot>.pak", and reads go there.
//!
//! The segment's own file stays as it is, and what is written goes there alone. Nothing is in a copy that isn't in the segment:
//! it can be deleted at any time, nobody waits for it to be on disk, older versions don't look at it, and where one is damaged the
//! segment is read. At its end, behind what packed.rs knows of: u64 chain of the segment, u64 hash over that and the sequence number.
use super::packed::Pack;
use super::recover::header;
use super::shrink::Which;
use super::{Log, SEG, SLOTS, pack, packed};
use crate::base::fail;
use crate::base::sys::{self, FileExt, private};
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

const TINY: bool = cfg!(feature = "tiny-segments");
const PAUSE: Duration = Duration::from_millis(if TINY { 20 } else { 500 });
/// Whoever writes more than this between two looks needs the disk and the cores for that.
const MUCH: u64 = 8 << 20;
/// The data comes first: a copy needs so much free room on the disk, and a part in so many of all.
const FREE: (u64, u64) = (4 << 30, 10);
/// So long a read takes only with an arm, or a disk far away.
const FAR: Duration = Duration::from_millis(2);
const END: usize = 16;

/// `features`: those of the copy. Versions that don't know STREAMS don't look at them, but they delete a copy whose seal is not as they expect.
fn seal(features: u32, seq: u64, chain: u64) -> [u8; END] {
    let mut b = [0; END];
    b[..8].copy_from_slice(&chain.to_le_bytes());
    let first = if features & packed::STREAMS != 0 { 11 } else { 10 };
    let sum = hash_bytes(first ^ seq, &b[..8]);
    b[8..].copy_from_slice(&sum.to_le_bytes());
    b
}

impl Log {
    fn copy_path(&self, slot: usize) -> PathBuf {
        self.dir.join(format!("{slot:05}.pak"))
    }
    pub(super) fn drop_copy(&self, slot: usize) {
        if self.copies.lock().unwrap().remove(&slot) {
            _ = std::fs::remove_file(self.copy_path(slot));
        }
    }
    /// Deletes all copies, for a server that doesn't use them. None is in use.
    pub(super) fn drop_copies(&self) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x == "pak") {
                _ = std::fs::remove_file(e.path());
            }
        }
    }
    /// Takes up the copies that are there, and deletes those of no use, also of what is to be packed itself.
    fn find_copies(&self, packs: Option<Which>) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            let Some(n) = name.to_string_lossy().strip_suffix(".pak").map(String::from) else { continue };
            let slot = n.parse().ok().filter(|s| *s < SLOTS && self.copy_path(*s) == e.path());
            if !slot.is_some_and(|s| !self.is_to_pack(s, packs) && self.take_copy(s).unwrap_or(false)) {
                _ = std::fs::remove_file(e.path());
            }
        }
    }
    /// False: it is not one of this segment.
    fn take_copy(&self, slot: usize) -> io::Result<bool> {
        let file = File::open(self.copy_path(slot))?;
        let h = header(&file)?;
        let Some(pack) = Pack::of(&file, &h)? else { return Ok(false) };
        let _still = self.reading.read().unwrap();
        let _patches = self.patches.lock();
        let s = &self.segs[slot];
        let seq = s.seq.load(Acquire);
        let mut end = [0; END];
        file.read_exact_at(&mut end, pack.size)?;
        let sure = self.listed.lock().unwrap().0;
        if seq == 0 || seq >= sure || rd64(&h[8..]) != seq || pack.len != s.used.load(Acquire) as u64 || end != seal(rd32(&h[26..]), seq, s.chain.load(Relaxed)) || self.packs.is_packed(slot) {
            return Ok(false);
        }
        self.packs.lay(slot, pack.beside(self.path(slot)), h[25])?;
        self.copies.lock().unwrap().insert(slot);
        Ok(true)
    }
    /// Makes copies until the server stops, once the data has outgrown memory, if the disk has an arm. `packs`: whose segments
    /// shrink_loop() packs meanwhile. They get none, as it leaves alone what has one.
    pub fn copy_loop(&self, packs: Option<Which>) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let pause = || std::thread::sleep(PAUSE);
        let none = HashSet::new();
        // None of what follows is of use to anyone else, and even a thread that waits is something.
        let first = loop {
            if self.stop.load(Relaxed) || self.gone() {
                return;
            }
            if (TINY || self.outgrown()) && let Some(first) = self.next_to_shrink(&none) {
                break first.0;
            }
            pause();
        };
        if !TINY && !self.is_far(first) {
            return self.drop_copies(); // made when the data lay on another disk
        }
        // Before the next line, as those who unpack for clients must not be as patient.
        if self.packs.begin().is_err() {
            return;
        }
        sys::patient(19);
        self.find_copies(packs);
        let (mut done, mut last, mut quiet) = (HashSet::new(), self.written(), 0);
        let mut lacked = super::memory::LACKED.load(Relaxed);
        while !self.stop.load(Relaxed) && !fail::failed() && !self.gone() {
            let wrote = self.written() - last;
            last += wrote;
            quiet = if wrote < MUCH { quiet + 1 } else { 0 };
            let room = || sys::disk(&self.dir).is_none_or(|d| d.2 > FREE.0.max(d.0 / FREE.1));
            let next = self.next_to_shrink(&done).filter(|_| TINY || quiet > 1 && room());
            self.packing.store(next.is_some(), Relaxed);
            let Some((slot, seq, _)) = next else {
                pause();
                continue;
            };
            if self.is_to_pack(slot, packs) {
                done.insert(seq);
                continue;
            }
            if super::memory::is_urgent() {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            let start = Instant::now();
            let busy = !TINY && super::memory::LACKED.load(Relaxed).wrapping_sub(lacked) > 4;
            let r = self.copy_one(slot, seq, busy);
            lacked = super::memory::LACKED.load(Relaxed);
            match r {
                Ok(true) => {}
                Err(e) if sys::no_space(&e) => (0..100).filter(|_| !self.stop.load(Relaxed)).for_each(|_| pause()),
                _ => _ = done.insert(seq),
            }
            if busy {
                // clients wait for the disk too
                let end = Instant::now() + start.elapsed();
                while Instant::now() < end && !self.stop.load(Relaxed) {
                    pause();
                }
            }
        }
    }
    /// Is there no longer room in memory for all documents beside what the server needs? Until then they are read faster from there.
    fn outgrown(&self) -> bool {
        let all = crate::base::work::machine();
        self.usage(&[]).0 + sys::own_memory() > all / 16 * 15
    }
    /// Does it take an arm's time to read something from all over this file?
    fn is_far(&self, slot: usize) -> bool {
        let mut took: Vec<Duration> = (0..9u64).filter_map(|i| sys::time_to_read(&self.path(slot), SEG / 9 * ((i * 4) % 9) / 4096 * 4096).ok()).collect();
        took.sort_unstable();
        took.get(took.len() / 2).is_some_and(|t| *t > FAR)
    }
    /// False: not worth it, or no longer wanted.
    fn copy_one(&self, slot: usize, seq: u64, busy: bool) -> io::Result<bool> {
        let _alone = self.making.lock().unwrap();
        let file = File::open(self.path(slot))?;
        let h = header(&file)?;
        if rd64(&h[8..]) != seq || rd32(&h[26..]) & packed::PACKED != 0 {
            return Ok(false);
        }
        let _work = crate::base::waits::work(crate::base::waits::Work::Compress);
        let (new, to) = (self.dir.join("copy.new"), self.copy_path(slot));
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
        let one = || if busy { (threads / 2).max(1) } else { threads };
        // all at once: piece by piece the arm would leave in between
        (0..SEG).step_by(1 << 20).for_each(|at| sys::read_soon(&file, at, 1 << 20));
        let out = private(&new)?;
        let done = pack::write(&file, &out, || self.stop.load(Relaxed) || self.gone(), threads, one, &self.packs.last, false);
        let chain = self.segs[slot].chain.load(Relaxed);
        let done = done.and_then(|p| if let Some(p) = &p { out.write_all_at(&seal(packed::STREAMS, seq, chain), p.size).map(|()| true) } else { Ok(false) });
        if !matches!(done, Ok(true)) {
            _ = std::fs::remove_file(&new);
            return done;
        }
        std::fs::rename(&new, &to)?;
        let r = self.take_copy(slot);
        if !matches!(r, Ok(true)) {
            _ = std::fs::remove_file(&to);
        } else if !TINY {
            // reads go to the copy from here on
            sys::drop_cache(&file, 0, 0);
        }
        r
    }
}
