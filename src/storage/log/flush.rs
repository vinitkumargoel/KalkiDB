//! From the window to the file, and from there to the disk.
use crate::base::{fail, sys};
use crate::base::sys::{FileExt, names};
use std::io;
use std::fs::File;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};
use super::{CHUNK, FILL, Log, Part, SEG, SHDR, SPINS, STANDS};
use super::append::Tail;
use super::memory::{COLD, millis, waited};
use std::sync::atomic::Ordering::*;

/// What the sync thread is asked for.
#[derive(Default)]
pub(super) struct Asks {
    /// How far the log is to get on disk.
    upto: u64,
    /// How many have asked since the last flush that it made began, and for how many it waits.
    n: u32,
    enough: u32,
}
/// Has a segment that is longer than its records say where they end, in case a crash came before roll() could do it. The header of the
/// next segment says it too, but that one may be cleaned away, which must find this on disk.
pub(super) fn note_end(file: &File, end: u64) -> io::Result<()> {
    let mut there = [0; 4];
    file.read_exact_at(&mut there, 44)?;
    if u32::from_le_bytes(there) as u64 != end {
        file.write_all_at(&(end as u32).to_le_bytes(), 44)?;
        file.sync_all()?;
    }
    Ok(())
}
impl Log {
    pub fn written(&self) -> u64 {
        self.written.load(Acquire)
    }
    /// Hands everything written so far to the files, where it survives this process. Call before telling anyone of a write.
    pub fn push(&self) {
        let upto = self.written();
        if self.pushed.load(Acquire) >= upto {
            return;
        }
        self.push_with(self.push_lock.lock().unwrap(), upto);
    }
    /// The same, once so many bytes wait for it: until then they take memory.
    #[inline]
    pub fn push_from(&self, bytes: u64) {
        // another thread may append and push between the two reads
        if self.written().saturating_sub(self.pushed.load(Acquire)) > bytes {
            self.push();
        }
    }
    /// Whoever writes so much may have to get room in the files first, or to wait for someone who does.
    pub fn short_of_room(&self, bytes: usize) -> bool {
        self.written.load(Relaxed) + 2 * bytes as u64 + (512 << 10) > self.room.load(Relaxed) || self.holding.load(Relaxed) != 0
    }
    pub fn all_pushed(&self) -> bool {
        self.pushed.load(Acquire) >= self.written()
    }
    /// Does the disk stand still?
    pub fn stands(&self) -> bool {
        self.standing.load(Relaxed)
    }
    /// The same for a network thread, whose other clients wait meanwhile. False: another thread is at it and gets nowhere,
    /// because the disk stands still.
    pub fn push_soon(&self) -> bool {
        let upto = self.written();
        if self.pushed.load(Acquire) >= upto {
            return true;
        }
        let mut start = None;
        loop {
            if let Ok(one) = self.push_lock.try_lock() {
                self.push_with(one, upto);
                return true;
            }
            // Which takes some microseconds as a rule. Once it has not, nobody waits until it is over.
            if self.standing.load(Relaxed) {
                return false;
            }
            if start.get_or_insert_with(Instant::now).elapsed() > STANDS {
                self.standing.store(true, Relaxed);
                return false;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
    fn push_with(&self, _one: MutexGuard<()>, upto: u64) {
        if self.pushed.load(Acquire) >= upto {
            return; // the one before took ours along
        }
        let (parts, upto) = {
            let mut t = self.tail.lock().unwrap();
            let mut p = std::mem::take(&mut t.left);
            if t.pushed < t.pos {
                p.push(Part { file: t.file.clone(), slot: t.slot, from: t.pushed, to: t.pos, last: false });
                t.pushed = t.pos;
            }
            t.pushed_ts = t.last.ts;
            (p, self.written())
        };
        // Asked only now: whoever failed while it had the log, or wrote what it could not read, did so before this.
        if fail::over() {
            return;
        }
        let run = || -> io::Result<()> {
            // (else they are there already)
            for p in parts.iter().filter(|_| !sys::DIRECT) {
                if p.from == SHDR {
                    // The disk may write the pages of records before that of the header. After a power cut a file with something in it and no
                    // header is taken for a damaged one, so the header goes first.
                    p.file.sync_data()?;
                }
                p.file.write_all_at(self.bytes(p.slot, p.from, p.to), p.from)?;
                let (a, b) = (p.from / CHUNK * CHUNK, if p.last { SEG } else { p.to / CHUNK * CHUNK });
                if a < b {
                    if !self.map_patched(p.slot, &p.file, a, b)? {
                        self.map(p.slot, &p.file, a, b)?;
                    }
                    self.window.covered(self.addr(p.slot as u64 * SEG + a), (b - a) as usize);
                }
                if p.last {
                    self.segs[p.slot].shown.store(true, Release);
                }
            }
            Ok(())
        };
        self.pushing.store(millis(), Relaxed);
        let r = run();
        self.pushing.store(0, Relaxed);
        if let Err(e) = r {
            return fail::leave(format_args!("writing the data files failed: {e}"));
        }
        self.pushed.store(upto, Release);
        if self.standing.load(Relaxed) {
            self.standing.store(false, Relaxed);
        }
    }
    pub fn synced(&self) -> u64 {
        self.synced.load(Acquire)
    }
    /// Puts everything written so far on disk. After a failed flush the data's state is unknown: see fail.rs.
    pub fn sync(&self) {
        self.sync_to();
    }
    /// The same for one who only needs what was written up to `lsn`. Of many who wait here at once, all whose writes went along with the
    /// flush of the first go on, instead of each making one of its own for what others have written since.
    pub fn sync_past(&self, lsn: u64) {
        let one = self.sync_lock.lock().unwrap();
        if self.synced() < lsn {
            self.sync_with(one);
        }
    }
    /// The same as sync() for a network thread, unless others are at it for longer than `most`.
    pub fn sync_soon(&self, most: Duration) {
        let start = Instant::now();
        while !self.standing.load(Relaxed) {
            if let Ok(one) = self.sync_lock.try_lock() {
                self.sync_with(one);
                return;
            }
            if start.elapsed() > most {
                return;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
    /// The same as sync(). Returns how far the log is on disk for certain: sequence number, position.
    pub(super) fn sync_to(&self) -> (u64, u64) {
        self.sync_with(self.sync_lock.lock().unwrap())
    }
    fn sync_with(&self, _one: MutexGuard<()>) -> (u64, u64) {
        let (sealed, (slot, active), dir, upto, ts, at) = loop {
            self.push();
            let _still = self.push_lock.lock().unwrap();
            let mut t = self.tail.lock().unwrap();
            // (what is left may be empty: the segment was full, and the record that was to begin the next one was refused)
            if !t.left.is_empty() && self.pushed.load(Acquire) < self.written() {
                continue; // a segment filled up since the push
            }
            let upto = self.pushed.load(Acquire);
            let zeros = self.zeros(&t, upto);
            let all = (std::mem::take(&mut t.sealed), (t.slot, t.file.clone()), std::mem::take(&mut t.dir_dirty), upto, t.pushed_ts, (t.seq, t.pushed));
            drop(t);
            if let Some((from, to)) = zeros {
                self.fill(&all.1.1, from, to);
            }
            break all;
        };
        if fail::over() {
            return at;
        }
        let stopping = self.stop.load(Relaxed);
        if self.gone() {
            return at;
        }
        if at.0 == 0 || self.synced() >= upto && sealed.is_empty() && !stopping {
            return at;
        }
        let _work = crate::base::waits::work(crate::base::waits::Work::Flush);
        let mark = !sealed.is_empty() || stopping;
        self.flushing.store(millis(), Relaxed);
        let start = Instant::now();
        let run = || -> io::Result<()> {
            for (slot, f, next) in sealed {
                self.flush_map(slot)?;
                f.sync_all()?;
                // reaches the disk with that segment, below
                next.write_all_at(&[1], 40)?;
            }
            if dir {
                self.with_handle(|| sys::sync_dir(&self.dir))?;
            }
            self.flush_map(slot)?;
            active.sync_data()?;
            if mark {
                *self.owed.lock().unwrap() = Some(at);
                if stopping || self.took.load(Relaxed) < SPINS {
                    self.owe()?;
                }
            }
            Ok(())
        };
        let r = run();
        self.flushing.store(0, Relaxed);
        self.took.store(start.elapsed().as_micros() as u64, Relaxed);
        // a folder that is deleted under a running server takes writes until the next start, which finds nothing
        if names(&active).is_ok_and(|n| n == 0) {
            self.deleted();
            return at;
        }
        if let Err(e) = r {
            _ = std::fs::File::create(self.dir.join(super::list::UNSURE)); // for the next start, see settle()
            fail::leave(format_args!("flushing to disk failed: {e}"));
            return at;
        }
        // (the list was written above when the server stops)
        if stopping && self.owed.lock().unwrap().is_none() { self.forget_reached() } else { self.note_reached(at) }
        self.fsyncs.fetch_add(1, Relaxed);
        self.safe_ts.fetch_max(ts, Release);
        self.synced.store(upto, SeqCst);
        // whoever flushed, those that wait for it hear of it from the sync thread
        drop(self.want.lock().unwrap());
        self.wake.notify_one();
        at
    }
    /// Brings the file "list" up to date after segments got full. An older one is still right, it only knows less. That is why a
    /// slow disk gets a new one once a second at most: its arm goes three times to other places for one, and while much is written,
    /// several segments may get full in that time.
    fn owe(&self) -> io::Result<()> {
        let Some(at) = self.owed.lock().unwrap().take() else { return Ok(()) };
        match self.write_list(Some(at)) {
            // the data has its room
            Err(e) if sys::no_space(&e) => {
                eprintln!("the disk is full: the list of data files is not up to date");
                self.owed.lock().unwrap().get_or_insert(at);
                Ok(())
            }
            r => r,
        }
    }
    /// Which part of the newest segment should get zeros with the flush that is about to begin.
    ///
    /// Its room is reserved, but the first write to a block of it changes what the file system has noted about the file. So the
    /// flush has to write that down too, somewhere else on the disk, and wait for it: a hard disk turns three or four times instead
    /// of once. When zeros have been written there before, many at a time, only the records themselves are left to write.
    /// Whoever reads the file finds zeros there either way. This is only for a slow disk, and for flushes so small that the zeros last for some.
    fn zeros(&self, t: &Tail, upto: u64) -> Option<(u64, u64)> {
        let new = upto.saturating_sub(self.synced());
        // (btrfs and APFS write everything to a new place)
        if sys::DIRECT || !sys::IN_PLACE || self.took.load(Relaxed) < SPINS || new == 0 || new > FILL / 8 || self.uncounted.is_some() || self.stop.load(Relaxed) || fail::over() || t.filled > t.pushed + new + 4096 {
            return None;
        }
        // no byte of a block that has records
        let from = t.filled.max(t.pushed.next_multiple_of(4096));
        let to = t.alloc.min(from + FILL);
        (from < to).then_some((from, to))
    }
    /// Writes them. Hold push_lock: nothing behind the last push gets into the file meanwhile.
    pub(super) fn fill(&self, file: &Arc<File>, from: u64, to: u64) {
        static ZEROS: [u8; 64 << 10] = [0; 64 << 10];
        let mut at = from;
        while at < to {
            // No harm if it fails: they only save time, and if the disk has a fault, the flush tells.
            match file.write_at(&ZEROS[..ZEROS.len().min((to - at) as usize)], at) {
                Ok(n) if n > 0 => at += n as u64,
                _ => break,
            }
        }
        let mut t = self.tail.lock().unwrap();
        if Arc::ptr_eq(&t.file, file) {
            t.filled = at;
        } else if let Some(p) = t.left.iter().find(|p| p.last && Arc::ptr_eq(&p.file, file)) {
            // The segment was full meanwhile and had been cut to its length. (If that fails, the next start does it.)
            _ = self.while_held(|| file.set_len(p.to));
        }
    }
    /// Asks the sync thread to flush up to `upto` soon.
    pub fn ask_sync(&self, upto: u64) {
        let mut w = self.want.lock().unwrap();
        w.n = w.n.saturating_add(1);
        if w.upto < upto || w.n == w.enough {
            w.upto = w.upto.max(upto);
            self.wake.notify_one();
        }
    }
    /// Lets those that were just told of a flush write again before the next one begins. Else that takes only the ones who came
    /// too late for the last, and the clients split into two halves that wait for each other's flushes. `before` have asked for the
    /// last one; returns how many have for this one. It is over once as many are there as wrote lately, or after an eighth of a flush, which is little beside a whole one.
    fn gather(&self, before: u32) -> u32 {
        let took = self.took.load(Relaxed);
        let mut w = self.want.lock().unwrap();
        if took >= SPINS && before > 0 && !self.stop.load(Relaxed) {
            w.enough = before.saturating_add(w.n);
            let most = Duration::from_micros((took / 8).min(2000));
            w = self.wake.wait_timeout_while(w, most, |w| w.n < w.enough && !self.stop.load(Relaxed)).unwrap().0;
        }
        w.enough = 0;
        std::mem::take(&mut w.n)
    }
    /// Has the disk begin with what the files have got since `at`, a segment's number and a place in it, if that is much.
    fn begin(&self, at: &mut (u64, u64)) {
        const MUCH: u64 = SEG / 64;
        let (files, end) = {
            let t = self.tail.lock().unwrap();
            let from = |seq: u64| if seq == at.0 { at.1 } else { 0 };
            let full = t.sealed.len() as u64;
            let mut files: Vec<_> = t.sealed.iter().enumerate().map(|(i, s)| (s.1.clone(), from(t.seq - full + i as u64), SEG)).collect();
            // not the block that is still being filled
            let end = (t.seq, t.pushed / 4096 * 4096);
            files.push((t.file.clone(), from(t.seq), end.1));
            (files, end)
        };
        if end.0 == at.0 && end.1 < at.1 + MUCH {
            return;
        }
        for (file, from, to) in files.iter().filter(|f| f.1 < f.2) {
            sys::begin_writing(file, *from, to - from);
        }
        *at = end;
    }
    /// Flushes when asked, and every 100 ms anyway. `done` runs after each flush, also after one that another thread made.
    pub fn sync_loop(&self, done: impl Fn()) {
        let (mut second, mut had) = (Instant::now(), waited());
        let mut asked = 0;
        let mut told = 0; // a flush before the loop began has to be told too
        let mut begun = (0, 0);
        while !self.stop.load(Relaxed) {
            if fail::failed() {
                return fail::tell(); // a file that could not be read has been noted only
            }
            if self.gone() {
                done(); // whoever waits for a flush is told that there will be none
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            // Much can come in until the next flush. A slow disk begins with it meanwhile, instead of resting first and having all to do then.
            let looks = if self.took.load(Relaxed) < SPINS { 1 } else { 10 };
            for i in 1..=looks {
                let g = self.want.lock().unwrap();
                let quiet = self.wake.wait_timeout_while(g, Duration::from_millis(100) / looks, |w| w.upto <= self.synced() && self.synced() == told).unwrap().1;
                if !quiet.timed_out() {
                    break;
                }
                if i < looks {
                    self.begin(&mut begun);
                }
            }
            if self.synced() < self.written() {
                asked = self.gather(asked);
                self.sync();
            }
            let now = waited();
            if now != had
                && let Some(lacks) = self.lacks_some(now as u64)
            {
                had = now;
                if lacks {
                    self.cold.store(COLD, Relaxed);
                }
            }
            if second.elapsed().as_secs() > 0 {
                second = Instant::now();
                if !fail::over()
                    && let Err(e) = self.owe()
                {
                    _ = std::fs::File::create(self.dir.join(super::list::UNSURE)); // for the next start, see settle()
            fail::leave(format_args!("flushing to disk failed: {e}"));
                }
                self.second.fetch_add(1, Relaxed);
                _ = self.cold.try_update(Relaxed, Relaxed, |n| n.checked_sub(1));
            }
            // another thread's flush may have been the one that somebody waits for
            let now = self.synced();
            if now != told {
                told = now;
                done();
            }
        }
    }
}
