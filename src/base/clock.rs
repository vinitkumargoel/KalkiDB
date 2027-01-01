//! What time it is, and the date of a day.
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since 1970.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
/// Is this cluster time, seconds since 1970 in its upper half, so far ahead that it can't be meant? It would stay in the log for good, and
/// leave no room for what comes later.
pub fn too_far(ts: u64) -> bool {
    (ts >> 32) as i64 > now_ms() / 1000 + 365 * 86400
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
