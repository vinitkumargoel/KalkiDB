//! Calendar arithmetic with dates, in time zones.
use crate::base::err::*;
use crate::types::zone::Zone;

/// Milliseconds.
pub const DAY: i64 = 86_400_000;

/// Days since 1970-01-01 of a proleptic Gregorian date; months may run past 1..=12.
#[inline]
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if (1..=12).contains(&m) { (y, m) } else { (y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1) };
    // years start in March here, and are far from negative
    let y = (y - (m <= 2) as i64 + 400 * ERAS) as u64;
    let day = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    (y * 365 + y / 4 - y / 100 + y / 400) as i64 + day - 719_468 - 146_097 * ERAS
}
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
const ERAS: i64 = 10_000_000;

/// The time on a clock and its day. What the calendar says about the day is worked out when it is asked for.
#[derive(Clone, Copy)]
pub struct Local {
    /// Since 1970-01-01.
    pub day: i64,
    /// Of the day.
    pub sec: u32,
    pub ms: u32,
    /// Seconds ahead of UTC.
    pub offset: i64,
}
impl Local {
    #[inline]
    pub fn new(ms: i64, z: &Zone) -> Local {
        let s = ms.div_euclid(1000);
        let offset = z.offset(s);
        let local = s + offset;
        Local { day: local.div_euclid(86_400), sec: local.rem_euclid(86_400) as u32, ms: ms.rem_euclid(1000) as u32, offset }
    }
    pub fn hour(&self) -> i64 {
        (self.sec / 3600) as i64
    }
    pub fn minute(&self) -> i64 {
        (self.sec / 60 % 60) as i64
    }
    pub fn second(&self) -> i64 {
        (self.sec % 60) as i64
    }
    /// 0 is Sunday.
    pub fn weekday(&self) -> i64 {
        (self.day + 4).rem_euclid(7)
    }
    /// 1 is Monday, 7 is Sunday.
    pub fn iso_weekday(&self) -> i64 {
        (self.day + 3).rem_euclid(7) + 1
    }
    /// From 1.
    pub fn year_day(&self) -> i64 {
        self.day - days(civil(self.day).0, 1, 1) + 1
    }
    /// Weeks begin on Sunday; days before the first Sunday are week 0.
    pub fn week(&self) -> i64 {
        (self.year_day() + 6 - self.weekday()) / 7
    }
    /// ISO 8601 year and week, which belong to the year of their Thursday.
    pub fn iso_week(&self) -> (i64, i64) {
        let thursday = self.day + 4 - self.iso_weekday();
        let (y, _, _) = civil(thursday);
        (y, (thursday - days(y, 1, 1)) / 7 + 1)
    }
    /// Back to a date like `utc`, but a time that comes twice when daylight saving time ends is the one with the same offset.
    fn utc_kept(&self, z: &Zone) -> Option<i64> {
        let local = self.day.checked_mul(86_400)?.checked_add(self.sec as i64)?;
        let same = local.checked_sub(self.offset)?;
        if z.offset(same) == self.offset { same.checked_mul(1000)?.checked_add(self.ms as i64) } else { self.utc(z) }
    }
    /// Back to a date, which may be too far away for one.
    fn utc(&self, z: &Zone) -> Option<i64> {
        let local = self.day.checked_mul(86_400)?.checked_add(self.sec as i64)?;
        z.to_utc(local).checked_mul(1000)?.checked_add(self.ms as i64)
    }
}
/// The first day of an ISO year.
pub fn iso_year(y: i64) -> i64 {
    let jan4 = days(y, 1, 4);
    jan4 - (jan4 + 3).rem_euclid(7)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}
use Unit::*;
/// With the largest amounts to add of each.
const UNITS: [(&str, Unit, u64); 9] = [
    ("millisecond", Millisecond, u64::MAX),
    ("second", Second, 18_446_744_073_743_999),
    ("minute", Minute, 307_445_734_562_399),
    ("hour", Hour, 5_124_095_576_039),
    ("day", Day, 213_503_982_334),
    ("week", Week, 30_500_568_904),
    ("month", Month, 7_019_309_015),
    ("quarter", Quarter, 2_339_769_671),
    ("year", Year, 584_942_417),
];
impl Unit {
    pub fn parse(name: &str) -> Res<Unit> {
        UNITS.iter().find(|u| u.0 == name).map_or_else(|| err(PARSE, format!("unknown time unit value: {name}")), |u| Ok(u.1))
    }
    /// Milliseconds, for those that are always as long.
    fn fixed(self) -> Option<i64> {
        Some(match self {
            Millisecond => 1,
            Second => 1000,
            Minute => 60_000,
            Hour => 3_600_000,
            _ => return None,
        })
    }
    /// Milliseconds as windows count them, where a day is always 24 hours; 0 for those that are made of months.
    pub fn millis(self) -> i64 {
        match self {
            Day => DAY,
            Week => 7 * DAY,
            _ => self.fixed().unwrap_or(0),
        }
    }
    /// Refuses amounts that are too large to add.
    fn limit(self, n: i64) -> Res<()> {
        let (name, _, most) = UNITS[self as usize];
        if n.unsigned_abs() > most { err(5976500, format!("invalid dateAdd 'amount' parameter value: {n} {name}")) } else { Ok(()) }
    }
    /// For those that are made of months.
    fn months(self) -> i64 {
        match self {
            Quarter => 3,
            Year => 12,
            _ => 1,
        }
    }
}

