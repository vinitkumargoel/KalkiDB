//! The content of files on the members of a replica set. The log brings the cards to all members, but not what they name: the blobs are
//! fetched from a member that has them. Two ways lead to that:
//!
//! - Before the primary writes a card, `spread` has a majority of the members take its blobs. The card is written to a majority too, so
//!   whichever members are left when others fail, as long as they are enough to elect a primary, one of them has the card and one the blobs.
//! - What a member lacks all the same (it was away, copied everything, went back, or was slower than the majority) it notices when the
//!   card comes along with the log, or when it looks through all cards after a start. `fill` fetches it, the newest first.
//!
//! What the primary lets go of, the others do too (drops.rs).
//!
//! Until it has a blob, a member reads it from another one (`read`). The same helps where its own is damaged, until that is mended (mend.rs).
//!
//! No lock of this file is held while another member is asked, nor while the state of the member is looked at.
mod drops;
mod lacking;
mod mend;
pub mod waiting;

pub use drops::{drop_told, dropped};
pub(super) use drops::told;
pub use lacking::{Member, lacking};
pub use mend::mend;

use crate::base::err::*;
use crate::base::report;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::Peer;
use crate::replication::commands::repl;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::storage::blobs::{Id, Reader, Writer};
use crate::storage::log::{PATCH, PUT, Rec};
use crate::storage::store::Coll;
use crate::types::bson::*;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, Read};
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The collections whose documents name blobs, in the field c (doors/files).
const CARDS: [&str; 3] = ["kalkidb_files.objects", "kalkidb_files.parts", "kalkidb_files.versions"];
/// For the checksum of what goes from one member to another.
const SUM: u64 = 5;
/// Bytes of a blob in one answer: at most, at least, and in the first one. Over a slow line many come at a time, and each has to be here
/// before ANSWER is over, so there are as many in one as come in about PACE.
const PART: u64 = 4 << 20;
const SMALL_PART: u64 = 256 << 10;
const FIRST_PART: u64 = 512 << 10;
const PACE: Duration = Duration::from_secs(2);
/// How long another member may take for one of them, and to be reached.
const ANSWER: Duration = Duration::from_secs(15);
const DIAL: Duration = Duration::from_secs(5);
/// How long the primary waits for a majority to take blobs: so long, and longer for large ones, by bytes in a second. It goes on for as
/// long as they fetch something: the line may be slow, or have much else to carry.
const SPREAD: Duration = Duration::from_secs(15);
const SLOWEST: u64 = 4 << 20;
const LONGEST: Duration = Duration::from_secs(3600);
/// Uploads that one member is told of at a time, and blobs that it fetches at a time by itself. Several share a flush of the disk.
const HANDS: usize = 16;
const FETCHES: usize = 8;
/// Connections to one member that are kept for the next time.
const SPARE: usize = 16;
/// How long to wait before a blob is asked for again that nobody had: at first, and at most.
const AGAIN: (Duration, Duration) = (Duration::from_millis(500), Duration::from_secs(60));
/// Cards that are looked at before others get a turn at the lock.
const RUN: usize = 256;
/// A pause while there is nothing to be told of.
const SOON: Duration = Duration::from_millis(50);
/// Once the pause for a blob that no card names has grown to this, nobody asks for it any more.
const GIVE_UP: Duration = Duration::from_secs(30);

