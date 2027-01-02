//! Several files, or a folder, as one zip. It is made while it is sent, and nothing of it is kept: files are stored in it as they are, since
//! images and films hardly shrink. Its length is known before the first byte goes, so a browser shows how far it is, and one that breaks
//! off is never taken for a whole one.
use super::content::{BOXED, refused};
use super::who::May;
use crate::base::clock::civil;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::commands::cmd::Server;
use crate::doors::files::{Files, Wanted};
use crate::doors::s3::allow::Act;
use crate::doors::s3::{self, crc32};
use crate::doors::shares::{Share, Shares};
use crate::doors::web_server::{Answer, Visit, lock, refuse};
use crate::types::bson::random_bytes;
use crate::types::date::DAY;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// So many files a zip can have: their names are in memory until it is sent.
const MOST: usize = 50_000;
/// Zips that a browser was told of and has not taken yet: how many of one user, how many files all of them can have together, and how long
/// they can wait.
const WAITING: usize = 4;
const WAITING_FILES: usize = 8 * MOST;
const WAITS: Duration = Duration::from_secs(120);
/// The memory for all those names.
static HELD: Shares = Shares::new(32, 16 << 20, 256 << 20, 8 << 20);
/// What doesn't fit into 32 bits, or 16, stands in a longer field elsewhere.
const FULL: u64 = 0xffff_ffff;
const FULL_COUNT: usize = 0xffff;

struct Entry {
    key: String,
    /// In the zip.
    name: String,
    size: u64,
    at: i64,
}
struct Plan {
    /// The name of the user who has asked for it.
    by: String,
    bucket: String,
    /// Of the zip, without its ending.
    name: String,
    files: Vec<Entry>,
    len: u64,
    _share: Share,
}
static PLANS: Mutex<Vec<(String, Instant, Arc<Plan>)>> = Mutex::new(vec![]);

// ---- what goes into it ----

