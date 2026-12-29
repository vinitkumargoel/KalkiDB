//! Dates as text in a given format.
use crate::base::clock::civil;
use crate::types::date::Local;
use crate::base::err::*;
use crate::types::zone::Zone;

/// A format that was read, so that it need not be for each date.
pub struct Format {
    pub parts: Vec<Part>,
}
#[derive(PartialEq, Debug)]
pub enum Part {
    Text(Box<[u8]>),
    /// What a letter after a % stands for.
    Field(u8),
}
/// The letters there are for writing dates, and for reading them.
pub const WRITE: &[u8] = b"YmdHMSLjwuUVGBbzZ";
pub const READ: &[u8] = b"YmdHMSLjuVGBbzZ";
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

impl Format {
    pub fn parse(s: &str, letters: &[u8]) -> Res<Format> {
        let mut parts = vec![];
        let mut text = vec![];
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '%' {
                text.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                continue;
            }
            match it.next() {
                None => return err(18535, "Unmatched '%' at end of format string"),
                Some('%') => text.push(b'%'),
                Some(c) if c.is_ascii() && letters.contains(&(c as u8)) => {
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text).into()));
                    }
                    parts.push(Part::Field(c as u8));
                }
                Some(c) => return err(18536, format!("Invalid format character '%{c}' in format string")),
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text.into()));
        }
        Ok(Format { parts })
    }
    /// The format when none is given; only times in UTC end in Z.
    pub fn usual(z: &Zone) -> &'static Format {
        static FORMATS: std::sync::LazyLock<[Format; 2]> = std::sync::LazyLock::new(|| {
            ["%Y-%m-%dT%H:%M:%S.%LZ", "%Y-%m-%dT%H:%M:%S.%L"].map(|f| Format::parse(f, WRITE).expect("a correct format"))
        });
        &FORMATS[!matches!(z, Zone::Utc) as usize]
    }
    pub fn write(&self, t: &Local, o: &mut Vec<u8>) -> Res<()> {
        let (y, m, d) = civil(t.day);
        for p in &self.parts {
            let c = match p {
                Part::Field(c) => c,
                Part::Text(s) => {
                    o.extend_from_slice(s);
                    continue;
                }
            };
            match c {
                b'Y' => year(y, o)?,
                b'm' => two(m, o),
                b'd' => two(d, o),
                b'H' => two(t.hour(), o),
                b'M' => two(t.minute(), o),
                b'S' => two(t.second(), o),
                b'L' => three(t.ms as i64, o),
                b'j' => three(t.year_day(), o),
                b'w' => o.push(b'1' + t.weekday() as u8),
                b'u' => o.push(b'0' + t.iso_weekday() as u8),
                b'U' => two(t.week(), o),
                b'V' => two(t.iso_week().1, o),
                b'G' => year(t.iso_week().0, o)?,
                b'B' => o.extend_from_slice(MONTHS[m as usize - 1].as_bytes()),
                b'b' => o.extend_from_slice(&MONTHS[m as usize - 1].as_bytes()[..3]),
                b'z' => {
                    let min = t.offset.abs() / 60;
                    o.push(if t.offset < 0 { b'-' } else { b'+' });
                    two(min / 60, o);
                    two(min % 60, o);
                }
                _ => o.extend_from_slice((t.offset / 60).to_string().as_bytes()),
            }
        }
        Ok(())
    }
}
fn two(n: i64, o: &mut Vec<u8>) {
    if n > 99 {
        return o.extend_from_slice(n.to_string().as_bytes());
    }
    let n = n as u8;
    o.extend_from_slice(&[b'0' + n / 10, b'0' + n % 10]);
}
fn three(n: i64, o: &mut Vec<u8>) {
    let n = n as u16;
    o.extend_from_slice(&[b'0' + (n / 100) as u8, b'0' + (n / 10 % 10) as u8, b'0' + (n % 10) as u8]);
}
fn year(y: i64, o: &mut Vec<u8>) -> Res<()> {
    if !(0..=9999).contains(&y) {
        return err(18537, format!("Could not convert date to string: date component was outside the supported range of 0-9999: {y}"));
    }
    two(y / 100, o);
    two(y % 100, o);
    Ok(())
}
/// 2024-01-31T13:45:30.123Z
pub fn put_iso(ms: i64, o: &mut Vec<u8>) -> Res<()> {
    let t = Local::new(ms, &Zone::Utc);
    let (y, m, d) = civil(t.day);
    year(y, o)?;
    let mut b = *b"-00-00T00:00:00.000Z";
    for (at, n) in [(1, m), (4, d), (7, t.hour()), (10, t.minute()), (13, t.second()), (17, t.ms as i64 % 100)] {
        b[at] += (n / 10) as u8;
        b[at + 1] += (n % 10) as u8;
    }
    b[16] += (t.ms / 100) as u8;
    o.extend_from_slice(&b);
    Ok(())
}
/// The same as text, with something else for the Z. A date with no such text gives none.
pub fn iso(ms: i64, end: &str) -> Option<String> {
    let mut o = Vec::with_capacity(32);
    put_iso(ms, &mut o).ok()?;
    o.pop();
    o.extend_from_slice(end.as_bytes());
    String::from_utf8(o).ok()
}
