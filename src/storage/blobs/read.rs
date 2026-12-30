//! Reading blobs. A reader has the volumes open, so what it reads stays there for it even when the blob is deleted meanwhile.
use super::spots::Spots;
use super::volume::Volume;
use super::volume::PIECE;
use super::{Blobs, Id, Spot};
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

/// Some bytes of a blob, in order.
pub struct Reader {
    blobs: Arc<Blobs>,
    id: Id,
    vols: HashMap<u64, Arc<Volume>>,
    spots: Spots,
    /// The piece that comes next, and how much of its beginning is not wanted.
    next: usize,
    skip: usize,
    left: u64,
    /// What was read last is in buf[at..end].
    buf: Vec<u8>,
    at: usize,
    end: usize,
}
/// Buffers for pieces, for the next who reads or writes. To get a fresh one from the system and give it back costs more than to read a piece into it.
static SPARE: Mutex<Vec<Vec<u8>>> = Mutex::new(vec![]);
const MOST_SPARE: usize = 16;
/// One of them for a piece of so many bytes, with anything in it. Small ones are not worth it.
pub(super) fn buffer(len: usize) -> Vec<u8> {
    if len * 4 > PIECE { SPARE.lock().unwrap().pop().unwrap_or_default() } else { vec![] }
}
/// Gives one back.
pub(super) fn spare(b: Vec<u8>) {
    if b.capacity() * 4 > PIECE {
        let mut all = SPARE.lock().unwrap();
        if all.len() < MOST_SPARE {
            all.push(b);
        }
    }
}
impl Reader {
    fn load(&mut self, s: &Spot) -> io::Result<()> {
        if self.buf.is_empty() {
            self.buf = buffer(s.len as usize);
        }
        let vol = self.vols.get(&s.vol).ok_or_else(gone)?;
        let n = vol.piece_into(s.off as u64, &self.id, &mut self.buf).inspect_err(|e| self.blobs.note(&self.id, s, e))?;
        (self.at, self.end) = (std::mem::take(&mut self.skip).min(n), n);
        Ok(())
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        spare(std::mem::take(&mut self.buf));
    }
}
fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "a part of this file is missing")
}
impl Blobs {
    /// Reads bytes from..to of a blob. None: it is not here, or not so long.
    pub fn read(self: &Arc<Self>, id: &Id, from: u64, to: u64) -> Option<Reader> {
        self.known(|k| {
            let b = k.blobs.get(id).filter(|b| from <= to && to <= b.len)?;
            let vols = b.spots.iter().filter_map(|s| Some((s.vol, k.volumes.get(&s.vol)?.clone()))).collect();
            let (mut next, mut skip) = (0, from);
            while let Some(s) = b.spots.get(next).filter(|s| s.len as u64 <= skip) {
                skip -= s.len as u64;
                next += 1;
            }
            Some(Reader { blobs: self.clone(), id: *id, vols, spots: b.spots.clone(), next, skip: skip as usize, left: to - from, buf: vec![], at: 0, end: 0 })
        })
    }
}
impl Reader {
    /// How many bytes are still to come.
    pub fn left(&self) -> u64 {
        self.left
    }
}
impl Read for Reader {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || b.is_empty() {
            return Ok(0);
        }
        while self.at == self.end {
            let s = *self.spots.get(self.next).ok_or_else(gone)?;
            self.load(&s)?;
            self.next += 1;
        }
        let n = b.len().min(self.end - self.at).min(self.left as usize);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        self.left -= n as u64;
        Ok(n)
    }
}
