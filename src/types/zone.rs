//! Time zones, from the system's zoneinfo files, which its updates keep new. Small systems and containers have none, and some lack the
//! older names: for these the program carries zones of its own (tools/zones.py).
use crate::base::clock::civil;
use crate::types::date::days;
use crate::base::err::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;

/// All times in here are in seconds.
#[derive(Clone, Copy)]
pub enum Zone {
    Utc,
    /// Always so far from UTC.
    Fixed(i64),
    Table(&'static Table),
}
pub struct Table {
    /// The offset before the first change.
    first: i64,
    changes: Vec<Change>,
    /// What applies after them.
    rule: Option<Rule>,
    /// Did it have daylight saving time when 1970 began?
    early: bool,
    /// And when 2000 began?
    since_2000: bool,
    /// For each SPAN of time since 1970, how many changes come before its start.
    near: Vec<u16>,
    /// See [Zone::grain].
    grain: i64,
}
/// The offset from some time on.
#[derive(Clone, Copy)]
struct Change {
    at: i64,
    offset: i64,
    /// Is it daylight saving time?
    dst: bool,
}
/// A little more than a year.
const SPAN: u32 = 25;
/// The rule is written out as changes up to this year, because looking them up is faster.
const LAST_YEAR: i64 = 2100;

/// 1973, from when on zones change at full minutes.
pub const LATE: i64 = 100_000_000;
pub fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The footer of a zoneinfo file: standard and daylight offsets and when they switch.
struct Rule {
    std: i64,
    dst: i64,
    from: Day,
    to: Day,
}
/// Month, week, weekday and second.
type Day = (i64, i64, i64, i64);

impl Rule {
    fn parse(s: &str) -> Option<Rule> {
        fn name(s: &str) -> Option<&str> {
            if let Some(r) = s.strip_prefix('<') { r.split_once('>').map(|x| x.1) } else { Some(s.trim_start_matches(|c: char| c.is_alphabetic())) }
        }
        fn hms(s: &str) -> Option<(i64, &str)> {
            let end = s.find(|c: char| !c.is_ascii_digit() && !"+-:".contains(c)).unwrap_or(s.len());
            let (t, rest) = s.split_at(end);
            let mut v = 0;
            for (i, p) in t.trim_start_matches(['+', '-']).split(':').enumerate() {
                v += p.parse::<i64>().ok()? * [3600, 60, 1].get(i)?;
            }
            Some((if t.starts_with('-') { -v } else { v }, rest))
        }
        let (std, r) = hms(name(s)?)?;
        if r.is_empty() {
            return Some(Rule { std: -std, dst: -std, from: (1, 1, 0, 0), to: (1, 1, 0, 0) });
        }
        let r = name(r)?;
        let (dst, r) = if r.starts_with(',') { (std - 3600, r) } else { hms(r)? };
        let when = |s: &str| -> Option<Day> {
            let (d, t) = s.split_once('/').unwrap_or((s, "2"));
            let mut n = d.strip_prefix('M')?.split('.').map(|x| x.parse::<i64>().ok());
            Some((n.next()??, n.next()??, n.next()??, hms(t)?.0))
        };
        let mut w = r.strip_prefix(',')?.split(',');
        Some(Rule { std: -std, dst: -dst, from: when(w.next()?)?, to: when(w.next()?)? })
    }
    /// The two changes in a year, in their order.
    fn year(&self, y: i64) -> [Change; 2] {
        let day = |(m, w, wd, s): Day| {
            let first = days(y, m, 1);
            let mut d = first + (wd - (first + 4)).rem_euclid(7) + (w - 1) * 7;
            if d >= days(y, m + 1, 1) {
                d -= 7;
            }
            d * 86_400 + s
        };
        let a = Change { at: day(self.from) - self.std, offset: self.dst, dst: true };
        let b = Change { at: day(self.to) - self.dst, offset: self.std, dst: false };
        if a.at < b.at { [a, b] } else { [b, a] }
    }
    /// The last change up to a time.
    fn last(&self, t: i64) -> Change {
        let usual = Change { at: i64::MIN, offset: self.std, dst: false };
        if self.std == self.dst {
            return usual;
        }
        let y = civil(t.div_euclid(86_400)).0;
        (y - 1..=y + 1).rev().flat_map(|y| self.year(y).into_iter().rev()).find(|c| c.at <= t).unwrap_or(usual)
    }
}
impl Table {
    fn new(first: i64, mut changes: Vec<Change>, rule: Option<Rule>) -> Table {
        if let Some(r) = rule.as_ref().filter(|r| r.std != r.dst) {
            let last = changes.last().map_or(i64::MIN, |c| c.at);
            let from = if changes.is_empty() { 1970 } else { civil(last.div_euclid(86_400)).0 };
            changes.extend((from..=LAST_YEAR).flat_map(|y| r.year(y)).filter(|c| c.at > last));
        }
        let before = |t: i64| changes.partition_point(|c| c.at <= t) as u16;
        let near = (0..=days(LAST_YEAR, 1, 1) * 86_400 >> SPAN).map(|i| before(i << SPAN)).collect();
        let mut t = Table { first, changes, rule, early: false, since_2000: false, near, grain: 0 };
        // (some files end with a change to what there is already)
        let (mut now, mut grain) = (t.last(LATE).offset, t.last(LATE).offset.abs());
        for c in t.changes.iter().filter(|c| c.at > LATE) {
            if c.offset != now {
                (now, grain) = (c.offset, gcd(gcd(grain, c.at), c.offset.abs()));
            }
        }
        t.grain = grain;
        t.early = t.last(0).dst;
        t.since_2000 = t.last(START_2000).dst;
        t
    }
    /// Reads a zoneinfo file.
    fn read(f: &[u8]) -> Option<Table> {
        let be = |o: usize| f.get(o..o + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize);
        // skip the 32-bit block, read the 64-bit one
        let size = |h: usize, w: usize| Some(be(h + 32)? * (w + 1) + be(h + 36)? * 6 + be(h + 40)? + be(h + 28)? * (w + 4) + be(h + 24)? + be(h + 20)?);
        if f.get(..4)? != b"TZif" {
            return None;
        }
        let h = 44 + size(0, 4)?;
        let (n, types) = (be(h + 32)?, be(h + 36)?);
        let (times, kinds) = (h + 44, h + 44 + n * 8);
        let offset = |i: usize| (i < types).then(|| be(kinds + n + i * 6)).flatten().map(|v| v as u32 as i32 as i64);
        let time = |i: usize| Some(i64::from_be_bytes(f.get(times + i * 8..times + i * 8 + 8)?.try_into().ok()?));
        let change = |i: usize| {
            let kind = *f.get(kinds + i)? as usize;
            Some(Change { at: time(i)?, offset: offset(kind)?, dst: *f.get(kinds + n + kind * 6 + 4)? != 0 })
        };
        let changes = (0..n).map(change).collect::<Option<Vec<_>>>()?;
        let foot = f.get(h + 44 + size(h, 8)? + 1..).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("").trim_end();
        Some(Table::new(offset(0)?, changes, Rule::parse(foot)))
    }
    /// Has all systems agree on what the special time is.
    fn winter(&mut self, (_, usual, from, to): &(&str, i64, Ymd, Ymd)) {
        let start = |(y, m, d): Ymd| days(y, m, d) * 86_400;
        let range = start(*from)..start(*to);
        self.changes.iter_mut().filter(|c| range.contains(&c.at)).for_each(|c| c.dst = c.offset != *usual);
        if let Some(r) = self.rule.as_mut().filter(|r| r.dst == *usual) {
            std::mem::swap(&mut r.std, &mut r.dst);
            std::mem::swap(&mut r.from, &mut r.to);
        }
        self.since_2000 = self.last(START_2000).dst;
    }
    /// The last change up to a time and the offset since.
    fn last(&self, t: i64) -> Change {
        let n = match self.near.get((t >> SPAN) as usize) {
            Some(n) => {
                let n = *n as usize;
                n + self.changes[n..].iter().take_while(|c| c.at <= t).count()
            }
            None => self.changes.partition_point(|c| c.at <= t),
        };
        match &self.rule {
            // where the clocks are not changed any more, the last time that they were still counts as the last change
            Some(r) if n == self.changes.len() && (n == 0 || r.std != r.dst) => r.last(t),
            _ if n == 0 => Change { at: i64::MIN, offset: self.first, dst: false },
            _ => self.changes[n - 1],
        }
    }
}
/// The zoneinfo file that the program itself has for a name.
fn carried(name: &str) -> Option<Vec<u8>> {
    static ALL: &[u8] = include_bytes!("zones.bin");
    let number = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()) as usize;
    let (n, rest) = ALL.split_at(4);
    let (list, rest) = rest.split_at(number(n));
    let (size, packed) = rest.split_at(4);
    let line = std::str::from_utf8(list).ok()?.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))?;
    let (at, len) = line.split_once(' ')?;
    let (at, len) = (at.parse::<usize>().ok()?, len.parse::<usize>().ok()?);
    let mut all = vec![];
    // seldom enough: load() keeps what it has read
    crate::base::compress::expand(crate::base::compress::ZLIB, packed, number(size), &mut all).then(|| all[at..at + len].to_vec())
}
/// Files that are there but name no place, or count leap seconds.
const NO_ZONES: [&str; 4] = ["posix/", "right/", "posixrules", "localtime"];
/// Names that stand for another zone. Some systems have older data of their own for them, which MongoDB has not.
const LINKS: [(&str, &str); 22] = [
    ("Africa/Asmera", "Africa/Nairobi"),
    ("Africa/Timbuktu", "Africa/Abidjan"),
    ("America/Coral_Harbour", "America/Panama"),
    ("America/Kralendijk", "America/Puerto_Rico"),
    ("America/Lower_Princes", "America/Puerto_Rico"),
    ("America/Marigot", "America/Puerto_Rico"),
    ("America/St_Barthelemy", "America/Puerto_Rico"),
    ("America/Virgin", "America/Puerto_Rico"),
    ("Antarctica/South_Pole", "Pacific/Auckland"),
    ("Arctic/Longyearbyen", "Europe/Berlin"),
    ("Atlantic/Jan_Mayen", "Europe/Berlin"),
    ("CET", "Europe/Brussels"),
    ("EET", "Europe/Athens"),
    ("EST", "America/Panama"),
    ("HST", "Pacific/Honolulu"),
    ("Iceland", "Africa/Abidjan"),
    ("MET", "Europe/Brussels"),
    ("MST", "America/Phoenix"),
    ("Pacific/Ponape", "Pacific/Guadalcanal"),
    ("Pacific/Truk", "Pacific/Port_Moresby"),
    ("Pacific/Yap", "Pacific/Port_Moresby"),
    ("WET", "Europe/Lisbon"),
];

