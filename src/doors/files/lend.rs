//! Drives on other machines (storage/spread). A server started with --filesLend lets others that have the same --keyFile put parts of stored files into directories
//! of its machine; they name one as <host>:<port>/<directory> among their --filesOn. It knows nothing of what lies there: it does what `Place` and `Shard`
//! ask for, as commands of one step each.
//!
//! What keeps this right is that a directory has one user at a time, a *session* with a number by chance, and that a file that was opened belongs to its
//! session. If this server starts anew, or another session takes the directory, then nothing that was open works any more. So whoever has written something
//! that was not flushed hears of an error at the next step, and makes that part anew, as after a disk that was pulled out and put back.
use crate::base::err::*;
use crate::base::sys;
use crate::commands::cmd::{Cx, Who};
use crate::network::peer::Peer;
use crate::storage::spread::{AFAR, Local, Place, Places, Room, Shard};
use crate::types::bson::*;
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// The directories that this server lends, as its settings name them.
static LENT: OnceLock<Vec<String>> = OnceLock::new();
/// Who uses them, by session. For the whole process, as the commands of all connections go there.
static USED: Mutex<Option<HashMap<u64, Session>>> = Mutex::new(None);
/// The most bytes in one step. (A frame of a volume has far fewer.)
const MOST: usize = 40 << 20;
/// A session that has not asked for anything for so long is over.
const OVER: Duration = Duration::from_secs(600);
/// Whoever uses a directory asks for something every few seconds. So long after the last time nobody else gets it, as long as a connection of theirs is there: a
/// server that ended has none, and one whose machine is gone keeps nobody waiting for longer.
const LIVE: Duration = Duration::from_secs(if cfg!(debug_assertions) { 6 } else { 30 });
/// When this server began: it does not know who used what before that. Whoever did asks again within so long, and goes first.
static BEGAN: OnceLock<Instant> = OnceLock::new();
const FIRST: Duration = Duration::from_secs(if cfg!(debug_assertions) { 4 } else { 12 });
/// So long may the other machine take to answer: less than whoever waits for a drive does.
const ANSWER: Duration = Duration::from_secs(if cfg!(debug_assertions) { 5 } else { 25 });
const DIAL: Duration = Duration::from_secs(4);
/// So many idle connections are kept for a drive.
const SPARE: usize = 12;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
/// Once at the start, before any data is opened.
pub fn ready(lent: &[String]) {
    _ = LENT.set(lent.to_vec());
    _ = BEGAN.set(Instant::now());
    _ = AFAR.set(afar);
}
/// The machine that a drive is on, if it is not this one.
pub fn machine(place: &str) -> Option<&str> {
    let (at, _) = place.split_once('/')?;
    let (host, port) = at.rsplit_once(':')?;
    (!host.is_empty() && port.parse::<u16>().is_ok()).then_some(host)
}
fn afar(name: &str) -> Option<Arc<dyn Place>> {
    machine(name)?;
    let (at, dir) = name.split_once('/')?;
    // (a directory of Windows begins with its drive: host:27017/C:/files)
    let dir = if dir.get(1..2) == Some(":") { dir.to_string() } else { format!("/{dir}") };
    Some(Arc::new(Afar(Arc::new(Link { host: at.into(), dir, session: AtomicU64::new(number()), had: AtomicBool::new(false), idle: Mutex::default() }))))
}
fn number() -> u64 {
    u64::from_le_bytes(random_bytes()) >> 1 | 1
}

// ---- the server that lends ----

