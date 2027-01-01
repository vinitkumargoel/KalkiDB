//! Memory for what people and programs send to a door, or take from it slowly, outside of the commands, which count their own. All of them
//! together can have a part of the machine's, and one of them only a part of that, so that nobody keeps the others out.
use super::web_server::lock;
use crate::base::work;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The memory for one purpose.
pub struct Shares {
    /// All together have one of so many parts of the machine's memory, but so many bytes at least and at most.
    part: u64,
    least: usize,
    most: usize,
    /// One of them may have so much in any case, and otherwise a quarter of what there is for all.
    each: usize,
    /// What is taken, and by whom.
    held: Mutex<(usize, BTreeMap<String, usize>)>,
}
impl Shares {
    pub const fn new(part: u64, least: usize, most: usize, each: usize) -> Shares {
        Shares { part, least, most, each, held: Mutex::new((0, BTreeMap::new())) }
    }
    /// For this one, nothing yet.
    pub fn of(&'static self, who: impl Into<String>) -> Share {
        Share { all: self, who: who.into(), has: 0 }
    }
    fn whole(&self) -> usize {
        ((work::machine() / self.part) as usize).clamp(self.least, self.most)
    }
    fn change(&self, who: &str, was: usize, is: usize) -> bool {
        let mut h = lock(&self.held);
        let (all, own) = (h.0 - was + is, h.1.get(who).copied().unwrap_or(0) - was + is);
        let whole = self.whole();
        if is > was && (all > whole || own > self.each.max(whole / 4)) {
            return false;
        }
        h.0 = all;
        if own == 0 {
            h.1.remove(who);
        } else if let Some(n) = h.1.get_mut(who) {
            *n = own;
        } else {
            h.1.insert(who.into(), own);
        }
        true
    }
}
/// What one request, file or session has of it. It is given back when this is dropped.
pub struct Share {
    all: &'static Shares,
    who: String,
    has: usize,
}
impl Share {
    /// It needs so many bytes from now on. False: there is no room for them, and it has what it had.
    pub fn set(&mut self, bytes: usize) -> bool {
        let ok = bytes == self.has || self.all.change(&self.who, self.has, bytes);
        if ok {
            self.has = bytes;
        }
        ok
    }
}
impl Drop for Share {
    fn drop(&mut self) {
        self.set(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_leaves_room_for_others() {
        static ALL: Shares = Shares::new(1, 1000, 1000, 300);
        let (mut a, mut b, mut c, mut d) = (ALL.of("a"), ALL.of("a"), ALL.of("b"), ALL.of("c"));
        assert!(a.set(200) && b.set(100) && !b.set(101) && !a.set(201));
        assert!(c.set(300) && d.set(300));
        // (the last hundred is for whoever has less than his part)
        assert!(!ALL.of("d").set(101) && ALL.of("d").set(100));
        drop(a);
        assert!(b.set(300) && b.set(0) && b.set(50));
        (drop(b), drop(c), drop(d));
        assert_eq!(*lock(&ALL.held), (0, BTreeMap::new()));
    }
}
