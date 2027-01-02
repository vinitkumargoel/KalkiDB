//! Records of the log on their way from one member to another, or to an archive, and where a member's log goes on behind one of them.
use crate::base::err::*;
use crate::replication::member::order;
use crate::storage::log::{Log, NOTE, PATCH, Rec, Stamp, splice};
use crate::storage::people::tells_some;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;

/// Behind records on their way: kind (and whether more of its group follow), collection, record id, sizes of document and trailer.
const HEAD: usize = 20;
/// Set in the size of a document if there is only what is new in it. Older versions take that for damage, and not for something else.
const SMALL: u32 = 1 << 31;

/// Set in the size of the trailer of a record that says of users and roles only which have changed. Older versions take that for damage too.
const NAMED: u32 = 1 << 31;

pub fn put_rec(o: &mut Vec<u8>, r: &Rec) {
    let small = r.kind == PATCH;
    let data = if small { splice::without_patch(r.data) } else { r.data };
    let named = if r.kind == NOTE && tells_some(r.data) { NAMED } else { 0 };
    for n in [r.kind | (r.part as u32) << 8, r.coll, r.rid, data.len() as u32 | if small { SMALL } else { 0 }, r.tail.len() as u32 | named] {
        o.extend_from_slice(&n.to_le_bytes());
    }
    o.extend_from_slice(data);
    o.extend_from_slice(r.tail);
}
pub fn get_recs(mut b: &[u8]) -> Res<Vec<Rec<'_>>> {
    let mut v = vec![];
    while !b.is_empty() {
        let cut = || Err { code: INTERNAL_ERROR, msg: "records from another member are damaged".into(), extra: vec![] };
        let h = b.get(..HEAD).ok_or_else(cut)?;
        let (k, n, t) = (rd32(h), (rd32(&h[12..]) & !SMALL) as usize, (rd32(&h[16..]) & !NAMED) as usize);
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
/// Was the record with this optime written at the same millisecond here? Servers that were set up at the same time may have the
/// same optimes.
pub fn same_time(log: &Log, s: &Stamp) -> bool {
    let mut yes = true;
    let mut at = log.seek(s.ts.saturating_sub(1));
    log.walk(&mut at, &mut |_, r| {
        let Some(x) = r.stamp() else { return true };
        if x.ts == s.ts {
            yes &= s.wall == 0 || x.wall == s.wall;
        }
        x.ts <= s.ts
    });
    yes
}
/// Records on their way in, of which the last group may still lack its end.
#[derive(Default)]
pub(super) struct Arrived {
    bytes: Vec<u8>,
    /// Records at the end whose group is not whole. The next request leaves them out.
    pub(super) skip: usize,
}
impl Arrived {
    /// Takes in more of them, and hands over all that make up whole groups. After an error the source is asked anew.
    pub(super) fn take<T>(&mut self, more: &[u8], whole: impl FnOnce(&[Rec]) -> Res<T>) -> Res<T> {
        self.bytes.extend_from_slice(more);
        let recs = get_recs(&self.bytes)?;
        let n = recs.iter().rposition(|r| !r.part).map_or(0, |i| i + 1);
        self.skip = recs.len() - n;
        let done = whole(&recs[..n])?;
        let bytes = recs[..n].iter().map(|r| HEAD + r.data.len() + r.tail.len()).sum::<usize>();
        drop(recs);
        self.bytes.drain(..bytes);
        if self.bytes.is_empty() {
            self.bytes = vec![]; // a large transaction leaves no large buffer
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_are_handed_over_whole() {
        let sent = |rids: &[(u32, bool)]| {
            let mut b = vec![];
            rids.iter().for_each(|&(rid, part)| put_rec(&mut b, &Rec { kind: 1, coll: 5, rid, data: b"data", tail: b"tail", part, size: 0 }));
            b
        };
        let rids = |r: &[Rec]| Ok(r.iter().map(|r| r.rid).collect::<Vec<_>>());
        let mut a = Arrived::default();
        assert_eq!(a.take(&sent(&[(1, false), (2, true)]), rids).unwrap(), [1]);
        assert_eq!(a.skip, 1);
        assert_eq!(a.take(&sent(&[(3, true)]), rids).unwrap(), []);
        assert_eq!(a.skip, 2);
        assert_eq!(a.take(&sent(&[(4, false), (5, false)]), rids).unwrap(), [2, 3, 4, 5]);
        assert_eq!((a.skip, a.bytes.len()), (0, 0));
        assert!(a.take(&sent(&[(6, false)])[..10], rids).is_err());
    }
}