struct Session {
    dir: String,
    place: Arc<dyn Place>,
    /// It has taken the directory, and no other has since.
    owns: bool,
    /// What is open, and under which name. (It is closed when it is deleted, or its place would not be free.)
    files: HashMap<u64, (String, Arc<dyn Shard>)>,
    used: Instant,
    /// The server that it belongs to, and the connections that it came over.
    by: i64,
    over: Vec<Weak<Who>>,
}
impl Session {
    /// Is that server still there, as far as one can tell?
    fn lives(&self) -> bool {
        self.used.elapsed() < LIVE && self.over.iter().any(|c| c.strong_count() > 0)
    }
}
/// What a step works on, out of the lock.
struct At {
    place: Arc<dyn Place>,
    owns: bool,
    file: Option<Arc<dyn Shard>>,
}
fn session(cx: &Cx, id: u64, dir: &str, file: u64) -> At {
    let mut all = lock(&USED);
    let all = all.get_or_insert_default();
    all.retain(|_, s| s.used.elapsed() < OVER);
    let s = all.entry(id).or_insert_with(|| Session { dir: dir.into(), place: Local.at(dir), owns: false, files: HashMap::new(), used: Instant::now(), by: opt_int(cx.body, "by", 0), over: vec![] });
    s.used = Instant::now();
    if !s.over.iter().any(|c| c.as_ptr() == Arc::as_ptr(&cx.sess.who)) {
        s.over.retain(|c| c.strong_count() > 0);
        s.over.push(Arc::downgrade(&cx.sess.who));
    }
    At { place: s.place.clone(), owns: s.owns, file: s.files.get(&file).map(|f| f.1.clone()) }
}
/// Nobody else may write there from now on. Nothing: another server has the directory, such as the one whose data directory was copied.
/// `had`: this one has had it before, in this life of its own.
fn take(id: u64, dir: &str, place: &dyn Place, had: bool) -> io::Result<Took> {
    {
        let mut all = lock(&USED);
        let all = all.get_or_insert_default();
        let by = all.get(&id).map_or(0, |s| s.by);
        let has = |own: bool| all.iter().any(|(i, s)| *i != id && s.dir == dir && s.owns && s.lives() && (s.by == by) == own);
        if has(false) {
            return Ok(Took::No);
        }
        let left = FIRST.saturating_sub(BEGAN.get().map_or(FIRST, |t| t.elapsed()));
        // (an empty one has never been anybody's)
        if !had && !left.is_zero() && !has(true) && place.list()?.iter().any(|n| n.starts_with("kalkidb.drive")) {
            return Ok(Took::Soon(left));
        }
        for (_, s) in all.iter_mut().filter(|(i, s)| **i != id && s.dir == dir) {
            // (its lock goes with its place, once the last step that uses that has ended)
            (s.owns, s.place) = (false, Local.at(dir));
            s.files.clear();
        }
    }
    let ok = place.take()?;
    if let Some(s) = lock(&USED).get_or_insert_default().get_mut(&id) {
        s.owns = ok;
    }
    Ok(if ok { Took::Yes } else { Took::No })
}
enum Took {
    Yes,
    No,
    /// Whoever had it until this server was started anew may still come.
    Soon(Duration),
}
fn keep(id: u64, name: &str, f: Arc<dyn Shard>) -> io::Result<i64> {
    let mut all = lock(&USED);
    let files = &mut all.get_or_insert_default().get_mut(&id).ok_or_else(over)?.files;
    // (a new file takes the place of one with this name)
    files.retain(|_, x| x.0 != name);
    let n = number();
    files.insert(n, (name.into(), f));
    Ok(n as i64)
}
/// The number under which this file is open already.
fn kept(id: u64, name: &str) -> Option<i64> {
    lock(&USED).as_ref()?.get(&id)?.files.iter().find(|x| x.1.0 == name).map(|x| *x.0 as i64)
}
/// A file has another name now, or none. Whatever had that name before is closed.
fn renamed(id: u64, name: &str, to: Option<&str>) {
    if let Some(s) = lock(&USED).as_mut().and_then(|a| a.get_mut(&id)) {
        s.files.retain(|_, x| to != Some(&x.0) && (to.is_some() || x.0 != name));
        s.files.values_mut().filter(|x| x.0 == name).for_each(|x| x.0 = to.unwrap_or("").into());
    }
}
fn over() -> io::Error {
    io::Error::new(ErrorKind::NotFound, "the server with this drive was started anew, or another one uses it")
}
/// What was open is not any more. That says nothing against the drive.
fn stale() -> io::Error {
    io::Error::new(ErrorKind::StaleNetworkFileHandle, "this file has to be opened anew")
}
/// Only files of our own, and none elsewhere.
fn plain(name: &str) -> io::Result<&str> {
    let ok = name.len() < 60 && !name.starts_with('.') && name.bytes().all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c)) && (name.contains(".part") || name.starts_with("kalkidb.drive"));
    if ok { Ok(name) } else { Err(ErrorKind::InvalidInput.into()) }
}
/// _fileDrive: one step in a directory that this server lends.
pub(in crate::doors) fn serve(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let dir = opt_str(cx.body, "dir").unwrap_or("");
    let lent = LENT.get().is_some_and(|l| l.iter().any(|d| d == dir));
    let r = if lent { step(cx, dir, o) } else { Err(io::Error::new(ErrorKind::NotFound, "that server does not lend this directory (--filesLend)")) };
    if let Err(e) = r {
        o.str(
            "e",
            if sys::is_disk_full(&e) {
                "full"
            } else if e.kind() == ErrorKind::NotFound {
                "gone"
            } else if e.kind() == ErrorKind::StaleNetworkFileHandle {
                "stale"
            } else {
                "bad"
            },
        );
        o.str("why", &e.to_string());
    }
    Ok(())
}
fn step(cx: &Cx, dir: &str, o: &mut Vec<u8>) -> io::Result<()> {
    let (b, what) = (cx.body, cx.arg.as_str().unwrap_or(""));
    let int = |k| opt_int(b, k, 0).max(0) as u64;
    let id = int("s");
    let at = session(cx, id, dir, int("f"));
    let name = || plain(opt_str(b, "name").unwrap_or(""));
    let bytes = || get(b, b"b").filter(|b| b.t == BIN).map(|b| &b.v[5..]).ok_or(io::Error::from(ErrorKind::InvalidInput));
    let mine = || if at.owns { Ok(&at.place) } else { Err(over()) };
    let file = || at.file.as_ref().ok_or_else(stale);
    let own = || if at.owns { file() } else { Err(stale()) };
    match what {
        "mine" => o.bool("ok", at.owns),
        "take" => match take(id, dir, &*at.place, opt_bool(b, "had", false))? {
            Took::Soon(t) => {
                o.bool("ok", false);
                o.i64("soon", t.as_millis() as i64 + 1);
            }
            t => o.bool("ok", matches!(t, Took::Yes)),
        },
        "get" => at.place.read(name()?)?.iter().for_each(|x| o.bin("b", 0, x)),
        "put" => mine()?.write(name()?, bytes()?)?,
        "list" => o.str("all", &at.place.list()?.into_iter().filter(|n| plain(n).is_ok()).collect::<Vec<_>>().join("/")),
        "open" => kept(id, name()?).map_or_else(|| at.place.open(name()?)?.map(|f| keep(id, name()?, f)).transpose(), |n| Ok(Some(n)))?.iter().for_each(|n| o.i64("f", *n)),
        "create" => o.i64("f", keep(id, name()?, mine()?.create(name()?)?)?),
        "rename" => {
            let to = plain(opt_str(b, "to").unwrap_or(""))?;
            mine()?.rename(name()?, to)?;
            renamed(id, name()?, Some(to));
        }
        "remove" => {
            mine()?.remove(name()?)?;
            renamed(id, name()?, None);
        }
        "names" => mine()?.sync()?,
        "room" => {
            let r = at.place.room()?;
            o.i64("all", r.all as i64);
            o.i64("free", r.free as i64);
            o.str("disk", &r.disk);
        }
        "read" => o.bin("b", 0, &file()?.read(int("at"), (int("n") as usize).min(MOST))?),
        "write" => own()?.write(int("at"), bytes()?)?,
        "len" => o.i64("n", file()?.len()? as i64),
        "cut" => own()?.cut(int("at"))?,
        "sync" => own()?.sync()?,
        "forget" => file()?.forget(),
        _ => return Err(ErrorKind::InvalidInput.into()),
    }
    Ok(())
}

