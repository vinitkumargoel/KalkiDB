//! What one program asks over SFTP, from its first message to its last. It has a thread of its own, since files are read and written by waiting
//! for the disk. The messages are answered one after the other, as they come.
use super::content::{Opened, Reading, Writing};
use super::guest::{Guest, Now};
use super::look::Listed;
use super::path::Place;
use super::wire::{self, Attrs, Code, Did, Fields, MOST, MOST_DATA, No, Reply, denied, failure, no};
use crate::base::clock::now_ms;
use crate::base::err::UNAUTHORIZED;
use crate::doors::s3::traffic::{Sum, Trace};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// So many files and folders can be open at a time.
const HANDLES: usize = 64;
/// Whether the key or the user is still welcome is asked so often while content comes or goes, or nothing does.
pub const ASKED: Duration = Duration::from_secs(1);

enum Open {
    Reads(Reading),
    Writes(Box<Writing>),
    Lists(Listed),
    /// Written and stored before the program closed it, with what the closing will say.
    Stored(Did<()>, Attrs),
}
pub struct Talk {
    pub guest: Guest,
    open: HashMap<u32, Open>,
    next: u32,
    /// Folders from which this session has taken what was in them.
    pub emptied: HashSet<Place>,
    /// When it began, in milliseconds: the time that the root has.
    pub since: i64,
    asked: Instant,
    /// The last answer to that was no.
    pub ended: bool,
    begun: bool,
}
impl Talk {
    pub fn new(guest: Guest) -> Talk {
        Talk { guest, open: HashMap::new(), next: 0, emptied: HashSet::new(), since: now_ms(), asked: Instant::now(), ended: false, begun: false }
    }
    /// An error: the key was stopped, has expired or is gone, or the user is, or has another password. Nothing more is done for this session.
    /// What is open is closed where the rights for it are gone.
    pub fn stay(&mut self) -> Did<()> {
        if let Err(e) = self.guest.still_in() {
            self.ended |= e.code == UNAUTHORIZED;
            return Err(e.into());
        }
        self.asked = Instant::now();
        self.open.values_mut().for_each(|o| match o {
            Open::Reads(r) => r.rest(),
            Open::Writes(w) => w.rest(),
            Open::Lists(_) | Open::Stored(..) => {}
        });
        if self.open.is_empty() { Ok(()) } else { self.may_still(&self.guest.now()?) }
    }
    /// The same, if it was not asked just now.
    pub fn stay_now_and_then(&mut self) -> Did<()> {
        if self.asked.elapsed() < ASKED { Ok(()) } else { self.stay() }
    }
    pub fn trace(&self, what: &'static str, sum: Option<Sum>, bucket: &str, key: &str) -> Trace {
        Trace::of_sftp(self.guest.peer.client, self.guest.name(), what, sum, bucket, key)
    }
    /// Does something that is counted among the requests for files.
    pub fn traced<T>(&mut self, what: &'static str, sum: Option<Sum>, bucket: &str, key: &str, f: impl FnOnce(&mut Talk) -> Did<T>) -> Did<T> {
        let mut t = self.trace(what, sum, bucket, key);
        let r = f(self);
        let (how, code) = r.as_ref().map_or_else(status, |_| ("200 OK", ""));
        t.answered(how, 0);
        t.refused(code);
        r
    }
    /// Takes a message and puts the answer into `o`. False: it is no message of SFTP, and there is no sense in going on.
    pub fn answer(&mut self, m: &[u8], o: &mut Vec<u8>) -> bool {
        let mut f = Fields(m);
        let Ok(kind) = f.u8() else { return false };
        if kind == wire::INIT || !self.begun {
            // (the version that the program can is 3 at least, for all there are)
            if self.begun || kind != wire::INIT || f.u32().is_err() {
                return false;
            }
            self.begun = true;
            wire::version(o, &[("posix-rename@openssh.com", "1"), ("limits@openssh.com", "1")]);
            return true;
        }
        let Ok(id) = f.u32() else { return false };
        let r = self.does(kind, &mut f);
        if self.ended {
            return false;
        }
        wire::reply(o, id, &r);
        true
    }
    fn does(&mut self, kind: u8, f: &mut Fields) -> Did<Reply> {
        if matches!(kind, wire::READ | wire::WRITE) {
            self.stay_now_and_then()?;
            return self.moves(kind, f);
        }
        self.stay()?;
        let done = |()| Reply::Done;
        match kind {
            wire::OPEN => {
                let (path, how) = (Place::of(f.text()?)?, f.u32()?);
                let Place::In(b, k) = &path else { return failure("This is a folder.") };
                self.has_room()?;
                self.guest.counts();
                let r = self.open(b, k, how);
                let file = r.or_else(|no| {
                    // (said of a folder, "no such file" would be odd)
                    if no.0 == Code::NoSuchFile && self.stat(&path).is_ok_and(|a| a.is_folder()) { failure("This is a folder.") } else { Err(no) }
                })?;
                self.keep(match file {
                    Opened::Reads(r) => Open::Reads(r),
                    Opened::Writes(w) => Open::Writes(w),
                })
            }
            wire::OPENDIR => {
                let path = Place::of(f.text()?)?;
                self.has_room()?;
                self.guest.counts();
                let bucket = path.inside().map_or(String::new(), |i| i.0.into());
                let l = self.traced(if bucket.is_empty() { "list buckets" } else { "list" }, Some(Sum::Lists), &bucket, "", |me| me.open_folder(path))?;
                self.keep(Open::Lists(l))
            }
            wire::READDIR => {
                let h = handle(f)?;
                let Some(Open::Lists(mut l)) = self.open.remove(&h) else { return failure("There is no such folder open.") };
                let r = self.next_names(&mut l);
                self.open.insert(h, Open::Lists(l));
                r?.map_or_else(|| no(Code::End, "That is all."), |names| Ok(Reply::Names(names)))
            }
            wire::CLOSE => match self.open.remove(&handle(f)?) {
                Some(Open::Writes(w)) => w.close().map(done),
                Some(Open::Stored(how, _)) => how.map(done),
                Some(_) => Ok(Reply::Done),
                None => failure("There is nothing open under this handle."),
            },
            wire::STAT | wire::LSTAT => self.stat(&Place::of(f.text()?)?).map(Reply::Attrs),
            wire::FSTAT => match self.open.get(&handle(f)?) {
                Some(Open::Reads(r)) => Ok(Reply::Attrs(r.attrs())),
                Some(Open::Writes(w)) => Ok(Reply::Attrs(w.attrs())),
                Some(Open::Stored(_, a)) => Ok(Reply::Attrs(*a)),
                Some(Open::Lists(_)) => Ok(Reply::Attrs(Attrs::folder(self.since))),
                None => failure("There is nothing open under this handle."),
            },
            wire::SETSTAT => {
                let (path, a) = (Place::of(f.text()?)?, f.attrs()?);
                self.guest.counts();
                self.set(&path, &a).map(done)
            }
            wire::FSETSTAT => {
                let (h, a) = (handle(f)?, f.attrs()?);
                match self.open.get_mut(&h) {
                    Some(Open::Writes(w)) => {
                        a.size.map_or(Ok(()), |n| w.set_size(n))?;
                        a.time.iter().for_each(|t| w.set_time(*t));
                        Ok(Reply::Done)
                    }
                    Some(_) if a.size.is_some() => denied(),
                    Some(Open::Reads(r)) if a.time.is_some() => {
                        let place = Place::In(r.key().0.into(), r.key().1.into());
                        self.set(&place, &a).map(done)
                    }
                    Some(_) => Ok(Reply::Done),
                    None => failure("There is nothing open under this handle."),
                }
            }
            wire::REALPATH => Ok(Reply::Path(Place::of(f.text()?)?.shown())),
            wire::REMOVE | wire::RMDIR | wire::MKDIR => {
                let path = Place::of(f.text()?)?;
                self.guest.counts();
                match kind {
                    wire::REMOVE => self.remove(&path),
                    wire::RMDIR => self.remove_folder(&path),
                    _ => self.make_folder(&path),
                }
                .map(done)
            }
            wire::RENAME => self.moves_to(f, false),
            wire::EXTENDED => match f.bytes()? {
                b"posix-rename@openssh.com" => self.moves_to(f, true),
                b"limits@openssh.com" => Ok(Reply::Numbers([MOST as u64, MOST_DATA as u64, MOST_DATA as u64, HANDLES as u64])),
                _ => no(Code::Unsupported, "This server can't do that."),
            },
            // (links are among them: a key has none)
            _ => no(Code::Unsupported, "This server can't do that."),
        }
    }
    fn moves_to(&mut self, f: &mut Fields, over: bool) -> Did<Reply> {
        let (from, to) = (Place::of(f.text()?)?, Place::of(f.text()?)?);
        self.guest.counts();
        self.rename(&from, &to, over).map(|()| Reply::Done)
    }
    /// Content that comes or goes.
    fn moves(&mut self, kind: u8, f: &mut Fields) -> Did<Reply> {
        let (h, at) = (handle(f)?, f.u64()?);
        let Some(open) = self.open.get_mut(&h) else { return failure("There is nothing open under this handle.") };
        if kind == wire::WRITE {
            let w = match open {
                Open::Writes(w) => w,
                Open::Stored(how, _) => {
                    // (programs that don't wait for this answer look at that of the closing)
                    let no = failure("This file was renamed or deleted while it was open, and takes nothing more.");
                    if how.is_ok() {
                        *how = no.clone();
                    }
                    return no.map(|()| Reply::Done);
                }
                _ => return denied(),
            };
            return w.write(at, f.bytes()?).map(|()| Reply::Done);
        }
        let len = f.u32()? as usize;
        let data = match open {
            Open::Reads(r) => r.read(at, len),
            Open::Writes(w) => w.read(at, len),
            Open::Lists(_) => return failure("This is a folder."),
            Open::Stored(..) => return failure("Open this file again to read it."),
        };
        data?.map_or_else(|| no(Code::End, "That is all."), |d| Ok(Reply::Data(d)))
    }
    /// Closes what the rights are not there for any more.
    fn may_still(&mut self, now: &Now) -> Did<()> {
        use crate::doors::s3::allow::Act;
        self.open.retain(|_, o| match o {
            Open::Reads(r) => now.can(Act::GetObject, r.key().0, r.key().1),
            Open::Writes(w) => now.can(Act::PutObject, w.key().0, w.key().1),
            Open::Lists(_) | Open::Stored(..) => true,
        });
        Ok(())
    }
    fn has_room(&self) -> Did<()> {
        if self.open.len() >= HANDLES { failure(format!("At most {HANDLES} files and folders can be open at a time.")) } else { Ok(()) }
    }
    fn keep(&mut self, o: Open) -> Did<Reply> {
        while self.open.contains_key(&self.next) {
            self.next = self.next.wrapping_add(1);
        }
        self.open.insert(self.next, o);
        self.next = self.next.wrapping_add(1);
        Ok(Reply::Handle(self.next.wrapping_sub(1)))
    }
    /// A file that this session is writing.
    pub fn writing(&mut self, bucket: &str, key: &str) -> Option<&mut Writing> {
        self.open.values_mut().find_map(|o| match o {
            Open::Writes(w) if w.key() == (bucket, key) => Some(&mut **w),
            _ => None,
        })
    }
    /// Stores what this session is writing there, before something else is done with the file: sshfs tells of the end of a file only
    /// after that.
    pub fn store_first(&mut self, bucket: &str, key: &str) -> Did<()> {
        let all: Vec<u32> = self.open.iter().filter(|(_, o)| matches!(o, Open::Writes(w) if w.key() == (bucket, key))).map(|(h, _)| *h).collect();
        for h in all {
            if let Some(Open::Writes(w)) = self.open.remove(&h) {
                let a = w.attrs();
                let how = w.close();
                self.open.insert(h, Open::Stored(how.clone(), a));
                how?;
            }
        }
        Ok(())
    }
    /// What is known of a file that this session is writing.
    pub fn written(&self, bucket: &str, key: &str) -> Option<Attrs> {
        self.open.values().find_map(|o| match o {
            Open::Writes(w) if w.key() == (bucket, key) => Some(w.attrs()),
            _ => None,
        })
    }
}
fn handle(f: &mut Fields) -> Did<u32> {
    f.bytes()?.try_into().map(u32::from_be_bytes).or_else(|_| failure("There is nothing open under this handle."))
}
/// The status that S3 has for this, and its word, for the list of requests.
pub fn status(no: &No) -> (&'static str, &'static str) {
    match no.0 {
        Code::NoSuchFile => ("404 Not Found", "NoSuchKey"),
        Code::Denied => ("403 Forbidden", "AccessDenied"),
        Code::Ok | Code::End => ("200 OK", ""),
        _ => ("409 Conflict", "Failure"),
    }
}
