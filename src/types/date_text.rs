//! Reading dates from text: usual ones quickly, any other the way the library timelib does (see `date_grammar`).
use crate::base::clock::civil;
use crate::types::date::{DAY, days};
use crate::types::date_format::{Format, Part};
use crate::types::date_grammar;
use crate::base::err::*;
use crate::base::work;
use crate::types::zone::Zone;

/// Reads a date in the given format, or in any known one.
pub fn read(s: &[u8], f: Option<&Format>, z: &Zone) -> Res<i64> {
    if f.is_none()
        && let Some(ms) = usual(s, z)
    {
        return Ok(ms);
    }
    let mut r = Reader::new(s);
    match f {
        Some(f) => by_format(&mut r, f),
        None => {
            r.trim();
            free(&mut r)?;
        }
    }
    r.finish(z)
}

/// Dates such as 2024-01-31, 2024-01-31T13:45:30.123Z or 2024-01-31 13:45+0530. Whatever is not quite so is left to the others.
fn usual(b: &[u8], z: &Zone) -> Option<i64> {
    let two = |i: usize| match b.get(i..i + 2) {
        Some(&[x @ b'0'..=b'9', y @ b'0'..=b'9']) => Some(((x - b'0') * 10 + (y - b'0')) as i64),
        _ => None,
    };
    let (y, m, d) = (two(0)? * 100 + two(2)?, two(5)?, two(8)?);
    if b[4] != b'-' || b[7] != b'-' || !(1..=12).contains(&m) || d < 1 || d > 28 && d > month_days(y, m) {
        return None;
    }
    let day = days(y, m, d) * DAY;
    let Some(c) = b.get(10) else { return Some(z.to_utc_late(day / 1000) * 1000) };
    let (h, min) = (two(11)?, two(14)?);
    if !matches!(c, b'T' | b' ') || b[13] != b':' || h > 23 || min > 59 {
        return None;
    }
    let (mut at, mut sec, mut ms) = (16, 0, 0);
    if b.get(16) == Some(&b':') {
        (at, sec) = (19, two(17).filter(|s| *s < 60)?);
        if b.get(19) == Some(&b'.') {
            let n = b[20..].iter().take_while(|c| c.is_ascii_digit()).count();
            if !(1..=6).contains(&n) {
                return None;
            }
            ms = (0..3).fold(0, |ms, i| ms * 10 + if i < n { (b[20 + i] - b'0') as i64 } else { 0 });
            at = 20 + n;
        }
    }
    let local = day / 1000 + h * 3600 + min * 60 + sec;
    let shift = match &b[at..] {
        [] => return Some(z.to_utc_late(local) * 1000 + ms),
        _ if !matches!(z, Zone::Utc) => return None,
        b"Z" => 0,
        [sign @ (b'+' | b'-'), rest @ ..] => {
            let min = match rest.len() {
                2 => 0,
                4 => two(at + 3)?,
                5 if rest[2] == b':' => two(at + 4)?,
                _ => return None,
            };
            let h = two(at + 1)?;
            if h > 23 || min > 59 {
                return None;
            }
            (h * 3600 + min * 60) * if *sign == b'-' { -1 } else { 1 }
        }
        _ => return None,
    };
    Some((local - shift) * 1000 + ms)
}
fn month_days(y: i64, m: i64) -> i64 {
    days(y, m + 1, 1) - days(y, m, 1)
}

