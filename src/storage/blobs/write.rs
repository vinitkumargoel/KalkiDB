//! Writing blobs.
use super::clean::{unsafe_volume, volumes_of};
use super::hands::Help;
use super::read::{buffer, spare as spare_buffer};
use super::shared::{Dict, Shared};
use super::volume::{FORMAT, HEAD, HEADER, Head, PIECE, PLAIN, SIZE, Volume, sum};
use super::{Blob, Blobs, Id, Spot, Tail, packing};
use crate::base::lock::Mutex;
use crate::base::sys;
use crate::storage::log;
use crate::types::bson::new_oid;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};

/// So long an upload waits on a full disk while there is space to win.
const PATIENCE: Duration = Duration::from_secs(10);
/// Disk space that files do not get, so that on a full disk the database beside them can go on, and there is room to write a volume anew,
/// which wins space.
const SPARE: u64 = log::SPARE + SIZE;
/// On a small disk so much of it at the most.
pub(super) fn spare(disk: u64) -> u64 {
    SPARE.min(disk / 3)
}
/// So much stays free even then, for deletes.
const LEAST: u64 = log::SEG / 4;
/// Files of so many bytes find room for longer: whoever wants to make room with a backup program, say, has to write a few small ones first.
const SMALL: usize = 64 << 10;
/// Below this the database refuses new documents.
fn spare_of_log(disk: u64) -> u64 {
    log::SPARE.min(disk / 4)
}

