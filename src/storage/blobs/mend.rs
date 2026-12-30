//! Putting damaged pieces right, with what another member of the replica set has.
//!
//! Only the pieces that are damaged are written once more, at the end of the newest volume, and then take their place all at once, just as
//! when a volume is written anew (clean.rs). So a reader finds the old piece or the new one, a crash in between does no harm, and a large
//! file with one bad place costs one piece. The volume with the damaged ones goes when nothing in it is needed any more.
use super::clean::{Move, STEP};
use super::volume::sum;
use super::{Blobs, Id, Spot};
use std::io;

/// What has become of a damaged blob.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mended {
    /// All of it can be read again, or could be all the time.
    Whole,
    /// Pieces are missing that nobody had.
    Hurt,
    /// It is not here any more.
    Gone,
}
impl Blobs {
    /// Reads a blob and puts its damaged pieces right. `fetch` gives the bytes from..to of it, or None if nobody has them. It is not asked
    /// for anything else once the piece that is known to be damaged can't be had, unless `all` says to try the others too.
    pub fn mend(&self, id: &Id, all: bool, fetch: &mut dyn FnMut(u64, u64) -> Option<Vec<u8>>) -> io::Result<Mended> {
        let Some(spots) = self.known(|k| k.blobs.get(id).map(|b| b.spots.clone())) else { return Ok(Mended::Gone) };
        let mut pieces: Vec<(u32, u64, Spot)> = Vec::with_capacity(spots.len());
        let mut end = 0;
        for (n, s) in spots.iter().enumerate() {
            pieces.push((n as u32, end, *s));
            end += s.len as u64;
        }
        if let Some(first) = self.hurt_at(id).and_then(|h| pieces.iter().position(|p| p.2 == h)) {
            pieces[..=first].rotate_right(1);
        }
        let (mut moved, mut bytes, mut lost, mut r) = (vec![], 0, None, Ok(()));
        for (n, at, spot) in pieces {
            let Err(why) = self.look_at(id, &spot) else { continue };
            // (another member's piece has to be the one that was here)
            let new = fetch(at, at + spot.len as u64).filter(|b| b.len() == spot.len as usize && self.fits(id, &spot, b));
            let Some(b) = new else {
                lost.get_or_insert((spot, why.to_string()));
                if all { continue } else { break }
            };
            match self.append(*id, n, n as usize + 1 == spots.len(), &b) {
                Ok(to) => moved.push(Move { id: *id, n, from: spot, to }),
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
            bytes += b.len() as u64;
            if bytes >= STEP {
                self.change_places(std::mem::take(&mut moved))?;
                bytes = 0;
            }
        }
        // (what has been written counts, also if the next piece could not be)
        self.change_places(moved)?;
        r?;
        let hurt = lost.is_some();
        if self.len(id).is_none() {
            return Ok(Mended::Gone);
        }
        self.hurt_is(id, lost);
        Ok(if hurt { Mended::Hurt } else { Mended::Whole })
    }
    /// Can this piece be read?
    fn look_at(&self, id: &Id, s: &Spot) -> io::Result<()> {
        // (its volume has gone: the piece has been moved meanwhile, or nobody needs it)
        let Some(v) = self.known(|k| k.volumes.get(&{ s.vol }).cloned()) else { return Ok(()) };
        v.piece(s.off as u64, id).map(|_| ())
    }
    /// If the head of a damaged piece is intact, it tells whether this is what was written.
    fn fits(&self, id: &Id, s: &Spot, new: &[u8]) -> bool {
        let Some(v) = self.known(|k| k.volumes.get(&{ s.vol }).cloned()) else { return true };
        let Some(h) = v.head(s.off as u64).ok().flatten().filter(|h| h.id == *id) else { return true };
        // (of a compressed one the checksum in the head is that of other bytes. Its own stands before them, if that is not what is damaged)
        let is = if h.raw == 0 { Some(h.sum) } else { v.sum_in(s.off as u64) };
        is.is_none_or(|is| is == sum(new))
    }
}