/// What a field has before it is read. Where it is not noticed, it counts as a number.
const UNSET: i64 = -9_999_999;
#[derive(Default, PartialEq)]
enum Shift {
    #[default]
    None,
    /// By so many seconds.
    By(i64),
    /// A name for a shift, which counts daylight saving time.
    Name(i64, String),
}
/// Weekdays to move by.
#[derive(Default, PartialEq)]
enum Special {
    #[default]
    None,
    Weekdays(i64),
    /// The nth weekday of the month.
    Nth,
    LastOf,
}
/// What to add once the rest is known.
#[derive(Default)]
struct Relative {
    y: i64,
    m: i64,
    d: i64,
    h: i64,
    i: i64,
    s: i64,
    us: i64,
    /// 0 is Sunday; and how the current day counts.
    weekday: Option<i64>,
    behavior: i64,
    special: Special,
    first_day: bool,
    last_day: bool,
}
struct Reader<'a> {
    /// All of the text, for messages.
    all: &'a [u8],
    b: &'a [u8],
    /// Where the current part begins and ends, and how far it was read.
    from: usize,
    to: usize,
    at: usize,
    errors: Vec<(usize, &'static str)>,
    warnings: Vec<(usize, &'static str)>,
    y: i64,
    m: i64,
    d: i64,
    h: i64,
    i: i64,
    s: i64,
    us: i64,
    has_date: bool,
    /// How many there were: a second one can be a year.
    times: u8,
    shifts: u8,
    shift: Shift,
    rel: Relative,
}

const NTH: [&str; 13] = ["", "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth", "eleventh", "twelfth"];
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
const ROMAN: [&str; 12] = ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii"];
const WEEKDAYS: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
/// Names of time zones with seconds ahead of UTC. A star is for daylight saving time.
const ZONES: &str = "\
    acdt*37800 acst=34200 addt*-7200 adt*-10800 aedt*39600 aest=36000 ahdt*-32400 ahst=-36000 akdt*-28800 akst=-32400 amt=-13840 apt*-10800 ast=-14400 awdt*32400 awst=28800 awt*-10800 bdst*7200 \
    bdt*-36000 bmt=-14309 bst*3600 cast=34200 cat=7200 cddt*-14400 cdt*-18000 cemt*10800 cest*7200 cet=3600 cmt=-15408 cpt*-18000 cst=-21600 cwt*-18000 chst=36000 dmt=-1521 eat=10800 eddt*-10800 \
    edt*-14400 eest*10800 eet=7200 emt=-26248 ept*-14400 est=-18000 ewt*-14400 ffmt=-14660 fmt=-4056 gdt*39600 gmt=0 gst=36000 hdt*-34200 hkst*32400 hkt=28800 hmt=-19776 hpt*-34200 hst=-36000 \
    hwt*-34200 iddt*14400 idt*10800 imt=25025 ist=7200 jdt*36000 jmt=8440 jst=32400 kdt*36000 kmt=5736 kst=30600 lst*9394 mddt*-18000 mdst*16279 mdt*-21600 mest*7200 met=3600 mmt=9017 mpt*-21600 \
    msd*14400 msk=10800 mst=-25200 mwt*-21600 nddt*-5400 ndt*-9052 npt*-9000 nst=-12600 nwt*-9000 nzdt*46800 nzmt=41400 nzst=43200 pddt*-21600 pdt*-25200 pkst*21600 pkt=18000 plmt=25590 \
    pmt=-13236 ppmt=-17340 ppt*-25200 pst=-28800 pwt*-25200 qmt=-18840 rmt=5794 sast=7200 sdmt=-16800 sjmt=-20173 smt=-13884 sst=-39600 tbmt=10751 tmt=12344 uct=0 utc=0 wast*7200 wat=3600 \
    wemt*7200 west*3600 wet=0 wib=25200 wita=28800 wit=32400 wmt=5040 yddt*-25200 ydt*-28800 ypt*-28800 yst=-32400 ywt*-28800 a=3600 b=7200 c=10800 d=14400 e=18000 f=21600 g=25200 h=28800 i=32400 \
    k=36000 l=39600 m=43200 n=-3600 o=-7200 p=-10800 q=-14400 r=-18000 s=-21600 t=-25200 u=-28800 v=-32400 w=-36000 x=-39600 y=-43200 z=0";

fn month(word: &str) -> Option<i64> {
    let i = MONTHS.iter().position(|m| *m == word || m[..3] == *word).or_else(|| ROMAN.iter().position(|m| *m == word));
    if word == "sept" { Some(9) } else { i.map(|i| i as i64 + 1) }
}
fn weekday(word: &str) -> Option<i64> {
    WEEKDAYS.iter().position(|d| *d == word || word.strip_suffix('s') == Some(d) || d[..3] == *word).map(|i| i as i64)
}
/// How a word moves on or back, and whether today counts too.
fn nth(word: &str) -> (i64, i64) {
    match word {
        "next" => (1, 0),
        "last" | "previous" => (-1, 0),
        "this" => (0, 1),
        "eight" => (8, 0),
        _ => (NTH.iter().skip(1).position(|n| *n == word).map_or(0, |i| i as i64 + 1), 0),
    }
}
fn full_year(y: i64, digits: usize) -> i64 {
    match y {
        0..70 if digits < 4 => y + 2000,
        70..100 if digits < 4 => y + 1900,
        _ => y,
    }
}

impl<'a> Reader<'a> {
    fn new(all: &'a [u8]) -> Reader<'a> {
        Reader {
            all,
            b: all,
            from: 0,
            to: all.len(),
            at: 0,
            errors: vec![],
            warnings: vec![],
            y: UNSET,
            m: UNSET,
            d: UNSET,
            h: UNSET,
            i: UNSET,
            s: UNSET,
            us: UNSET,
            has_date: false,
            times: 0,
            shifts: 0,
            shift: Shift::None,
            rel: Relative::default(),
        }
    }
    fn trim(&mut self) {
        while let [b' ' | 9..=13, rest @ ..] | [rest @ .., b' ' | 9..=13] = self.b {
            self.b = rest;
        }
        self.to = self.b.len();
    }
    /// The next byte of the part, or 0.
    fn peek(&self) -> u8 {
        if self.at < self.to { self.b.get(self.at).copied().unwrap_or(0) } else { 0 }
    }
    fn skip(&mut self, f: impl Fn(u8) -> bool) {
        while self.peek() != 0 && f(self.peek()) {
            self.at += 1;
        }
    }
    fn error(&mut self, what: &'static str) {
        // each says more than 16 letters, so that with this many the message is too long to be given
        if self.errors.len() <= work::MAX_VALUE / 16 {
            self.errors.push((self.from, what));
        }
    }
    /// The next number, of at most so many digits, and how many it has.
    fn digits(&mut self, max: usize) -> Option<(i64, usize)> {
        self.skip(|c| !c.is_ascii_digit());
        let from = self.at;
        let mut n = 0i64;
        while self.at - from < max && self.peek().is_ascii_digit() {
            n = n.saturating_mul(10).saturating_add((self.peek() - b'0') as i64);
            self.at += 1;
        }
        (self.at > from).then_some((n, self.at - from))
    }
    fn number(&mut self, max: usize) -> i64 {
        self.digits(max).map_or(UNSET, |n| n.0)
    }
    fn signed(&mut self, max: usize) -> i64 {
        self.skip(|c| !c.is_ascii_digit() && c != b'+' && c != b'-');
        let mut sign = 1;
        while matches!(self.peek(), b'+' | b'-') {
            sign *= if self.peek() == b'-' { -1 } else { 1 };
            self.at += 1;
        }
        let Some((n, len)) = self.digits(max) else {
            self.error("Found unexpected data");
            return 0;
        };
        // the digits alone stop at the largest number
        if n == i64::MAX && !self.b[..self.at].ends_with(b"9223372036854775807") || len > 19 {
            self.error("Number out of range");
            return 0;
        }
        sign * n
    }
    fn year(&mut self, max: usize) -> i64 {
        self.digits(max).map_or(UNSET, |(y, n)| full_year(y, n))
    }
    /// The digits after a point, as millionths.
    fn fraction(&mut self) -> i64 {
        self.at += 1;
        let from = self.at;
        self.skip(|c| c.is_ascii_digit());
        let s = std::str::from_utf8(&self.b[from..self.at]).unwrap_or("");
        (s.parse::<f64>().unwrap_or(0.0) * 10f64.powi(6 - s.len() as i32)) as i64
    }
    fn spaces(&mut self) {
        while self.at < self.to {
            self.at += match &self.b[self.at..self.to] {
                [b' ' | b'\t', ..] => 1,
                [0xC2, 0xA0, ..] => 2,
                [0xE2, 0x80, 0xAF, ..] => 3,
                _ => return,
            }
        }
    }
    /// The next word in small letters.
    fn word(&mut self, part: impl Fn(u8) -> bool) -> String {
        let from = self.at;
        self.skip(part);
        String::from_utf8_lossy(&self.b[from..self.at]).to_lowercase()
    }
    fn letters(&mut self) -> String {
        self.word(|c| c.is_ascii_alphabetic())
    }
    /// What to add to the hour for am or pm.
    fn half(&mut self) -> i64 {
        self.skip(|c| !b"AaPp".contains(&c));
        let am = matches!(self.peek(), b'a' | b'A');
        match self.h {
            12 if am => -12,
            12 => 0,
            _ => 12 * !am as i64,
        }
    }

    // ---- time zones ----

    fn zone(&mut self) -> bool {
        self.skip(|c| c == b' ' || c == b'\t');
        let open = self.at;
        self.skip(|c| b" \t(".contains(&c));
        let open = self.at > open;
        if self.b[self.at..].starts_with(b"GMT") && matches!(self.b.get(self.at + 3), Some(b'+' | b'-')) {
            self.at += 3;
        }
        let known = match self.peek() {
            c @ (b'+' | b'-') => {
                self.at += 1;
                let by = self.hours();
                self.shift = Shift::By(if c == b'-' { -by.unwrap_or(0) } else { by.unwrap_or(0) });
                by.is_some()
            }
            _ => {
                let word = self.word(|c| c.is_ascii_alphanumeric() || b"/_-+".contains(&c));
                let mut zones = ZONES.split_ascii_whitespace();
                let found = zones.find_map(|z| z.strip_prefix(&word[..])?.trim_start_matches(['*', '=']).parse().ok());
                if let Some(by) = found {
                    self.shift = Shift::Name(by, word.to_uppercase());
                }
                found.is_some()
            }
        };
        self.skip(|c| open && c == b')');
        known
    }
    /// h, hh, hmm, hhmm, hhmmss, also with colons.
    fn hours(&mut self) -> Option<i64> {
        let from = self.at;
        self.skip(|c| c.is_ascii_digit() || c == b':');
        let s = std::str::from_utf8(&self.b[from..self.at]).ok()?;
        let n = |s: &str| s.bytes().map_while(|b| b.is_ascii_digit().then_some((b - b'0') as i64)).fold(0, |n, d| n * 10 + d);
        let colon = |i: usize| s.as_bytes().get(i) == Some(&b':');
        Some(match s.len() {
            1 | 2 => n(s) * 3600,
            3 | 4 if colon(1) => n(&s[..1]) * 3600 + n(&s[2..]) * 60,
            3 | 4 if !colon(2) => n(s) / 100 * 3600 + n(s) % 100 * 60,
            3..=5 if colon(2) => n(&s[..2]) * 3600 + n(&s[3..]) * 60,
            6 => n(s) / 10_000 * 3600 + n(s) / 100 % 100 * 60 + n(s) % 100,
            8 if colon(2) && colon(5) => n(&s[..2]) * 3600 + n(&s[3..5]) * 60 + n(&s[6..]),
            _ => return None,
        })
    }

    // ---- moving on ----

    /// Adds so many of the unit that comes next.
    fn add_units(&mut self, n: i64, behavior: i64, keep_time: bool) {
        let unit = self.word(|c| !b" ,\t;:/.-()".contains(&c));
        let r = &mut self.rel;
        if let Some(day) = weekday(&unit) {
            r.d += (if n > 0 { n - 1 } else { n }) * 7;
            (r.weekday, r.behavior) = (Some(day), behavior);
        } else if let "weekday" | "weekdays" = &unit[..] {
            r.special = Special::Weekdays(n);
        } else {
            let (to, times) = match unit.strip_suffix('s').unwrap_or(&unit) {
                "m" | "msec" | "millisecond" => (&mut r.us, 1000),
                "\u{b5}" | "usec" | "\u{b5}sec" | "microsecond" => (&mut r.us, 1),
                "sec" | "second" => (&mut r.s, 1),
                "min" | "minute" => (&mut r.i, 1),
                "hour" => (&mut r.h, 1),
                "day" => (&mut r.d, 1),
                "week" => (&mut r.d, 7),
                "fortnight" | "forthnight" => (&mut r.d, 14),
                "month" => (&mut r.m, 1),
                "year" => (&mut r.y, 1),
                _ => return,
            };
            *to = to.saturating_add(n.saturating_mul(times));
            return;
        }
        if !keep_time {
            self.no_time();
        }
    }
    fn no_time(&mut self) {
        (self.times, self.h, self.i, self.s, self.us) = (0, 0, 0, 0, 0);
    }
    /// Turns around everything there is to add.
    fn ago(&mut self) {
        let r = &mut self.rel;
        for n in [&mut r.y, &mut r.m, &mut r.d, &mut r.h, &mut r.i, &mut r.s] {
            *n = -*n;
        }
        if let Special::Weekdays(n) = &mut r.special {
            *n = -*n;
        }
        if let Some(day) = &mut r.weekday {
            *day = if *day == 0 { -7 } else { -*day };
        }
    }
    fn iso_week(&mut self, week: i64, day: i64) {
        // counted from January 1st
        self.rel.d = crate::types::date::iso_year(self.y) - days(self.y, 1, 1) + (week - 1) * 7 + day - 1;
        (self.m, self.d) = (1, 1);
    }

    // ---- free text ----

    /// Takes a part of the text apart, by one step for each letter. False: the rest of the part does not count.
    fn step(&mut self, step: u8) -> bool {
        let sep = matches!(self.peek(), b':' | b'.');
        match step {
            b'?' => self.error("Unexpected character"),
            b'D' if self.has_date => {
                self.error("Double date specification");
                return false;
            }
            b'D' => self.has_date = true,
            b'T' if self.times > 0 => {
                self.error("Double time specification");
                return false;
            }
            b'T' => {
                self.no_time();
                self.times = 1;
            }
            b'O' => {
                self.shifts += 1;
                if self.shifts > 1 {
                    let list = if self.shifts > 2 { &mut self.errors } else { &mut self.warnings };
                    list.push((self.from, "Double timezone specification"));
                    self.shifts = self.shifts.min(3);
                    return false;
                }
            }
            b'U' => self.no_time(),
            b'V' => (self.has_date, self.y, self.m, self.d) = (false, 0, 0, 0),
            b'y' => self.y = self.number(4),
            b'Y' => self.y = self.year(4),
            b'g' => self.y = self.signed(4),
            b'G' => self.y = self.signed(19),
            b'm' => self.m = self.number(2),
            b'n' => {
                self.skip(|c| b" \t-./".contains(&c));
                self.m = month(&self.letters()).unwrap_or(0);
            }
            b'd' => self.d = self.number(2),
            b'1' => self.d = 1,
            b'j' => (self.m, self.d) = (1, self.number(3)),
            b'x' => {
                if let Some(b"st" | b"nd" | b"rd" | b"th") = self.b.get(self.at..self.at + 2).map(|s| s.to_ascii_lowercase()).as_deref() {
                    self.at += 2;
                }
            }
            b'/' => return self.peek() == b'/',
            b'w' | b'W' => {
                (self.y, self.d) = (self.number(4), self.number(2));
                let day = if step == b'w' { self.number(1) } else { 1 };
                self.iso_week(self.d, day);
            }
            b'h' => self.h = self.number(2),
            b'i' => self.i = self.number(2),
            b's' => self.s = self.number(2),
            b'I' if sep => self.i = self.number(2),
            b'S' if sep => self.s = self.number(2),
            b'F' if sep => self.us = self.fraction(),
            b'f' if self.peek() == b'.' => self.us = self.fraction(),
            b':' if self.peek() == b':' => {
                self.s = self.number(2);
                return self.step(b'f');
            }
            b' ' => self.spaces(),
            b'p' => self.h += self.half(),
            b'z' if self.peek() == 0 => {}
            b'z' | b'Z' => {
                if !self.zone() {
                    self.error("passing a time zone identifier as part of the string is not allowed");
                }
            }
            _ => return self.moving(step),
        }
        true
    }
    /// The steps that move the date.
    fn moving(&mut self, step: u8) -> bool {
        match step {
            b'<' => self.rel.d = -1,
            b'>' => self.rel.d = 1,
            b'N' => self.h = 12,
            b'a' => self.ago(),
            b'@' | b'&' => {
                let n = self.signed(24);
                self.rel.s = self.rel.s.wrapping_add(n);
                if step == b'&' {
                    let us = self.fraction();
                    self.rel.us = if self.b.get(self.from + 1) == Some(&b'-') { -us } else { us };
                }
                (self.y, self.m, self.d) = (1970, 1, 1);
                self.shift = Shift::By(0);
            }
            b'|' => {
                self.rel.last_day = matches!(self.peek(), b'l' | b'L');
                self.rel.first_day = !self.rel.last_day;
            }
            b'b' => {
                let back = self.peek() == b'b';
                self.h = self.number(2) - !back as i64;
                self.i = if back { 15 } else { 45 };
                if self.peek() != 0 {
                    self.h += self.half();
                }
            }
            b'k' => {
                let word = self.letters();
                // weekdays are all the same here
                self.rel.weekday = Some(weekday(&word).unwrap_or(1));
                self.rel.behavior = self.rel.behavior.max(1);
            }
            b'l' => {
                match self.times {
                    0 => (self.h, self.i, self.s) = (self.number(2), self.number(2), 0),
                    1 => self.y = self.number(4),
                    _ => {
                        self.error("Double time specification");
                        return false;
                    }
                }
                self.times += 1;
            }
            b'q' => {
                let (n, behavior) = nth(&self.letters());
                self.spaces();
                self.rel.special = if n > 0 { Special::Nth } else { Special::LastOf };
                self.add_units(n, if n > 0 { 1 } else { behavior }, false);
            }
            b'r' | b'R' => {
                let (n, behavior) = nth(&self.letters());
                self.spaces();
                self.add_units(n, behavior, false);
                if step == b'R' {
                    self.rel.behavior = 2;
                    self.rel.weekday.get_or_insert(1);
                }
            }
            b'+' => {
                let n = self.signed(24);
                self.spaces();
                self.add_units(n, 1, true);
            }
            _ => {}
        }
        true
    }

    // ---- the date ----

    fn finish(mut self, z: &Zone) -> Res<i64> {
        if !self.errors.is_empty() || !self.warnings.is_empty() {
            return self.refuse();
        }
        if [self.y, self.m, self.d].contains(&UNSET) {
            return err(CONVERSION_FAILURE, format!("an incomplete date/time string has been found, with elements missing: \"{}\"", String::from_utf8_lossy(self.all)));
        }
        const BOTH: &str = "together with a timezone argument";
        let shift = match &self.shift {
            Shift::None => None,
            Shift::By(_) if !matches!(z, Zone::Utc) => return err(CONVERSION_FAILURE, format!("you cannot pass in a date/time string with GMT offset {BOTH}")),
            Shift::Name(_, n) if !matches!(z, Zone::Utc) => return err(CONVERSION_FAILURE, format!("you cannot pass in a date/time string with time zone information ('{n}') {BOTH}")),
            Shift::By(s) | Shift::Name(s, _) => Some(*s),
        };
        if self.h == UNSET {
            self.no_time();
        }
        let local = self.moved();
        let utc = local.and_then(|s| if let Some(by) = shift { s.checked_sub(by) } else { Some(z.to_utc_late(s)) });
        // counted in millionths, then cut off towards 1970
        let Some(us) = utc.and_then(|s| s.checked_mul(1_000_000)) else {
            return err(DURATION_OVERFLOW, "Overflow casting from a lower-precision duration to a higher-precision duration");
        };
        match us.checked_add(self.us) {
            Some(us) => Ok(us / 1000),
            None => err(DURATION_OVERFLOW, format!("Overflow while adding {}\u{3bc}s to {}\u{3bc}s", self.us, us.wrapping_add(self.us))),
        }
    }
    #[cold]
    fn refuse(&self) -> Res<i64> {
        use std::fmt::Write;
        let mut o = format!("Error parsing date string '{}'", String::from_utf8_lossy(self.all));
        for (at, what) in self.errors.iter().chain(&self.warnings) {
            let c = self.b.get(*at).copied().unwrap_or(0);
            let _ = write!(o, "; {at}: {what} '{}'", if c < 128 { c as char } else { char::REPLACEMENT_CHARACTER });
            work::room(o.len())?;
        }
        err(CONVERSION_FAILURE, o)
    }
    /// Puts every field in its range by moving the next larger one.
    fn settle(&mut self) -> Option<()> {
        let limit = |n: &mut i64, size: i64, to: &mut i64| {
            *to = to.checked_add(n.div_euclid(size))?;
            *n = n.rem_euclid(size);
            Some(())
        };
        limit(&mut self.us, 1_000_000, &mut self.s)?;
        limit(&mut self.s, 60, &mut self.i)?;
        limit(&mut self.i, 60, &mut self.h)?;
        limit(&mut self.h, 24, &mut self.d)?;
        const FAR: i64 = 1 << 40;
        if self.y.abs().max(self.m.abs()).max(self.d.abs()) > FAR || self.y.abs() > 1 << 31 {
            return None;
        }
        // many months make years too, and the calendar counts no further than a few billion of them
        if (self.y + (self.m - 1).div_euclid(12)).abs() > 1 << 31 {
            return None;
        }
        (self.y, self.m, self.d) = civil(days(self.y, self.m, 1) + self.d - 1);
        Some(())
    }
    /// The same before everything is read. What is not known yet then moves the date by a lot, just as in timelib.
    fn settle_early(&mut self) {
        let (us, time) = (self.us, (self.h, self.i, self.s));
        if us == UNSET {
            self.us = 0;
        }
        if time.2 == UNSET {
            (self.h, self.i, self.s) = (0, 0, 0);
        }
        self.settle();
        if us == UNSET {
            self.us = us;
        }
        if time.2 == UNSET {
            (self.h, self.i, self.s) = time;
        }
    }
    fn weekday(&self) -> i64 {
        (days(self.y, self.m, self.d) + 4).rem_euclid(7)
    }
    /// The date in local seconds after everything there is to add.
    fn moved(&mut self) -> Option<i64> {
        if self.y.abs() > 1 << 31 {
            return None;
        }
        if self.rel.special == Special::Nth || self.rel.special == Special::LastOf {
            self.m += std::mem::take(&mut self.rel.m) + (self.rel.special == Special::LastOf) as i64;
            self.d = 1;
        }
        self.month_end();
        self.settle()?;
        if let Some(day) = self.rel.weekday {
            self.to_weekday(day);
        }
        self.settle()?;
        let r = &self.rel;
        for (n, by) in [(&mut self.us, r.us), (&mut self.s, r.s), (&mut self.i, r.i), (&mut self.h, r.h), (&mut self.d, r.d), (&mut self.m, r.m), (&mut self.y, r.y)] {
            *n = n.checked_add(by)?;
        }
        self.month_end();
        self.settle()?;
        if let Special::Weekdays(n) = self.rel.special {
            self.add_weekdays(n);
            self.settle()?;
        }
        days(self.y, self.m, self.d).checked_mul(86_400)?.checked_add(self.h * 3600 + self.i * 60 + self.s)
    }
    fn month_end(&mut self) {
        if self.rel.first_day {
            self.d = 1;
        } else if self.rel.last_day {
            (self.m, self.d) = (self.m + 1, 0);
        }
    }
    fn to_weekday(&mut self, day: i64) {
        let now = self.weekday();
        if self.rel.behavior == 2 {
            // of this week, which ends on Sunday
            let day = match day {
                0 if now != 0 => 7,
                d if now == 0 && d != 0 => d - 7,
                d => d,
            };
            self.d += day - now;
            return;
        }
        let mut more = day - now;
        if self.rel.d < 0 && more < 0 || self.rel.d >= 0 && more <= -self.rel.behavior {
            more += 7;
        }
        self.d += if day >= 0 { more } else { -(7 - (day.abs() - now)) };
    }
    /// Weekends don't count, and are not where it ends.
    fn add_weekdays(&mut self, n: i64) {
        let (now, rest) = (self.weekday(), n % 5);
        self.d += n / 5 * 7
            + rest
            + match (n > 0, rest) {
                (true, 0) => [-2, 0, 0, 0, 0, 0, -1][now as usize],
                (true, _) if now == 6 => 1,
                (true, r) if now + r > 5 => 2,
                (false, 0) => [1, 0, 0, 0, 0, 0, 2][now as usize],
                (false, _) if now == 0 => -1,
                (false, r) if now + r < 1 => -2,
                _ => 0,
            };
    }
}

/// Reads one part of the text after the other.
fn free(r: &mut Reader) -> Res<()> {
    if r.b.is_empty() {
        r.error("Empty string");
        return Ok(());
    }
    while r.from <= r.b.len() {
        let (steps, end) = date_grammar::next(r.b, r.from);
        work::check()?;
        (r.at, r.to) = (r.from, end.min(r.b.len()));
        for s in steps.bytes() {
            if !r.step(s) {
                break;
            }
        }
        r.from = end;
    }
    let at = r.from;
    if r.times > 0 && !valid_time(r) {
        r.warnings.push((at, "The parsed time was invalid"));
    }
    if r.has_date && !valid_date(r) {
        r.warnings.push((at, "The parsed date was invalid"));
    }
    Ok(())
}
fn valid_time(r: &Reader) -> bool {
    (0..24).contains(&r.h) && (0..60).contains(&r.i) && (0..60).contains(&r.s)
}
fn valid_date(r: &Reader) -> bool {
    (1..=12).contains(&r.m) && r.d >= 1 && r.d <= month_days(r.y.clamp(-(1 << 31), 1 << 31), r.m)
}

// ---- by format ----

/// ISO year, week and weekday, for formats.
type Iso = [Option<i64>; 3];
fn by_format(r: &mut Reader, f: &Format) {
    let mut iso: Iso = [None; 3];
    let mut full = true;
    'parts: for p in &f.parts {
        r.from = r.at;
        match p {
            Part::Text(t) => {
                for c in t {
                    // the format ends there, as it does for MongoDB's date library
                    if *c == 0 {
                        break 'parts;
                    }
                    if r.peek() == 0 {
                        full = false;
                        break 'parts;
                    }
                    r.from = r.at;
                    if r.peek() != *c {
                        r.error("Format literal not found");
                    }
                    r.at += 1;
                }
            }
            Part::Field(_) if r.peek() == 0 => {
                full = false;
                break;
            }
            Part::Field(c) => {
                if let Err(what) = field(r, *c, &mut iso) {
                    r.error(what);
                }
            }
        }
    }
    r.from = r.at;
    if r.peek() != 0 {
        r.error("Trailing data");
    }
    if !full {
        r.error("Not enough data available to satisfy format");
    }
    settle_iso(r, iso);
    if [r.h, r.i, r.s, r.us].iter().any(|x| *x != UNSET) {
        for x in [&mut r.h, &mut r.i, &mut r.s, &mut r.us] {
            *x = if *x == UNSET { 0 } else { *x };
        }
        if !valid_time(r) {
            r.warnings.push((r.at, "The parsed time was invalid"));
        }
    }
    if ![r.y, r.m, r.d].contains(&UNSET) && !valid_date(r) {
        r.warnings.push((r.at, "The parsed date was invalid"));
    }
}
fn settle_iso(r: &mut Reader, iso: Iso) {
    const MIX: &str = "Mixing of ISO dates with natural dates is not allowed";
    if r.y != UNSET && iso != [None; 3] {
        r.error(MIX);
    }
    if let Some(y) = iso[0] {
        if [r.y, r.m, r.d].iter().any(|x| *x != UNSET) {
            r.error(MIX);
        }
        (r.y, r.m, r.d) = civil(crate::types::date::iso_year(y) + (iso[1].unwrap_or(1) - 1) * 7 + iso[2].unwrap_or(1) - 1);
    } else if iso != [None; 3] {
        r.warnings.push((r.at, "The parsed date was invalid"));
    }
}
/// Reads what a letter of a format stands for.
fn field(r: &mut Reader, c: u8, iso: &mut Iso) -> Result<(), &'static str> {
    if b"YmdjHMSL".contains(&c) && !r.peek().is_ascii_digit() {
        r.error("Unexpected data found.");
    }
    match c {
        b'Y' => r.y = UNSET,
        b'm' => r.m = UNSET,
        b'd' => r.d = UNSET,
        b'H' => r.h = UNSET,
        b'G' => iso[0] = None,
        b'V' => iso[1] = None,
        b'u' => iso[2] = None,
        _ => {}
    }
    let mut num = |max, what| r.digits(max).ok_or(what);
    match c {
        b'Y' => r.y = num(4, "A four digit year could not be found")?.0,
        b'm' => r.m = num(2, "A two digit month could not be found")?.0,
        b'd' => r.d = num(2, "A two digit day could not be found")?.0,
        b'H' => r.h = num(2, "A two digit hour could not be found")?.0,
        b'M' => r.i = num(2, "A two digit minute could not be found").and_then(|n| if n.1 == 2 { Ok(n.0) } else { Err("A two digit minute could not be found") })?,
        b'S' => r.s = num(2, "A two digit second could not be found").and_then(|n| if n.1 == 2 { Ok(n.0) } else { Err("A two digit second could not be found") })?,
        b'L' => {
            let from = r.at;
            let (n, _) = r.digits(3).ok_or("A three digit millisecond could not be found")?;
            r.us = (n as f64 * 10f64.powi(3 - (r.at - from) as i32) * 1000.0) as i64;
        }
        b'j' => {
            let year = r.y;
            if year == UNSET {
                r.error("A 'day of year' can only come after a year has been found");
            }
            let (n, _) = r.digits(3).ok_or("A three digit day-of-year could not be found")?;
            if year != UNSET {
                (r.m, r.d) = (1, n + 1);
                r.settle_early();
            }
        }
        b'b' | b'B' => r.m = month(&r.letters()).ok_or("A textual month could not be found")?,
        b'G' => iso[0] = Some(num(4, "A four digit ISO year could not be found")?.0),
        b'V' => {
            iso[1] = Some(num(2, "A two digit ISO week could not be found")?.0);
            if !iso[1].is_some_and(|w| (1..=53).contains(&w)) {
                return Err("ISO Week must be between 1 and 53");
            }
        }
        b'u' => {
            iso[2] = Some(num(1, "A single digit day of week could not be found")?.0);
            if !iso[2].is_some_and(|d| (1..=7).contains(&d)) {
                return Err("Day of week must be between 1 and 7");
            }
        }
        b'z' => {
            if !r.zone() {
                return Err("passing a time zone identifier as part of the string is not allowed");
            }
        }
        _ => {
            let sign = match r.peek() {
                b'+' => 60,
                b'-' => -60,
                _ => return Err("Invalid timezone offset in minutes"),
            };
            r.at += 1;
            let rest = String::from_utf8_lossy(&r.b[r.at..]);
            r.at += rest.bytes().take_while(u8::is_ascii_digit).count();
            // the number may stand further on, with a sign of its own
            let rest = rest.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
            let digits = rest.strip_prefix(['+', '-']).unwrap_or(rest);
            let n: i64 = digits[..digits.bytes().take_while(u8::is_ascii_digit).count()].parse().unwrap_or(0);
            r.shift = Shift::By(i64::wrapping_mul(sign, if rest.starts_with('-') { -n } else { n }) as i32 as i64);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Offsets that no date can take are refused like any other overflow, also where arithmetic is checked.
    #[test]
    fn a_month_offset_beyond_all_dates_overflows() {
        for s in ["2024-01-01 -999999999999 month", "2024-01-01 +999999999999 month", "2024-01-01 -99999999999 month"] {
            let e = read(s.as_bytes(), None, &Zone::Utc).unwrap_err();
            assert_eq!(e.code, 159, "{s}: {}", e.msg);
        }
        assert!(read(b"2024-01-01 -24 month", None, &Zone::Utc).is_ok());
    }
    #[test]
    fn a_huge_minute_offset_wraps_as_in_a_release_build() {
        let f = Format::parse("%Y-%m-%d %Z", b"YmdZ").unwrap();
        for s in ["2024-01-01 +9223372036854775807", "2024-01-01 -9223372036854775807"] {
            // what the release build does: the product wraps, and 32 bits of it are kept
            let _ = read(s.as_bytes(), Some(&f), &Zone::Utc);
        }
        assert_eq!(read(b"2024-01-01 +60", Some(&f), &Zone::Utc).unwrap(), read(b"2024-01-01 +01:00", None, &Zone::Utc).unwrap());
    }
}