/// Adds n units; those made of months keep to the last day of the month.
pub fn add(ms: i64, unit: Unit, n: i64, z: &Zone) -> Res<i64> {
    unit.limit(n)?;
    let new = match unit.fixed() {
        Some(1) => match ms.checked_add(n) {
            None => return err(159, format!("Overflow while adding {n}ms to {}ms", ms.wrapping_add(n))),
            new => new,
        },
        Some(size) => ms.div_euclid(1000).checked_add(n * (size / 1000)).and_then(|s| s.checked_mul(1000)?.checked_add(ms.rem_euclid(1000))),
        None => {
            let t = Local::new(ms, z);
            let day = match unit {
                Day => t.day + n,
                Week => t.day + 7 * n,
                _ => {
                    let (y, m, d) = civil(t.day);
                    let m = m + n * unit.months();
                    days(y, m, 1) + (d - 1).min(days(y, m + 1, 1) - days(y, m, 1) - 1)
                }
            };
            Local { day, ..t }.utc_kept(z)
        }
    };
    new.map_or_else(|| err(5166406, "dateAdd overflowed"), Ok)
}
/// 2000-01-01, a Saturday: bins are counted from here.
const ZERO: i64 = 10_957;
/// The start of the bin of so many units that holds a time. Weeks begin on the given day, where 0 is Monday.
pub fn trunc(ms: i64, unit: Unit, bin: i64, z: &Zone, monday: i64) -> Res<i64> {
    const TOO_FAR: &str = "dateTrunc overflowed";
    if let Some(size) = unit.fixed() {
        let Some(step) = size.checked_mul(bin) else { return err(5439002, TOO_FAR) };
        let zero = z.to_utc(ZERO * 86_400) * 1000;
        let start = ms.checked_sub(zero).and_then(|since| ms.checked_sub(since.rem_euclid(step)));
        return start.map_or_else(|| err(5439000, TOO_FAR), Ok);
    }
    if bin > 100_000_000_000 {
        return err(5439006, "dateTrunc unsupported binSize value");
    }
    let t = Local::new(ms, z);
    let zero = match unit {
        Week => ZERO + (monday - 5).rem_euclid(7), // the first such day from there on
        _ => ZERO,
    };
    let since = match unit {
        Day => t.day - zero,
        Week => (t.day - zero).div_euclid(7),
        _ => {
            let (y, m, _) = civil(t.day);
            ((y - 2000) * 12 + m - 1).div_euclid(unit.months())
        }
    };
    let n = since.div_euclid(bin) * bin;
    unit.limit(n)?;
    let day = match unit {
        Day => zero + n,
        Week => zero + 7 * n,
        _ => days(2000, n * unit.months() + 1, 1),
    };
    let start = day.checked_mul(86_400).and_then(|s| z.to_utc_late(s).checked_mul(1000));
    start.map_or_else(|| err(5166406, "dateAdd overflowed"), Ok)
}
/// How many times a unit begins between a and b. Weeks begin on the given day, where 0 is Monday.
pub fn diff(a: i64, b: i64, unit: Unit, z: &Zone, monday: i64) -> Res<i64> {
    if unit == Millisecond {
        return b.checked_sub(a).map_or_else(|| err(5166308, "dateDiff overflowed"), Ok);
    }
    let (p, q) = (Local::new(a, z), Local::new(b, z));
    let since = |t: &Local, n: i64| t.day * (86_400 / n) + t.sec as i64 / n;
    let week = |day: i64| (day + 3 - monday).div_euclid(7); // 1970-01-01 is a Thursday
    Ok(match unit {
        Second => b.div_euclid(1000) - a.div_euclid(1000),
        // clock changes are counted as the time that passes
        Minute => since(&q, 60) - since(&p, 60) - (q.offset - p.offset) / 60,
        Hour => since(&q, 3600) - since(&p, 3600) - (q.offset - p.offset) / 3600,
        Day => q.day - p.day,
        Week => week(q.day) - week(p.day),
        _ => {
            let ((y, m, _), (y2, m2, _)) = (civil(p.day), civil(q.day));
            let n = unit.months();
            (y2 - y) * (12 / n) + (m2 - 1) / n - (m - 1) / n
        }
    })
}
