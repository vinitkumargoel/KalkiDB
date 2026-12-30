//! Writing blobs.
use super::clean::{unsafe_volume, volumes_of};
use super::read::{buffer, spare as spare_buffer};
use super::volume::{HEAD, HEADER, Head, PIECE, SIZE, Volume, record_size, sum};
use super::{Blob, Blobs, Id, Spot, Tail};
use crate::base::sys::{self, FileExt};
use crate::storage::log;
use crate::types::bson::new_oid;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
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
    buf: Vec<u8>,
    spots: Vec<Spot>,
    len: u64,
    done: bool,
}
impl Drop for Writer {
    fn drop(&mut self) {
        if !self.done {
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
        Writer { blobs: self.clone(), id, buf: vec![], spots: vec![], len: 0, done: false }
    }
    /// Adds a record. It is not on disk yet, and its volume stays until settle() has been told what became of it.
    pub(super) fn append(&self, id: Id, n: u32, last: bool, content: &[u8]) -> io::Result<Spot> {
        self.append_for(id, n, last, content, false)
    }
    /// The same. `cleaning`: it is a copy that wins space in the end, and may use some of what is spared.
    pub(super) fn append_for(&self, id: Id, n: u32, last: bool, content: &[u8], cleaning: bool) -> io::Result<Spot> {
        let head = Head { id, n, last, len: content.len() as u32, sum: sum(content) };
        let size = record_size(content.len());
        let mut rec = buffer(content.len());
        rec.clear();
        rec.reserve_exact(size as usize);
        rec.resize(HEAD, 0);
        rec.extend_from_slice(content);
        rec.resize(size as usize, 0);
        let since = Instant::now();
        let (mut t, vol) = loop {
            let mut t = self.tail.lock().unwrap();
            let r = self.room(&mut t, size, cleaning, n == 0 && last && content.len() <= SMALL);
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
        rec[..HEAD].copy_from_slice(&head.write(vol.born, t.pos));
        if let Err(e) = vol.file.write_all_at(&rec, t.pos) {
            _ = vol.file.set_len(t.pos); // half a record: on a full disk others need the room
            return Err(e);
        }
        spare_buffer(rec);
        let spot = Spot { vol: vol.id, off: t.pos as u32, len: head.len };
        t.pos += size;
        vol.end.store(t.pos, Release);
        self.known(|k| k.opened(&spot));
        Ok(spot)
    }
    /// The volume that takes so many bytes more.
    fn room(&self, t: &mut Tail, size: u64, cleaning: bool, small: bool) -> io::Result<Arc<Volume>> {
        // (the free space is only looked at: two writers at once may both pass, which SPARE has room for)
        let least = |all| match (cleaning, small) {
            (true, _) => LEAST,
            (_, true) => (spare_of_log(all) + SIZE / 8).min(spare(all)),
            _ => spare(all),
        };
        if sys::disk(self.dir.parent().unwrap()).is_some_and(|(all, _, free)| free < least(all) + size) {
            return Err(sys::disk_full());
        }
        self.look(t)?;
        if let Some(v) = t.vol.as_ref().filter(|v| t.pos + size <= SIZE || t.pos == HEADER && v.end() == HEADER) {
            return Ok(v.clone());
        }
        self.close(t)?;
        if !self.dir.exists() {
            sys::private_dirs(&self.dir)?;
            sys::sync_dir(self.dir.parent().unwrap())?;
        }
        let v = Arc::new(Volume::create(&self.dir, self.known(|k| k.volumes.keys().max().copied().unwrap_or(0).max(k.needs.highest)))?);
        self.known(|k| {
            k.needs.tail = Some(Some(v.id));
            k.volumes.insert(v.id, v.clone())
        });
        (t.pos, t.vol) = (HEADER, Some(v.clone()));
        Ok(v)
    }
    /// So many bytes of files still fit on the disk before uploads are refused, and how large the disk is.
    pub fn left(&self) -> Option<(u64, u64)> {
        sys::disk(self.dir.parent().unwrap()).map(|(all, _, free)| (free.saturating_sub(spare(all)), all))
    }
    /// How much may be written to win space: so much that the database doesn't notice. Where it has no room any more, nearly all.
    pub(super) fn room_to_clean(&self) -> u64 {
        let Some((all, _, free)) = sys::disk(self.dir.parent().unwrap()) else { return u64::MAX };
        let log = spare_of_log(all);
        free.saturating_sub(if free > log + log::SEG { log } else { LEAST })
    }
    /// The first time after a start: goes on with the newest volume there is, if it takes more.
    pub(super) fn look(&self, t: &mut Tail) -> io::Result<()> {
        if std::mem::replace(&mut t.looked, true) {
            return Ok(());
        }
        let newest = self.known(|k| {
            let newest = k.volumes.values().max_by_key(|v| v.id);
            // (not with one that has a second name: a backup shares it)
            let v = newest.filter(|v| !v.full() && !v.doubt && sys::names(&v.file).is_ok_and(|n| n == 1)).cloned();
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
        let Some(v) = t.vol.take() else { return Ok(()) };
        let r = v.close();
        self.known(|k| k.needs.tail = Some(None));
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
        if let Err(e) = vol.sync() {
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
        self.len + self.buf.len() as u64
    }
    pub fn add(&mut self, mut p: &[u8]) -> io::Result<()> {
        while !p.is_empty() {
            // a full piece stays in the buffer until more comes: the last one says that it is
            if self.buf.len() == PIECE {
                self.piece(false)?;
            }
            let (a, b) = p.split_at(p.len().min(PIECE - self.buf.len()));
            self.buf.extend_from_slice(a);
            p = b;
        }
        Ok(())
    }
    fn piece(&mut self, last: bool) -> io::Result<()> {
        self.spots.push(self.blobs.append(self.id, self.spots.len() as u32, last, &self.buf)?);
        self.len += self.buf.len() as u64;
        self.buf.clear();
        Ok(())
    }
    /// Ends the blob, which is on disk when this returns. Its id and its length.
    pub fn finish(mut self) -> io::Result<(Id, u64)> {
        self.piece(true)?;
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
