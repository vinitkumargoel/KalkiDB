//! Which documents an index must be careful for. One array, one text too long for a key or one decimal keeps queries from short cuts that
//! are right for all other values. An index knows its few such documents by their record ids, so that it can use them again once
//! the last of them is gone.
use crate::bson::*;
use std::collections::BTreeSet;

/// An index forgets who they are when there are more of a kind than this, and then stays careful: such values are usual in it.
const MOST: usize = if cfg!(feature = "tiny-segments") { 40 } else { 10_000 };

/// What a document can be there for: it has an array, a key that was cut, or a value that keys cannot give back.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Why {
    Array,
    Cut,
    Other,
}
pub const ALL: [Why; 3] = [Why::Array, Why::Cut, Why::Other];

#[derive(Default)]
struct Few {
    rids: BTreeSet<u32>,
    /// There were too many, or nobody has counted them.
    lost: bool,
    /// Snapshots from before this optime may see one that has gone since.
    until: u64,
}
#[derive(Default)]
pub struct Odd {
    all: [Few; 3],
    /// Goes up when a document becomes one of them, stays one with other values, or is one no more.
    ver: u64,
}
impl Odd {
    /// For an index that does not keep count.
    pub fn unknown() -> Odd {
        let mut o = Odd::default();
        ALL.iter().for_each(|w| o.lose(*w));
        o
    }
    fn lose(&mut self, w: Why) {
        self.all[w as usize] = Few { lost: true, ..Few::default() };
    }
    pub fn add(&mut self, w: Why, rid: u32) {
        let f = &mut self.all[w as usize];
        self.ver += 1;
        if !f.lost {
            f.rids.insert(rid);
            if f.rids.len() > MOST {
                self.lose(w);
            }
        }
    }
    /// The document is no longer one of them, but snapshots from before `until` may still see that it was. True: it was the last one.
    pub fn drop(&mut self, w: Why, rid: u32, until: u64) -> bool {
        let f = &mut self.all[w as usize];
        if f.rids.is_empty() || !f.rids.remove(&rid) {
            return false;
        }
        self.ver += 1;
        f.until = f.until.max(until);
        f.rids.is_empty()
    }
    /// Is there none, and sees no snapshot from `oldest` on one either?
    pub fn none(&self, w: Why, oldest: u64) -> bool {
        let f = &self.all[w as usize];
        !f.lost && f.rids.is_empty() && f.until <= oldest
    }
    /// At most so many have an array or a value that keys cannot give back. None: nobody knows them all.
    pub fn some(&self) -> Option<usize> {
        let [a, _, o] = &self.all;
        (!a.lost && !o.lost).then(|| a.rids.len() + o.rids.len())
    }
    /// Those, once each.
    pub fn who(&self) -> Vec<u32> {
        let [a, _, o] = &self.all;
        a.rids.union(&o.rids).copied().collect()
    }
    /// The state that this list is good for.
    pub fn ver(&self) -> u64 {
        self.ver
    }
    /// For a file: the record ids of each kind, or null.
    pub fn write(&self, o: &mut Vec<u8>) {
        let list = |f: &Few| if f.lost { V::null() } else { V::new(BIN, &[&(f.rids.len() as u32 * 4).to_le_bytes()[..], &[0], &f.rids.iter().flat_map(|r| r.to_le_bytes()).collect::<Vec<u8>>()].concat()) };
        o.raw(ARRAY, b"odd", &V::array(self.all.iter().map(list)).b);
    }
    /// Reads that back, without the documents that are not `good`. What is not there counts as unknown.
    pub fn read(d: &[u8], good: impl Fn(u32) -> bool) -> Odd {
        let mut out = Odd::unknown();
        let lists = get(d, b"odd").filter(|e| e.t == ARRAY);
        for (f, e) in out.all.iter_mut().zip(lists.iter().flat_map(|l| iter(l.v))).filter(|x| x.1.t == BIN) {
            *f = Few { rids: e.v[5..].chunks_exact(4).map(rd32).filter(|r| good(*r)).collect(), ..Few::default() };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_who_is_there() {
        let mut o = Odd::default();
        let w = Why::Cut;
        o.add(w, 1);
        o.add(w, 1);
        o.add(w, 7);
        assert!(!o.drop(w, 2, 9) && !o.drop(w, 1, 5) && !o.none(w, 9));
        assert!(o.none(Why::Array, 0) && o.drop(w, 7, 3));
        // a snapshot of 4 may see that 1 was one of them
        assert!(!o.none(w, 4) && o.none(w, 5) && !o.drop(w, 7, 3));
        (0..=MOST as u32).for_each(|r| o.add(Why::Array, r));
        (0..=MOST as u32).for_each(|r| _ = o.drop(Why::Array, r, 0));
        assert!(!o.none(Why::Array, u64::MAX), "nobody knows them all");
    }
    #[test]
    fn comes_back_from_a_file() {
        let mut o = Odd::default();
        [3, 4, 900].iter().for_each(|r| o.add(Why::Other, *r));
        (0..=MOST as u32).for_each(|r| o.add(Why::Array, r));
        let d = crate::oplog::doc(|b| o.write(b));
        let mut o = Odd::read(&d, |r| r != 4);
        assert!(o.none(Why::Cut, 0) && !o.none(Why::Array, 0));
        assert!(!o.drop(Why::Other, 4, 0) && !o.drop(Why::Other, 3, 0) && o.drop(Why::Other, 900, 0) && o.none(Why::Other, 0));
        let old = Odd::read(&crate::oplog::doc(|_| {}), |_| true);
        assert!(ALL.iter().all(|w| !old.none(*w, u64::MAX)), "a file that does not say it");
    }
}
