//! Opening data files without reading them.
//!
//! A server that stops in good order notes what a start would find out by reading all of its files (see saved.rs). The next one believes
//! it if every file is still the one it was: its length and the time of its last change say so. Else it reads everything, as ever.
//!
//! What this start leaves out is made up for later: chores() has the segments looked through that nobody has checked for long.
use crate::base::err::Res;
use super::recover::{header, segments};
use crate::base::lock::Mutex;
use crate::base::sys::names;
use std::io;
use std::fs::File;
use std::path::Path;
use crate::base::sys::{self, FileExt};
use crate::types::bson::rd32;
use std::sync::atomic::{AtomicU32, Ordering::*};
use super::{Log, RHDR, SEG, SHDR, SLOTS, SegInfo, packed, shrink};
use super::list::list_sum;
use super::map::SPARE;
use super::memory::in_memory;
use super::record::{Stamp, rec_size};
use crate::storage::lazy::{long, num};

/// Length and time of the last change.
pub fn sign(m: &std::fs::Metadata) -> [u64; 2] {
    let time = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    [m.len(), time.map_or(0, |t| t.as_nanos() as u64)]
}
fn now() -> u64 {
    crate::base::clock::now_ms() as u64 / 1000
}
/// Segments are read again after so many seconds.
const WEEK: u64 = if cfg!(feature = "tiny-segments") { 0 } else { 7 * 86400 };
/// What is read of them each time.
const STEP: u64 = 16 << 20;

