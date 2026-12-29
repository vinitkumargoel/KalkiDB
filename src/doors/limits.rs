//! How much a key may ask for, and how often the log hears of those that are turned away. Only in memory: a new start of the server
//! begins anew.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::web_server::lock;

const MINUTE: Duration = Duration::from_secs(60);

/// The calls of one key.
pub struct Meter {
    /// Those that are left for now. It fills up again as time goes by.
    left: f64,
    at: Instant,
    /// Those that are running.
    pub running: i64,
    told: Seldom,
}
impl Default for Meter {
    fn default() -> Meter {
        Meter { left: f64::MAX, at: Instant::now(), running: 0, told: Seldom::default() }
    }
}
impl Meter {
    /// Adds what has come since the last time, for a key that may make so many calls a minute.
    pub fn refill(&mut self, minute: i64) {
        self.left = (self.left + self.at.elapsed().as_secs_f64() * minute as f64 / MINUTE.as_secs_f64()).min(minute as f64);
        self.at = Instant::now();
    }
    /// The seconds until so many calls are left. None: they are now.
    pub fn wait_for(&self, calls: usize, minute: i64) -> Option<u64> {
        let missing = calls as f64 - self.left;
        (missing > 0.0).then(|| (missing * MINUTE.as_secs_f64() / minute as f64).ceil() as u64)
    }
    pub fn spend(&mut self, calls: usize) {
        self.left -= calls as f64;
    }
    /// For a call that was counted and then didn't run.
    pub fn give_back(&mut self) {
        self.left += 1.0;
    }
    /// Is the log to hear that it was turned away?
    pub fn tells(&mut self) -> bool {
        self.told.due()
    }
    /// Nobody needs to remember it any more.
    pub fn is_over(&self) -> bool {
        self.running == 0 && self.at.elapsed() >= MINUTE
    }
}

/// Something that is said once a minute at most.
#[derive(Default)]
struct Seldom(Option<Instant>);
impl Seldom {
    /// Is it time to say it again? Notes the time if so.
    fn due(&mut self) -> bool {
        let yes = self.0.is_none_or(|t| t.elapsed() >= MINUTE);
        if yes {
            self.0 = Some(Instant::now());
        }
        yes
    }
}
/// Requests with keys that nobody has.
#[derive(Default)]
pub struct Unknown(Mutex<(Seldom, u32)>);
impl Unknown {
    /// Counts one more. How many came since the log last heard of them, if it is to hear of them now.
    pub fn count(&self) -> Option<String> {
        let mut s = lock(&self.0);
        s.1 += 1;
        if !s.0.due() {
            return None;
        }
        let n = std::mem::take(&mut s.1);
        Some(if n == 1 { "a request".into() } else { format!("{n} requests") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calls_come_back() {
        let mut m = Meter::default();
        m.refill(60);
        assert!(m.wait_for(60, 60).is_none() && m.wait_for(61, 60) == Some(1));
        m.spend(60);
        assert_eq!(m.wait_for(1, 60), Some(1));
        assert_eq!(m.wait_for(10, 60), Some(10));
        m.at -= Duration::from_secs(5);
        m.refill(60);
        assert!(m.wait_for(5, 60).is_none() && m.wait_for(6, 60) == Some(1));
        m.at -= MINUTE * 2;
        assert!(m.is_over());
        m.refill(60);
        assert!(m.wait_for(60, 60).is_none() && m.wait_for(61, 60).is_some());
        assert!(m.tells() && !m.tells());
    }
    #[test]
    fn strange_keys_are_told_once() {
        let u = Unknown::default();
        assert_eq!(u.count().as_deref(), Some("a request"));
        assert!(u.count().is_none() && u.count().is_none());
        lock(&u.0).0 = Seldom::default();
        assert_eq!(u.count().as_deref(), Some("3 requests"));
    }
}