/// Where a card is: its collection and its record.
type Place = (u32, u32);
/// A blob that this member lacks: the cards that name it or have named it, and how long to wait if nobody has it.
#[derive(Clone)]
struct Lack {
    /// The latest is the last. (The content of a part becomes that of the whole file, and then the card of the part goes.)
    cards: Vec<Place>,
    pause: Duration,
}
#[derive(Default)]
struct Lacks {
    /// Ids begin with the time, so the newest is the last one.
    now: BTreeMap<Id, Lack>,
    /// Those that nobody had, by when to ask again.
    later: BTreeMap<(Instant, Id), Lack>,
    /// How many are being fetched for these lists.
    going: usize,
    /// All cards have been looked at since the start.
    looked: bool,
    /// Blobs that some thread fetches now. Nobody else does then.
    taken: HashSet<Id>,
}
impl Lacks {
    /// Puts one back among those to fetch. What is known of it since goes before what was known then.
    fn add(&mut self, id: Id, old: Lack) {
        let Some(lack) = self.now.get_mut(&id) else {
            self.now.insert(id, old);
            return;
        };
        let more: Vec<_> = old.cards.into_iter().filter(|c| !lack.cards.contains(c)).collect();
        lack.cards.splice(0..0, more);
    }
}
/// What a member knows of files that the others have.
#[derive(Default)]
pub(super) struct Shared {
    lacks: Mutex<Lacks>,
    /// There is something new in `lacks`.
    news: Condvar,
    lines: Mutex<HashMap<String, Vec<Peer>>>,
    /// By the addresses of the other members.
    desks: Mutex<HashMap<String, Arc<Desk>>>,
    /// Blobs that `spread` waits for, and when another member has fetched a part of one last.
    going: Mutex<HashMap<Id, Option<Instant>>>,
    mends: Mutex<mend::Mends>,
    drops: Mutex<drops::Drops>,
    /// There is something to tell in `drops`.
    dropped: Condvar,
}
/// The uploads that one member is to be told of.
#[derive(Default)]
struct Desk {
    work: Mutex<Work>,
    more: Condvar,
}
#[derive(Default)]
struct Work {
    jobs: VecDeque<Arc<Spread>>,
    hands: usize,
    idle: usize,
}
/// Blobs that a majority is to have.
struct Spread {
    body: Vec<u8>,
    ids: usize,
    need: usize,
    /// How many members have them, and whether nobody waits for that any more.
    have: Mutex<(usize, bool)>,
    news: Condvar,
}
impl Spread {
    fn over(&self) -> bool {
        self.have.lock().unwrap().1
    }
    /// It is over, and too few have them.
    fn failed(&self) -> bool {
        let have = self.have.lock().unwrap();
        have.1 && have.0 < self.need
    }
}

// ---- before a card is written ----

