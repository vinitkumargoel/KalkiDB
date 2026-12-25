//! Calendar arithmetic and time zones (from the system's zoneinfo files).
use crate::err::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub const DAY: i64 = 86_400_000;

/// Days since 1970-01-01 of a proleptic Gregorian date; months may run past 1..=12.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = (y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1);
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

pub struct Parts {
    pub y: i64,
    pub mo: i64,
    pub d: i64,
    pub h: i64,
    pub mi: i64,
    pub s: i64,
    pub ms: i64,
    /// 0 = Sunday
    pub wd: i64,
    pub yd: i64,
    pub day: i64,
}
pub fn parts(local_ms: i64) -> Parts {
    let day = local_ms.div_euclid(DAY);
    let t = local_ms.rem_euclid(DAY);
    let (y, mo, d) = civil(day);
    Parts { y, mo, d, h: t / 3_600_000, mi: t / 60_000 % 60, s: t / 1000 % 60, ms: t % 1000, wd: (day + 4).rem_euclid(7), yd: day - days(y, 1, 1) + 1, day }
}
impl Parts {
    /// ISO 8601 (year, week).
    pub fn iso_week(&self) -> (i64, i64) {
        let thursday = self.day - (self.wd + 6) % 7 + 3;
        let (y, _, _) = civil(thursday);
        (y, (thursday - days(y, 1, 1)) / 7 + 1)
    }
    /// Weeks begin on Sunday; days before the first Sunday are week 0.
    pub fn week(&self) -> i64 {
        (self.yd + 6 - self.wd) / 7
    }
}

