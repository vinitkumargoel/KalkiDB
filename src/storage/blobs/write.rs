//! Writing blobs.
use super::clean::{unsafe_volume, volumes_of};
use super::volume::{HEADER, Head, PIECE, SIZE, Volume, record_size, sum};
use super::{Blob, Blobs, Id, Spot, Tail};
use crate::base::sys::{self, FileExt};
use crate::types::bson::new_oid;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// Disk space that files do not get, so that the database beside them can go on, and cleaning up works on a full disk.
pub(super) const SPARE: u64 = 4 * crate::storage::log::SEG;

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
    /// Adds a record. It is not on disk yet, and its volume stays until settle() has been told what became of it. `cleaning`: it is a copy
    /// that wins space in the end.
    pub(super) fn append(&self, id: Id, n: u32, last: bool, content: &[u8], cleaning: bool) -> io::Result<Spot> {
        let head = Head { id, n, last, len: content.len() as u32, sum: sum(content) };
        let size = record_size(content.len());
        let mut rec = Vec::with_capacity(size as usize);
        rec.extend_from_slice(&head.write());
        rec.extend_from_slice(content);
        rec.resize(size as usize, 0);
        let mut t = self.tail.lock().unwrap();
        let vol = self.room(&mut t, size, cleaning)?;
        if let Err(e) = vol.file.write_all_at(&rec, t.pos) {
            _ = vol.file.set_len(t.pos); // half a record: on a full disk others need the room
            return Err(e);
        }
        let spot = Spot { vol: vol.id, off: t.pos as u32, len: head.len };
        t.pos += size;
        vol.end.store(t.pos, Release);
        self.known(|k| k.opened(&spot));
        Ok(spot)
    }
    /// The volume that takes so many bytes more.
    fn room(&self, t: &mut Tail, size: u64, cleaning: bool) -> io::Result<Arc<Volume>> {
        // (the free space is only looked at: two writers at once may both pass, which SPARE has room for)
        let least = |all: u64| SPARE.min(all / 4) / if cleaning { 2 } else { 1 };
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
    /// The first time after a start: goes on with the newest volume there is, if it takes more.
    pub(super) fn look(&self, t: &mut Tail) -> io::Result<()> {
        if std::mem::replace(&mut t.looked, true) {
            return Ok(());
        }
        let newest = self.known(|k| {
            let v = k.volumes.values().max_by_key(|v| v.id).filter(|v| v.end() < SIZE).cloned();
            k.needs.tail = Some(v.as_ref().map(|v| v.id));
            v
        });
        if let Some(v) = newest {
            // what a crash has left behind the last whole record
            v.file.set_len(v.end()).inspect_err(|_| self.known(|k| k.needs.tail = Some(None)))?;
            (t.pos, t.vol) = (v.end(), Some(v));
        }
        Ok(())
    }
    /// Nothing is added to the last volume any more. If it can't be flushed it stays without `synced`, and whoever has written to it
    /// finds that out in the end.
    pub(super) fn close(&self, t: &mut Tail) -> io::Result<()> {
        let Some(v) = t.vol.take() else { return Ok(()) };
        let r = v.file.sync_all();
        if r.is_ok() {
            v.synced.store(v.end(), Release);
        }
        self.known(|k| k.needs.tail = Some(None));
        r
    }
    /// Puts on disk what has been written. (Volumes that are full are there already.)
    pub fn flush(&self) -> io::Result<()> {
        let end = |t: &Tail| t.vol.as_ref().map(|v| (v.clone(), t.pos));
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
        if let Err(e) = vol.file.sync_data() {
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
        self.spots.push(self.blobs.append(self.id, self.spots.len() as u32, last, &self.buf, false)?);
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
            let old = k.blobs.insert(self.id, Blob { len: self.len, spots: self.spots.clone().into() })?;
            k.release(&old.spots);
            Some(k.take_dead(volumes_of(&old.spots)))
        });
        self.done = true;
        _ = self.blobs.delete(dead.unwrap_or_default()); // tidy() tries again
        Ok((self.id, self.len))
    }
}
