//! The messages of SFTP, version 3 (draft-ietf-secsh-filexfer-02): what every program speaks, and OpenSSH's own server alone.
use crate::base::err::*;
use crate::doors::files::{locks, room};
use std::io;

pub const INIT: u8 = 1;
pub const VERSION: u8 = 2;
pub const OPEN: u8 = 3;
pub const CLOSE: u8 = 4;
pub const READ: u8 = 5;
pub const WRITE: u8 = 6;
pub const LSTAT: u8 = 7;
pub const FSTAT: u8 = 8;
pub const SETSTAT: u8 = 9;
pub const FSETSTAT: u8 = 10;
pub const OPENDIR: u8 = 11;
pub const READDIR: u8 = 12;
pub const REMOVE: u8 = 13;
pub const MKDIR: u8 = 14;
pub const RMDIR: u8 = 15;
pub const REALPATH: u8 = 16;
pub const STAT: u8 = 17;
pub const RENAME: u8 = 18;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;
pub const EXTENDED: u8 = 200;
const EXTENDED_REPLY: u8 = 201;

/// The largest message, and the most bytes of a file in one of them, as OpenSSH has them.
pub const MOST: usize = 256 << 10;
pub const MOST_DATA: usize = MOST - 1024;

/// What a file is opened for. (1, reading, says nothing that the others don't.)
pub const FOR_WRITE: u32 = 2;
pub const APPEND: u32 = 4;
pub const CREATE: u32 = 8;
pub const TRUNCATE: u32 = 16;
pub const NEW: u32 = 32;

/// How it went: the code of a status.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Code {
    Ok = 0,
    End = 1,
    NoSuchFile = 2,
    Denied = 3,
    Failure = 4,
    BadMessage = 5,
    Unsupported = 8,
}
/// Why something was not done.
#[derive(Clone, PartialEq, Debug)]
pub struct No(pub Code, pub String);
pub type Did<T> = Result<T, No>;

pub fn no<T>(code: Code, why: impl Into<String>) -> Did<T> {
    Err(No(code, why.into()))
}
pub fn failure<T>(why: impl Into<String>) -> Did<T> {
    no(Code::Failure, why)
}
/// Programs show their own words for this one: "Permission denied".
pub fn denied<T>() -> Did<T> {
    no(Code::Denied, "Permission denied")
}
pub fn missing<T>() -> Did<T> {
    no(Code::NoSuchFile, "No such file")
}
impl From<Err> for No {
    fn from(e: Err) -> No {
        match e.code {
            14031 => No(Code::Failure, "The server's disk is full.".into()),
            UNAUTHORIZED | locks::LOCKED => No(Code::Denied, e.msg),
            NS_NOT_FOUND => No(Code::NoSuchFile, "There is no such bucket.".into()),
            room::FULL | WRITE_CONFLICT | NOT_PRIMARY | NOT_READY | SHUTDOWN_IN_PROGRESS | STEPPED_DOWN | WRITE_CONCERN_TIMEOUT => No(Code::Failure, e.msg),
            // (what it is can name folders of this machine)
            _ => {
                super::broken(&e.msg);
                No(Code::Failure, "The server could not do this. Its log says why.".into())
            }
        }
    }
}
impl From<io::Error> for No {
    fn from(e: io::Error) -> No {
        Err::from(e).into()
    }
}

/// Reads the fields of a message. One that is cut short gives BadMessage.
pub struct Fields<'a>(pub &'a [u8]);
impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Did<&'a [u8]> {
        let Some((a, b)) = self.0.split_at_checked(n) else { return no(Code::BadMessage, "This message is cut short.") };
        self.0 = b;
        Ok(a)
    }
    pub fn u8(&mut self) -> Did<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u32(&mut self) -> Did<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> Did<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn bytes(&mut self) -> Did<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    /// A name. Those of files here are UTF-8, so nothing has another one.
    pub fn text(&mut self) -> Did<&'a str> {
        std::str::from_utf8(self.bytes()?).or_else(|_| no(Code::NoSuchFile, "A name has to be UTF-8."))
    }
    pub fn attrs(&mut self) -> Did<Attrs> {
        let flags = self.u32()?;
        let mut a = Attrs::default();
        if flags & SIZE != 0 {
            a.size = Some(self.u64()?);
        }
        if flags & OWNER != 0 {
            self.take(8)?;
        }
        if flags & MODE != 0 {
            a.mode = Some(self.u32()?);
        }
        if flags & TIMES != 0 {
            self.u32()?;
            a.time = Some(self.u32()?);
        }
        if flags & MORE != 0 {
            for _ in 0..self.u32()? {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(a)
    }
}

const SIZE: u32 = 1;
const OWNER: u32 = 2;
const MODE: u32 = 4;
const TIMES: u32 = 8;
const MORE: u32 = 1 << 31;
const FOLDER: u32 = 0o040755;
const FILE: u32 = 0o100644;

/// What is said of a file or a folder.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Attrs {
    pub size: Option<u64>,
    pub mode: Option<u32>,
    /// When it was changed, in seconds.
    pub time: Option<u32>,
}
impl Attrs {
    pub fn folder(ms: i64) -> Attrs {
        Attrs { size: Some(0), mode: Some(FOLDER), time: Some(seconds(ms)) }
    }
    pub fn file(size: u64, time: u32) -> Attrs {
        Attrs { size: Some(size), mode: Some(FILE), time: Some(time) }
    }
    pub fn is_folder(&self) -> bool {
        self.mode == Some(FOLDER)
    }
    fn put(&self, o: &mut Vec<u8>) {
        let flag = |there: bool, f: u32| if there { f } else { 0 };
        o.extend((flag(self.size.is_some(), SIZE) | flag(self.mode.is_some(), MODE) | flag(self.time.is_some(), TIMES)).to_be_bytes());
        self.size.iter().for_each(|n| o.extend(n.to_be_bytes()));
        self.mode.iter().for_each(|n| o.extend(n.to_be_bytes()));
        self.time.iter().for_each(|t| [t, t].iter().for_each(|t| o.extend(t.to_be_bytes())));
    }
}
pub fn seconds(ms: i64) -> u32 {
    (ms / 1000).clamp(0, u32::MAX as i64) as u32
}