pub enum Zone {
    Fixed(i64), // ms
    /// Transition times (s) with the offset (s) from then on; the offset before the first; the rule after the last.
    Table(Vec<(i64, i64)>, i64, Option<Rule>),
}
/// The footer of a zoneinfo file: standard and daylight offsets and when they switch.
pub struct Rule {
    std: i64,
    dst: i64,
    from: (i64, i64, i64, i64), // month, week, weekday, second
    to: (i64, i64, i64, i64),
}
impl Rule {
    fn parse(s: &str) -> Option<Rule> {
        fn name(s: &str) -> Option<&str> {
            if let Some(r) = s.strip_prefix('<') { r.split_once('>').map(|x| x.1) } else { Some(s.trim_start_matches(|c: char| c.is_alphabetic())) }
        }
        fn hms(s: &str) -> Option<(i64, &str)> {
            let end = s.find(|c: char| !c.is_ascii_digit() && !"+-:".contains(c)).unwrap_or(s.len());
            let (t, rest) = s.split_at(end);
            let neg = t.starts_with('-');
            let mut v = 0;
            for (i, p) in t.trim_start_matches(['+', '-']).split(':').enumerate() {
                v += p.parse::<i64>().ok()? * [3600, 60, 1].get(i)?;
            }
            Some((if neg { -v } else { v }, rest))
        }
        let (std, r) = hms(name(s)?)?;
        if r.is_empty() {
            return Some(Rule { std: -std, dst: -std, from: (1, 1, 0, 0), to: (1, 1, 0, 0) });
        }
        let r = name(r)?;
        let (dst, r) = if r.starts_with(',') { (std - 3600, r) } else { hms(r)? };
        let when = |s: &str| -> Option<(i64, i64, i64, i64)> {
            let (d, t) = s.split_once('/').unwrap_or((s, "2"));
            let mut n = d.strip_prefix('M')?.split('.').map(|x| x.parse::<i64>().ok());
            Some((n.next()??, n.next()??, n.next()??, hms(t)?.0))
        };
        let mut w = r.strip_prefix(',')?.split(',');
        Some(Rule { std: -std, dst: -dst, from: when(w.next()?)?, to: when(w.next()?)? })
    }
    fn at(&self, t: i64) -> i64 {
        if self.std == self.dst {
            return self.std;
        }
        let y = civil((t + self.std).div_euclid(86_400)).0;
        let day = |(m, w, wd, s): (i64, i64, i64, i64)| {
            let first = days(y, m, 1);
            let mut d = first + (wd - (first + 4)).rem_euclid(7) + (w - 1) * 7;
            if d >= days(y, m + 1, 1) {
                d -= 7;
            }
            d * 86_400 + s
        };
        let (a, b) = (day(self.from) - self.std, day(self.to) - self.dst);
        let on = if a < b { a <= t && t < b } else { !(b <= t && t < a) };
        if on { self.dst } else { self.std }
    }
}
impl Zone {
    pub fn get(name: &str) -> Res<Arc<Zone>> {
        static CACHE: OnceLock<Mutex<HashMap<String, Arc<Zone>>>> = OnceLock::new();
        let mut c = CACHE.get_or_init(Default::default).lock().unwrap();
        if let Some(z) = c.get(name) {
            return Ok(z.clone());
        }
        let Some(z) = Zone::load(name) else { return err(40485, format!("unrecognized time zone identifier: \"{name}\"")) };
        let z = Arc::new(z);
        c.insert(name.into(), z.clone());
        Ok(z)
    }
    fn load(name: &str) -> Option<Zone> {
        if matches!(name, "UTC" | "GMT" | "Z" | "") {
            return Some(Zone::Fixed(0));
        }
        if let Some(r) = name.strip_prefix(['+', '-']) {
            let r: String = r.chars().filter(|&c| c != ':').collect();
            if !matches!(r.len(), 2 | 4) || !r.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let v = r[..2].parse::<i64>().ok()? * 60 + r.get(2..4).map_or(Some(0), |m| m.parse().ok())?;
            return Some(Zone::Fixed(v * if name.starts_with('-') { -60_000 } else { 60_000 }));
        }
        if name.contains("..") || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-+".contains(&b)) || name.starts_with('/') {
            return None;
        }
        let f = std::fs::read(format!("/usr/share/zoneinfo/{name}")).ok()?;
        let be = |o: usize| f.get(o..o + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize);
        // skip the 32-bit block, read the 64-bit one
        let size = |h: usize, w: usize| Some(be(h + 32)? * (w + 1) + be(h + 36)? * 6 + be(h + 40)? + be(h + 28)? * (w + 4) + be(h + 24)? + be(h + 20)?);
        if f.get(..4)? != b"TZif" {
            return None;
        }
        let h = 44 + size(0, 4)?;
        let (nt, ty) = (be(h + 32)?, be(h + 36)?);
        let (times, idx) = (h + 44, h + 44 + nt * 8);
        let off = |i: usize| (i < ty).then(|| be(idx + nt + i * 6)).flatten().map(|v| v as u32 as i32 as i64);
        let mut t = Vec::with_capacity(nt);
        for i in 0..nt {
            t.push((i64::from_be_bytes(f.get(times + i * 8..times + i * 8 + 8)?.try_into().unwrap()), off(f[idx + i] as usize)?));
        }
        let foot = f.get(h + 44 + size(h, 8)? + 1..).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("").trim_end();
        Some(Zone::Table(t, off(0)?, Rule::parse(foot)))
    }
    /// Offset from UTC in ms at a UTC time.
    pub fn offset(&self, ms: i64) -> i64 {
        match self {
            Zone::Fixed(o) => *o,
            Zone::Table(t, before, rule) => {
                let s = ms.div_euclid(1000);
                let i = t.partition_point(|x| x.0 <= s);
                1000 * if i == t.len()
                    && let Some(r) = rule
                {
                    r.at(s)
                } else if i == 0 {
                    *before
                } else {
                    t[i - 1].1
                }
            }
        }
    }
    /// UTC time of a local one.
    pub fn to_utc(&self, local: i64) -> i64 {
        let a = local - self.offset(local);
        let b = local - self.offset(a);
        if b == a { a } else { b.max(local - self.offset(b)).min(a.max(b)) }
    }
}

pub fn format(f: &str, ms: i64, z: &Zone) -> Res<String> {
    use std::fmt::Write;
    let ms = sane(ms);
    let off = z.offset(ms);
    let p = parts(ms + off);
    let mut o = String::new();
    let mut it = f.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            o.push(c);
            continue;
        }
        const MON: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        let c = it.next();
        let _ = match c {
            Some('Y') => {
                if !(0..=9999).contains(&p.y) {
                    return err(18537, format!("Could not convert date to string: date component was outside the supported range of 0-9999: {}", p.y));
                }
                write!(o, "{:04}", p.y)
            }
            Some('m') => write!(o, "{:02}", p.mo),
            Some('d') => write!(o, "{:02}", p.d),
            Some('H') => write!(o, "{:02}", p.h),
            Some('M') => write!(o, "{:02}", p.mi),
            Some('S') => write!(o, "{:02}", p.s),
            Some('L') => write!(o, "{:03}", p.ms),
            Some('j') => write!(o, "{:03}", p.yd),
            Some('w') => write!(o, "{}", p.wd + 1),
            Some('u') => write!(o, "{}", (p.wd + 6) % 7 + 1),
            Some('U') => write!(o, "{:02}", p.week()),
            Some('V') => write!(o, "{:02}", p.iso_week().1),
            Some('G') => write!(o, "{:04}", p.iso_week().0),
            Some('B') => write!(o, "{}", MON[p.mo as usize - 1]),
            Some('b') => write!(o, "{}", &MON[p.mo as usize - 1][..3]),
            Some('z') => write!(o, "{}{:02}{:02}", if off < 0 { '-' } else { '+' }, off.abs() / 3_600_000, off.abs() / 60_000 % 60),
            Some('Z') => write!(o, "{}", off / 60_000),
            Some('%') => write!(o, "%"),
            _ => return err(18536, "Invalid format character in format string"),
        };
    }
    Ok(o)
}