/// Zones where the law calls winter the special time: their usual offset, and the days from which and until which that is so. Some
/// systems have files that say it the other way round, and which of two equal times is meant depends on it (see `to_utc`).
const WINTER: [(&str, i64, Ymd, Ymd); 5] = [
    ("Europe/Dublin", 3600, (1968, 10, 27), (9999, 1, 1)),
    ("Eire", 3600, (1968, 10, 27), (9999, 1, 1)),
    ("Africa/Casablanca", 3600, (2018, 10, 28), (9999, 1, 1)),
    ("Africa/El_Aaiun", 3600, (2018, 10, 28), (9999, 1, 1)),
    ("Africa/Windhoek", 7200, (1994, 3, 20), (2017, 10, 24)),
];
type Ymd = (i64, i64, i64);
/// 2000-01-01. No clock changed in the days around it.
const START_2000: i64 = 10_957 * 86_400;

/// Every zone that was asked for so far. It is the same for all databases of a process, and reading one takes long.
static KNOWN: Mutex<Vec<(String, Zone)>> = Mutex::new(vec![]);
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&KNOWN, vec![]);
}
impl Zone {
    /// A zone by its name, or by its offset such as +05:30.
    pub fn get(name: &str) -> Res<Zone> {
        thread_local! {
            /// So that no thread has to wait for another one, once it knows a zone.
            static MINE: RefCell<HashMap<String, Zone>> = RefCell::default();
        }
        if name == "UTC" {
            return Ok(Zone::Utc);
        }
        let zone = if name.starts_with(['+', '-']) {
            Zone::shifted(name.as_bytes())
        } else {
            MINE.with_borrow_mut(|m| match m.get(name) {
                Some(z) => Some(*z),
                None => Zone::load(name).inspect(|z| {
                    m.insert(name.into(), *z);
                }),
            })
        };
        zone.map_or_else(|| err(40485, format!("unrecognized time zone identifier: \"{name}\"")), Ok)
    }
    /// There are only so many files, so what was read of them stays for good.
    fn load(name: &str) -> Option<Zone> {
        let plain = name.split('/').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-+".contains(&b)));
        if !plain || NO_ZONES.iter().any(|n| name.starts_with(n)) {
            return None;
        }
        let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, z)) = known.iter().find(|k| k.0 == name) {
            return Some(*z);
        }
        let file = LINKS.iter().find(|l| l.0 == name).map_or(name, |l| l.1);
        let mut t = std::fs::read(format!("/usr/share/zoneinfo/{file}")).ok().and_then(|f| Table::read(&f)).or_else(|| Table::read(&carried(file)?))?;
        if let Some(w) = WINTER.iter().find(|w| w.0 == file) {
            t.winter(w);
        }
        let z = match t.rule {
            None if t.changes.is_empty() => Zone::Fixed(t.first),
            Some(Rule { std, dst, .. }) if t.changes.is_empty() && std == dst => Zone::Fixed(std),
            _ => Zone::Table(Box::leak(Box::new(t))),
        };
        known.push((name.into(), z));
        Some(z)
    }
    /// +hh, +hhmm or +hh:mm
    fn shifted(b: &[u8]) -> Option<Zone> {
        let two = |i: usize| match b.get(i..i + 2) {
            Some(&[x @ b'0'..=b'9', y @ b'0'..=b'9']) => Some(((x - b'0') * 10 + y - b'0') as i64),
            _ => None,
        };
        let v = two(1)? * 3600
            + 60 * match b.len() {
                3 => 0,
                5 => two(3)?,
                6 if b[3] == b':' => two(4)?,
                _ => return None,
            };
        Some(match v {
            0 => Zone::Utc,
            _ => Zone::Fixed(if b[0] == b'-' { -v } else { v }),
        })
    }
    /// The longest time in seconds of which all offsets since 1973, and the moments at which they changed, are multiples: no part of UTC time
    /// that long has a change inside, or the beginning of such a part of local time. 0: there is no longest.
    pub fn grain(&self) -> i64 {
        match self {
            Zone::Utc => 0,
            Zone::Fixed(o) => o.abs(),
            Zone::Table(z) => z.grain,
        }
    }
    /// How far local time is ahead of UTC at a UTC time.
    #[inline]
    pub fn offset(&self, t: i64) -> i64 {
        match self {
            Zone::Utc => 0,
            Zone::Fixed(o) => *o,
            Zone::Table(z) => z.last(t).offset,
        }
    }
    /// Is it daylight saving time?
    pub fn dst(&self, t: i64) -> bool {
        if let Zone::Table(z) = self { z.last(t).dst } else { false }
    }
    /// Was it when 2000 began?
    pub fn dst_2000(&self) -> bool {
        matches!(self, Zone::Table(z) if z.since_2000)
    }
    /// UTC time of a local one, which has been read or put together from parts.
    ///
    /// A time that a clock change skips counts from the offset before the change. One that comes twice is what MongoDB's library
    /// makes of it, which starts from the zone as it was when 1970 began: that decides between the two.
    pub fn to_utc(&self, local: i64) -> i64 {
        self.utc(local, matches!(self, Zone::Table(z) if z.early))
    }
    /// The same for a local time that was worked out from another one, which had daylight saving time or not.
    pub fn utc(&self, local: i64, dst: bool) -> i64 {
        let Zone::Table(z) = self else { return local.saturating_sub(self.offset(0)) };
        let guess = z.last(local);
        let mut c = z.last(local.saturating_sub(guess.offset));
        if c.offset == guess.offset {
            // the guess took the local time for one of UTC, so a change nearby may be on its other side
            if c.offset >= 0 && dst && !guess.dst {
                let before = z.last(local.saturating_sub(c.offset + 7200));
                if before.offset != c.offset && local - before.offset < c.at {
                    c = before;
                }
            } else if c.offset <= 0 && guess.dst && !dst {
                let next = z.last(local.saturating_sub(c.offset - 7200));
                if next.offset != c.offset && local - next.offset >= next.at {
                    c = next;
                }
            }
        }
        let t = local.saturating_sub(c.offset);
        let skipped = c.at != i64::MIN && t >= c.at + guess.offset - c.offset && t < c.at;
        if skipped { local.saturating_sub(guess.offset) } else { t }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_begins_inside_of_a_grain() {
        let of = |name: &str| Zone::Table(Box::leak(Box::new(Table::read(&carried(name).unwrap()).unwrap()))).grain();
        assert_eq!((of("Europe/Berlin"), of("Asia/Kolkata"), of("Asia/Kathmandu")), (3600, 19_800, 900));
        // its clocks were changed a minute after midnight for years
        assert_eq!(of("America/St_Johns"), 60);
        assert_eq!((Zone::Utc.grain(), Zone::get("-02:20").unwrap().grain()), (0, 8400));
    }
    #[test]
    fn carries_zones_of_its_own() {
        let at = |name: &str, t: i64| Table::read(&carried(name).unwrap()).unwrap().last(t).offset;
        assert_eq!(at("Asia/Kolkata", 1_700_000_000), 19_800);
        assert_eq!((at("Europe/Berlin", 1_700_000_000), at("Europe/Berlin", 1_690_000_000)), (3600, 7200));
        assert_eq!((at("US/Eastern", 1_700_000_000), at("America/New_York", 4_000_000_000)), (-18_000, -14_400));
        assert!(carried("Asia/Kolkat").is_none() && carried("Asia").is_none() && carried("").is_none());
        // the zones that others stand for are all there
        assert!(LINKS.iter().all(|l| Table::read(&carried(l.1).unwrap()).is_some()));
    }
}
