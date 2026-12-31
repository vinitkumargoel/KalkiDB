//! Moments in queries: reading and writing them, and reckoning with days and months.
use super::{Done, bad};
use crate::base::clock::civil;
use crate::types::date::{DAY, days};

/// The parts that a moment has, for DATE_ADD, DATE_DIFF and EXTRACT.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    ZoneHour,
    ZoneMinute,
}
impl Unit {
    pub fn named(s: &str) -> Option<Unit> {
        const ALL: [(&str, Unit); 8] = [
            ("year", Unit::Year),
            ("month", Unit::Month),
            ("day", Unit::Day),
            ("hour", Unit::Hour),
            ("minute", Unit::Minute),
            ("second", Unit::Second),
            ("timezone_hour", Unit::ZoneHour),
            ("timezone_minute", Unit::ZoneMinute),
        ];
        ALL.iter().find(|u| u.0.eq_ignore_ascii_case(s)).map(|u| u.1)
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Time {
    /// Milliseconds since 1970, in UTC.
    pub ms: i64,
    /// Minutes that the clock is ahead of UTC where it was written.
    pub zone: i64,
}
const MINUTE: i64 = 60_000;
/// Year, month, day, and the milliseconds of the day, as the clock there shows them.
type Parts = (i64, i64, i64, i64);
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Takes so many digits from the beginning.
fn digits(s: &mut &str, n: usize) -> Option<i64> {
    let (a, b) = s.split_at_checked(n)?;
    *s = b;
    if a.bytes().all(|c| c.is_ascii_digit()) { a.parse().ok() } else { None }
}
fn month_len(y: i64, m: i64) -> i64 {
    let (a, b) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    days(a, b, 1) - days(y, m, 1)
}
impl Time {
    /// Reads what ISO 8601 has: 2007T, 2007-02T, 2007-02-23, 2007-02-23T12:14Z, 2007-02-23T12:14:33.079-08:00.
    pub fn read(s: &str) -> Option<Time> {
        let mut s = s.trim();
        let (mut m, mut d, mut ms, mut zone) = (1, 1, 0, 0);
        let y = digits(&mut s, 4)?;
        let more = |s: &mut &str| s.strip_prefix('-').map(|r| *s = r).is_some();
        let mut whole = false;
        if more(&mut s) {
            m = digits(&mut s, 2)?;
            if more(&mut s) {
                d = digits(&mut s, 2)?;
                whole = true;
            }
        }
        if !(1..=12).contains(&m) || !(1..=month_len(y, m)).contains(&d) || y == 0 {
            return None;
        }
        match s.strip_prefix(['T', 't', ' ']) {
            None if s.is_empty() && whole => {}
            Some("") => {}
            Some(rest) if whole => {
                s = rest;
                let h = digits(&mut s, 2)?;
                s = s.strip_prefix(':')?;
                let min = digits(&mut s, 2)?;
                let mut sec = 0;
                if let Some(r) = s.strip_prefix(':') {
                    s = r;
                    sec = digits(&mut s, 2)?;
                    if let Some(r) = s.strip_prefix('.') {
                        let n = r.bytes().take_while(u8::is_ascii_digit).count();
                        if n == 0 {
                            return None;
                        }
                        ms = format!("{:0<3}", &r[..n.min(3)]).parse().ok()?;
                        s = &r[n..];
                    }
                }
                if h > 23 || min > 59 || sec > 59 {
                    return None;
                }
                ms += ((h * 60 + min) * 60 + sec) * 1000;
                zone = match s {
                    "" | "Z" | "z" => 0,
                    _ => {
                        let back = s.starts_with('-');
                        s = s.strip_prefix(['+', '-'])?;
                        let h = digits(&mut s, 2)?;
                        s = s.strip_prefix(':').unwrap_or(s);
                        let min = digits(&mut s, 2)?;
                        if !s.is_empty() || h > 23 || min > 59 {
                            return None;
                        }
                        (h * 60 + min) * if back { -1 } else { 1 }
                    }
                };
            }
            _ => return None,
        }
        Some(Time { ms: days(y, m, d) * DAY + ms - zone * MINUTE, zone })
    }
    fn parts(self) -> Parts {
        let here = self.ms + self.zone * MINUTE;
        let (y, m, d) = civil(here.div_euclid(DAY));
        (y, m, d, here.rem_euclid(DAY))
    }
    pub fn text(self) -> String {
        let (y, m, d, t) = self.parts();
        let (s, ms) = (t / 1000, t % 1000);
        let part = if ms > 0 { format!(".{ms:03}") } else { String::new() };
        format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{part}{}", s / 3600, s / 60 % 60, s % 60, self.zone_text(true, true))
    }
    /// "Z" for UTC if `z`, or +hh:mm.
    fn zone_text(self, z: bool, colon: bool) -> String {
        if self.zone == 0 && z {
            return "Z".into();
        }
        let n = self.zone.abs();
        format!("{}{:02}{}{:02}", if self.zone < 0 { '-' } else { '+' }, n / 60, if colon { ":" } else { "" }, n % 60)
    }
    pub fn part(self, u: Unit) -> i64 {
        let (y, m, d, t) = self.parts();
        match u {
            Unit::Year => y,
            Unit::Month => m,
            Unit::Day => d,
            Unit::Hour => t / 3_600_000,
            Unit::Minute => t / MINUTE % 60,
            Unit::Second => t / 1000 % 60,
            Unit::ZoneHour => self.zone / 60,
            Unit::ZoneMinute => self.zone % 60,
        }
    }
    /// So much later. The 31st of a month becomes the last day of a shorter one.
    pub fn add(self, u: Unit, n: i64) -> Done<Time> {
        let by = |ms: i64| n.checked_mul(ms).and_then(|n| self.ms.checked_add(n));
        let ms = match u {
            Unit::Year | Unit::Month => {
                let (y, m, d, t) = self.parts();
                n.checked_mul(if u == Unit::Year { 12 } else { 1 }).filter(|n| n.abs() < 200_000).map(|n| {
                    let all = y * 12 + m - 1 + n;
                    let (y, m) = (all.div_euclid(12), all.rem_euclid(12) + 1);
                    days(y, m, d.min(month_len(y, m))) * DAY + t - self.zone * MINUTE
                })
            }
            Unit::Day => by(DAY),
            Unit::Hour => by(3_600_000),
            Unit::Minute => by(MINUTE),
            Unit::Second => by(1000),
            _ => None,
        };
        match ms.map(|ms| Time { ms, ..self }) {
            // (years have four digits)
            Some(t) if (-62_135_510_400_000..=253_402_214_400_000).contains(&t.ms) => Ok(t),
            _ => bad("ExternalEvalException", "DATE_ADD leads to a year that is not from 1 to 9999."),
        }
    }
    /// How many whole units lie between two moments.
    pub fn until(self, u: Unit, o: Time) -> i64 {
        let ms = o.ms - self.ms;
        match u {
            Unit::Year | Unit::Month => {
                let ((ay, am, ad, at), (by, bm, bd, bt)) = (self.parts(), Time { zone: self.zone, ..o }.parts());
                let mut n = (by - ay) * 12 + bm - am;
                if n > 0 && (bd, bt) < (ad, at) {
                    n -= 1;
                } else if n < 0 && (bd, bt) > (ad, at) {
                    n += 1;
                }
                if u == Unit::Year { n / 12 } else { n }
            }
            Unit::Day => ms / DAY,
            Unit::Hour => ms / 3_600_000,
            Unit::Minute => ms / MINUTE,
            _ => ms / 1000,
        }
    }
    /// By a pattern such as `MMMM d, y`: letters stand for parts, and what is between '' for itself.
    pub fn format(self, pattern: &str) -> Done<String> {
        let ((y, m, d, t), mut o) = (self.parts(), String::new());
        let (h, min, s, ms) = (t / 3_600_000, t / MINUTE % 60, t / 1000 % 60, t % 1000);
        let all: Vec<char> = pattern.chars().collect();
        let mut i = 0;
        while i < all.len() {
            let c = all[i];
            if c == '\'' {
                let Some(n) = all[i + 1..].iter().position(|c| *c == '\'') else { return bad("EvaluatorUnterminatedTimestampFormatPatternToken", "A ' in the pattern of a time has no other one to end it.") };
                if n == 0 {
                    o.push('\'')
                } else {
                    o.extend(&all[i + 1..i + 1 + n])
                }
                i += n + 2;
                continue;
            }
            let n = all[i..].iter().take_while(|x| **x == c).count();
            i += n;
            let two = |v: i64| if n == 1 { v.to_string() } else { format!("{v:02}") };
            let twelve = if h % 12 == 0 { 12 } else { h % 12 };
            match (c, n) {
                ('y', 2) => o.push_str(&format!("{:02}", y % 100)),
                ('y', 1 | 3) => o.push_str(&y.to_string()),
                ('y', 4) => o.push_str(&format!("{y:04}")),
                ('M', 1 | 2) => o.push_str(&two(m)),
                ('M', 3) => o.push_str(&MONTHS[m as usize - 1][..3]),
                ('M', 4) => o.push_str(MONTHS[m as usize - 1]),
                ('M', 5) => o.push_str(&MONTHS[m as usize - 1][..1]),
                ('d', 1 | 2) => o.push_str(&two(d)),
                ('a', 1) => o.push_str(if h < 12 { "AM" } else { "PM" }),
                ('h', 1 | 2) => o.push_str(&two(twelve)),
                ('H', 1 | 2) => o.push_str(&two(h)),
                ('m', 1 | 2) => o.push_str(&two(min)),
                ('s', 1 | 2) => o.push_str(&two(s)),
                ('S', 1..=9) => o.push_str(&format!("{ms:03}000000")[..n]),
                ('n', _) => o.push_str(&(ms * 1_000_000).to_string()),
                ('X' | 'x', 1..=5) if c == 'X' && self.zone == 0 => o.push('Z'),
                ('X' | 'x', 1) if self.zone % 60 == 0 => o.push_str(&self.zone_text(false, false)[..3]),
                ('X' | 'x', 1 | 2 | 4) => o.push_str(&self.zone_text(false, false)),
                ('X' | 'x', 3 | 5) => o.push_str(&self.zone_text(false, true)),
                (c, _) if c.is_ascii_alphabetic() => return bad("EvaluatorInvalidTimestampFormatPatternSymbol", format!("\"{c}\" has no meaning in the pattern of a time.")),
                (c, n) => o.extend(std::iter::repeat_n(c, n)),
            }
        }
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moments() {
        let t = |s: &str| Time::read(s).unwrap();
        for (s, is) in [
            ("2007T", "2007-01-01T00:00:00Z"),
            ("2007-02T", "2007-02-01T00:00:00Z"),
            ("2007-02-23", "2007-02-23T00:00:00Z"),
            ("2007-02-23T12:14Z", "2007-02-23T12:14:00Z"),
            ("2007-02-23 12:14:33.0791-08:00", "2007-02-23T12:14:33.079-08:00"),
        ] {
            assert_eq!(t(s).text(), is);
        }
        assert!(["", "2007", "2007-02", "2007-02-30", "2007-13-01", "2007-02-23T25:00Z", "2007-02-23T12", "2007-02-23x", "2007-02-23T12:14:33.Z", "é007-02-23"].iter().all(|s| Time::read(s).is_none()));
        assert_eq!(t("2020-01-31").add(Unit::Month, 1).unwrap().text(), "2020-02-29T00:00:00Z");
        assert_eq!(t("2020-02-29").add(Unit::Year, -1).unwrap().text(), "2019-02-28T00:00:00Z");
        assert!(t("2020-02-29").add(Unit::Year, i64::MAX).is_err() && t("9999-12-31").add(Unit::Day, 2).is_err());
        assert_eq!((t("2020-01-31").until(Unit::Month, t("2020-03-30")), t("2020-01-31").until(Unit::Year, t("2018-01-31")), t("2020-01-01").until(Unit::Hour, t("2020-01-02"))), (1, -2, 24));
        let f = |p: &str| t("2007-02-03T15:04:05.678+05:30").format(p).unwrap();
        assert_eq!(f("MMMM d, y 'at' h:mm a"), "February 3, 2007 at 3:04 PM");
        assert_eq!(f("yy-MMM-dd HH.mm.ss.SSSS XXX x"), "07-Feb-03 15.04.05.6780 +05:30 +0530");
        assert!(t("2007T").format("Q").is_err() && t("2007T").format("'a").is_err());
    }
}