/// Reads an ISO-like date, or one in the given format. Returns UTC ms.
pub fn read(s: &str, f: Option<&str>, z: &Zone) -> Option<i64> {
    let b = s.trim().as_bytes();
    let mut i = 0;
    let num = |i: &mut usize, max: usize| -> Option<i64> {
        let a = *i;
        while *i < b.len() && *i - a < max && b[*i].is_ascii_digit() {
            *i += 1;
        }
        std::str::from_utf8(&b[a..*i]).ok()?.parse().ok()
    };
    let (mut y, mut mo, mut d, mut h, mut mi, mut se, mut ms, mut off) = (1970, 1, 1, 0, 0, 0, 0, None);
    let zone = |i: &mut usize| -> Option<Option<i64>> {
        if *i >= b.len() {
            return Some(None);
        }
        if b[*i] == b'Z' || b[*i] == b'z' {
            *i += 1;
            return Some(Some(0));
        }
        let sign = match b[*i] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        *i += 1;
        let h = num(i, 2)?;
        if b.get(*i) == Some(&b':') {
            *i += 1;
        }
        Some(Some(sign * (h * 60 + num(i, 2).unwrap_or(0)) * 60_000))
    };
    match f {
        None => {
            y = num(&mut i, 4)?;
            if i != 4 || b.get(i) != Some(&b'-') {
                return None;
            }
            i += 1;
            mo = num(&mut i, 2)?;
            if b.get(i) == Some(&b'-') {
                i += 1;
                d = num(&mut i, 2)?;
            } else {
                return None;
            }
            if i < b.len() {
                if !matches!(b[i], b'T' | b't' | b' ') {
                    return None;
                }
                i += 1;
                h = num(&mut i, 2)?;
                if b.get(i) == Some(&b':') {
                    i += 1;
                    mi = num(&mut i, 2)?;
                    if b.get(i) == Some(&b':') {
                        i += 1;
                        se = num(&mut i, 2)?;
                        if b.get(i) == Some(&b'.') {
                            i += 1;
                            let a = i;
                            let v = num(&mut i, 9)?;
                            ms = v * 1000 / 10i64.pow((i - a) as u32);
                        }
                    }
                }
                while b.get(i) == Some(&b' ') {
                    i += 1;
                }
                off = zone(&mut i)?;
            }
        }
        Some(f) => {
            let mut it = f.bytes();
            while let Some(c) = it.next() {
                if c != b'%' {
                    if b.get(i) != Some(&c) {
                        return None;
                    }
                    i += 1;
                    continue;
                }
                match it.next()? {
                    b'Y' => y = num(&mut i, 4)?,
                    b'm' => mo = num(&mut i, 2)?,
                    b'd' => d = num(&mut i, 2)?,
                    b'H' => h = num(&mut i, 2)?,
                    b'M' => mi = num(&mut i, 2)?,
                    b'S' => se = num(&mut i, 2)?,
                    b'L' => ms = num(&mut i, 3)?,
                    b'z' => off = zone(&mut i)?,
                    _ => return None,
                }
            }
        }
    }
    if i != b.len() || !(1..=12).contains(&mo) || d < 1 || d > days(y, mo + 1, 1) - days(y, mo, 1) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let local = days(y, mo, d) * DAY + h * 3_600_000 + mi * 60_000 + se * 1000 + ms;
    Some(match off {
        Some(o) => local - o,
        None => z.to_utc(local),
    })
}