/// Sees to it that a majority of the members has these blobs on disk, before a card that names them is written.
pub fn spread(srv: &Arc<Server>, ids: &[Id]) -> Res<()> {
    let Some(r) = srv.repl.as_ref().filter(|r| r.several() && !ids.is_empty()) else { return Ok(()) };
    let (hosts, mut need, from) = {
        let st = r.lock();
        let (Some(c), Some(me), Role::Primary) = (&st.kept.config, st.me, st.role) else { return err(NOT_PRIMARY, "not primary") };
        let hosts: Vec<String> = st.rest().filter(|(_, m, _)| m.vote() && !m.arbiter).map(|(_, m, _)| m.host.clone()).collect();
        (hosts, c.write_majority(), c.members[me].host.clone())
    };
    // this one has them, or gets them now: parts of an upload may have come to the primary before it
    for id in ids {
        if !r.files.bring(r, srv, id, None, true)? {
            return err(INTERNAL_ERROR, "the content of this file is on no member that can be reached");
        }
    }
    need = need.saturating_sub(1);
    if need == 0 {
        return Ok(());
    }
    let bytes: u64 = ids.iter().filter_map(|i| srv.db.blobs.len(i)).sum();
    let body = doc(|o| {
        o.raw(ARRAY, b"_filesTake", &V::array(ids.iter().map(|i| V::new(OID, i))).b);
        o.str("from", &from);
        o.str("$db", "admin");
    });
    let job = Arc::new(Spread { body, ids: ids.len(), need, have: Default::default(), news: Condvar::new() });
    let until = Instant::now() + SPREAD + Duration::from_secs(bytes / SLOWEST);
    let going = Going::new(&r.files, ids);
    hosts.iter().for_each(|h| r.files.hand(srv, h, &job));
    let mut have = job.have.lock().unwrap();
    let done = loop {
        if have.0 >= need {
            break Ok(());
        }
        if Instant::now() >= until && !going.moves() || srv.quit.load(Acquire) {
            break err(WRITE_CONCERN_TIMEOUT, "waiting for replication timed out: too few members have taken the content of the file");
        }
        have = job.news.wait_timeout(have, SOON * 2).unwrap().0;
        if have.0 < need {
            drop(have);
            let primary = r.primary();
            have = job.have.lock().unwrap();
            if !primary {
                break err(NOT_PRIMARY, "not primary any more");
            }
        }
    };
    have.1 = true;
    done
}
/// Notes when parts of these blobs are fetched, while it lives.
struct Going<'a>(&'a Shared, &'a [Id]);
impl<'a> Going<'a> {
    fn new(files: &'a Shared, ids: &'a [Id]) -> Going<'a> {
        files.going.lock().unwrap().extend(ids.iter().map(|i| (*i, None)));
        Going(files, ids)
    }
    /// Has a part been fetched lately?
    fn moves(&self) -> bool {
        let g = self.0.going.lock().unwrap();
        self.1.iter().any(|i| g.get(i).copied().flatten().is_some_and(|t| t.elapsed() < SPREAD))
    }
}
impl Drop for Going<'_> {
    fn drop(&mut self) {
        let mut g = self.0.going.lock().unwrap();
        self.1.iter().for_each(|i| _ = g.remove(i));
    }
}
impl Shared {
    /// Gives a member's desk something to do. Threads stay there for a while, as the next upload may come soon.
    fn hand(&self, srv: &Arc<Server>, host: &str, job: &Arc<Spread>) {
        let desk = self.desks.lock().unwrap().entry(host.into()).or_default().clone();
        let mut w = desk.work.lock().unwrap();
        // (what is over by now the member gets when it sees the card)
        w.jobs.retain(|j| !j.over());
        w.jobs.push_back(job.clone());
        if w.idle >= w.jobs.len() || w.hands >= HANDS {
            desk.more.notify_one();
            return;
        }
        let (srv, host, at) = (srv.clone(), host.to_string(), desk.clone());
        let run = move || srv.repl.as_ref().unwrap().files.stand(&srv, &host, &at);
        // (without a thread the upload fails, after its time)
        w.hands += std::thread::Builder::new().name("files".into()).stack_size(1 << 20).spawn(run).is_ok() as usize;
    }
    fn stand(&self, srv: &Server, host: &str, desk: &Desk) {
        let mut w = desk.work.lock().unwrap();
        while !srv.quit.load(Acquire) {
            if let Some(job) = w.jobs.pop_front() {
                drop(w);
                self.tell(srv, host, &job);
                w = desk.work.lock().unwrap();
                continue;
            }
            w.idle += 1;
            let (g, end) = desk.more.wait_timeout(w, Duration::from_secs(10)).unwrap();
            w = g;
            w.idle -= 1;
            if end.timed_out() && w.jobs.is_empty() {
                break;
            }
        }
        w.hands -= 1;
    }
    /// Has a member take blobs, and says so when it has them.
    fn tell(&self, srv: &Server, host: &str, job: &Spread) {
        let r = srv.repl.as_ref().unwrap();
        while !job.over() && !srv.quit.load(Acquire) {
            // (once it has begun it may end, also when others were faster: breaking off would cost the connection)
            if r.is_up(host) && self.ask(host, &job.body, LONGEST, &|| r.is_up(host) && !srv.quit.load(Acquire) && !job.failed()).is_ok_and(|d| opt_int(&d, "have", 0) as usize == job.ids) {
                job.have.lock().unwrap().0 += 1;
                job.news.notify_all();
                return;
            }
            std::thread::sleep(SOON);
        }
    }
    /// Sends a command to another member, over a connection that is there already if there is one.
    fn ask(&self, host: &str, body: &[u8], most: Duration, go: &dyn Fn() -> bool) -> Res<Vec<u8>> {
        let old = loop {
            // (looking at one takes a call to the system: not under the lock)
            let Some(mut p) = self.lines.lock().unwrap().get_mut(host).and_then(|l| l.pop()) else { break None };
            if p.fresh() {
                break Some(p);
            }
        };
        let mut p = old.map_or_else(|| Peer::dial(host, DIAL), Ok)?;
        let r = p.call_while(body, most, go);
        if r.as_ref().err().is_none_or(|e| e.code != HOST_UNREACHABLE) {
            let mut all = self.lines.lock().unwrap();
            let l = all.entry(host.into()).or_default();
            if l.len() < SPARE {
                l.push(p);
            }
        }
        r
    }
}

