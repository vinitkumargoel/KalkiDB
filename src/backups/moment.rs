//! The moment that a restore goes back to, and how moments are shown.
use crate::storage::log::{Stamp, WAVERS};

/// The first moment that is left out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Before {
    /// By the clock of the server that wrote, in milliseconds.
    Time(i64),
    Optime(u64),
}
impl Before {
    pub(super) fn parse(s: &str) -> Result<Before, String> {
        let wrong = || format!("--before {s}: give a time with its zone, such as 2026-12-26T14:05:00Z, or the ts of an oplog entry, such as 1798293900:3");
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
        if let Some((a, b)) = s.split_once(':')
            && let (Some(a @ 1_000_000_000..), Some(b)) = (number(a), number(b))
        // or it is the time of a day
        {
            return Ok(Before::Optime((a as u64) << 32 | b as u64));
        }
        // the restore may run in another zone than the one meant, so it is not guessed
        let zoned = s.ends_with('Z') || s.get(16..).is_some_and(|x| x.contains(['+', '-']));
        if !zoned || !s.as_bytes().iter().take(4).all(u8::is_ascii_digit) || s.as_bytes().get(4) != Some(&b'-') {
            return Err(wrong());
        }
        crate::types::date_text::read(s.as_bytes(), None, &crate::types::zone::Zone::Utc).map(Before::Time).map_err(|_| wrong())
    }
    /// The moment that means the same on all servers of a cluster: an optime.
    #[cfg(not(feature = "embed"))]
    pub(super) fn in_cluster(self) -> u64 {
        match self {
            Before::Optime(t) => t,
            Before::Time(ms) => ((ms / 1000) as u64) << 32,
        }
    }
    /// By a clock, to the second at least, and not too early.
    pub(super) fn ms(self) -> i64 {
        match self {
            Before::Time(ms) => ms,
            Before::Optime(ts) => ((ts >> 32) as i64 + 1) * 1000,
        }
    }
    /// Is something written then to be left out?
    pub(super) fn reached(self, s: &Stamp) -> bool {
        match self {
            Before::Time(ms) => wall(s) >= ms,
            Before::Optime(ts) => s.ts >= ts,
        }
    }
}
/// A clock that was set back while a log was written. Changes of some times come twice then, and somebody has to say which are meant.
pub(super) struct Turn {
    /// The time asked for.
    ms: i64,
    /// The first change after the clock was set back. 0: not found yet.
    at: u64,
    /// The first change from then on that the clock dates from the time asked for or later.
    then: Option<u64>,
    /// What the clock said for the change before.
    was: i64,
}
impl Turn {
    pub(super) fn new(ms: i64, at: u64) -> Turn {
        Turn { ms, at, then: None, was: 0 }
    }
    /// Takes in the next change. True: nothing more needs to be known.
    pub(super) fn sees(&mut self, s: &Stamp) -> bool {
        if s.ts >= self.at && self.at > 0 && s.wall >= self.ms {
            self.then = self.then.or(Some(s.ts));
        }
        self.then.is_some()
    }
    /// The same for a log of which nobody knows yet whether there was such a moment. Gives what the clock had said, if this is it.
    pub(super) fn looks(&mut self, s: &Stamp) -> Option<i64> {
        let was = std::mem::replace(&mut self.was, s.wall);
        let turned = was > s.wall + WAVERS && s.wall < self.ms && self.ms <= was;
        if turned {
            (self.at, self.then) = (s.ts, None);
        }
        self.sees(s);
        turned.then_some(was)
    }
    /// What to say of it. `was`: how far ahead the clock had been.
    pub(super) fn told(&self, was: i64) -> String {
        let show = |ts: u64| format!("--before {}:{}", ts >> 32, ts as u32);
        let then = self.then.map_or("Leave --before out for all there is".into(), |t| format!("{} brings back what was written up to then after that", show(t)));
        format!(
            "the clock of the server was ahead, up to {}, and was set back later. So {} came twice, and it is not clear which one is meant. {then}. {} brings back only what was written before the clock was set back",
            time(was),
            time(self.ms),
            show(self.at)
        )
    }
}
impl std::fmt::Display for Before {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Before::Time(ms) => f.write_str(&time(*ms)),
            Before::Optime(ts) => write!(f, "{}:{}", ts >> 32, *ts as u32),
        }
    }
}
pub(super) fn time(ms: i64) -> String {
    crate::types::date_format::iso(ms, "Z").unwrap_or_default()
}
/// To the second, which is all that an optime says.
pub(super) fn second_of(s: &Stamp) -> i64 {
    (s.ts >> 32) as i64 * 1000
}
/// When something was written. Of a record that has been cleaned away only the optime is known.
pub(super) fn wall(s: &Stamp) -> i64 {
    if s.wall != 0 { s.wall } else { second_of(s) }
}
pub(super) fn when(s: &Stamp) -> String {
    format!("{} (ts {}:{})", time(wall(s)), s.ts >> 32, s.ts as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moments() {
        let ok = |s: &str, b: Before| assert_eq!(Before::parse(s), Ok(b), "{s}");
        ok("1798293900:3", Before::Optime(1798293900 << 32 | 3));
        ok("1970-01-01T00:00:01Z", Before::Time(1000));
        ok("1970-01-01T05:30:01.250+05:30", Before::Time(1250));
        ok("1970-01-02 00:00:00-0100", Before::Time(90_000_000));
        ok("1970-01-01T00:01Z", Before::Time(60_000));
        // no zone, no time, or something else
        for s in ["", "2026-12-26T14:05:00", "2026-12-26", "14:05", "yesterday", "now Z", "2026-13-26T14:05:00Z", "1:2:3", "99999999999:1", "-1:1", "12/26/2026 14:05:00Z"] {
            assert!(Before::parse(s).is_err(), "{s} is taken");
        }
    }
}
