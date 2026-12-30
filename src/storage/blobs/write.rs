//! Writing blobs.
use super::volume::{HEADER, Head, PIECE, SIZE, Volume, record_size, sum};
use super::{Blob, Blobs, Id, Spot, Tail};
use crate::base::sys::{self, FileExt};
use crate::types::bson::new_oid;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// Disk space that files do not get, so that the database beside them can go on, and cleaning up works on a full disk.
const SPARE: u64 = 4 * crate::storage::log::SEG;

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
            self.blobs.known(|k| k.open.remove(&self.id));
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
    /// Adds a record. It is not on disk yet.
    pub(super) fn append(&self, id: Id, n: u32, last: bool, content: &[u8]) -> io::Result<Spot> {
        let head = Head { id, n, last, len: content.len() as u32, sum: sum(content) };
        let size = record_size(content.len());
        let mut rec = Vec::with_capacity(size as usize);
        rec.extend_from_slice(&head.write());
        rec.extend_from_slice(content);
        rec.resize(size as usize, 0);
        let mut t = self.tail.lock().unwrap();
        let vol = self.room(&mut t, size)?;
        vol.file.write_all_at(&rec, t.pos)?;
        let spot = Spot { vol: vol.id, off: t.pos as u32, len: head.len };
        t.pos += size;
        vol.end.store(t.pos, Release);
        Ok(spot)
    }
    /// The volume that takes so many bytes more.
    fn room(&self, t: &mut Tail, size: u64) -> io::Result<Arc<Volume>> {
        // (the free space is only looked at: two writers at once may both pass, which SPARE has room for)
        if sys::disk(self.dir.parent().unwrap()).is_some_and(|(all, _, free)| free < SPARE.min(all / 4) + size) {
            return Err(sys::disk_full());
        }
        if !std::mem::replace(&mut t.looked, true) {
            // go on with the newest one that a start has found
            let newest = self.known(|k| k.volumes.values().max_by_key(|v| v.id).cloned());
            // (not with one that has a second name: a backup shares it)
            if let Some(v) = newest.filter(|v| v.end() < SIZE && sys::names(&v.file).is_ok_and(|n| n == 1)) {
                // what a crash has left behind the last whole record
                v.file.set_len(v.end())?;
                (t.pos, t.vol) = (v.end(), Some(v));
            }
        }
        if let Some(v) = t.vol.as_ref().filter(|v| t.pos + size <= SIZE || t.pos == HEADER && v.end() == HEADER) {
            return Ok(v.clone());
        }
        if let Some(v) = t.vol.take() {
            v.file.sync_all()?;
            v.synced.store(v.end(), Release);
        }
        if !self.dir.exists() {
            sys::private_dirs(&self.dir)?;
            sys::sync_dir(self.dir.parent().unwrap())?;
        }
        let v = Arc::new(Volume::create(&self.dir, self.known(|k| k.volumes.keys().max().copied().unwrap_or(0)))?);
        self.known(|k| k.volumes.insert(v.id, v.clone()));
        (t.pos, t.vol) = (HEADER, Some(v.clone()));
        Ok(v)
    }
    /// Puts on disk what has been written. (Volumes that are full are there already.)
    pub fn flush(&self) -> io::Result<()> {
        let end = |t: &Tail| t.vol.as_ref().map(|v| (v.clone(), t.pos));
        let Some((vol, pos)) = end(&self.tail.lock().unwrap()) else { return Ok(()) };
        let _one = self.sync.lock().unwrap();
        if vol.synced() >= pos {
            return Ok(());
        }
        let upto = vol.end();
        vol.file.sync_data()?;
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
        let b = Blob { len: self.len, spots: std::mem::take(&mut self.spots).into() };
        self.blobs.known(|k| {
            k.open.remove(&self.id);
            k.blobs.insert(self.id, b)
        });
        self.done = true;
        Ok((self.id, self.len))
    }
}