// ---- between members ----

/// _filesTake: the primary has these blobs, and a card will name them soon. Says how many of them are on disk here now.
pub(super) fn take(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let from = opt_str(cx.body, "from");
    let mut have = 0;
    for id in cx.arg.items().filter_map(|i| id_of(&i)) {
        if !r.files.bring(r, cx.srv, &id, from, true)? {
            break;
        }
        have += 1;
    }
    o.i64("have", have);
    Ok(())
}
/// _filesRead: bytes of a blob from an offset on, `most` at most, their checksum, and how long it is. Nothing: it is not here. Fewer bytes:
/// what comes then is damaged. An error: it is already the first one.
pub(super) fn give(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    repl(cx)?;
    let (blobs, files) = (&cx.srv.db.blobs, &cx.srv.repl.as_ref().unwrap().files);
    let Some(id) = id_of(&cx.arg) else { return bad("_filesRead needs the id of a blob") };
    let Some(len) = blobs.len(&id) else { return Ok(()) };
    let from = opt_int(cx.body, "from", 0).max(0) as u64;
    let to = len.min(from.saturating_add(opt_int(cx.body, "most", 0).clamp(0, PART as i64) as u64));
    // (it may have gone since, or the other knows of a longer one)
    let Some(mut r) = blobs.read(&id, from.min(to), to) else { return Ok(()) };
    let mut b = Vec::with_capacity(r.left() as usize);
    if let Err(e) = r.read_to_end(&mut b)
        && b.is_empty()
    {
        return err(DAMAGED, e.to_string());
    }
    files.going.lock().unwrap().entry(id).and_modify(|t| *t = Some(Instant::now()));
    o.i64("n", len as i64);
    o.i64("s", hash_bytes(SUM, &b) as i64);
    o.bin("b", 0, &b);
    Ok(())
}
fn id_of(e: &El) -> Option<Id> {
    e.v.try_into().ok().filter(|_| e.t == OID)
}
impl Repl {
    fn is_up(&self, host: &str) -> bool {
        let st = self.lock();
        st.rest().any(|(_, m, x)| m.host == host && x.up(st.timeout()))
    }
    /// Members that may have a blob, the likeliest first: this one, then the primary, then those nearby.
    fn holders(&self, first: Option<&str>) -> Vec<String> {
        let st = self.lock();
        let limit = st.timeout();
        let mut all: Vec<_> = st.rest().filter(|(_, m, x)| !m.arbiter && x.up(limit)).map(|(i, m, x)| (Some(&m.host[..]) != first, Some(i) != st.primary, x.ping, m.host.clone())).collect();
        all.sort();
        all.into_iter().map(|h| h.3).collect()
    }
}
impl Shared {
    /// Bytes of a blob from another member, at least one if there is one and `most` is not 0, and how long it is. None: it doesn't have it.
    fn part(&self, srv: &Server, host: &str, id: &Id, from: u64, most: u64) -> Res<Option<(u64, Vec<u8>)>> {
        let body = doc(|o| {
            o.raw(OID, b"_filesRead", id);
            o.i64("from", from as i64);
            o.i64("most", most as i64);
            o.str("$db", "admin");
        });
        let d = self.ask(host, &body, ANSWER, &|| !srv.quit.load(Acquire))?;
        let Some(b) = get(&d, b"b").filter(|b| b.t == BIN).map(|b| &b.v[5..]) else { return Ok(None) };
        // (an older version sends none)
        if get(&d, b"s").is_some() && opt_int(&d, "s", 0) as u64 != hash_bytes(SUM, b) {
            return err(DAMAGED, "the content of a file was damaged on its way");
        }
        Ok(Some((opt_int(&d, "n", 0) as u64, b.to_vec())))
    }
    /// Gets a blob from another member, if it isn't here. False: nobody has it, or somebody else fetches it now and this one is not to
    /// `wait` for that. An error: it could not be written here.
    fn bring(&self, r: &Repl, srv: &Server, id: &Id, first: Option<&str>, wait: bool) -> Res<bool> {
        let mut l = self.lacks.lock().unwrap();
        while srv.db.blobs.len(id).is_none() {
            if l.taken.insert(*id) {
                drop(l);
                // (also if it panics, or others would wait forever)
                let _mine = Taken(self, *id);
                return self.copy(r, srv, id, first);
            }
            if !wait || srv.quit.load(Acquire) {
                return Ok(false);
            }
            l = self.news.wait_timeout(l, SOON).unwrap().0;
        }
        Ok(true)
    }
    fn copy(&self, r: &Repl, srv: &Server, id: &Id, first: Option<&str>) -> Res<bool> {
        let (mut new, mut most): (Option<Writer>, u64) = (None, FIRST_PART);
        let hosts = r.holders(first);
        let (mut now, mut in_vain) = (0, 0);
        // it is the same everywhere: one goes on where another has left off, also where that one's is damaged
        while in_vain < hosts.len() {
            let (host, at) = (&hosts[now], new.as_ref().map_or(0, |w| w.len()));
            let start = Instant::now();
            let Ok(Some((len, b))) = self.part(srv, host, id, at, most) else {
                (now, in_vain) = ((now + 1) % hosts.len(), in_vain + 1);
                continue;
            };
            in_vain = 0;
            most = ((b.len() as f64 * PACE.as_secs_f64() / start.elapsed().as_secs_f64().max(1e-6)) as u64).clamp(SMALL_PART, PART);
            let w = new.get_or_insert_with(|| srv.db.blobs.begin_as(*id));
            w.add(&b)?;
            if w.len() == len {
                new.take().unwrap().finish()?;
                return Ok(true);
            }
            if b.is_empty() || w.len() > len {
                return err(INTERNAL_ERROR, format!("the content of a file is not the same on all members: {host} has {len} bytes of {}", crate::base::hash::hex(id)));
            }
        }
        Ok(false)
    }
}
struct Taken<'a>(&'a Shared, Id);
impl Drop for Taken<'_> {
    fn drop(&mut self) {
        self.0.lacks.lock().unwrap().taken.remove(&self.1);
        self.0.news.notify_all();
    }
}