/// A blob on its way. It can be found once finish() has returned. When it is dropped before, it was never there.
pub struct Writer {
    blobs: Arc<Blobs>,
    id: Id,
    /// The piece that is filled just now, behind room for its head.
    buf: Vec<u8>,
    /// The pieces that are written, and those behind them that are on their way.
    spots: Vec<Spot>,
    going: VecDeque<Going>,
    len: u64,
    /// A piece could not be written, so there is no way to end it.
    failed: bool,
    done: bool,
}
enum Going {
    Done(Spot),
    On(Help<Spot>),
}
/// So many pieces of one blob are on their way at the most.
const AHEAD: usize = 4;
impl Drop for Writer {
    fn drop(&mut self) {
        if !self.done {
            // (no helper may add to it once it is forgotten)
            _ = self.gather(0);
            let dead = self.blobs.known(|k| {
                k.open.remove(&self.id);
                k.settle(&self.spots, false);
                k.take_dead(volumes_of(&self.spots))
            });
            _ = self.blobs.delete(dead); // tidy() tries again
        }
    }
}
impl Blobs {
    /// Begins a blob with an id of its own.
    pub fn begin(self: &Arc<Self>) -> Writer {
        self.begin_as(new_oid())
    }
    /// Begins one with an id that another member has given it.
    pub fn begin_as(self: &Arc<Self>, id: Id) -> Writer {
        self.known(|k| k.open.insert(id));
        Writer { blobs: self.clone(), id, buf: vec![0; HEAD], spots: vec![], going: VecDeque::new(), len: 0, failed: false, done: false }
    }
    /// A copy of a whole blob, with an id of its own, which is on disk when this returns. None: it is not here, or a part of it can't be read.
    pub fn copy(self: &Arc<Self>, id: &Id) -> io::Result<Option<(Id, u64)>> {
        let mut w = self.begin();
        if w.take_all(id)? { w.end().map(Some) } else { Ok(None) }
    }
    /// Adds a record. It is not on disk yet, and its volume stays until settle() has been told what became of it.
    pub(super) fn append(&self, id: Id, n: u32, last: bool, content: &[u8]) -> io::Result<Spot> {
        self.append_buf(id, n, last, &mut [&[0; HEAD], content].concat())
    }
    /// The same for a piece that has room for a head before it, so that it need not be copied. It is as it was afterwards, but for that room.
    fn append_buf(&self, id: Id, n: u32, last: bool, b: &mut Vec<u8>) -> io::Result<Spot> {
        let (packed, with) = if self.packs() { self.pack(&b[HEAD..], packing::FAST, false) } else { (None, None) };
        let len = b.len();
        let (raw, rec) = match packed {
            Some(z) => ((len - HEAD) as u32, &mut { z }),
            None => (0, &mut *b),
        };
        let r = self.append_record(Head { id, n, last, len: (rec.len() - HEAD) as u32, raw, sum: sum(&rec[HEAD..]) }, rec, false, with.as_deref());
        b.truncate(len);
        r
    }
    /// The compressed form of a piece behind room for a head, if it is worth it, and the dictionary that it needs.
    pub(super) fn pack(&self, d: &[u8], level: i32, sure: bool) -> (Option<Vec<u8>>, Option<Arc<Shared>>) {
        if let Some(s) = self.shared().filter(|s| s.helps(d))
            && let Some(z) = packing::pack_shared(HEAD, d, level, &s)
            && (!sure || Dict::find(s.hash, || Some(s.raw.clone())).and_then(|r| packing::unpack(&z[HEAD..], d.len(), Some(&*r))).as_deref() == Some(d))
        {
            return (Some(z), Some(s));
        }
        (packing::pack_behind(HEAD, d, level, sure), None)
    }
    /// Adds a record with this head, for which there is room at the beginning of `rec`, and the bytes behind it, which
    /// may need a dictionary. `cleaning`: it is a copy that wins space in the end, and may use some of what is spared.
    pub(super) fn append_record(&self, mut head: Head, rec: &mut Vec<u8>, cleaning: bool, with: Option<&Shared>) -> io::Result<Spot> {
        let size = head.size();
        rec.resize(size as usize, 0);
        let since = Instant::now();
        let (mut t, vol) = loop {
            let mut t = self.tail.lock().unwrap();
            let r = self.room(&mut t, &head, cleaning, with);
            let e = match r {
                Ok(v) => break (t, v),
                Err(e) => e,
            };
            drop(t);
            // files have been deleted, and their space is on its way back
            if cleaning || !sys::is_disk_full(&e) || since.elapsed() > PATIENCE || !self.wants_room() {
                return Err(e);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let _busy = self.at_tail(&t);
        if let Some(s) = with {
            let known = vol.shared.lock().unwrap().get(&s.hash).copied();
            let at = match known {
                Some(at) => at,
                None => {
                    let at = self.write_shared(&vol, &mut t, s)?;
                    vol.shared.lock().unwrap().insert(s.hash, at);
                    at
                }
            };
            packing::at_places(&mut rec[HEAD..], at);
            head.sum = sum(&rec[HEAD..HEAD + head.len as usize]);
        }
        rec[..HEAD].copy_from_slice(&head.write(vol.born, t.pos));
        if let Err(e) = vol.file.write_all_at(rec, t.pos) {
            _ = vol.file.set_len(t.pos); // half a record: on a full disk others need the room
            return Err(e);
        }
        let spot = Spot::of(vol.id, t.pos, &head);
        t.pos += size;
        vol.end.store(t.pos, Release);
        self.known(|k| k.opened(&spot));
        Ok(spot)
    }
    /// Writes both records of a dictionary. Whoever refers to them comes behind them, and so is on disk no sooner.
    fn write_shared(&self, vol: &Volume, t: &mut Tail, s: &Shared) -> io::Result<(u32, u32)> {
        let (first, size) = (t.pos, s.head.size());
        let mut rec = s.record.clone();
        rec.resize(size as usize, 0);
        for at in [first, first + size] {
            rec[..HEAD].copy_from_slice(&s.head.write(vol.born, at));
            if let Err(e) = vol.file.write_all_at(&rec, at) {
                _ = vol.file.set_len(first);
                return Err(e);
            }
        }
        t.pos += 2 * size;
        vol.end.store(t.pos, Release);
        Ok((first as u32, (first + size) as u32))
    }
    /// The volume that takes this record too. (Not every one may have a compressed piece.)
    fn room(&self, t: &mut Tail, head: &Head, cleaning: bool, with: Option<&Shared>) -> io::Result<Arc<Volume>> {
        let (size, packed) = (head.size(), head.raw > 0);
        let small = head.n == 0 && head.last && head.content() as usize <= SMALL;
        // (the free space is only looked at: two writers at once may both pass, which SPARE has room for)
        let least = |all| match (cleaning, small) {
            (true, _) => LEAST,
            (_, true) => (spare_of_log(all) + SIZE / 8).min(spare(all)),
            _ => spare(all),
        };
        let _busy = self.at_tail(t);
        if self.disk()?.is_some_and(|(all, free)| free < least(all) + size) {
            return Err(sys::disk_full());
        }
        self.look(t)?;
        // (a dictionary that isn't there yet comes too)
        let more = |v: &Volume| with.filter(|s| !v.shared.lock().unwrap().contains_key(&s.hash)).map_or(0, |s| 2 * s.head.size());
        if let Some(v) = t.vol.as_ref().filter(|v| (!packed || v.format > PLAIN) && !v.file.spread().is_some_and(|s| s.wants_end())).filter(|v| t.pos + size + more(v) <= SIZE || t.pos == HEADER && v.end() == HEADER) {
            return Ok(v.clone());
        }
        self.close(t)?;
        if !self.dir.exists() {
            sys::private_dirs(&self.dir)?;
            sys::sync_dir(self.dir.parent().unwrap())?;
        }
        let drives = self.drives().filter(|d| d.is_on());
        let format = if packed || self.may_be_packed() { FORMAT } else { PLAIN };
        let v = Arc::new(Volume::create(&self.dir, self.known(|k| k.volumes.keys().max().copied().unwrap_or(0).max(k.needs.highest)), format, drives.as_ref())?);
        self.known(|k| {
            k.needs.tail = Some(Some(v.id));
            k.volumes.insert(v.id, v.clone())
        });
        (t.pos, t.vol) = (HEADER, Some(v.clone()));
        Ok(v)
    }
    /// So many bytes of files still fit on the disk before uploads are refused, and how large the disk is.
    pub fn left(&self) -> Option<(u64, u64)> {
        self.disk().unwrap_or(Some((0, 0))).map(|(all, free)| (free.saturating_sub(spare(all)), all))
    }
    /// How much may be written to win space: so much that the database doesn't notice. Where it has no room any more, nearly all.
    pub(super) fn room_to_clean(&self) -> u64 {
        let Some((all, free)) = self.disk().unwrap_or(Some((0, 0))) else { return u64::MAX };
        let log = spare_of_log(all);
        free.saturating_sub(if free > log + log::SEG { log } else { LEAST })
    }
    /// The first time after a start: goes on with the newest volume there is, if it takes more.
    pub(super) fn look(&self, t: &mut Tail) -> io::Result<()> {
        if std::mem::replace(&mut t.looked, true) {
            return Ok(());
        }
        let _busy = self.at_tail(t);
        let newest = self.known(|k| {
            let newest = k.volumes.values().max_by_key(|v| v.id);
            // (not with one that has a second name: a backup shares it)
            let v = newest.filter(|v| !v.full() && !v.doubt && self.is_its_place(v) && v.file.goes_on().unwrap_or(false)).cloned();
            k.needs.tail = Some(v.as_ref().map(|v| v.id));
            v
        });
        if let Some(v) = newest {
            // (zeros that a crash has left behind the last record. Anything else there stays: see open.rs)
            v.file.set_len(v.end()).inspect_err(|_| self.known(|k| k.needs.tail = Some(None)))?;
            (t.pos, t.vol) = (v.end(), Some(v));
        }
        Ok(())
    }
    /// Nothing is added to the last volume any more. If it can't be flushed it stays without `synced`, and whoever has written to it
    /// finds that out in the end.
    pub(super) fn close(&self, t: &mut Tail) -> io::Result<()> {
        let _busy = self.at_tail(t);
        let Some(v) = t.vol.take() else { return Ok(()) };
        let r = v.close();
        self.known(|k| {
            k.needs.tail = Some(None);
            // (much may have come since somebody looked at it)
            k.needs.dense.remove(&v.id)
        });
        r
    }
    /// Puts on disk what has been written. (Volumes that are full are there already.)
    pub fn flush(&self) -> io::Result<()> {
        let end = |t: &Tail| t.vol.as_ref().map(|v| (v.clone(), v.end()));
        let Some((vol, pos)) = end(&self.tail.lock().unwrap()) else { return Ok(()) };
        let _one = self.sync.lock().unwrap();
        if vol.synced() >= pos {
            return Ok(());
        }
        // It has ended meanwhile without being flushed. To try again would be no good: the system may have forgotten what it could not write.
        if self.tail.lock().unwrap().vol.as_ref().is_none_or(|v| v.id != vol.id) {
            return if vol.synced() >= pos { Ok(()) } else { Err(unsafe_volume()) };
        }
        let upto = vol.end();
        let busy = self.at_flush(&vol);
        let r = vol.sync();
        drop(busy);
        if let Err(e) = r {
            let mut t = self.tail.lock().unwrap();
            if t.vol.as_ref().is_some_and(|v| v.id == vol.id) {
                t.vol = None;
                self.known(|k| k.needs.tail = Some(None));
            }
            return Err(e);
        }
        vol.synced.fetch_max(upto, AcqRel);
        Ok(())
    }
}
impl Writer {
    pub fn id(&self) -> Id {
        self.id
    }
    pub fn len(&self) -> u64 {
        self.len + (self.buf.len() - HEAD) as u64
    }
    /// The memory that it takes with so many bytes more: that of one piece at the most.
    pub fn holds_with(&self, more: usize) -> usize {
        let (has, all) = (self.buf.capacity(), HEAD + PIECE + 8);
        // (twice as much each time, so that it is not moved for every few bytes)
        if self.buf.len() + more <= has { has } else { (self.buf.len() + more).max(has * 2).min(all).max(has) }
    }
    pub fn add(&mut self, mut p: &[u8]) -> io::Result<()> {
        while !p.is_empty() {
            // a full piece stays in the buffer until more comes: the last one says that it is
            if self.buf.len() == HEAD + PIECE {
                self.piece(false)?;
            }
            let (a, b) = p.split_at(p.len().min(HEAD + PIECE - self.buf.len()));
            let holds = self.holds_with(a.len());
            self.buf.reserve_exact(holds - self.buf.len());
            self.buf.extend_from_slice(a);
            p = b;
        }
        Ok(())
    }
    fn piece(&mut self, last: bool) -> io::Result<()> {
        self.gather(AHEAD - 1)?;
        if self.failed {
            return Err(io::Error::other("a part of this file could not be written"));
        }
        let n = (self.spots.len() + self.going.len()) as u32;
        // A helper takes it while more comes. What is short, or the end, isn't worth one.
        if !last {
            let piece = Arc::new(Mutex::new(std::mem::take(&mut self.buf)));
            let (blobs, id, its) = (self.blobs.clone(), self.id, piece.clone());
            let work = move || {
                let mut b = std::mem::take(&mut *its.lock().unwrap());
                let r = blobs.append_buf(id, n, false, &mut b);
                spare_buffer(b);
                r
            };
            if let Some(h) = Help::ask(work) {
                self.going.push_back(Going::On(h));
                self.len += PIECE as u64;
                self.buf = buffer(PIECE);
                self.buf.clear();
                self.buf.reserve_exact(HEAD + PIECE + 8);
                self.buf.resize(HEAD, 0);
                return Ok(());
            }
            self.buf = std::mem::take(&mut piece.lock().unwrap());
        }
        let spot = self.blobs.append_buf(self.id, n, last, &mut self.buf).inspect_err(|_| self.failed = true)?;
        self.going.push_back(Going::Done(spot));
        self.len += (self.buf.len() - HEAD) as u64;
        self.buf.truncate(HEAD);
        Ok(())
    }
    /// Takes in what is written, in the order of the pieces, and waits until no more than `most` are on their way. The first error.
    fn gather(&mut self, most: usize) -> io::Result<()> {
        let mut r = Ok(());
        while let Some(g) = self.going.pop_front() {
            if let Going::On(h) = &g
                && self.going.len() < most
                && !h.is_done()
            {
                self.going.push_front(g);
                break;
            }
            let done = match g {
                Going::Done(s) => Ok(s),
                Going::On(h) => h.get(),
            };
            match done {
                Ok(s) => self.spots.push(s),
                Err(e) => {
                    self.failed = true;
                    r = r.and(Err(e));
                }
            }
        }
        r
    }
    /// Writes the pieces of a whole blob as they are stored, several at a time, where nothing has been added yet. False: it is not here, or one
    /// of them can't be read, and this writer is of no more use.
    fn take_all(&mut self, of: &Id) -> io::Result<bool> {
        let found = self.blobs.known(|k| {
            let b = k.blobs.get(of)?;
            let vols = b.spots.iter().map(|s| k.volumes.get(&{ s.vol }).cloned()).collect::<Option<Vec<_>>>()?;
            Some((b.len, b.spots.clone(), vols))
        });
        let Some((len, spots, vols)) = found else { return Ok(false) };
        let bad = Arc::new(AtomicBool::new(false));
        for (i, (s, v)) in spots.iter().copied().zip(vols).enumerate() {
            let r = self.gather(AHEAD - 1);
            if bad.load(Acquire) {
                return Ok(false);
            }
            r?;
            let (blobs, id, of, wrong) = (self.blobs.clone(), self.id, *of, bad.clone());
            let last = i + 1 == spots.len();
            let work = move || {
                let mut b = buffer(s.stored as usize);
                let mut read = || {
                    let h = v.record_into(&s, &of, &mut b)?;
                    // (one with a dictionary is packed once more, for the volume that it goes to)
                    let bare = h.raw == 0 || packing::shared_in(&b[HEAD..]).is_none();
                    if !bare {
                        b = [&[0; HEAD][..], &v.piece(s.off as u64, &of)?].concat();
                    }
                    Ok((h, bare))
                };
                let (h, bare) = read().inspect_err(|_: &io::Error| wrong.store(true, Release))?;
                let r = if bare { blobs.append_record(Head { id, n: i as u32, last, ..h }, &mut b, false, None) } else { blobs.append_buf(id, i as u32, last, &mut b) };
                spare_buffer(b);
                r
            };
            // (a helper that isn't there hasn't taken the work)
            let hand = if last { None } else { Help::ask(work.clone()) };
            self.going.push_back(match hand {
                Some(h) => Going::On(h),
                None => Going::Done(match work() {
                    Ok(s) => s,
                    Err(e) => {
                        self.failed = true;
                        return if bad.load(Acquire) { Ok(false) } else { Err(e) };
                    }
                }),
            });
        }
        let r = self.gather(0);
        if bad.load(Acquire) {
            return Ok(false);
        }
        r?;
        self.len = len;
        Ok(true)
    }
    /// Ends the blob, which is on disk when this returns. Its id and its length.
    pub fn finish(mut self) -> io::Result<(Id, u64)> {
        self.piece(true)?;
        self.gather(0)?;
        self.end()
    }
    fn end(mut self) -> io::Result<(Id, u64)> {
        self.blobs.flush()?;
        // (a volume that others have filled up meanwhile may not have got there)
        if !self.blobs.known(|k| k.safe(&self.spots)) {
            return Err(unsafe_volume());
        }
        let dead = self.blobs.known(|k| {
            k.settle(&self.spots, true);
            k.open.remove(&self.id);
            k.done(self.id);
            // (another member's blob may come a second time)
            k.bytes += self.len;
            let old = k.blobs.insert(self.id, Blob { len: self.len, spots: self.spots.clone().into() })?;
            k.bytes -= old.len;
            k.release(&old.spots);
            Some(k.take_dead(volumes_of(&old.spots)))
        });
        self.done = true;
        _ = self.blobs.delete(dead.unwrap_or_default()); // tidy() tries again
        Ok((self.id, self.len))
    }
}
