//! The moment that a restore goes back to, and how moments are shown.
use crate::storage::log::Stamp;

/// The moment that means the same on all servers of a cluster: an optime.
pub(super) fn cluster_moment(s: &str) -> Result<u64, String> {
    Before::parse(s).map(|b| match b {
        Before::Optime(t) => t,
        Before::Time(ms) => ((ms / 1000) as u64) << 32,
    })
}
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