impl Log {
    /// What the next start needs to know. Everything is on disk, and nobody writes any more. None: something else is going on.
    pub fn facts(&self) -> io::Result<Option<Vec<u8>>> {
        let t = self.tail.lock().unwrap();
        if self.synced() < self.written() || self.gone() || !t.left.is_empty() || !t.sealed.is_empty() {
            return Ok(None);
        }
        if t.seq > 0 && names(&t.file)? < 2 && t.file.metadata()?.len() > t.pos + SPARE {
            // The next start would, and then it would be another file for the one after it. A little room stays, as the disk may be full by
            // then, and even what makes room has to be written down.
            t.file.set_len(t.alloc.min(t.pos + SPARE).max(t.pos))?;
            t.file.sync_all()?;
        }
        let mut o = vec![];
        let mut put = |x: u64| o.extend_from_slice(&x.to_le_bytes());
        let has = self.has_list.load(Relaxed);
        let listed = *self.listed.lock().unwrap();
        let list = if has { sign(&std::fs::metadata(self.dir.join("list"))?) } else { [0; 2] };
        [has as u64, listed.0, listed.1, list[0], list[1]].into_iter().for_each(&mut put);
        [t.last.ts, t.last.wall as u64, t.last.term as u64, t.last.flags as u64, t.seq, t.slot as u64, t.pos, t.old as u64].into_iter().for_each(&mut put);
        let marks = self.marks.lock().unwrap();
        put(marks.len() as u64);
        marks.iter().flat_map(|m| [m.0, m.1]).for_each(&mut put);
        let all: Vec<(usize, &SegInfo)> = self.segs.iter().enumerate().filter(|(_, s)| s.seq.load(Acquire) != 0).collect();
        put(all.len() as u64);
        for (slot, s) in all {
            let [len, time] = sign(&std::fs::metadata(self.path(slot))?);
            let kind = (self.packs.is_packed(slot) && !self.copies.lock().unwrap().contains(&slot)) as u64 | (s.sums.load(Relaxed) as u64) << 8;
            let two = |a: &AtomicU32, b: &AtomicU32| a.load(Relaxed) as u64 | (b.load(Relaxed) as u64) << 32;
            [slot as u64, s.seq.load(Relaxed), len, time, two(&s.used, &s.live), two(&s.tomb, &s.entries), s.chain.load(Relaxed), kind, s.checked.load(Relaxed)].into_iter().for_each(&mut put);
        }
        Ok(Some(o))
    }
    /// Opens the directory by what facts() said. None: it is not as it was then. Nothing has been changed in that case.
    pub fn open_known(dir: &Path, b: &mut &[u8]) -> io::Result<Option<Log>> {
        let Some(k) = Known::read(b) else { return Ok(None) };
        let list = match std::fs::metadata(dir.join("list")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            m => Some(sign(&m?)),
        };
        let mut there: Vec<usize> = segments(dir)?.into_iter().map(|s| s.0).filter(|s| *s < SLOTS).collect();
        there.sort_unstable();
        if list != k.list || !there.iter().copied().eq(k.segs.iter().map(|s| s.slot)) {
            return Ok(None);
        }
        let mut files = Vec::with_capacity(there.len());
        for s in &k.segs {
            let f = File::options().read(true).write(true).open(dir.join(format!("{:05}.seg", s.slot)))?;
            if sign(&f.metadata()?) != s.sign {
                return Ok(None);
            }
            files.push(f);
        }
        let mut log = Log::blank(dir.into())?;
        if there.last().is_some_and(|s| *s >= log.slots) {
            return Ok(None); // less address space than last time: the usual way says so
        }
        let mut last = None;
        let mut taken = vec![false; SLOTS];
        for (s, f) in k.segs.iter().zip(files) {
            if s.packed { _ = log.mount(s.slot, &f)? } else { log.map(s.slot, &f, 0, SEG)? }
            let i = &log.segs[s.slot];
            for (a, n) in [(&i.used, s.used), (&i.live, s.live), (&i.tomb, s.tomb), (&i.entries, s.entries)] {
                a.store(n, Relaxed);
            }
            i.sums.store(s.sums, Relaxed);
            i.chain.store(s.chain, Relaxed);
            i.checked.store(s.checked, Relaxed);
            i.seq.store(s.seq, Relaxed);
            i.unsure.store(true, Relaxed);
            taken[s.slot] = true;
            if s.seq == k.seq {
                last = Some((s.slot, s.seq, k.pos, f));
            }
        }
        if last.as_ref().map_or(0, |l| l.0) != k.slot || last.is_none() && !taken.iter().all(|t| !t) {
            return Ok(None);
        }
        #[cfg(feature = "embed")]
        crate::base::fail::watch(log.base, SEG as usize * log.slots, super::unreadable);
        log.has_list.store(k.list.is_some(), Relaxed);
        log.list_sum.store(list_sum(dir), Relaxed);
        *log.listed.get_mut().unwrap() = k.listed;
        if let Some((slot, seq, ..)) = &last {
            log.newest.store(seq * SLOTS as u64 + *slot as u64, Relaxed);
        }
        let last = last.map(|(slot, seq, pos, f)| Ok::<_, io::Error>((slot, seq, pos, log.own_file(slot, f, pos, true)?))).transpose()?;
        _ = std::fs::remove_file(log.dir.join(shrink::NEW));
        log.packs.lenient.store(false, Relaxed);
        log.marks = Mutex::new(k.marks);
        log.go_on(last, &taken, k.newest, Some(k.old))?;
        // Nothing has been read yet. But the system may still have it from before, and then nobody needs to look first.
        log.cold.store(if log.lacks_some(now()) == Some(false) { 0 } else { super::memory::COLD }, Relaxed);
        Ok(Some(log))
    }
    /// Is there a segment whose documents are read and checked one by one, because all of it has not been checked yet?
    pub fn awaits_check(&self) -> bool {
        self.segs.iter().any(|s| s.unsure.load(Relaxed) && s.asked.load(Relaxed))
    }
    /// Reads some more of the segments that were last checked long ago. Returns where there is damage.
    pub fn check_some(&self) -> Option<u64> {
        let mut at = self.checking.lock().unwrap();
        let _still = self.reading.read().unwrap();
        let there = |x: &(usize, u64, u64)| self.segs[x.0].seq.load(Acquire) == x.1;
        let (slot, seq, mut pos) = at.take().filter(there).or_else(|| {
            let now = now();
            let asked = |s: &SegInfo| s.unsure.load(Relaxed) && s.asked.load(Relaxed);
            let old = |s: &SegInfo| s.seq.load(Acquire) != 0 && (asked(s) || s.checked.load(Relaxed) + WEEK < now);
            let (i, s) = self.segs.iter().enumerate().filter(|(_, s)| old(s)).min_by_key(|(_, s)| (!asked(s), s.checked.load(Relaxed)))?;
            Some((i, s.seq.load(Acquire), SHDR))
        })?;
        let bad = self.check_part(slot, seq, &mut pos);
        if bad.is_none() && pos < self.segs[slot].used.load(Acquire) as u64 {
            *at = Some((slot, seq, pos));
        }
        bad
    }
    /// Checks all segments now that nobody has looked through since the start, and those whose file `also` names. Returns where there is damage.
    /// `go` may end it.
    pub fn check_all(&self, also: &dyn Fn(&Path) -> bool, go: &dyn Fn() -> Res<()>) -> Res<Option<u64>> {
        for (slot, s) in self.segs.iter().enumerate() {
            let seq = s.seq.load(Acquire);
            let (mut pos, end) = (SHDR, s.used.load(Acquire) as u64);
            let also = seq != 0 && also(&self.path(slot));
            while seq != 0 && (s.unsure.load(Relaxed) || also && pos < end) {
                go()?;
                let _still = self.reading.read().unwrap();
                if s.seq.load(Acquire) != seq {
                    break;
                }
                if let Some(bad) = self.check_part(slot, seq, &mut pos) {
                    return Ok(Some(bad));
                }
            }
        }
        Ok(None)
    }
    /// Checks some of a segment from `pos` on, which moves. Returns where there is damage. Hold `reading`.
    fn check_part(&self, slot: usize, seq: u64, at: &mut u64) -> Option<u64> {
        let end = self.segs[slot].used.load(Acquire) as u64;
        let (from, first) = (*at, slot as u64 * SEG);
        // reads go to the copy, so nobody else would find out about the file itself
        if self.copies.lock().unwrap().contains(&slot) {
            let r = self.check_file(slot, at, end.min(from + STEP));
            if r.is_err() || *at >= end {
                self.checked(slot);
            }
            return r.err().map(|bad| first + bad);
        }
        let mut pos = from;
        // what is not in memory now need not be there afterwards
        let away = self.is_wide() && !in_memory(self.addr(first + from) as usize, 1);
        self.prefetch(first + from, STEP.min(end.saturating_sub(from)) as usize);
        while pos < end && pos - from < STEP {
            if !self.intact(first + pos) {
                self.segs[slot].checked.store(now(), Relaxed); // once is enough to say
                self.segs[slot].asked.store(false, Relaxed); // (its documents are still checked one by one)
                return Some(first + pos);
            }
            pos += self.rec(first + pos).size;
        }
        if away && seq != self.newest_seq() && let Ok(f) = File::open(self.path(slot)) {
            let from = from.next_multiple_of(4096);
            self.forget(slot, &f, from, (pos & !4095).saturating_sub(from));
        }
        *at = pos;
        if pos >= end {
            self.checked(slot);
        }
        None
    }
    /// Checks the records of a segment's file from `pos` on that begin before `upto`. Err: where it is damaged.
    fn check_file(&self, slot: usize, pos: &mut u64, upto: u64) -> Result<(), u64> {
        let Ok(file) = File::open(self.path(slot)) else { return Err(*pos) };
        let Ok(h) = header(&file) else { return Err(0) };
        let sum = packed::sum_by(h[25]);
        // (as much as the disk brings in one go; the system need not keep it)
        const LOT: usize = 1 << 20;
        let (mut b, mut at) = (vec![], *pos);
        while *pos < upto {
            let have = |b: &Vec<u8>, at: u64, n: usize| *pos >= at && (*pos - at) as usize + n <= b.len();
            let need = if have(&b, at, RHDR) { rec_size((rd32(&b[(*pos - at) as usize..]) & 0xFFF_FFFF) as usize) as usize } else { RHDR };
            if !have(&b, at, need) {
                at = *pos;
                b.resize(need.max(LOT).min(SEG as usize), 0);
                let mut n = 0;
                while n < b.len() {
                    match file.read_at(&mut b[n..], at + n as u64) {
                        Ok(0) => break,
                        Ok(k) => n += k,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                b.truncate(n);
                if n < need {
                    return Err(*pos);
                }
                continue;
            }
            let r = &b[(*pos - at) as usize..];
            if sum(r) != Some(rd32(&r[12..])) {
                return Err(*pos);
            }
            *pos += need as u64;
        }
        sys::drop_cache(&file, 0, 0);
        Ok(())
    }
    /// All of a segment has just been checked, or written.
    pub(super) fn checked(&self, slot: usize) {
        self.segs[slot].checked.store(now(), Relaxed);
        self.segs[slot].unsure.store(false, Relaxed);
    }
}
struct Seg {
    slot: usize,
    seq: u64,
    sign: [u64; 2],
    used: u32,
    live: u32,
    tomb: u32,
    entries: u32,
    chain: u64,
    packed: bool,
    sums: u8,
    checked: u64,
}
/// What facts() wrote.
struct Known {
    list: Option<[u64; 2]>,
    listed: (u64, u64),
    newest: Stamp,
    seq: u64,
    slot: usize,
    pos: u64,
    old: bool,
    marks: Vec<(u64, u64)>,
    segs: Vec<Seg>,
}
impl Known {
    fn read(b: &mut &[u8]) -> Option<Known> {
        let [has, end, at, len, time] = [long(b)?, long(b)?, long(b)?, long(b)?, long(b)?];
        let newest = Stamp { ts: long(b)?, wall: long(b)? as i64, term: long(b)? as u32, flags: long(b)? as u32 };
        let [seq, slot, pos, old] = [long(b)?, long(b)?, long(b)?, long(b)?];
        let marks = (0..long(b)?).map(|_| Some((long(b)?, long(b)?))).collect::<Option<_>>()?;
        let segs = (0..long(b)?).map(|_| {
            let (slot, seq, sign) = (long(b)? as usize, long(b)?, [long(b)?, long(b)?]);
            let [used, live, tomb, entries] = [num(b)?, num(b)?, num(b)?, num(b)?];
            let (chain, kind) = (long(b)?, long(b)?);
            Some(Seg { slot, seq, sign, used, live, tomb, entries, chain, packed: kind & 1 != 0, sums: (kind >> 8) as u8, checked: long(b)? })
        });
        let segs = segs.collect::<Option<_>>()?;
        Some(Known { list: (has == 1).then_some([len, time]), listed: (end, at), newest, seq, slot: slot as usize, pos, old: old == 1, marks, segs })
    }
}
