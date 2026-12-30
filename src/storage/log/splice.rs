//! What the log tells others of a small change to a document: its edits.
use crate::types::bson::{hash_bytes, rd32};
pub use crate::types::edits::{Edit, apply, between};

/// What a record that is replicated says of a small change, for whoever has the document as it was: the edits since then. Laid out as
/// u32 length of all; u32 length of the steps; the steps: {_id: ...}, u32 length of the document before, u32 checksum of the bytes that
/// are taken out, u32 number of edits, for each u32 position, u32 bytes out, u32 bytes in, then all bytes that come in. Behind the
/// steps follows a patch (see patch.rs), which is of use only where the record is: other members get the record without it.
pub struct Steps {
    len: u32,
    sum: u32,
    pub edits: Vec<Edit>,
}
fn sum_out<'a>(out: impl ExactSizeIterator<Item = &'a [u8]>) -> u32 {
    let n = out.len() as u64;
    out.fold(n, hash_bytes) as u32
}
/// The bytes of a document that edits take out.
fn taken<'a>(doc: &'a [u8], edits: &'a [Edit]) -> impl ExactSizeIterator<Item = &'a [u8]> {
    edits.iter().map(|e| &doc[e.at as usize..][..e.out as usize])
}
fn put_edits(o: &mut Vec<u8>, len: u32, sum: u32, edits: &[Edit]) {
    [len, sum, edits.len() as u32].iter().for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
    edits.iter().flat_map(|e| [e.at, e.out, e.new.len() as u32]).for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
    edits.iter().for_each(|e| o.extend_from_slice(&e.new));
}
/// What takes these edits to a document back, for whoever has the document as they left it: u32 length of all, then the steps without an _id.
pub fn undo(was: &[u8], edits: &[Edit]) -> Vec<u8> {
    let mut by = 0;
    let back = edits.iter().zip(taken(was, edits)).map(|(e, out)| {
        let at = (e.at as i64 + by) as u32;
        by += e.grows();
        Edit { at, out: e.new.len() as u32, new: out.to_vec() }
    });
    let back: Vec<Edit> = back.collect();
    let mut o = vec![0; 4];
    put_edits(&mut o, (was.len() as i64 + by) as u32, sum_out(edits.iter().map(|e| &e.new[..])), &back);
    let n = o.len() as u32;
    o[..4].copy_from_slice(&n.to_le_bytes());
    o
}
/// The document before the edits that `undo` takes back. None: they were made to another one.
pub fn undone(now: &[u8], undo: &[u8]) -> Option<Vec<u8>> {
    let s = Steps::of(undo.get(4..)?).filter(|s| s.fit(now))?;
    let mut d = now.to_vec();
    apply(&mut d, &s.edits);
    Some(d)
}
/// The record of these edits to a document.
pub fn told(id: &[u8], was: &[u8], edits: &[Edit], patch: &[u8]) -> Vec<u8> {
    let mut o = vec![0; 8];
    o.extend_from_slice(id);
    put_edits(&mut o, was.len() as u32, sum_out(taken(was, edits)), edits);
    let n = o.len() as u32 - 8;
    o[4..8].copy_from_slice(&n.to_le_bytes());
    with_patch(&o, patch)
}
/// The record with another patch.
pub fn with_patch(rec: &[u8], patch: &[u8]) -> Vec<u8> {
    let mut o = [without_patch(rec), patch].concat();
    let n = o.len() as u32;
    o[..4].copy_from_slice(&n.to_le_bytes());
    o
}
/// The record as others get it, but for the length in front.
pub fn without_patch(rec: &[u8]) -> &[u8] {
    rec.get(4..8).and_then(|n| rec.get(..8 + rd32(n) as usize)).unwrap_or(rec)
}
/// {_id: ...} in such a record.
pub fn id_of(rec: &[u8]) -> &[u8] {
    rec.get(8..12).and_then(|n| rec.get(8..8 + rd32(n) as usize)).filter(|d| d.len() >= 5).unwrap_or(&[5, 0, 0, 0, 0])
}
impl Steps {
    pub fn read(rec: &[u8]) -> Option<Steps> {
        let b = without_patch(rec).get(8..)?;
        let (id, b) = b.split_at_checked(b.get(..4).map(rd32)? as usize)?;
        Steps::of(b).filter(|_| id.len() >= 5)
    }
    fn of(b: &[u8]) -> Option<Steps> {
        let h = b.get(..12)?;
        let (len, sum, n) = (rd32(h), rd32(&h[4..]), rd32(&h[8..]) as usize);
        let (list, mut rest) = b[12..].split_at_checked(n.checked_mul(12)?)?;
        let (mut edits, mut end) = (Vec::with_capacity(n), 0u32);
        for e in list.chunks_exact(12) {
            let (at, out) = (rd32(e), rd32(&e[4..]));
            if at < end || at.checked_add(out)? > len {
                return None;
            }
            let (new, more) = rest.split_at_checked(rd32(&e[8..]) as usize)?;
            (rest, end) = (more, at + out);
            edits.push(Edit { at, out, new: new.to_vec() });
        }
        rest.is_empty().then_some(Steps { len, sum, edits })
    }
    /// Is this the document that they were made to?
    pub fn fit(&self, doc: &[u8]) -> bool {
        doc.len() == self.len as usize && sum_out(taken(doc, &self.edits)) == self.sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_taken_back() {
        let was: Vec<u8> = (0..200).collect();
        let e = |at, out, new: &[u8]| Edit { at, out, new: new.to_vec() };
        for edits in [vec![e(3, 4, b"abcd")], vec![e(0, 0, b"new"), e(10, 5, b""), e(20, 1, b"longer than that"), e(199, 1, b"")], vec![e(0, 200, b"")]] {
            let mut now = was.clone();
            apply(&mut now, &edits);
            let undo = undo(&was, &edits);
            assert_eq!(undo.len(), rd32(&undo) as usize);
            assert_eq!(undone(&now, &undo).unwrap(), was);
            // not of another document
            assert!(undone(&was, &undo).is_none());
            for n in 0..undo.len() {
                assert!(undone(&now, &undo[..n]).is_none());
            }
        }
    }
}
