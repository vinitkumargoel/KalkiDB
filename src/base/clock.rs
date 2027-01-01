//! What time it is, and the date of a day.
use crate::base::lock::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Milliseconds since 1970.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
/// Is this cluster time, seconds since 1970 in its upper half, so far ahead that it can't be meant? It would stay in the log for good, and
/// leave no room for what comes later.
pub fn too_far(ts: u64) -> bool {
    (ts >> 32) as i64 > now_ms() / 1000 + 365 * 86400
}
/// A clock that the clock of the machine can't hurry. That may be set ahead, by mistake or by someone who wants things to end. While the server
/// runs it knows how much time has passed. So what the other one is ahead counts only once it has kept to that for a while: until then the time
/// goes on from where it was. Small steps are added up, as many of them lead as far as a large one.
pub struct Steady {
    at: Instant,
    wall: i64,
    /// So many milliseconds it may be ahead.
    jump: i64,
    /// Since when it is further ahead, and by how much then.
    ahead: Option<(Instant, i64)>,
}
impl Steady {
    pub fn new(at: Instant, wall: i64, jump: i64) -> Steady {
        Steady { at, wall, jump, ahead: None }
    }
    /// The time that counts, when the machine's clock says `wall`.
    pub fn tell(&mut self, at: Instant, wall: i64, waits: Duration) -> i64 {
        let passed = at.saturating_duration_since(self.at).as_millis() as i64;
        let (going_on, by) = (self.wall + passed, wall - self.wall - passed);
        if by < 0 {
            // (one that was set back is believed at once: what is to end lasts longer then)
            *self = Steady::new(at, wall, self.jump);
            return wall;
        }
        // (no two clocks of a machine are alike: one may gain a second in a quarter of an hour)
        if by <= self.jump + passed / 1000 {
            self.ahead = None;
            return wall;
        }
        let since = match self.ahead {
            Some((t, had)) if (by - had).abs() <= self.jump => t,
            _ => self.ahead.insert((at, by)).0,
        };
        if at.saturating_duration_since(since) < waits {
            return going_on;
        }
        *self = Steady::new(at, wall, self.jump);
        wall
    }
}
/// The time for the next change in the log, whose last one is from `last`. Once there, a time stays in the log for good, and other servers of a
/// cluster don't take over one that is so far ahead that it can't be meant (`too_far`). A clock that is wrong right after the machine has started,
/// or for a moment, must not do that. So one that is this far ahead of the last change counts only when it has been for an hour.
pub fn for_log(last: i64) -> i64 {
    /// Less than what too_far() allows.
    const FAR: i64 = 300 * DAY;
    const WAITS: Duration = Duration::from_secs(if cfg!(feature = "tiny-segments") { 20 } else { 3600 });
    static DOUBT: Mutex<Option<(Instant, i64)>> = Mutex::new(None);
    let now = now_ms();
    if last <= 0 || now - last <= FAR {
        return now;
    }
    let mut doubt = DOUBT.lock().unwrap();
    // since when it has gone on like this
    let same = |(t, was): &(Instant, i64)| (now - was - t.elapsed().as_millis() as i64).abs() <= 60_000;
    let first = !doubt.as_ref().is_some_and(same);
    if first {
        *doubt = Some((Instant::now(), now));
        let days = (now - last) / DAY;
        crate::base::report::say('W', "STORAGE", &format!("the clock says {}, {days} days after the last change. In case it is wrong, changes are noted with the time of the last one for an hour. See whether the clock is right", iso(now)));
    }
    if doubt.as_ref().is_some_and(|d| d.0.elapsed() >= WAITS) { now } else { last }
}
/// A moment in the form of ISO 8601, in UTC.
pub fn iso(ms: i64) -> String {
    let (y, m, d) = civil(ms.div_euclid(DAY));
    let t = ms.rem_euclid(DAY);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}+00:00", t / 3_600_000, t / 60_000 % 60, t / 1000 % 60, t % 1000)
}
const DAY: i64 = 86_400_000;
/// Year, month and day of a number of days since 1970-01-01.
#[inline]
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = (days + 719_468 + 146_097 * ERAS) as u64;
    let era = z / 146_097;
    let doe = (z % 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((era * 400) as i64 + yoe as i64 - 400 * ERAS + (m <= 2) as i64, m as i64, (doy - (153 * mp + 2) / 5 + 1) as i64)
}
/// Any date there is lies less than so many times 400 years from 1970.
pub const ERAS: i64 = 10_000_000;