// ---- what this member lacks ----

fn cards(srv: &Server) -> Vec<Arc<Coll>> {
    srv.db.catalog().map_or(vec![], |all| CARDS.iter().filter_map(|n| all.colls.get(*n).cloned()).collect())
}
/// The blobs that a card names.
fn named(card: &[u8]) -> impl Iterator<Item = Id> {
    get(card, b"c").into_iter().flat_map(|c| c.items()).filter_map(|p| id_of(&get(p.v, b"i")?))
}
impl Shared {
    /// These changes came with the log: remembers the blobs that their cards name and that are not here.
    pub(super) fn saw(&self, srv: &Server, recs: &[Rec]) {
        for c in cards(srv) {
            for r in recs.iter().filter(|r| r.coll == c.id && matches!(r.kind, PUT | PATCH)) {
                let place = (r.coll, r.rid);
                if r.kind == PUT {
                    self.lack(srv, place, r.data);
                } else if let Some(d) = c.read().doc(&srv.db.log, r.rid) {
                    self.lack(srv, place, d);
                }
            }
        }
    }
    fn lack(&self, srv: &Server, card: Place, d: &[u8]) {
        let none: Vec<Id> = named(d).filter(|i| srv.db.blobs.len(i).is_none()).collect();
        if !none.is_empty() {
            let mut l = self.lacks.lock().unwrap();
            for id in none {
                let lack = l.now.entry(id).or_insert_with(|| Lack { cards: vec![], pause: AGAIN.0 });
                lack.cards.retain(|c| *c != card);
                lack.cards.push(card);
            }
            drop(l);
            self.news.notify_all();
        }
    }
    /// Looks through all cards.
    fn look(&self, srv: &Server) {
        for c in cards(srv) {
            let mut last: Option<u32> = None;
            loop {
                let d = c.read();
                let start = last.map_or(0, |r| (d.ids.from_start(r) + 1).max(0) as usize);
                let end = d.ids.len().min(start + RUN);
                for i in start..end {
                    let rid = d.ids.at(i as i64);
                    if let Some(card) = d.doc(&srv.db.log, rid) {
                        self.lack(srv, (c.id, rid), card);
                    }
                    last = Some(rid);
                }
                if start >= end || srv.quit.load(Acquire) {
                    break;
                }
            }
        }
        self.lacks.lock().unwrap().looked = true;
    }
    /// The next blob to fetch. The caller says with `done` what came of it.
    fn next(&self) -> Option<(Id, Lack)> {
        let mut l = self.lacks.lock().unwrap();
        let now = Instant::now();
        while let Some(e) = l.later.first_entry().filter(|e| e.key().0 <= now) {
            let ((_, id), lack) = e.remove_entry();
            l.add(id, lack);
        }
        let next = l.now.pop_last();
        l.going += next.is_some() as usize;
        next
    }
    fn done(&self, id: Id, lack: Lack, here: bool) {
        let mut l = self.lacks.lock().unwrap();
        l.going -= 1;
        if here {
            return;
        }
        if l.now.contains_key(&id) {
            return l.add(id, lack); // (another card has come to name it meanwhile)
        }
        l.later.insert((Instant::now() + lack.pause, id), Lack { pause: (lack.pause * 2).min(AGAIN.1), ..lack });
    }
    /// Fetches what is lacking, for as long as the server runs.
    fn work(&self, r: &Repl, srv: &Server) {
        while !srv.quit.load(Acquire) {
            let Some((id, lack)) = self.next() else {
                self.rest(|l| !l.now.is_empty());
                continue;
            };
            // the file may have been replaced or deleted since. A member that may save the changes fetches it all the same, as long as
            // somebody has it: the backup has the changes that named it
            let all = cards(srv);
            let names = |(coll, rid): &Place| all.iter().find(|c| c.id == *coll).is_some_and(|c| c.read().doc(&srv.db.log, *rid).is_some_and(|d| named(d).any(|i| i == id)));
            let wanted = lack.cards.iter().rev().any(names);
            let heir = srv.db.blobs.is_heir();
            let here = !wanted && !heir
                || self.bring(r, srv, &id, None, false).unwrap_or_else(|e| {
                    eprintln!("replication: cannot store the content of a file: {}", e.in_log());
                    // (a full disk stays full for a while)
                    std::thread::sleep(Duration::from_secs(1));
                    false
                });
            // (of one that no file has any more, there may be no copy left)
            let gone = !here && !wanted && lack.pause >= GIVE_UP;
            if gone {
                report::say('W', "BACKUP", &format!("the content of a file that has been replaced or deleted since is on no member any more, so the backup lacks it ({})", crate::base::hash::hex(&id)));
            }
            self.done(id, lack, here || gone);
        }
    }
    /// Waits for a moment, or until something is so.
    fn rest(&self, until: impl Fn(&Lacks) -> bool) {
        let l = self.lacks.lock().unwrap();
        drop(self.news.wait_timeout_while(l, SOON * 4, |l| !until(l)).unwrap());
    }
    /// For replSetGetStatus: nothing, if this member has everything.
    pub(super) fn put(&self, o: &mut Vec<u8>) {
        let l = self.lacks.lock().unwrap();
        let missing = l.now.len() + l.later.len() + l.going;
        if missing > 0 || !l.looked {
            let d = o.begin_el(DOC, b"files");
            o.int("missing", missing as i64);
            o.bool("looking", !l.looked);
            o.end(d);
        }
    }
}
impl Repl {
    /// Gets the content of files that this member lacks, for as long as the server runs.
    pub(super) fn fill(&self, srv: &Arc<Server>) {
        let f = &self.files;
        let go = || !srv.quit.load(Acquire);
        // (during a first copy there is nothing to look at: the process starts over after it)
        while go() && !(self.several() && matches!(self.lock().role, Role::Primary | Role::Secondary)) {
            f.rest(|_| false);
        }
        f.look(srv);
        // a server without files gets no threads for them
        while go() && f.lacks.lock().unwrap().now.is_empty() {
            f.rest(|l| !l.now.is_empty());
        }
        std::thread::scope(|s| {
            for _ in 1..FETCHES {
                _ = std::thread::Builder::new().name("files".into()).stack_size(1 << 20).spawn_scoped(s, || f.work(self, srv));
            }
            f.work(self, srv);
        });
    }
}