/// The names in a zip become names on somebody's disk, so none may lead out of the folder it is unpacked in, or name two files.
#[derive(Default)]
struct Names(HashSet<String>);
impl Names {
    fn of(&mut self, key: &str) -> String {
        let clean = |part: &str| match part {
            "." => "_".to_string(),
            ".." => "__".to_string(),
            p => p.chars().map(|c| if c.is_control() || matches!(c, '\\' | ':') { '_' } else { c }).collect(),
        };
        let folder = key.ends_with('/');
        let mut name = String::new();
        for part in key.split('/').filter(|p| !p.is_empty()) {
            if !name.is_empty() {
                // (here a file and a folder can have the same name, but not on a disk. The file comes first)
                name.push_str(if self.0.contains(&name) { " (folder)/" } else { "/" });
            }
            name.push_str(&clean(part));
        }
        if name.is_empty() {
            name.push('_');
        }
        if folder {
            // (a folder can be named by its files too)
            return name + "/";
        }
        let mut one = name.clone();
        let (stem, end) = name.rsplit_once('.').filter(|(s, e)| !s.is_empty() && !s.ends_with('/') && !e.contains('/')).map_or((&name[..], String::new()), |(s, e)| (s, format!(".{e}")));
        let mut n = 2;
        while !self.0.insert(one.clone()) {
            one = format!("{stem} ({n}){end}");
            n += 1;
        }
        one
    }
}
/// Gets a zip ready of these files and folders, all without `base` in their names, and says by which word it can be fetched.
pub(super) fn prepare(files: &mut Files, may: &May, by: &str, bucket: &str, base: &str, keys: &[&str], folders: &[&str]) -> Res<(String, usize, u64)> {
    // (those that nobody has taken in time give their room back first, and then the older ones of this user)
    lock(&PLANS).retain(|p| p.1.elapsed() < WAITS);
    let (mut all, mut names, mut share, mut held) = (vec![], Names::default(), HELD.of(by), 0);
    let mut add = |key: &str, size: u64, at: i64| {
        may.need(Act::GetObject, bucket, key)?;
        if all.len() == MOST {
            return bad(format!("A zip can have {MOST} files. Take fewer at a time, or fetch them with a program: aws s3 sync."));
        }
        let name = names.of(key.strip_prefix(base).unwrap_or(key));
        // (what is in a file with the name of a folder has no place in a zip)
        let size = if name.ends_with('/') { 0 } else { size };
        // (the name is there once more in `names`, until the plan is ready)
        held += size_of::<Entry>() + key.len() + 2 * (name.len() + size_of::<String>());
        while !share.set(held.next_multiple_of(64 << 10)) {
            if !drop_oldest(by) {
                return err(EXCEEDED_MEMORY_LIMIT, "The server has too little memory left now for a zip of so many files. Take fewer at a time, or try again in a few minutes.");
            }
        }
        all.push(Entry { key: key.into(), name, size, at });
        Ok(())
    };
    for k in keys {
        if let Some(c) = files.card(bucket, k)? {
            add(k, c.size, c.at)?;
        }
    }
    for prefix in folders {
        may.need_list(Act::ListBucket, bucket, prefix)?;
        let mut after = String::new();
        loop {
            let l = files.list(bucket, &Wanted { prefix, delimiter: "", after: &after, most: 1000 })?;
            l.files.iter().try_for_each(|c| add(&c.key, c.size, c.at))?;
            let Some(n) = l.next else { break };
            after = n;
        }
    }
    if all.is_empty() {
        return bad("There are no files in this.");
    }
    let name = match (folders, base.trim_end_matches('/').rsplit('/').next()) {
        ([one], _) if keys.is_empty() => one.trim_end_matches('/').rsplit('/').next().unwrap_or(bucket),
        (_, Some(b)) if !b.is_empty() => b,
        _ => bucket,
    };
    let len = length(&all);
    let plan = Plan { by: by.into(), bucket: bucket.into(), name: name.into(), files: all, len, _share: share };
    let (id, n) = (hex(&random_bytes::<16>()), plan.files.len());
    let mut plans = lock(&PLANS);
    plans.retain(|p| p.1.elapsed() < WAITS);
    plans.push((id.clone(), Instant::now(), Arc::new(plan)));
    make_room(&mut plans);
    Ok((id, n, len))
}
/// Whose zips they are: two databases may have users of the same name.
pub(super) fn owner(sess: &crate::commands::cmd::Session) -> String {
    sess.users.first().map_or(String::new(), |u| format!("{}.{}", u.1, u.0))
}
/// Lets go of the oldest zip of this user that waits. False: there is none.
fn drop_oldest(by: &str) -> bool {
    let mut plans = lock(&PLANS);
    let n = plans.iter().position(|p| p.2.by == by);
    n.map(|n| plans.remove(n)).is_some()
}
type Plans = Vec<(String, Instant, Arc<Plan>)>;
/// Lets go of what is too much, the oldest first: of a user who has too many, and then of whoever has most.
fn make_room(plans: &mut Plans) {
    // (one without files takes some room too)
    let size = |p: &Plan| p.files.len() + 100;
    loop {
        let mut of: HashMap<String, (usize, usize)> = HashMap::new();
        for p in plans.iter() {
            let u = of.entry(p.2.by.clone()).or_default();
            (u.0, u.1) = (u.0 + 1, u.1 + size(&p.2));
        }
        let whole = plans.iter().map(|p| size(&p.2)).sum::<usize>();
        let much = of.iter().find(|u| u.1.0 > WAITING).or_else(|| of.iter().filter(|_| whole > WAITING_FILES).max_by_key(|u| u.1.1));
        let Some((by, _)) = much else { return };
        let Some(n) = plans.iter().position(|p| p.2.by == *by) else { return };
        plans.remove(n);
    }
}
/// GET /file?zip=..
pub(super) fn send(v: &mut Visit, srv: &Arc<Server>, may: May, by: &str, id: &str) -> Answer {
    // (it stays for a while: a browser may ask twice)
    let plan = lock(&PLANS).iter().find(|p| p.0 == id && p.2.by == by && p.1.elapsed() < WAITS).map(|p| p.2.clone());
    let Some(plan) = plan else { return refuse("404 Not Found", "This zip is not ready any more. Ask for it again on the page.") };
    if let Err(e) = plan.files.iter().try_for_each(|f| may.need(Act::GetObject, &plan.bucket, &f.key)) {
        return refused(&e);
    }
    let more = format!("Content-Disposition: attachment; filename*=UTF-8''{}.zip\r\nCache-Control: private, no-store\r\n{BOXED}", s3::escape(plan.name.as_bytes(), true));
    v.stream(plan.len, Box::new(Zip { files: Files::new(srv), at: 0, now: None, ready: io::Cursor::new(vec![]), sent: 0, central: vec![], over: false, plan }));
    Answer { code: "200 OK", kind: "application/zip", more, body: vec![] }
}

