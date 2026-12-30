//! How long the server waits for whoever sends or takes a file. A whole one may take hours on a bad line, so there is no limit for that,
//! but one who moves a byte now and then must not hold a place for ever.
use std::time::{Duration, Instant};

/// Bytes a second that are always fast enough: less than the worst telephone line has.
const RATE: u64 = 4 << 10;

/// Waiting uses time up, and each byte that moves brings some back. What the server does itself, as writing to the disk, costs nothing.
pub(super) struct Pace {
    left: Duration,
    /// What can be saved up: the longest silence.
    most: Duration,
}
impl Pace {
    pub(super) fn new(start: Duration, most: Duration) -> Pace {
        Pace { left: start, most }
    }
    /// When a wait that begins now has to end.
    pub(super) fn until(&self) -> Instant {
        Instant::now() + self.left
    }
    /// So many bytes have moved since then.
    pub(super) fn moved(&mut self, since: Instant, bytes: u64) {
        self.count(since.elapsed(), bytes);
    }
    fn count(&mut self, waited: Duration, bytes: u64) {
        let back = Duration::from_micros(bytes.saturating_mul(1_000_000) / RATE);
        self.left = (self.left.saturating_sub(waited) + back).min(self.most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// How many seconds pass until one who moves so many bytes in each is sent away. None: not in a day.
    fn lasts(bytes: u64, start: u64, most: u64) -> Option<u64> {
        let mut p = Pace::new(Duration::from_secs(start), Duration::from_secs(most));
        (1..86_400).find(|_| {
            let late = p.left < Duration::from_secs(1);
            p.count(Duration::from_secs(1), bytes);
            late
        })
    }
    #[test]
    fn slow_lines_and_drips() {
        assert_eq!(lasts(RATE, 60, 60), None);
        assert_eq!(lasts(0, 60, 300), Some(61));
        assert!(lasts(1, 60, 60).is_some_and(|s| s < 62));
        assert!(lasts(RATE / 2, 60, 60).is_some_and(|s| s <= 121));
        // what was fast before doesn't count for long
        let mut p = Pace::new(Duration::from_secs(60), Duration::from_secs(300));
        p.count(Duration::from_secs(1), 1 << 40);
        assert_eq!(p.left, Duration::from_secs(300));
        p.count(Duration::from_secs(300), 0);
        assert!(p.left.is_zero());
    }
}
