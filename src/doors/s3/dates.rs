//! The ways in which S3 writes times.
use crate::base::clock::civil;
use crate::types::date::{DAY, days};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEK: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn clock(ms: i64) -> (i64, i64, i64) {
    let s = ms.rem_euclid(DAY) / 1000;
    (s / 3600, s / 60 % 60, s % 60)
}
/// As headers have it: Wed, 30 Dec 2026 13:20:00 GMT.
pub fn http(ms: i64) -> String {
    let day = ms.div_euclid(DAY);
    let ((y, m, d), (h, min, s)) = (civil(day), clock(ms));
    format!("{}, {d:02} {} {y:04} {h:02}:{min:02}:{s:02} GMT", WEEK[(day + 4).rem_euclid(7) as usize], MONTHS[m as usize - 1])
}
/// As XML has it: 2026-12-30T13:20:00.000Z.
pub fn iso(ms: i64) -> String {
    let ((y, m, d), (h, min, s)) = (civil(ms.div_euclid(DAY)), clock(ms));
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{:03}Z", ms.rem_euclid(1000))
}
/// Reads a time as headers have it, in milliseconds.
pub fn from_http(t: &str) -> Option<i64> {
    let p: Vec<&str> = t.split_once(", ")?.1.split(' ').collect();
    let [d, m, y, c, "GMT"] = p[..] else { return None };
    let m = MONTHS.iter().position(|x| *x == m)? as i64 + 1;
    let c: Vec<i64> = c.split(':').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    let [h, min, s] = c[..] else { return None };
    time(y.parse().ok()?, m, d.parse().ok()?, h, min, s)
}
/// Reads the time in a signature: 20261230T132000Z.
pub fn from_signature(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' || !b.iter().enumerate().all(|(i, c)| i == 8 || i == 15 || c.is_ascii_digit()) {
        return None;
    }
    let n = |r: std::ops::Range<usize>| t[r].parse::<i64>().ok();
    time(n(0..4)?, n(4..6)?, n(6..8)?, n(9..11)?, n(11..13)?, n(13..15)?)
}
/// Reads a time as policies have it: 2026-12-30T13:20:00.000Z, or without the milliseconds.
pub fn from_iso(t: &str) -> Option<i64> {
    let (t, ms) = t.strip_suffix('Z')?.split_once('.').unwrap_or((t.strip_suffix('Z')?, "0"));
    let short: String = t.chars().filter(|c| !matches!(c, '-' | ':')).chain(['Z']).collect();
    let ok = t.len() == 19 && t.char_indices().all(|(i, c)| matches!(i, 4 | 7) == (c == '-') && matches!(i, 13 | 16) == (c == ':')) && (1..=9).contains(&ms.len()) && ms.bytes().all(|c| c.is_ascii_digit());
    from_signature(&short).filter(|_| ok)
}
fn time(y: i64, m: i64, d: i64, h: i64, min: i64, s: i64) -> Option<i64> {
    let ok = (1970..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) && (0..24).contains(&h) && (0..60).contains(&min) && (0..=60).contains(&s);
    ok.then(|| days(y, m, d) * DAY + ((h * 60 + min) * 60 + s) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn there_and_back() {
        assert_eq!(http(1_369_353_600_000), "Fri, 24 May 2013 00:00:00 GMT");
        assert_eq!(iso(1_369_353_600_007), "2013-05-24T00:00:00.007Z");
        assert_eq!(from_http("Fri, 24 May 2013 00:00:01 GMT"), Some(1_369_353_601_000));
        assert_eq!(from_signature("20130524T000000Z"), Some(1_369_353_600_000));
        assert_eq!(from_iso("2013-05-24T00:00:01.007Z"), Some(1_369_353_601_000));
        assert_eq!(from_iso("2013-05-24T00:00:01Z"), Some(1_369_353_601_000));
        assert!(
            ["", "Z", "2013-05-24", "2013-05-24T00:00:01", "2013-05-24T00:00:01+00:00", "20130524T000001Z", "2013-05-24T00:00:01.Z", "2013-05:24T00-00:01Z", "2013-05-24T00:00:0üZ"].iter().all(|t| from_iso(t).is_none())
        );
        assert!(from_signature("20131324T000000Z").is_none() && from_http("").is_none());
    }
}
