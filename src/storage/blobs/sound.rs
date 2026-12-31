//! Volumes outside of a store, as a backup has them: another id for one, and whether all in it is what was written.
use super::Piece;
use super::volume::{HEAD, HEADER, Head, born_of, sum};
use crate::types::bson::{hash_bytes, rd64};
use std::io::{self, ErrorKind, Read};

/// So many bytes of a volume say what it is.
pub const FRONT: usize = HEADER as usize;

/// The beginning of a volume, for a copy of it with another id. At 32 stands the id that it was begun with, if that is another one.
pub fn renamed(front: &[u8; FRONT], id: u64) -> [u8; FRONT] {
    let mut h = *front;
    if rd64(&h[32..]) == 0 {
        h.copy_within(16..24, 32);
    }
    h[16..24].copy_from_slice(&id.to_le_bytes());
    let sum = hash_bytes(2, &h[..56]);
    h[56..].copy_from_slice(&sum.to_le_bytes());
    h
}
/// What is in a volume.
#[derive(Debug, Default, PartialEq)]
pub struct Sound {
    /// Where its last whole record ends. A copy may have been cut behind it.
    pub end: u64,
    /// Where records begin that are not what was written. After a crash there may be some that no card names.
    pub bad: Vec<u64>,
}
/// Reads a volume and compares all sums in it. `each` gets the records that are what was written. An error of the kind InvalidData says that it is not this volume.
pub fn sound(id: u64, from: &mut dyn Read, each: &mut dyn FnMut(Piece)) -> io::Result<Sound> {
    let mut b = vec![];
    from.take(HEADER).read_to_end(&mut b)?;
    if b.len() < FRONT || hash_bytes(2, &b[..56]) != rd64(&b[56..]) || rd64(&b[16..]) != id {
        return Err(io::Error::new(ErrorKind::InvalidData, "its beginning is damaged"));
    }
    let born = born_of(&b);
    let mut s = Sound { end: HEADER, bad: vec![] };
    let (mut at, mut lost) = (HEADER, false);
    b.clear();
    loop {
        from.take((HEAD - b.len()) as u64).read_to_end(&mut b)?;
        if b.len() < HEAD {
            return Ok(s);
        }
        let Some(h) = Head::read(b[..].try_into().unwrap(), born, at) else {
            // records begin at multiples of 8: look for the next one
            if !std::mem::replace(&mut lost, true) {
                s.bad.push(at);
            }
            b.drain(..8);
            at += 8;
            continue;
        };
        b.clear();
        let rest = h.size() - HEAD as u64;
        if (from.take(rest).read_to_end(&mut b)? as u64) < rest {
            return Ok(s);
        }
        if sum(&b[..h.len as usize]) == h.sum {
            each(Piece::of(at, &h));
        } else {
            s.bad.push(at);
        }
        at += h.size();
        (s.end, lost) = (at, false);
        b.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::blobs::Blobs;

    #[test]
    fn a_copy_is_checked() {
        let dir = std::env::temp_dir().join(format!("kalki-sound-{}", crate::base::hash::hex(&crate::types::bson::random_bytes::<8>())));
        std::fs::create_dir(&dir).unwrap();
        let blobs = Blobs::open(&dir).unwrap();
        for n in [0, 5, 100_000] {
            let mut w = blobs.begin();
            w.add(&vec![7; n]).unwrap();
            w.finish().unwrap();
        }
        let v = &blobs.volumes().unwrap()[0];
        let b = std::fs::read(&v.path).unwrap()[..v.bytes as usize].to_vec();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(sound(v.id, &mut &b[..], &mut |_| {}).unwrap(), Sound { end: v.bytes, bad: vec![] });
        assert!(sound(v.id + 1, &mut &b[..], &mut |_| {}).is_err());
        let mut other = b.clone();
        other[..FRONT].copy_from_slice(&renamed(b[..FRONT].try_into().unwrap(), v.id + 1));
        assert_eq!(sound(v.id + 1, &mut &other[..], &mut |_| {}).unwrap(), Sound { end: v.bytes, bad: vec![] });
        // cut within the last record
        let cut = sound(v.id, &mut &b[..b.len() - 9], &mut |_| {}).unwrap();
        assert!(cut.end < v.bytes && cut.bad.is_empty());
        // the head of the second record (the first has no content), and the content of a later one
        let mut hurt = b.clone();
        hurt[FRONT + HEAD + 3] ^= 1;
        let at = b.len() - 1000;
        hurt[at] ^= 1;
        let s = sound(v.id, &mut &hurt[..], &mut |_| {}).unwrap();
        assert_eq!((s.end, s.bad.len(), s.bad[0]), (v.bytes, 2, (FRONT + HEAD) as u64));
    }
}
