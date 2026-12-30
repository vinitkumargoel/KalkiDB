//! Single records out of volumes, for a backup that has some of them already: which there are, and a volume made of those that it lacks.
use super::volume::{self, HEADER, Head, record_size};
use super::walk::Found;
use super::{Blobs, FRONT, Id};
use std::io::{self, ErrorKind};

/// The most bytes of a volume, about.
pub const MOST: u64 = volume::SIZE;

/// A record: a piece of a blob, and where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub id: Id,
    pub n: u32,
    pub last: bool,
    /// Of the bytes in it, which may be the piece in compressed form.
    pub len: u32,
    pub at: u64,
}
impl Piece {
    pub(super) fn of(at: u64, h: &Head) -> Piece {
        Piece { id: h.id, n: h.n, last: h.last, len: h.len, at }
    }
    /// Where the next record begins.
    pub fn end(&self) -> u64 {
        self.at + record_size(self.len as usize)
    }
    /// The second in which its blob was begun.
    pub fn second(&self) -> u32 {
        u32::from_be_bytes(self.id[..4].try_into().unwrap())
    }
}
/// The beginning of a volume that is made elsewhere.
/// `packed`: it may get compressed pieces.
pub fn front(id: u64, packed: bool) -> [u8; FRONT] {
    volume::front(id, if packed { volume::FORMAT } else { volume::PLAIN })
}
impl Blobs {
    /// The records of a volume that begin at `from` (which is where one begins, or 0) or later, and end before `upto`. `whole`: only
    /// those whose content is what was written, which has to be read for that. None: the volume is not there any more.
    pub fn pieces(&self, vol: u64, from: u64, upto: u64, whole: bool) -> Option<Vec<Piece>> {
        let v = self.known(|k| k.volumes.get(&vol).cloned())?;
        let (from, mut all) = (from.max(HEADER), vec![]);
        if !whole
            && v.full()
            && let Some(l) = v.file.metadata().ok().and_then(|m| v.find_list(m.len()))
            && v.read_list(&l, |e| all.push(Piece { id: e.id, n: e.n, last: e.last, len: e.spot.stored, at: e.spot.off as u64 }))
        {
            all.retain(|p| p.at >= from && p.end() <= upto);
            return Some(all);
        }
        all.clear();
        v.walk(from, upto, whole, &mut |f| {
            if let Found::Good(at, h) = f
                && v.torn.binary_search(&(at as u32)).is_err()
            {
                all.push(Piece::of(at, &h));
            }
            true
        });
        Some(all)
    }
    /// Adds a record to what is to stand at `off` in another volume. False: it is damaged here, or gone.
    pub fn copy_piece(&self, vol: u64, p: &Piece, to: u64, off: u64, out: &mut Vec<u8>) -> io::Result<bool> {
        let Some(v) = self.known(|k| k.volumes.get(&vol).cloned()) else { return Ok(false) };
        let (h, b) = match v.stored(p.at, &p.id) {
            Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof) => return Ok(false),
            r => r?,
        };
        let end = out.len() + record_size(b.len()) as usize;
        out.extend_from_slice(&h.write(to, off));
        out.extend_from_slice(&b);
        out.resize(end, 0);
        Ok(true)
    }
    /// Is this blob whole here, or being written?
    pub fn lives(&self, id: &Id) -> bool {
        self.known(|k| k.blobs.contains_key(id) || k.open.contains(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::blobs::sound::{Sound, sound};

    #[test]
    fn a_volume_of_picked_records() {
        let dir = std::env::temp_dir().join(format!("kalki-pack-{}", crate::base::hash::hex(&crate::types::bson::random_bytes::<8>())));
        std::fs::create_dir(&dir).unwrap();
        let blobs = Blobs::open(&dir).unwrap();
        for n in [0, 5, 3000, 100_000] {
            let mut w = blobs.begin();
            w.add(&vec![7; n]).unwrap();
            w.finish().unwrap();
        }
        let v = &blobs.volumes().unwrap()[0];
        let all = blobs.pieces(v.id, 0, v.bytes, true).unwrap();
        assert_eq!(all.last().unwrap().end(), v.bytes);
        assert_eq!(blobs.pieces(v.id, 0, v.bytes, false).unwrap(), all);
        assert_eq!(blobs.pieces(v.id, all[1].at, v.bytes - 1, true).unwrap(), all[1..all.len() - 1]);
        assert!(blobs.pieces(1, 0, 100, true).is_none() && blobs.lives(&all[0].id) && !blobs.lives(&[0; 12]));
        // every second one, in a volume of another id
        let mut b = front(77, false).to_vec();
        let some: Vec<Piece> = all.iter().skip(1).step_by(2).copied().collect();
        for p in &some {
            let off = b.len() as u64;
            assert!(blobs.copy_piece(v.id, p, 77, off, &mut b).unwrap());
        }
        std::fs::remove_dir_all(&dir).unwrap();
        let mut met = vec![];
        assert_eq!(sound(77, &mut &b[..], &mut |p| met.push((p.id, p.n, p.len))).unwrap(), Sound { end: b.len() as u64, bad: vec![] });
        assert_eq!(met, some.iter().map(|p| (p.id, p.n, p.len)).collect::<Vec<_>>());
    }
}