// ---- the server that has files there ----

struct Link {
    host: String,
    dir: String,
    session: AtomicU64,
    /// It was this server's since it began.
    had: AtomicBool,
    idle: Mutex<Vec<Peer>>,
}
/// This server, as long as it runs.
static ME: OnceLock<i64> = OnceLock::new();
struct Afar(Arc<Link>);
struct File {
    link: Arc<Link>,
    session: u64,
    id: i64,
}
impl Link {
    fn ask(&self, what: &str, session: u64, more: impl Fn(&mut Vec<u8>)) -> io::Result<Vec<u8>> {
        let body = doc(|o| {
            o.str("_fileDrive", what);
            o.str("dir", &self.dir);
            o.i64("s", session as i64);
            o.i64("by", *ME.get_or_init(|| number() as i64));
            more(o);
            o.str("$db", "admin");
        });
        let old = loop {
            let Some(mut p) = lock(&self.idle).pop() else { break None };
            if p.fresh() {
                break Some(p);
            }
        };
        let away = |e: Err| io::Error::new(ErrorKind::NotConnected, format!("{} can't be reached: {}", self.host, e.msg));
        let mut p = old.map_or_else(|| Peer::dial(&self.host, DIAL), Ok).map_err(away)?;
        let d = p.call(&body, ANSWER).map_err(away)?;
        {
            let mut all = lock(&self.idle);
            if all.len() < SPARE {
                all.push(p);
            }
        }
        let why = || opt_str(&d, "why").unwrap_or("").to_string();
        match opt_str(&d, "e") {
            None => Ok(d),
            Some("full") => Err(sys::disk_full()),
            Some("stale") => Err(stale()),
            Some("gone") => Err(io::Error::new(ErrorKind::NotFound, why())),
            Some(_) => Err(io::Error::other(why())),
        }
    }
    fn session(&self) -> u64 {
        self.session.load(Acquire)
    }
}
fn bytes(d: &[u8]) -> Option<Vec<u8>> {
    get(d, b"b").filter(|b| b.t == BIN).map(|b| b.v[5..].to_vec())
}
impl Afar {
    fn ask(&self, what: &str, more: impl Fn(&mut Vec<u8>)) -> io::Result<Vec<u8>> {
        self.0.ask(what, self.0.session(), more)
    }
    fn file(&self, d: &[u8]) -> Option<Arc<dyn Shard>> {
        let id = get(d, b"f")?.as_i64()?;
        Some(Arc::new(File { link: self.0.clone(), session: self.0.session(), id }))
    }
}
impl Place for Afar {
    fn take(&self) -> io::Result<bool> {
        // (a new one each time: what was open before may have been lost, and must not work any more)
        self.0.session.store(number(), Release);
        let end = Instant::now() + FIRST + Duration::from_secs(1);
        loop {
            let had = self.0.had.load(Acquire);
            let d = self.ask("take", |o| o.bool("had", had))?;
            let ok = opt_bool(&d, "ok", false);
            if ok {
                self.0.had.store(true, Release);
            }
            let soon = opt_int(&d, "soon", 0);
            if ok || soon <= 0 || Instant::now() > end {
                return Ok(ok);
            }
            std::thread::sleep(Duration::from_millis(soon.min(500) as u64));
        }
    }
    fn mine(&self) -> io::Result<bool> {
        Ok(opt_bool(&self.ask("mine", |_| {})?, "ok", false))
    }
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(bytes(&self.ask("get", |o| o.str("name", name))?))
    }
    fn write(&self, name: &str, b: &[u8]) -> io::Result<()> {
        self.ask("put", |o| {
            o.str("name", name);
            o.bin("b", 0, b);
        })
        .map(|_| ())
    }
    fn list(&self) -> io::Result<Vec<String>> {
        let d = self.ask("list", |_| {})?;
        Ok(opt_str(&d, "all").unwrap_or("").split('/').filter(|n| !n.is_empty()).map(String::from).collect())
    }
    fn open(&self, name: &str) -> io::Result<Option<Arc<dyn Shard>>> {
        Ok(self.file(&self.ask("open", |o| o.str("name", name))?))
    }
    fn create(&self, name: &str) -> io::Result<Arc<dyn Shard>> {
        self.file(&self.ask("create", |o| o.str("name", name))?).ok_or_else(over)
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.ask("rename", |o| {
            o.str("name", from);
            o.str("to", to);
        })
        .map(|_| ())
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        self.ask("remove", |o| o.str("name", name)).map(|_| ())
    }
    fn sync(&self) -> io::Result<()> {
        self.ask("names", |_| {}).map(|_| ())
    }
    fn room(&self) -> io::Result<Room> {
        let d = self.ask("room", |_| {})?;
        let n = |k| opt_int(&d, k, 0).max(0) as u64;
        let host = self.0.host.rsplit_once(':').map_or(&self.0.host[..], |h| h.0);
        Ok(Room { all: n("all"), free: n("free"), disk: format!("{host}:{}", opt_str(&d, "disk").unwrap_or("")) })
    }
}
impl File {
    fn ask(&self, what: &str, more: impl Fn(&mut Vec<u8>)) -> io::Result<Vec<u8>> {
        self.link.ask(what, self.session, |o| {
            o.i64("f", self.id);
            more(o);
        })
    }
}
impl Shard for File {
    fn read(&self, off: u64, n: usize) -> io::Result<Vec<u8>> {
        let d = self.ask("read", |o| {
            o.i64("at", off as i64);
            o.i64("n", n as i64);
        })?;
        bytes(&d).ok_or_else(over)
    }
    fn write(&self, off: u64, b: &[u8]) -> io::Result<()> {
        self.ask("write", |o| {
            o.i64("at", off as i64);
            o.bin("b", 0, b);
        })
        .map(|_| ())
    }
    fn len(&self) -> io::Result<u64> {
        Ok(opt_int(&self.ask("len", |_| {})?, "n", 0).max(0) as u64)
    }
    fn cut(&self, len: u64) -> io::Result<()> {
        self.ask("cut", |o| o.i64("at", len as i64)).map(|_| ())
    }
    fn sync(&self) -> io::Result<()> {
        self.ask("sync", |_| {}).map(|_| ())
    }
    fn forget(&self) {
        _ = self.ask("forget", |_| {});
    }
}