fn text(o: &mut Vec<u8>, s: &[u8]) {
    o.extend((s.len() as u32).to_be_bytes());
    o.extend(s);
}
/// Adds a message to `o`. Its length stands in front.
fn message(o: &mut Vec<u8>, kind: u8, f: impl FnOnce(&mut Vec<u8>)) {
    let at = o.len();
    o.extend([0, 0, 0, 0, kind]);
    f(o);
    let n = (o.len() - at - 4) as u32;
    o[at..at + 4].copy_from_slice(&n.to_be_bytes());
}
pub fn version(o: &mut Vec<u8>, more: &[(&str, &str)]) {
    message(o, VERSION, |o| {
        o.extend(3u32.to_be_bytes());
        more.iter().for_each(|(k, v)| [k, v].iter().for_each(|s| text(o, s.as_bytes())));
    });
}
/// What a request is answered with.
pub enum Reply {
    Done,
    Handle(u32),
    Data(Vec<u8>),
    /// Names in a folder, each with its line as `ls -l` has it.
    Names(Vec<(String, Attrs)>),
    /// The path itself, for REALPATH.
    Path(String),
    Attrs(Attrs),
    Numbers([u64; 4]),
}
pub fn reply(o: &mut Vec<u8>, id: u32, r: &Did<Reply>) {
    let id = id.to_be_bytes();
    let status = |o: &mut Vec<u8>, code: Code, why: &str| {
        message(o, STATUS, |o| {
            o.extend(id);
            o.extend((code as u32).to_be_bytes());
            text(o, why.as_bytes());
            text(o, b"en");
        });
    };
    match r {
        Err(No(code, why)) => status(o, *code, why),
        Ok(Reply::Done) => status(o, Code::Ok, "Done"),
        Ok(Reply::Handle(h)) => message(o, HANDLE, |o| {
            o.extend(id);
            text(o, &h.to_be_bytes());
        }),
        Ok(Reply::Data(d)) => message(o, DATA, |o| {
            o.extend(id);
            text(o, d);
        }),
        Ok(Reply::Names(all)) => message(o, NAME, |o| {
            o.extend(id);
            o.extend((all.len() as u32).to_be_bytes());
            for (name, a) in all {
                text(o, name.as_bytes());
                text(o, line(name, a).as_bytes());
                a.put(o);
            }
        }),
        Ok(Reply::Path(p)) => message(o, NAME, |o| {
            o.extend(id);
            o.extend(1u32.to_be_bytes());
            text(o, p.as_bytes());
            text(o, p.as_bytes());
            Attrs::default().put(o);
        }),
        Ok(Reply::Attrs(a)) => message(o, ATTRS, |o| {
            o.extend(id);
            a.put(o);
        }),
        Ok(Reply::Numbers(all)) => message(o, EXTENDED_REPLY, |o| {
            o.extend(id);
            all.iter().for_each(|n| o.extend(n.to_be_bytes()));
        }),
    }
}
/// The line that `ls -l` shows. A name may have anything in it, also what moves the cursor of a terminal.
fn line(name: &str, a: &Attrs) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mode = if a.is_folder() { "drwxr-xr-x" } else { "-rw-r--r--" };
    let (y, m, d) = date(a.time.unwrap_or(0) / 86400);
    let name = name.replace(char::is_control, "?");
    format!("{mode}    1 kalkidb  kalkidb  {:>12} {} {d:>2}  {y} {name}", a.size.unwrap_or(0), MONTHS[m as usize - 1])
}
/// Year, month and day, from the days since 1970 (Howard Hinnant's algorithm).
fn date(days: u32) -> (u32, u32, u32) {
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as u32, m, doy - (153 * mp + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn messages_come_back() {
        let mut o = vec![];
        let a = Attrs::file(5 << 32, 7);
        reply(&mut o, 9, &Ok(Reply::Attrs(a)));
        assert_eq!(o.len() - 4, u32::from_be_bytes(o[..4].try_into().unwrap()) as usize);
        let mut f = Fields(&o[4..]);
        assert_eq!((f.u8(), f.u32(), f.attrs()), (Ok(ATTRS), Ok(9), Ok(a)));
        assert!(f.0.is_empty() && f.u8().is_err());
    }
    #[test]
    fn broken_fields_are_no_panic() {
        // a length that is longer than all there is, a count without end, and text that is none
        assert!(Fields(&[255, 255, 255, 255, 1]).bytes().is_err());
        assert!(Fields(&[128, 0, 0, 0, 255, 255, 255, 255]).attrs().is_err());
        assert_eq!(Fields(&[0, 0, 0, 1, 255]).text().unwrap_err().0, Code::NoSuchFile);
    }
    #[test]
    fn lines_have_dates() {
        assert_eq!([date(0), date(59), date(11_016), date(20_818)], [(1970, 1, 1), (1970, 3, 1), (2000, 2, 29), (2026, 12, 31)]);
        assert!(line("a\x1b[2J", &Attrs::folder(0)).ends_with("Jan  1  1970 a?[2J"));
    }
}