// ---- how it is written ----

trait Fields {
    fn u16(&mut self, v: u16);
    fn u32(&mut self, v: u32);
    fn u64(&mut self, v: u64);
}
impl Fields for Vec<u8> {
    fn u16(&mut self, v: u16) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.extend_from_slice(&v.to_le_bytes());
    }
}
fn short(v: u64) -> u32 {
    v.min(FULL) as u32
}
impl Entry {
    fn is_large(&self) -> bool {
        self.size >= FULL
    }
    /// What stands in the head of a file and in the list at the end, from the version up to the length of the name.
    fn common(&self, o: &mut Vec<u8>, far: bool, crc: u32) {
        o.u16(if self.is_large() || far { 45 } else { 20 });
        // the name is UTF-8, and the checksum follows the content if there is any
        o.u16(1 << 11 | if self.size > 0 { 1 << 3 } else { 0 });
        o.u16(0); // stored as it is
        let ((y, m, d), s) = (civil(self.at.div_euclid(DAY)), self.at.rem_euclid(DAY) / 1000);
        let (y, m, d) = if (1980..=2107).contains(&y) { (y as u16 - 1980, m as u16, d as u16) } else { (0, 1, 1) };
        o.u16((s / 3600 << 11 | s / 60 % 60 << 5 | s % 60 / 2) as u16);
        o.u16(y << 9 | m << 5 | d);
        o.u32(crc);
        o.u32(short(self.size));
        o.u32(short(self.size));
        o.u16(self.name.len() as u16);
    }
    /// More fields: the lengths that need 64 bits, and the time in UTC, as the one above has no time zone.
    fn extra(&self, long: &[u64]) -> Vec<u8> {
        let mut o = vec![];
        if !long.is_empty() {
            o.u16(1);
            o.u16(long.len() as u16 * 8);
            long.iter().for_each(|v| o.u64(*v));
        }
        o.u16(0x5455);
        o.u16(5);
        o.push(1);
        o.u32((self.at / 1000).clamp(0, i32::MAX as i64) as u32);
        o
    }
    fn begin(&self) -> Vec<u8> {
        let extra = self.extra(&[self.size; 2][..if self.is_large() { 2 } else { 0 }]);
        let mut o = b"PK\x03\x04".to_vec();
        self.common(&mut o, false, 0);
        o.u16(extra.len() as u16);
        o.extend_from_slice(self.name.as_bytes());
        o.extend(extra);
        o
    }
    /// What follows the content.
    fn end(&self, crc: u32) -> Vec<u8> {
        let mut o = vec![];
        if self.size == 0 {
            return o;
        }
        o.extend_from_slice(b"PK\x07\x08");
        o.u32(crc);
        for _ in 0..2 {
            if self.is_large() { o.u64(self.size) } else { o.u32(self.size as u32) }
        }
        o
    }
    /// Its line in the list at the end. `at`: where it begins in the zip.
    fn listed(&self, crc: u32, at: u64) -> Vec<u8> {
        let mut long = if self.is_large() { vec![self.size; 2] } else { vec![] };
        if at >= FULL {
            long.push(at);
        }
        let extra = self.extra(&long);
        let mut o = b"PK\x01\x02".to_vec();
        o.u16(3 << 8 | 45); // made as on Unix, so that what follows means its rights
        self.common(&mut o, at >= FULL, crc);
        o.u16(extra.len() as u16);
        [0, 0, 0].iter().for_each(|v| o.u16(*v)); // no comment, one disk, nothing said of the content
        o.u32(if self.name.ends_with('/') { 0o040755 << 16 | 0x10 } else { 0o100644 << 16 });
        o.u32(short(at));
        o.extend_from_slice(self.name.as_bytes());
        o.extend(extra);
        o
    }
}
/// The end: `n` files, whose list begins at `at` and is so long.
fn last(n: usize, at: u64, len: u64) -> Vec<u8> {
    let mut o = vec![];
    if n >= FULL_COUNT || at >= FULL || len >= FULL {
        o.extend_from_slice(b"PK\x06\x06");
        o.u64(44);
        o.u16(3 << 8 | 45);
        o.u16(45);
        o.u32(0);
        o.u32(0);
        o.u64(n as u64);
        o.u64(n as u64);
        o.u64(len);
        o.u64(at);
        o.extend_from_slice(b"PK\x06\x07");
        o.u32(0);
        o.u64(at + len);
        o.u32(1);
    }
    o.extend_from_slice(b"PK\x05\x06");
    o.u32(0);
    o.u16(n.min(FULL_COUNT) as u16);
    o.u16(n.min(FULL_COUNT) as u16);
    o.u32(short(len));
    o.u32(short(at));
    o.u16(0);
    o
}
/// How long the zip will be: found by the same functions that write it.
fn length(files: &[Entry]) -> u64 {
    let (mut at, mut list) = (0, 0);
    for f in files {
        list += f.listed(0, at).len() as u64;
        at += (f.begin().len() + f.end(0).len()) as u64 + f.size;
    }
    at + list + last(files.len(), at, list).len() as u64
}