fn monday(s: &str) -> Option<i64> {
    ["mon", "tue", "wed", "thu", "fri", "sat", "sun"].iter().position(|d| s.to_ascii_lowercase().starts_with(d)).map(|i| i as i64)
}
/// Keeps a date far enough from the end of the number range to do sums with it.
fn sane(ms: i64) -> i64 {
    ms.clamp(-(1 << 61), 1 << 61)
}
/// Adds n units; month-based units clamp to the month's last day.
pub fn add(ms: i64, unit: &str, n: i64, z: &Zone) -> Res<i64> {
    let small = match unit {
        "millisecond" => 1,
        "second" => 1000,
        "minute" => 60_000,
        "hour" => 3_600_000,
        _ => 0,
    };
    if small > 0 {
        return n.checked_mul(small).and_then(|x| ms.checked_add(x)).map_or_else(|| err(5166406, "$dateAdd overflowed"), Ok);
    }
    let ms = sane(ms);
    let local = ms + z.offset(ms);
    if n.unsigned_abs() > 1 << 40 {
        return err(5166406, "$dateAdd overflowed");
    }
    let p = parts(local);
    let day = match unit {
        "day" => p.day + n,
        "week" => p.day + 7 * n,
        "month" | "quarter" | "year" => {
            let m = p.mo
                + n * match unit {
                    "month" => 1,
                    "quarter" => 3,
                    _ => 12,
                };
            days(p.y, m, 1) + (p.d - 1).min(days(p.y, m + 1, 1) - days(p.y, m, 1) - 1)
        }
        _ => return err(PARSE, format!("unknown time unit value: {unit}")),
    };
    if day.unsigned_abs() > 1 << 36 {
        return err(5166406, "$dateAdd overflowed");
    }
    Ok(z.to_utc(day * DAY + local.rem_euclid(DAY)))
}
/// Start of the bin that holds ms.
pub fn trunc(ms: i64, unit: &str, bin: i64, z: &Zone, week_start: &str) -> Res<i64> {
    const EPOCH: i64 = 10957; // 2000-01-01, a Saturday
    let (ms, bin) = (sane(ms), bin.min(1 << 36));
    let small = match unit {
        "millisecond" => 1,
        "second" => 1000,
        "minute" => 60_000,
        "hour" => 3_600_000,
        _ => 0,
    };
    if small > 0 {
        let zero = if matches!(z, Zone::Fixed(_)) || unit == "hour" { EPOCH * DAY - z.offset(EPOCH * DAY) } else { EPOCH * DAY };
        let step = small * bin;
        return Ok(zero + (ms - zero).div_euclid(step) * step);
    }
    let p = parts(ms + z.offset(ms));
    let day = match unit {
        "day" => EPOCH + (p.day - EPOCH).div_euclid(bin) * bin,
        "week" => {
            let Some(w) = monday(week_start) else { return err(PARSE, format!("unknown day of week value: {week_start}")) };
            let zero = EPOCH + (w - 5).rem_euclid(7); // first such weekday on or after the epoch
            zero + (p.day - zero).div_euclid(7 * bin) * 7 * bin
        }
        "month" | "quarter" | "year" => {
            let k = bin
                * match unit {
                    "month" => 1,
                    "quarter" => 3,
                    _ => 12,
                };
            let m = (p.y - 2000) * 12 + p.mo - 1;
            days(2000, m.div_euclid(k) * k + 1, 1)
        }
        _ => return err(PARSE, format!("unknown time unit value: {unit}")),
    };
    Ok(z.to_utc(day * DAY))
}
/// Unit boundaries crossed from a to b.
pub fn diff(a: i64, b: i64, unit: &str, z: &Zone, week_start: &str) -> Res<i64> {
    let small = match unit {
        "millisecond" => 1,
        "second" => 1000,
        "minute" => 60_000,
        "hour" => 3_600_000,
        _ => 0,
    };
    let (a, b) = (sane(a), sane(b));
    let (p, q) = (parts(a + z.offset(a)), parts(b + z.offset(b)));
    if small > 0 {
        return Ok((b + z.offset(a) * (unit == "hour") as i64).div_euclid(small) - (a + z.offset(a) * (unit == "hour") as i64).div_euclid(small));
    }
    Ok(match unit {
        "day" => q.day - p.day,
        "week" => {
            let Some(w) = monday(week_start) else { return err(PARSE, format!("unknown day of week value: {week_start}")) };
            let f = |d: i64| (d + 3 - w).div_euclid(7); // 1970-01-01 is a Thursday
            f(q.day) - f(p.day)
        }
        "month" => (q.y - p.y) * 12 + q.mo - p.mo,
        "quarter" => (q.y - p.y) * 4 + (q.mo - 1) / 3 - (p.mo - 1) / 3,
        "year" => q.y - p.y,
        _ => return err(PARSE, format!("unknown time unit value: {unit}")),
    })
}