// ---- reading what is not here ----

/// Reads bytes from..to of a blob: here, and from another member what this one doesn't have yet or can't read any more. None: nobody has it.
pub fn read(srv: &Arc<Server>, id: &Id, from: u64, to: u64) -> Option<Far> {
    let here = srv.db.blobs.read(id, from, to);
    let mut host = String::new();
    if here.is_none() {
        let r = srv.repl.as_ref().filter(|r| r.several())?;
        let has = |h: &String| r.files.part(srv, h, id, 0, 0).ok().flatten().is_some_and(|(len, _)| to <= len);
        host = r.holders(None).into_iter().find(has)?;
    }
    Some(Far { srv: srv.clone(), here, host, id: *id, from, to, buf: io::Cursor::default() })
}
/// Bytes of a blob, wherever they are.
pub struct Far {
    srv: Arc<Server>,
    /// As long as this member can read it.
    here: Option<Reader>,
    /// Who had it when the reading began. Empty: this one.
    host: String,
    id: Id,
    from: u64,
    to: u64,
    buf: io::Cursor<Vec<u8>>,
}
impl Far {
    /// The next bytes: from here, if the blob has come meanwhile or only a piece of it is damaged, or from whoever has it now.
    fn more(&self) -> Option<Vec<u8>> {
        let most = PART.min(self.to - self.from);
        if let Some(mut r) = self.srv.db.blobs.read(&self.id, self.from, self.from + most) {
            let mut b = vec![];
            // (what comes before the damage is good)
            if r.read_to_end(&mut b).is_ok() || !b.is_empty() {
                return Some(b);
            }
        }
        let r = self.srv.repl.as_ref().filter(|r| r.several())?;
        let ask = |h: &str| r.files.part(&self.srv, h, &self.id, self.from, most).ok().flatten().map(|p| p.1).filter(|b| !b.is_empty());
        // (a member may be away for a moment)
        (0..5).find_map(|i| {
            std::thread::sleep(Duration::from_millis(200) * i);
            Some(&self.host).filter(|h| !h.is_empty()).and_then(|h| ask(h)).or_else(|| r.holders(None).iter().find_map(|h| ask(h)))
        })
    }
}
impl Read for Far {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let mut why = None;
        if let Some(r) = &mut self.here {
            match r.read(b) {
                Ok(n) => {
                    self.from += n as u64;
                    return Ok(n);
                }
                Err(e) => why = Some(e),
            }
            self.here = None;
        }
        if self.buf.position() == self.buf.get_ref().len() as u64 && self.from < self.to && !b.is_empty() {
            let new = self.more().ok_or_else(|| why.unwrap_or_else(|| io::Error::other("no member has the rest of this file any more")))?;
            self.from += new.len() as u64;
            self.buf = io::Cursor::new(new);
        }
        self.buf.read(b)
    }
}
/// Does this member still lack content that its cards name, or not know that yet?
pub fn lacks(srv: &Server) -> bool {
    srv.repl.as_ref().filter(|r| r.several()).is_some_and(|r| {
        let l = r.files.lacks.lock().unwrap();
        !l.looked || l.going + l.now.len() + l.later.len() > 0
    })
}
/// How many contents of files this member lacks that its cards name. None: it is in no set with others, or doesn't know yet.
pub fn missing(srv: &Server) -> Option<usize> {
    let r = srv.repl.as_ref().filter(|r| r.several())?;
    let l = r.files.lacks.lock().unwrap();
    l.looked.then_some(l.now.len() + l.later.len() + l.going)
}
/// Can what this member has be so old that it must not be given out? It hasn't had all that the primary has for a while.
pub fn too_old(srv: &Server) -> bool {
    srv.repl.as_ref().is_some_and(|r| r.lock().too_old())
}
/// The member that takes writes, if this one doesn't. An empty name: nobody knows of one.
pub fn elsewhere(srv: &Server) -> Option<String> {
    let r = srv.repl.as_ref().filter(|r| !r.primary())?;
    Some(r.primary_host().unwrap_or_default())
}