type Content = Box<dyn Read + Send>;
/// Opens the content of the file with this number.
trait Source: Send {
    fn open(&mut self, plan: &Plan, n: usize) -> io::Result<Content>;
}
impl Source for Files {
    fn open(&mut self, plan: &Plan, n: usize) -> io::Result<Content> {
        let f = &plan.files[n];
        for _ in 0..5 {
            // its place in the zip is measured, so only something of the same size fits: else the download breaks off
            let Some(card) = self.card(&plan.bucket, &f.key).map_err(|e| io::Error::other(e.msg))?.filter(|c| c.size == f.size) else { break };
            if let Some(r) = self.read(&card, 0, f.size) {
                return Ok(r);
            }
        }
        Err(io::Error::other(format!("{} was changed or deleted while a zip with it was sent", f.key)))
    }
}
struct Zip<S> {
    files: S,
    plan: Arc<Plan>,
    /// The file that is on its way, or the next one.
    at: usize,
    /// Its content, how much of that is still to come, and the checksum so far.
    now: Option<(Content, u64, u32)>,
    /// Bytes that are ready.
    ready: io::Cursor<Vec<u8>>,
    sent: u64,
    /// Where each file begins, and its checksum.
    central: Vec<(u64, u32)>,
    over: bool,
}
impl<S: Source> Zip<S> {
    /// Makes the next bytes ready, if no content is to be read.
    fn next(&mut self) -> io::Result<()> {
        let mut o = vec![];
        if let Some(f) = self.plan.files.get(self.at) {
            self.central.push((self.sent, 0));
            o = f.begin();
            if f.size == 0 {
                self.at += 1;
            } else {
                self.now = Some((self.files.open(&self.plan, self.at)?, f.size, 0));
            }
        } else {
            // (at most some megabytes, for as many files as there can be)
            let begins = self.sent;
            self.plan.files.iter().zip(&self.central).for_each(|(f, (at, crc))| o.extend(f.listed(*crc, *at)));
            let len = o.len() as u64;
            o.extend(last(self.plan.files.len(), begins, len));
            self.over = true;
        }
        self.ready = io::Cursor::new(o);
        Ok(())
    }
}
impl<S: Source> Read for Zip<S> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.ready.read(b)?;
            if n > 0 {
                self.sent += n as u64;
                return Ok(n);
            }
            let Some((from, left, crc)) = &mut self.now else {
                if self.over {
                    return Ok(0);
                }
                self.next()?;
                continue;
            };
            let most = (b.len() as u64).min(*left) as usize;
            let n = from.read(&mut b[..most])?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            *crc = crc32(*crc, &b[..n]);
            *left -= n as u64;
            if *left == 0 {
                self.central[self.at].1 = *crc;
                self.ready = io::Cursor::new(self.plan.files[self.at].end(*crc));
                self.now = None;
                self.at += 1;
            }
            self.sent += n as u64;
            return Ok(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Zeros;
    impl Source for Zeros {
        fn open(&mut self, plan: &Plan, n: usize) -> io::Result<Content> {
            Ok(Box::new(io::repeat(0).take(plan.files[n].size)))
        }
    }
    fn entry(name: &str, size: u64) -> Entry {
        Entry { key: name.into(), name: name.into(), size, at: 1_767_225_600_000 }
    }
    #[test]
    fn users_keep_their_zips() {
        let zip = |by: &str, files: usize| {
            let files: Vec<Entry> = (0..files).map(|_| entry("a", 1)).collect();
            (by.to_string(), Instant::now(), Arc::new(Plan { by: by.into(), bucket: String::new(), name: String::new(), files, len: 0, _share: HELD.of(by) }))
        };
        let mut all = vec![zip("ann", 1)];
        for _ in 0..50 {
            all.push(zip("eve", 1));
            make_room(&mut all);
        }
        assert_eq!((all.len(), &all[0].0[..]), (1 + WAITING, "ann"));
        all.extend((0..9).map(|n| zip(&format!("u{n}"), MOST)));
        make_room(&mut all);
        assert!(all[0].0 == "ann" && all.iter().map(|p| p.2.files.len() + 100).sum::<usize>() <= WAITING_FILES);
    }
    #[test]
    fn names_stay_inside() {
        let mut n = Names::default();
        assert_eq!(n.of("../../etc/passwd"), "__/__/etc/passwd");
        assert_eq!(n.of("/a//b.txt"), "a/b.txt");
        assert_eq!(n.of("a/b.txt"), "a/b (2).txt");
        assert_eq!(n.of("a/b.txt/"), "a/b.txt/");
        assert_eq!(n.of("C:\\x\n"), "C__x_");
        assert_eq!(n.of("/"), "_/");
        assert_eq!([n.of("f"), n.of("f/g")], ["f", "f (folder)/g"]);
        assert_eq!([n.of("x/.env"), n.of("x//.env")], ["x/.env", "x/.env (2)"]);
    }
    #[test]
    fn it_is_as_long_as_was_said() {
        for files in [vec![entry("a", 1)], vec![entry("d/", 0), entry("d/e", 0), entry("ü", 300_000)], (0..70_000).map(|i| entry(&i.to_string(), i % 3)).collect()] {
            let len = length(&files);
            let mut z = Zip { files: Zeros, at: 0, now: None, ready: io::Cursor::new(vec![]), sent: 0, central: vec![], over: false, plan: Arc::new(Plan { by: "".into(), bucket: "".into(), name: "".into(), files, len, _share: HELD.of("") }) };
            let (mut b, mut n) = (vec![0; 1 << 20], 0);
            loop {
                match z.read(&mut b).unwrap() {
                    0 => break,
                    x => n += x as u64,
                }
            }
            assert_eq!(n, len);
        }
    }
}
