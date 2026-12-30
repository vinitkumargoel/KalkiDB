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
fn sum_out(doc: &[u8], edits: &[Edit]) -> u32 {
    edits.iter().fold(edits.len() as u64, |h, e| hash_bytes(h, &doc[e.at as usize..][..e.out as usize])) as u32
}
/// The record of these edits to a document.
pub fn told(id: &[u8], was: &[u8], edits: &[Edit], patch: &[u8]) -> Vec<u8> {
    let mut o = vec![0; 8];
    o.extend_from_slice(id);
    [was.len() as u32, sum_out(was, edits), edits.len() as u32].iter().for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
    edits.iter().flat_map(|e| [e.at, e.out, e.new.len() as u32]).for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
    edits.iter().for_each(|e| o.extend_from_slice(&e.new));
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
        (id.len() >= 5 && rest.is_empty()).then_some(Steps { len, sum, edits })
    }
    /// Is this the document that they were made to?
    pub fn fit(&self, doc: &[u8]) -> bool {
        doc.len() == self.len as usize && sum_out(doc, &self.edits) == self.sum
    }
}
