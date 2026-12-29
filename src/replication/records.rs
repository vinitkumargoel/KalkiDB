//! Records of the log on their way from one member to another, or to an archive, and where a member's log goes on behind one of them.
use crate::base::err::*;
use crate::replication::member::order;
use crate::storage::log::{Log, Rec, Stamp};
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;

/// Behind records on their way: kind (and whether more of its group follow), collection, record id, sizes of document and trailer.
pub(super) const HEAD: usize = 20;

pub fn put_rec(o: &mut Vec<u8>, r: &Rec) {
    for n in [r.kind | (r.part as u32) << 8, r.coll, r.rid, r.data.len() as u32, r.tail.len() as u32] {
        o.extend_from_slice(&n.to_le_bytes());
    }
    o.extend_from_slice(r.data);
    o.extend_from_slice(r.tail);
}
pub fn get_recs(mut b: &[u8]) -> Res<Vec<Rec<'_>>> {
    let mut v = vec![];
    while !b.is_empty() {
        let cut = || Err { code: INTERNAL_ERROR, msg: "records from another member are damaged".into(), extra: vec![] };
        let h = b.get(..HEAD).ok_or_else(cut)?;
        let (k, n, t) = (rd32(h), rd32(&h[12..]) as usize, rd32(&h[16..]) as usize);
        let data = b.get(HEAD..HEAD + n).ok_or_else(cut)?;
        let tail = b.get(HEAD + n..HEAD + n + t).ok_or_else(cut)?;
        v.push(Rec { kind: k & 3, coll: rd32(&h[4..]), rid: rd32(&h[8..]), data, tail, part: k >> 8 != 0, size: crate::storage::log::rec_size(n + if t > 0 { t + 4 } else { 0 }) });
        b = &b[HEAD + n + t..];
    }
    Ok(v)
}
pub(super) fn put_recs(o: &mut Vec<u8>, b: &[u8]) {
    o.bin("recs", 0, b);
    o.i64("sum", hash_bytes(9, b) as i64);
}
pub(super) fn recs_of(d: &[u8]) -> Res<&[u8]> {
    let b = get(d, b"recs").filter(|e| e.t == BIN).and_then(|e| e.v.get(5..)).unwrap_or(&[]);
    if hash_bytes(9, b) != opt_int(d, "sum", 0) as u64 {
        return err(INTERNAL_ERROR, "records from another member were damaged on the way");
    }
    Ok(b)
}
pub enum Place {
    Here((u64, u64)),
    /// The log no longer goes back that far.
    Gone,
    /// There is no such record here.
    Differs,
}
/// Finds the end of the record with this optime.
pub fn place(log: &Log, after: &Stamp) -> Place {
    let (seq, before) = log.bottom();
    let mut at = log.seek(after.ts.saturating_sub(1));
    if at.0 <= seq {
        if before.ts > after.ts {
            return Place::Gone;
        }
        if at.0 < seq {
            at = log.first_of(seq);
        }
        if order(&before) == order(after) {
            return Place::Here(log.first_of(seq));
        }
    }
    let mut found = None;
    let there = log.walk(&mut at, &mut |off, r| match r.stamp() {
        Some(s) if s.ts == after.ts => {
            if s.term == after.term && !r.part {
                found = Some((log.info(off).seq.load(Acquire), off % crate::storage::log::SEG + r.size));
            }
            true
        }
        Some(s) => s.ts < after.ts,
        None => true,
    });
    match found {
        Some(p) => Place::Here(p),
        None if !there => Place::Gone,
        None => Place::Differs,
    }
}
