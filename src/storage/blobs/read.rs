//! Reading blobs. A reader has the volumes open, so what it reads stays there for it even when the blob is deleted meanwhile.
use super::hands::Help;
use super::spots::Spots;
use super::volume::Volume;
use super::{Blobs, Id};
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::Arc;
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
    buf: Vec<u8>,
    at: usize,
    /// The piece behind that, which a helper reads already, and when the last one was begun with.
    ahead: Option<(usize, Help<Vec<u8>>)>,
    since: Option<Instant>,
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
