//! Reading blobs. A reader has the volumes open, so what it reads stays there for it even when the blob is deleted meanwhile.
use super::hands::Help;
use super::spots::Spots;
use super::volume::Volume;
use super::volume::PIECE;
use super::{Blobs, Id};
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// What was read last is in buf[at..].
    buf: Vec<u8>,
    at: usize,
    /// The piece behind that, which a helper reads already, and when the last one was begun with.
    ahead: Option<(usize, Help<Vec<u8>>)>,
    since: Option<Instant>,
}
/// Buffers for pieces, for the next who reads or writes. To get a fresh one from the system and give it back costs more than to read a piece into it.
static SPARE: Mutex<Vec<Vec<u8>>> = Mutex::new(vec![]);
/// See fork::renew.
#[cfg(feature = "embed")]
pub(super) fn forked() {
    crate::base::fork::renew(&SPARE, vec![]);
}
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
impl Drop for Reader {
    fn drop(&mut self) {
        spare(std::mem::take(&mut self.buf));
    }
}
/// Whoever takes a piece in less time gets the next one read ahead. Others would only keep it in memory.
const QUICK: Duration = Duration::from_millis(100);
impl Blobs {
    /// Reads bytes from..to of a blob. None: it is not here, or not so long.
    pub fn read(self: &Arc<Self>, id: &Id, from: u64, to: u64) -> Option<Reader> {
        self.known(|k| {
            let b = k.blobs.get(id).filter(|b| from <= to && to <= b.len)?;
            let vols = b.spots.iter().filter_map(|s| Some((s.vol, k.volumes.get(&{ s.vol })?.clone()))).collect();
            let (mut next, mut skip) = (0, from);
            while let Some(s) = b.spots.get(next).filter(|s| s.len as u64 <= skip) {
                skip -= s.len as u64;
                next += 1;
            }
            Some(Reader { blobs: self.clone(), id: *id, vols, spots: b.spots.clone(), next, skip: skip as usize, left: to - from, buf: vec![], at: 0, ahead: None, since: None })
        })
    }
    /// Does this blob only lack what would be behind these places, by volume?
    pub fn is_cut_off(&self, id: &Id, ends: &HashMap<u64, u64>) -> bool {
        let spots = self.known(|k| k.blobs.get(id).map(|b| b.spots.iter().map(|s| (*s, k.volumes.get(&{ s.vol }).cloned())).collect::<Vec<_>>())).unwrap_or_default();
        let (behind, before): (Vec<_>, Vec<_>) = spots.into_iter().partition(|(s, _)| ends.get(&{ s.vol }).is_some_and(|end| s.off as u64 + s.size() > *end));
        !behind.is_empty() && before.iter().all(|(s, v)| v.as_ref().is_some_and(|v| v.piece(s.off as u64, id).is_ok()))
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
        while self.at == self.buf.len() {
            let gone = || io::Error::new(io::ErrorKind::InvalidData, "a part of this file is missing");
            let s = self.spots.get(self.next).ok_or_else(gone)?;
            let vol = self.vols.get(&{ s.vol }).ok_or_else(gone)?;
            if self.buf.capacity() == 0 {
                (self.buf, self.at) = (buffer(s.stored as usize), 0);
                self.buf.clear();
            }
            let piece = match self.ahead.take_if(|a| a.0 == self.next) {
                Some((_, h)) => h.get().map(|b| {
                    self.buf = b;
                    0
                }),
                None => vol.piece_into(s, &self.id, &mut self.buf),
            };
            // (after an error nothing in the buffer may be taken for content)
            let begin = piece.inspect_err(|e| {
                self.buf.clear();
                self.at = 0;
                self.blobs.note(&self.id, s, e)
            })?;
            self.at = begin + std::mem::take(&mut self.skip).min(self.buf.len() - begin);
            self.next += 1;
            // Only unpacking is worth a helper.
            let quick = self.since.replace(Instant::now()).is_some_and(|t| t.elapsed() < QUICK);
            if quick
                && self.left > (self.buf.len() - self.at) as u64
                && let Some(s) = self.spots.get(self.next).copied().filter(|s| s.stored < s.len)
                && let Some(v) = self.vols.get(&{ s.vol }).cloned()
            {
                let id = self.id;
                self.ahead = Help::ask(move || v.piece(s.off as u64, &id)).map(|h| (self.next, h));
            }
        }
        let n = b.len().min(self.buf.len() - self.at).min(self.left as usize);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        self.left -= n as u64;
        Ok(n)
    }
}
