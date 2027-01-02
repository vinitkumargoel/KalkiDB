//! Which files there are: the list of them, their copies for backups, and how they go.
use super::RESTORE;
use crate::base::{fail, sys};
use crate::base::err::FILE_STREAM_FAILED;
use crate::base::sys::{FileExt, private};
use crate::types::bson::{hash_bytes, opt_bool, rd64};
use std::io;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::sync::RwLockReadGuard;
use std::time::{Duration, Instant};
use super::{Log, SEG};
use std::sync::atomic::Ordering::*;

/// The slot that a segment's file belongs to, by its name.
pub(super) fn slot_of(path: &Path) -> Option<usize> {
    path.file_name()?.to_str()?.strip_suffix(".seg")?.parse().ok()
}
/// Copies the first `len` bytes of a file.
pub(super) fn copy_start(mut from: &File, mut to: &File, len: u64) -> io::Result<()> {
    from.rewind()?; // on Windows, reading at a place has moved it
    if io::copy(&mut from.take(len), &mut to)? == len { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}
/// How far the log in a directory had got, and the sequence numbers of the segments there must be. None: there is no such file.
pub(super) fn read_list(dir: &std::path::Path) -> io::Result<Option<((u64, u64), Vec<u64>)>> {
    let b = match std::fs::read(dir.join("list")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        b => b?,
    };
    let n = b.len().saturating_sub(8);
    if n < 16 || n % 8 != 0 || hash_bytes(2, &b[..n]) != rd64(&b[n..]) {
        return Err(io::Error::other(format!("the file \"list\" is damaged, and others may be too. {RESTORE}")));
    }
    Ok(Some(((rd64(&b), rd64(&b[8..])), b[16..n].chunks(8).map(rd64).collect())))
}
const REACHED: &str = "reached";
/// Left by a server that could not flush: what the system shows of the files may not be on the disk.
pub(super) const UNSURE: &str = "unsure";
/// The checksum at the end of the file "list". 0: there is no such file.
pub(super) fn list_sum(dir: &Path) -> u64 {
    std::fs::read(dir.join("list")).ok().filter(|b| b.len() >= 8).map_or(0, |b| rd64(&b[b.len() - 8..]))
}
/// How far the log in a directory had certainly got by the file "reached". None: there is none, or it says nothing. It belongs to the
/// list that was there when it was written: a version that doesn't know it may have been at work since, and has written another list then.
pub(super) fn read_reached(dir: &Path) -> Option<(u64, u64)> {
    let b = std::fs::read(dir.join(REACHED)).ok()?;
    if b.len() != 32 || hash_bytes(5, &b[..24]) != rd64(&b[24..]) {
        // (a new one is empty or too short until its first line is on the disk, and nobody flushes it: a power cut may leave it so)
        if b.len() >= 32 && b.iter().any(|&x| x != 0) {
            eprintln!("recovery: the file \"reached\" is damaged, so it is not known how far the newest data file went. What is missing at its end would go unnoticed");
        }
        return None;
    }
    (rd64(&b[16..]) == list_sum(dir) && minds_reached(dir)).then(|| (rd64(&b), rd64(&b[8..])))
}
/// What a member of a replica set notes in its file "replset", by which it says that it knows the file "reached". An earlier version leaves that out
/// when it writes the file, as it does before and after it takes changes back: the log is shorter then than "reached" says, though "list" is the same.
pub const MINDS: &str = "reached";
/// Has nobody written this member's "replset" who doesn't know of "reached"? One that is no member takes no changes back.
pub fn minds_reached(dir: &Path) -> bool {
    std::fs::read(dir.join("replset")).ok().is_none_or(|b| crate::storage::store::sealed(&b).is_none_or(|d| opt_bool(d, MINDS, false)))
}
/// Forgets "reached" where an earlier version was at work, for good.
pub fn forget_others(dir: &Path) -> io::Result<()> {
    drop_reached(dir)?;
    sys::sync_dir(dir)
}
/// Takes the file "reached" away: "list" says all there is to say, or the log is about to end earlier.
pub(super) fn drop_reached(dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(dir.join(REACHED)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
/// Puts the file "list" into a directory, in the place of the one there.
fn write_list_to(dir: &Path, end: (u64, u64), seqs: impl Iterator<Item = u64>) -> io::Result<u64> {
    let mut b: Vec<u8> = [end.0, end.1].into_iter().chain(seqs).flat_map(u64::to_le_bytes).collect();
    let sum = hash_bytes(2, &b);
    b.extend(sum.to_le_bytes());
    let new = dir.join("list.new");
    let mut f = private(&new)?;
    f.write_all(&b)?;
    f.sync_all()?;
    sys::replace(&new, &dir.join("list"))?;
    sys::sync_dir(dir)?;
    Ok(sum)
}
impl Log {
    /// Takes an emptied segment off the books; it is deleted once nothing can need it.
    pub fn retire(&self, slot: usize) {
        let ts = self.tail.lock().unwrap().last.ts;
        self.emptied.lock().unwrap().push((slot, ts));
    }
    /// The retired segments.
    pub fn all_retired(&self) -> Vec<usize> {
        self.emptied.lock().unwrap().iter().map(|e| e.0).collect()
    }
    /// Deletes retired segments that neither a snapshot nor a rollback to `safe` can need. Returns how many.
    pub fn drop_retired(&self, safe: u64) -> io::Result<usize> {
        let upto = self.oldest.load(Acquire).min(safe);
        let go: Vec<usize> = {
            // what is still live there belongs to dropped collections that are not cleared away yet
            let e = self.emptied.lock().unwrap();
            e.iter().filter(|x| x.1 <= upto && self.segs[x.0].live.load(Acquire) == 0).map(|x| x.0).collect()
        };
        for &slot in &go {
            self.release(slot)?;
            self.emptied.lock().unwrap().retain(|x| x.0 != slot);
        }
        Ok(go.len())
    }
    /// The files are no longer there. Where other members have the data, one of them takes over once this server has ended. The only
    /// one that has it stays, without taking any more writes, so that everything can be read out of it.
    pub(super) fn deleted(&self) {
        let dir = self.dir.display();
        if crate::base::report::is_inside() || !self.alone.load(Relaxed) {
            return fail::leave(format_args!("the data files in {dir} have been deleted. Nothing written from now on would last"));
        }
        if !self.gone.swap(true, SeqCst) {
            crate::base::report::say('E', "STORAGE", &format!("the data files in {dir} have been deleted. Do not stop this server: it still has all data until then. Save it with mongodump. Writes are refused from now on"));
        }
    }
    /// Have the files been deleted? Then no write gets on disk any more.
    #[inline]
    pub fn gone(&self) -> bool {
        self.gone.load(Relaxed)
    }
    pub fn lost(&self) -> crate::base::err::Err {
        let msg = format!("the data files in {} have been deleted, so nothing can be written any more. The data can still be read: save it with mongodump before the server is stopped", self.dir.display());
        crate::base::err::fault(FILE_STREAM_FAILED, msg)
    }
    /// Puts the log as it is now into another directory of the same file system, without holding up writes: links to the full
    /// segments, which no longer change, and a copy of the newest one up to the last record on disk. `catalog` adds the catalog
    /// that goes with exactly these records. `still` is a lock on `reading`. Returns the bytes in all, and how many were copied.
    pub fn copy_to_dir(&self, to: &Path, still: RwLockReadGuard<()>, catalog: impl FnOnce() -> io::Result<()>) -> io::Result<(u64, u64)> {
        let end = self.sync_to();
        fail::check()?;
        catalog()?;
        if end.0 == 0 {
            return Ok((0, 0)); // nothing was ever written
        }
        let (mut seqs, mut bytes, mut newest) = (vec![], 0, None);
        for (slot, s) in self.segs.iter().enumerate() {
            let seq = s.seq.load(Acquire);
            if seq == end.0 {
                newest = Some((slot, File::open(self.path(slot))?));
            } else if seq != 0 && seq < end.0 {
                let file = to.join(format!("{slot:05}.seg"));
                std::fs::hard_link(self.path(slot), &file)?;
                bytes += file.metadata()?.len();
            } else {
                continue;
            }
            seqs.push(seq);
        }
        // an open file can be read to its end even if the cleaner deletes it meanwhile
        drop(still);
        let Some((slot, file)) = newest else { return Err(io::Error::other(format!("segment number {} is gone", end.0))) };
        let new = private(&to.join(format!("{slot:05}.seg")))?;
        copy_start(&file, &new, end.1)?;
        if sys::DIRECT {
            new.set_len(sys::fit(end.1))?;
        }
        new.sync_all()?;
        write_list_to(to, end, seqs.into_iter())?;
        Ok((bytes + end.1, end.1))
    }
    /// The last flush, for a server that stops in good order.
    pub fn close(&self) {
        self.stop.store(true, Relaxed);
        self.sync();
    }
    /// Notes that everything before `end` (sequence number, position) is on disk. Nothing depends on it, so a failure is none.
    pub(super) fn note_reached(&self, end: (u64, u64)) {
        let mut f = self.reached.lock().unwrap();
        *self.reached_at.lock().unwrap() = end;
        if f.is_none() {
            *f = private(&self.dir.join(REACHED)).ok();
        }
        let mut b = [0; 32];
        b[..8].copy_from_slice(&end.0.to_le_bytes());
        b[8..16].copy_from_slice(&end.1.to_le_bytes());
        b[16..24].copy_from_slice(&self.list_sum.load(Relaxed).to_le_bytes());
        let sum = hash_bytes(5, &b[..24]);
        b[24..].copy_from_slice(&sum.to_le_bytes());
        if f.as_ref().is_some_and(|f| f.write_all_at(&b, 0).is_err()) {
            *f = None;
        }
    }
    /// The server stops in good order, and "list" is up to date.
    pub(super) fn forget_reached(&self) {
        *self.reached.lock().unwrap() = None;
        *self.reached_at.lock().unwrap() = (0, 0);
        _ = drop_reached(&self.dir);
    }
    /// Replaces the list on disk. Everything before `end` (sequence number, position) must be on disk already.
    pub(super) fn write_list(&self, end: Option<(u64, u64)>) -> io::Result<()> {
        self.with_handle(|| self.write_new_list(end))
    }
    /// Does something that opens one file at a time. When the process has no file handles left, that is no failure of the
    /// disk: one is kept for this, and otherwise some may come free.
    pub(super) fn with_handle(&self, f: impl Fn() -> io::Result<()>) -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(10);
        let mut r = f();
        while r.as_ref().is_err_and(sys::no_more_files) && Instant::now() < end {
            let mut spare = self.spare.lock().unwrap();
            if spare.take().is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
            r = f();
            *spare = sys::no_file().ok();
        }
        r
    }
    fn write_new_list(&self, end: Option<(u64, u64)>) -> io::Result<()> {
        let mut listed = self.listed.lock().unwrap();
        let end = end.map_or(*listed, |e| e.max(*listed));
        let seqs = self.segs.iter().map(|s| s.seq.load(Acquire)).filter(|&s| s != 0 && s <= end.0);
        fail::check()?;
        self.list_sum.store(write_list_to(&self.dir, end, seqs)?, Relaxed);
        *listed = end;
        // what goes further than this list belongs to it from now on
        let at = *self.reached_at.lock().unwrap();
        if at > end {
            self.note_reached(at);
        }
        self.has_list.store(true, Relaxed);
        Ok(())
    }
    /// Deletes a sealed segment nothing points into any more.
    pub fn release(&self, slot: usize) -> io::Result<()> {
        fail::check()?;
        let _alone = self.reading.write().unwrap();
        let seq = self.segs[slot].seq.swap(0, AcqRel);
        let gone = self.write_list(None).and_then(|_| {
            if sys::DIRECT {
                self.unmap(slot)?;
            }
            sys::remove(&self.path(slot))
        });
        if let Err(e) = gone {
            if sys::DIRECT && let Err(e) = File::open(self.path(slot)).and_then(|f| self.mount(slot, &f)) {
                fail::stop(format_args!("a data file can't be shown again after it could not be deleted: {e}"));
            }
            // Its records come back with a restart, so the deletions that belong to them have to stay.
            self.segs[slot].seq.store(seq, Release);
            return Err(e);
        }
        self.marks.lock().unwrap().retain(|m| (m.1 / SEG) as usize != slot);
        self.segs[slot].entries.store(0, Relaxed);
        self.unmap(slot)?;
        self.drop_strip(slot);
        self.drop_copy(slot);
        self.tail.lock().unwrap().free.push(slot as u32);
        Ok(())
    }
}
