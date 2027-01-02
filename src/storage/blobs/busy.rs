//! Since when the disk has been at the same write or flush of a volume. One that is gone without an error never ends it, and then another member has to take over
//! (replication/health.rs), also where nothing but files is written.
use super::{Blobs, Tail};
use crate::storage::log::{ago, millis};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::time::Duration;

/// A flush brings all to the disk that has been written since the last one, up to a whole volume. A disk that manages so many bytes in a second is slow, but answers.
const SLOWEST: u64 = 8 << 20;

/// When each began, as millis() counts, or later if much is to be brought to the disk. 0: there is none.
#[derive(Default)]
pub(super) struct Since {
    /// What is done with the tail locked, and flushes, of which there is one at a time.
    tail: AtomicU64,
    flush: AtomicU64,
}
/// The disk is at work while this lives.
pub(super) struct Busy<'a>(&'a AtomicU64, u64);
impl<'a> Busy<'a> {
    /// `bytes`: so many are on their way to the disk.
    fn new(at: &'a AtomicU64, bytes: u64) -> Busy<'a> {
        Busy(at, at.swap(millis() + bytes * 1000 / SLOWEST, Relaxed))
    }
}
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        // (one may be a part of another)
        self.0.store(self.1, Relaxed);
    }
}
impl Blobs {
    /// For as long as the disk has been at the same write or flush, less the time that so many bytes may take.
    pub fn stuck(&self) -> Duration {
        ago(&self.since.tail).max(ago(&self.since.flush))
    }
    /// Call with the tail locked, and drop it before. None: the files go to several drives, which are given up one by one when they don't answer (storage/spread).
    pub(super) fn at_tail(&self, t: &Tail) -> Option<Busy<'_>> {
        self.busy(&self.since.tail, t.vol.as_deref())
    }
    /// Call with `sync` locked.
    pub(super) fn at_flush(&self, vol: &super::Volume) -> Option<Busy<'_>> {
        self.busy(&self.since.flush, Some(vol))
    }
    fn busy<'a>(&self, at: &'a AtomicU64, vol: Option<&super::Volume>) -> Option<Busy<'a>> {
        let many = vol.map_or_else(|| self.drives().is_some_and(|d| d.is_on()), |v| v.file.spread().is_some());
        (!many).then(|| Busy::new(at, vol.map_or(0, |v| v.end().saturating_sub(v.synced()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn much_may_take_longer() {
        let at = AtomicU64::new(0);
        let sleep = || std::thread::sleep(Duration::from_millis(30));
        let all = Busy::new(&at, 0);
        sleep();
        let long = ago(&at);
        assert!(long >= Duration::from_millis(25));
        {
            let _part = Busy::new(&at, 100 * SLOWEST);
            sleep();
            assert!(ago(&at).is_zero());
        }
        assert!(ago(&at) > long);
        drop(all);
        assert!(at.load(Relaxed) == 0 && ago(&at).is_zero());
    }
}
