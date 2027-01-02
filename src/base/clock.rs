//! What time it is, and the date of a day.
use crate::base::lock::Mutex;
use std::sync::atomic::{AtomicI64, Ordering::*};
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
    /// When it was compared last, what the machine's clock said then, and by how many microseconds that was ahead of the time that has passed.
    at: Instant,
    wall: i64,
    lead: i64,
    /// So many milliseconds it may be ahead.
    jump: i64,
    /// Since when it is further ahead, and by how much then.
    ahead: Option<(Instant, i64)>,
}
impl Steady {
    pub fn new(at: Instant, wall: i64, jump: i64) -> Steady {
        Steady { at, wall, lead: 0, jump, ahead: None }
    }
    /// The time that counts, when the machine's clock says `wall`.
    pub fn tell(&mut self, at: Instant, wall: i64, waits: Duration) -> i64 {
        let passed = at.saturating_duration_since(self.at).as_millis() as i64;
        // (no two clocks of a machine are alike: one may gain a second in a quarter of an hour. Only what it gains meanwhile is passed over, or a
        // server that has run for a year would take a leap of nine hours for that)
        let going_on = self.wall + passed - self.lead / 1000;
        let lead = (self.lead - passed).max(0) + (wall - self.wall - passed) * 1000;
        let by = lead / 1000;
        if lead < 0 {
            // (one that was set back is believed at once: what is to end lasts longer then)
            *self = Steady::new(at, wall, self.jump);
            return wall;
        }
        if by <= self.jump {
            self.ahead = None;
            // (not each time: what is less than a millisecond gets lost)
            if passed >= 10_000 {
                (self.at, self.wall, self.lead) = (at, wall, lead);
            }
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
impl Steady {
    /// Another server, whose clock has been looked after as well, has just noted something at this time.
    fn hear(&mut self, at: Instant, wall: i64, said: i64) {
        let own = self.wall + at.saturating_duration_since(self.at).as_millis() as i64 - self.lead / 1000;
        if (own - said).abs() > self.jump {
            *self = Steady::new(at, said.min(wall), self.jump);
        }
    }
}
/// The time of the newest change in the log, in milliseconds. In a replica set it is the primary's.
static LOGGED: AtomicI64 = AtomicI64::new(0);
/// The log has a change with this cluster time.
pub fn logged(ts: u64) {
    LOGGED.fetch_max((ts >> 32) as i64 * 1000, Relaxed);
}
/// The latest time that it has been as far as careful() knows, for a server whose log has no times because nobody follows it.
static BEEN: AtomicI64 = AtomicI64::new(0);
/// It has been this time already, in milliseconds.
pub fn been(ms: i64) {
    BEEN.fetch_max(ms, Relaxed);
}
/// The time for the date of something new, from which its age will be counted: a clock that is behind for a moment must not make it old. It is
/// not earlier than the last change in the log.
pub fn dated() -> i64 {
    now_ms().max(LOGGED.load(Relaxed)).max(BEEN.load(Relaxed))
}
/// The same, where a clock that is ahead must not make it younger for long, either.
pub fn dated_with_care() -> i64 {
    careful().max(LOGGED.load(Relaxed)).max(BEEN.load(Relaxed))
}
/// The time for what ends something for good, or throws it away: a clock that is ahead ends nothing for a day, in which somebody can see it.
/// It is ahead if it is by so many milliseconds.
pub const JUMP: i64 = 60_000;
const WAITS: Duration = Duration::from_secs(86_400);
/// The clock for that, when it was asked last, and the newest change in the log that it knows.
struct Careful {
    clock: Steady,
    at: Instant,
    seen: i64,
}
impl Careful {
    fn new(at: Instant, wall: i64) -> Careful {
        Careful { clock: Steady::new(at, wall, JUMP), at, seen: 0 }
    }
    /// A change that is new in the log says what time it was since the last look, or at the start of the server, that it isn't much later now.
    /// That may be the word of a primary whose clock is right, where this one's has been wrong since it was started.
    fn tell(&mut self, at: Instant, wall: i64, logged: i64, waits: Duration) -> i64 {
        if logged > self.seen {
            let since = if self.seen == 0 { Duration::ZERO } else { at.saturating_duration_since(self.at) };
            let latest = logged + since.as_millis() as i64;
            if wall - latest > JUMP {
                self.clock = Steady::new(at, latest, JUMP);
            }
            self.seen = logged;
        }
        self.at = at;
        self.clock.tell(at, wall, waits)
    }
}
/// It is asked for every second by doors/files/tend.rs, so that it knows of a jump soon.
pub fn careful() -> i64 {
    static CLOCK: Mutex<Option<Careful>> = Mutex::new(None);
    let (at, wall) = (Instant::now(), now_ms());
    let waits = if hurries() { Duration::from_secs(8) } else { WAITS };
    let now = CLOCK.lock().unwrap().get_or_insert_with(|| Careful::new(at, wall)).tell(at, wall, LOGGED.load(Relaxed), waits);
    been(now);
    now
}
/// Only for tests: what takes days takes seconds.
pub fn hurries() -> bool {
    cfg!(debug_assertions) && std::env::var_os("KALKIDB_FILES_HURRY").is_some()
}
/// The time as the log takes it, for what ends by itself as somebody has asked for, and is gone then.
pub fn as_logged() -> i64 {
    for_log(LOGGED.load(Relaxed))
}
/// The time for the next change in the log, whose last one is from `last`. Once there, a time stays in the log for good, and the other servers of
/// a cluster take it over. A clock that is wrong right after the machine has started, or for a moment, must not do that. So while the server runs,
/// one that gets ahead by more than a day counts only when it has been so for an hour, and until then the time goes on from where it was.
pub fn for_log(last: i64) -> i64 {
    tell_log(last, false)
}
/// Looks at the clock for that, also while nothing is written here: every second, so that it knows of a leap before the next change needs it.
/// `follows`: what is new in the log comes from another server, whose word for the time counts then.
pub fn watch(follows: bool) {
    tell_log(LOGGED.load(Relaxed), follows);
}
fn tell_log(last: i64, follows: bool) -> i64 {
    static CLOCK: Mutex<Option<(Steady, i64)>> = Mutex::new(None);
    let (at, wall) = (Instant::now(), now_ms());
    let mut clock = CLOCK.lock().unwrap();
    let (c, seen) = clock.get_or_insert_with(|| (since_last(at, wall, last), last));
    if follows && last > *seen {
        c.hear(at, wall, last);
    }
    *seen = last.max(*seen);
    let before = c.ahead.map(|a| a.0);
    let now = c.tell(at, wall, LOG_WAITS);
    if c.ahead.is_some_and(|a| before != Some(a.0)) {
        let days = (wall - now) / DAY;
        crate::base::report::say('W', "STORAGE", &format!("the clock says {}, and is {days} days further than it should be. In case it is wrong, changes are noted without these days for an hour. See whether the clock is right", iso(wall)));
    }
    now
}
const LOG_WAITS: Duration = Duration::from_secs(if cfg!(feature = "tiny-segments") { 20 } else { 3600 });
/// The clock for the log when the server starts, which can't know how long it has been off. Up to a month is believed.
fn since_last(at: Instant, wall: i64, last: i64) -> Steady {
    let from = if last > 0 && wall - last > 30 * DAY { last } else { wall };
    Steady::new(at, from, DAY)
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
#[cfg(test)]
mod tests {
    use super::*;
    /// The log goes on from its last change when a clock can't be right at the start, and believes it once it has been so for long enough.
    #[test]
    fn the_log_waits_for_a_clock_that_leapt() {
        let (at, t) = (Instant::now(), 1_800_000_000_000);
        for (last, from) in [(0, t), (t - 29 * DAY, t), (t - 31 * DAY, t - 31 * DAY), (t + 5 * DAY, t)] {
            assert_eq!(since_last(at, t, last).tell(at, t, LOG_WAITS), from, "{last}");
        }
        let mut c = since_last(at, t, t - 400 * DAY);
        let (half, all) = (LOG_WAITS / 2, LOG_WAITS + Duration::from_secs(1));
        assert_eq!(c.tell(at, t, LOG_WAITS), t - 400 * DAY);
        assert_eq!(c.tell(at + half, t + half.as_millis() as i64, LOG_WAITS), t - 400 * DAY + half.as_millis() as i64);
        assert_eq!(c.tell(at + all, t + all.as_millis() as i64, LOG_WAITS), t + all.as_millis() as i64);
        // less than a day is believed at once
        let day = t + all.as_millis() as i64 + DAY - 1000;
        assert_eq!(c.tell(at + all, day, LOG_WAITS), day);
    }
    /// A server that follows another one takes its word for the time, whatever its own clock has said since the start.
    #[test]
    fn a_follower_hears_what_time_it_is() {
        let (at, t, s) = (Instant::now(), 1_800_000_000_000, Duration::from_secs);
        let mut c = since_last(at, t + 20 * DAY, t - 1000);
        c.hear(at + s(5), t + 20 * DAY + 5000, t + 5000);
        assert_eq!(c.tell(at + s(6), t + 20 * DAY + 6000, LOG_WAITS), t + 6000);
        // one that had been off for long, whose clock is right, need not wait
        let mut c = since_last(at, t, t - 90 * DAY);
        c.hear(at + s(5), t + 5000, t + 4000);
        assert_eq!(c.tell(at + s(6), t + 6000, LOG_WAITS), t + 6000);
    }
    /// A member whose clock has been wrong since its start hears from the log what time it is, and ends nothing when it becomes primary.
    #[test]
    fn the_log_knows_better_than_a_clock_that_is_ahead() {
        let (at, t) = (Instant::now(), 1_800_000_000_000);
        let s = Duration::from_secs;
        let mut c = Careful::new(at, t + 40 * DAY);
        assert_eq!(c.tell(at, t + 40 * DAY, t, WAITS), t);
        assert_eq!(c.tell(at + s(100), t + 40 * DAY + 100_000, t, WAITS), t + 100_000);
        // it is told again, later than a day after the start
        let late = WAITS + s(3600);
        let ms = late.as_millis() as i64;
        assert_eq!(c.tell(at + late, t + 40 * DAY + ms, t + ms - 2000, WAITS), t + ms - 2000 + ms - 100_000);
        assert_eq!(c.tell(at + late + s(1), t + 40 * DAY + ms + 1000, t + ms, WAITS), t + ms + 1000);
        // one that has nothing to copy yet
        let mut c = Careful::new(at, t + 40 * DAY);
        assert_eq!(c.tell(at, t + 40 * DAY, 0, WAITS), t + 40 * DAY);
        assert_eq!(c.tell(at + s(9), t + 40 * DAY + 9000, t + 9000, WAITS), t + 9000);
        // where all is well, a quiet hour changes nothing
        let mut c = Careful::new(at, t);
        assert_eq!(c.tell(at, t, t - 1000, WAITS), t);
        for n in 1..=3600 {
            assert_eq!(c.tell(at + s(n), t + n as i64 * 1000, t - 1000, WAITS), t + n as i64 * 1000);
        }
        assert_eq!(c.tell(at + s(3601), t + 3_601_000, t + 3_600_000, WAITS), t + 3_601_000);
    }
}
