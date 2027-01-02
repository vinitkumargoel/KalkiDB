//! Saves the changes to an archive, seconds after they were made.
use crate::backups::archive::{Archive, BACK, Back, cluster_of, Leap, Line, Part, TRIES, UNTIL, show_place, wrong};
use crate::backups::cluster::{KNOWN as LIST, shards_known};
use crate::backups::keeper::{Keeper, Reach, Told, write_own};
use crate::backups::moment::{second_of, time};
use crate::backups::restore::brought_back;
use crate::backups::vault::{self, Vault};
use crate::backups::volumes::Sender;
use crate::backups::writer::Writer;
use crate::base::clock::now_ms;
use crate::base::cluster_part;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::member::order;
use crate::replication::records::{self, Place};
use crate::replication::repl::Standing;
use crate::replication::role::Role;
use crate::storage::log::{NOTE, Rec, SEG, Stamp, WAVERS};
use crate::storage::oplog;
use crate::types::bson::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Bytes of records in one object, about.
const PART: usize = 8 << 20;
/// Which archive this data directory has been saved to.
const KNOWN: &str = "saved-to";
/// What a server without a replica set knows itself by in an archive.
const OWN_ID: &str = "archive-id";
const STAMP0: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };
/// So long files are sent before the changes get their turn again. Much less than another member waits before it takes over (writer.rs).
const TURN: Duration = Duration::from_secs(if cfg!(feature = "tiny-segments") { 1 } else { 3 });
/// Where a log goes on, as `Log::walk` takes it.
type Next = (u64, u64);
/// It has to be looked for.
const NOWHERE: Next = (0, 0);
/// How often room is made in a place that takes nothing.
const TRIM: Duration = Duration::from_secs(60);
const LACKS: &str = "this member lacks what another one has saved already";

/// Where the thread is.
pub(super) struct At {
    pub(super) archive: Arc<Archive>,
    pub(super) line: String,
    /// The last record that is saved.
    pub(super) done: Stamp,
    /// Where the log goes on behind it.
    next: Next,
    /// The changes are ahead of the stored files, whose content is there up to this one. None: they are not.
    pub(super) whole: Option<Stamp>,
    /// Brings the stored files that the changes name.
    files: Option<Sender>,
    /// What config servers have last noted of the shards there are.
    shards: Option<Vec<u8>>,
    /// Up to this optime that was so.
    right: u64,
    /// The line has just been begun, and doesn't say yet which cluster it is of. And when that was tried last.
    fresh: Option<Option<Instant>>,
}
impl At {
    fn reach(&self) -> Reach {
        Reach { archive: self.archive.clone(), line: self.line.clone(), done: self.done }
    }
}
/// So many seconds may a member be behind the primary, and say that all is saved.
const BEHIND: u64 = 10;
/// Why nothing more is saved in this round.
enum Halt {
    /// Nothing is wrong, but something else has to come first.
    Waits(String),
    Fails(Err),
}
impl<E: Into<Err>> From<E> for Halt {
    fn from(e: E) -> Halt {
        Halt::Fails(e.into())
    }
}
/// Records of the log, in whole groups.
struct Found {
    records: Vec<u8>,
    /// The last of them.
    to: Stamp,
    next: Next,
    /// Where the clock was set back: the change, and what it said for the one before.
    leaps: Vec<(Stamp, i64)>,
}

/// The thread that saves the changes.
pub(super) struct Follower<'a> {
    keeper: &'a Keeper,
    srv: &'a Server,
    at: Option<At>,
    writer: Writer,
    /// When it last saw that the place still holds what was saved before, and when it last made room there because something failed.
    looked: Instant,
    /// When it was last looked who else saves there, and what each of them had written then.
    near: Option<(Instant, HashMap<String, Vec<u8>>)>,
    /// Those that the log has told of.
    told: Vec<String>,
    trimmed: Option<Instant>,
}
impl<'a> Follower<'a> {
    pub(super) fn new(keeper: &'a Keeper, srv: &'a Server) -> Follower<'a> {
        Follower { keeper, srv, at: None, writer: Writer::default(), looked: Instant::now(), near: None, told: vec![], trimmed: None }
    }
    /// Saves the changes for as long as the server runs.
    pub(super) fn run(mut self) {
        let k = self.keeper;
        let (mut told, mut wait) = (Told::default(), Duration::ZERO);
        // from the first moment on, no volume goes that has not been saved (volumes/send.rs)
        if self.srv.repl.is_some() {
            self.srv.db.blobs.make_heir();
            self.srv.db.blobs.hold(Some(HashMap::new()));
        }
        loop {
            let last = k.is_over(); // one more round, for what came last
            match self.round() {
                Err(Halt::Fails(e)) => {
                    // (first of all, as what follows asks the place again, and may wait as long once more)
                    k.note(|s| s.error = Some(e.msg.clone()));
                    // it may be that the place is full, and that it holds much that is too old
                    if let Some(at) = self.at.as_ref().filter(|_| self.trimmed.is_none_or(|t| t.elapsed() > TRIM) && !last) {
                        self.trimmed = Some(Instant::now());
                        super::full::make_room(k, self.srv, &at.archive, &at.line, false);
                    }
                    // the place may be another one when it is back
                    self.at = None;
                    k.set_reach(None);
                    told.failed(&k.plan, &e.msg);
                    wait = (wait * 2).clamp(Duration::from_secs(1), Duration::from_secs(60));
                }
                r => {
                    if told.forget() {
                        say('I', "BACKUP", &format!("the backup in {} goes on", k.plan.to));
                    }
                    let waits = if let Err(Halt::Waits(m)) = r { Some(m) } else { None };
                    k.note(|s| (s.error, s.waits) = (None, waits));
                    wait = Duration::ZERO;
                }
            }
            if last {
                return;
            }
            // (there is more to do)
            let behind = self.at.as_ref().is_some_and(|a| a.whole.is_some() && a.files.is_some());
            k.nap(if behind { Duration::from_millis(10) } else { wait.max(Duration::from_secs(k.plan.every)) });
        }
    }
    /// Saves what is new.
    fn round(&mut self) -> Result<(), Halt> {
        let (k, srv) = (self.keeper, self.srv);
        let set = standing(srv)?;
        // what is written into a place that has lost the rest could never be brought back
        let often = Duration::from_secs((10 * k.plan.every).clamp(5, 60));
        if let Some(a) = self.at.as_ref().filter(|_| self.looked.elapsed() > often) {
            a.archive.still(&a.line)?;
            self.looked = Instant::now();
        }
        let archive = match &self.at {
            Some(a) => a.archive.clone(),
            None => open(k, srv)?,
        };
        let now = now_ms();
        if cluster_part::part() != cluster_part::Part::None {
            tell_time(srv, now, k.plan.every);
        }
        // what is not on this disk yet may be gone after a power cut, and what no majority has after a failover
        let own = srv.db.log.last().ts;
        let limit = if set.is_some() { srv.db.log.durable().ts.min(srv.db.committed()) } else { 0 };
        let primary = set.as_ref().is_some_and(|s| s.role == Role::Primary);
        let at = match &mut self.at {
            Some(a) => a,
            None => {
                let line = Finding { keeper: k, srv, archive: &archive, limit, primary }.line(set.as_ref())?;
                let fulls = archive.fulls(&line.line)?;
                let full = fulls.last().map_or(0, |f| f.wall);
                k.note(|s| s.full = full);
                if set.is_some() && full > 0 && k.status().gap.is_none() {
                    // an earlier run may have left a gap that no full backup has closed yet
                    let end = super::archive::spans(&fulls, &archive.parts(&line.line)?).last().map_or(0, |s| if s.to.ts < line.done.ts { second_of(&s.to) } else { 0 });
                    if end > 0 {
                        k.note(|s| s.gap = Some((end, now)));
                        k.ask_full();
                    }
                }
                self.looked = Instant::now();
                self.at.insert(line)
            }
        };
        if srv.repl.as_ref().is_some_and(|r| r.several()) && !self.writer.is_me(srv, at, primary)? {
            k.set_reach(None);
            // where it goes on from is looked for again when it is this one's turn
            (at.next, at.files, at.whole, at.shards) = (NOWHERE, None, None, None);
            srv.db.blobs.hold(None);
            let upto = archive.told(&at.line);
            k.note(|s| (s.upto, s.changes, s.left) = (upto, 0, 0));
            return Err(Halt::Waits(format!("{} saves the changes of this replica set", self.writer.other())));
        }
        if set.is_some() {
            if at.next == NOWHERE {
                find_next(k, srv, at, limit, &mut self.writer)?;
            }
            if cluster_part::part() == cluster_part::Part::Config {
                // (first of all, so that no change is saved from after the last look at the shards)
                note_shards(srv, at)?;
            }
            if at.files.is_none() {
                // as long as it is not known what of them is there
                k.reuse(true);
                srv.db.blobs.hold(Some(HashMap::new()));
                at.whole = at.archive.whole(&at.line);
                let upto = at.archive.told(&at.line);
                k.note(|s| s.upto = s.upto.max(upto));
            }
            if at.whole.is_some() {
                // files take long now, and the changes don't wait for them
                save(k, srv, at, limit)?;
            }
            // `limit` was read before: what the changes up to it name is in the volumes now
            let sent = send_files(k, srv, at);
            let was = at.whole;
            at.whole = if matches!(sent, Ok(true)) { None } else { was.or(Some(at.done)) };
            if at.whole.is_some() && was.is_none() {
                // first of all the archive has to say so
                self.writer.write(srv, at, 0)?;
            }
            save(k, srv, at, limit)?;
            if at.whole.is_none() && was.is_some() {
                self.writer.forget();
            }
            sent?;
        }
        k.set_reach(Some(at.reach()));
        if self.near.as_ref().is_none_or(|n| n.0.elapsed() > NEAR) {
            let now = near(at)?;
            // (whoever has written something since the last look is there)
            let busy = |id: &String, d: &Vec<u8>| self.near.as_ref().is_some_and(|n| n.1.get(id).is_some_and(|had| had != d));
            for id in now.iter().filter(|(id, d)| busy(id, d)).map(|x| x.0) {
                if !self.told.contains(id) {
                    say('W', "BACKUP", &format!("another database is being saved in {} as well: the line {id}. Each replica set needs a place of its own, and a server that was only started to try a restore needs none", k.plan.to));
                    self.told.push(id.clone());
                }
            }
            self.near = Some((Instant::now(), now));
        }
        if cluster_part::part() != cluster_part::Part::None {
            note_cluster(srv, at, set.as_ref());
        }
        let s = k.status();
        // (the primary may have much more than this member, and then it isn't all)
        let behind = srv.repl.as_ref().is_some_and(|r| r.newest() >> 32 > (own >> 32) + BEHIND);
        let upto = match () {
            // without a log only full backups save anything, and without a full backup changes are of no use
            _ if set.is_none() || s.full == 0 => s.full,
            _ if at.whole.is_some() => s.upto,
            // (a secondary may know a card some moments before it has the content)
            _ if crate::replication::files::lacks(srv) => s.upto,
            _ if at.done.ts >= own && !behind => now,
            // the rest is not on the disk yet, or no majority has it
            _ => second_of(&at.done).max(s.upto),
        };
        let gap = s.gap.filter(|g| s.full <= g.1);
        let upto = gap.map_or(upto, |g| upto.min(g.0));
        self.writer.sign(srv, at, upto)?;
        let changes = if at.done.ts >= own && !behind { now } else { second_of(&at.done).max(s.changes) };
        k.note(|s| s.gap = s.gap.filter(|g| s.full <= g.1));
        k.note(|s| (s.upto, s.changes) = (upto, if set.is_some() { changes } else { 0 }));
        if s.full == 0 {
            return Err(Halt::Waits("the first full backup is not done yet, and nothing can be restored without one".into()));
        }
        if let Some(g) = gap {
            return Err(Halt::Waits(format!("changes after {} are missing, and nothing later can be restored before the next full backup is done", time(g.0))));
        }
        Ok(())
    }
}
/// How often it looks who else saves there.
const NEAR: Duration = Duration::from_secs(if cfg!(feature = "tiny-segments") { 5 } else { 300 });
/// What those say who save other lines than this one.
fn near(at: &At) -> io::Result<HashMap<String, Vec<u8>>> {
    let v = &at.archive.vault;
    let all = v.place.groups("lines/")?.into_iter().filter(|l| *l != at.line);
    Ok(all.filter_map(|l| Some((l.clone(), v.get_doc(&crate::backups::archive::writer_of(&l)).ok()?))).collect())
}
/// What this server is in its replica set. None: it has none.
fn standing(srv: &Server) -> Result<Option<Standing>, Halt> {
    let Some(r) = &srv.repl else { return Ok(None) };
    match r.standing() {
        None => Err(Halt::Waits("the replica set has not been started: run rs.initiate()".into())),
        Some(s) if !s.role.whole() => Err(Halt::Waits(format!("this member is in state {}", s.role.name()))),
        s => Ok(s),
    }
}
/// The sets of a cluster are restored to one and the same moment. Of one where nothing changes only a record tells that there is
/// nothing more before it. (Should this one be deposed just now, the next primary does it.)
fn tell_time(srv: &Server, now: i64, every: u64) {
    const WHY: &str = "noop write so that the backup knows the time";
    let log = &srv.db.log;
    let quiet = |secs: u64| (now - log.last().wall).abs() >= secs as i64 * 1000;
    if log.can_write() {
        if quiet(every) {
            let _ = log.put(NOTE, 0, 0, &oplog::notice(WHY));
            log.ask_sync(log.written());
        }
        return;
    }
    // (the primary may have no place to save to, and then it doesn't think of this)
    if quiet(every * 3)
        && let Some(host) = srv.repl.as_ref().and_then(|r| r.primary_host())
    {
        let note = doc(|o| {
            o.i32("appendOplogNote", 1);
            o.doc("data", &doc(|o| o.str("msg", WHY)));
            o.str("$db", "admin");
        });
        const MOST: Duration = Duration::from_secs(2);
        // (whether it does shows in the log that comes from it)
        _ = crate::network::peer::Peer::dial(&host, MOST).and_then(|mut p| p.call_while(&note, MOST, &|| !crate::base::stop::stopped()));
    }
}
/// Notes of a line that has just begun which cluster it is of: the id that its config servers have as a set. When a whole cluster is brought back
/// they get another one, and so the lines that began together then know each other.
fn note_cluster(srv: &Server, at: &mut At, own: Option<&Standing>) {
    const AGAIN: Duration = Duration::from_secs(10);
    if !at.fresh.is_some_and(|t| t.is_none_or(|t| t.elapsed() > AGAIN)) {
        return;
    }
    at.fresh = Some(Some(Instant::now()));
    let id = if cluster_part::part() == cluster_part::Part::Config {
        own.map(|s| s.id.clone())
    } else {
        let ask = doc(|o| {
            o.i32("replSetGetConfig", 1);
            o.str("$db", "admin");
        });
        // (where they can't be asked now they can later)
        let d = srv.mesh.as_ref().and_then(|m| m.config().ok()?.ask(&ask, Duration::from_secs(2)).ok());
        d.and_then(|d| get(opt_doc(opt_doc(&d, "config"), "settings"), b"replicaSetId").map(|e| e.v.to_vec()))
    };
    let Some(id) = id.filter(|i| !i.is_empty()) else { return };
    if at.archive.vault.put_doc(&cluster_of(&at.line), &doc(|o| o.bin("config", 0, &id))).is_ok() {
        at.fresh = None;
    }
}
/// Opens the archive, or begins one.
fn open(k: &Keeper, srv: &Server) -> io::Result<Arc<Archive>> {
    let plan = &k.plan;
    let known = srv.db.dir.join(KNOWN);
    let was = std::fs::read_to_string(&known).unwrap_or_default();
    let (id, to) = was.split_once('\n').unwrap_or(("", ""));
    if !was.is_empty() && to == plan.to || plan.key.is_none() {
        // (it is known already, or there is no secret to note)
    } else {
        Archive::settle(&Vault { place: vault::open(&plan.to)?, key: plan.key.clone() })?;
    }
    let a = match Archive::open(&plan.to, plan.key.clone())? {
        Some(a) => a,
        None if to == plan.to => {
            return Err(wrong(format!("{} is empty, but this server has saved to it before. See whether its disk is mounted. If the backup is to begin anew there, delete the file {}", plan.to, known.display())));
        }
        None => Archive::begin(&plan.to, plan.key.clone())?,
    };
    if (id, to) != (&a.id, &plan.to) {
        write_own(&known, format!("{}\n{}", a.id, plan.to).as_bytes())?;
    }
    Ok(Arc::new(a))
}
/// Looks where the log goes on behind what is saved: others have written meanwhile.
fn find_next(k: &Keeper, srv: &Server, at: &mut At, limit: u64, writer: &mut Writer) -> Result<(), Halt> {
    let parts = at.archive.parts(&at.line)?;
    let end = parts.iter().map(|p| p.to).max_by_key(order).unwrap_or(at.done);
    if order(&end) > order(&at.done) {
        at.done = end;
    }
    match records::place(&srv.db.log, &at.done) {
        Place::Here(p) => at.next = p,
        _ if at.done.ts > limit => return Err(Halt::Waits(LACKS.into())),
        Place::Gone if writer.give_up(srv, at)? => return Err(Halt::Waits("this member's log no longer goes back to what is saved: another member is asked to go on".into())),
        _ => skip(k, srv, at, limit),
    }
    Ok(())
}
/// Sends what is new of the stored files, for a while. True: that was all.
fn send_files(k: &Keeper, srv: &Server, at: &mut At) -> Result<bool, Halt> {
    let sent = (|| {
        if at.files.is_none() {
            at.files = Some(Sender::open(k, srv, &at.archive, &at.line, at.done, at.whole)?);
        }
        let files = at.files.as_mut().unwrap();
        srv.db.blobs.hold(Some(files.sent()));
        let r = files.send(k, srv, at.done, Some(Instant::now() + TURN));
        srv.db.blobs.hold(Some(files.sent()));
        r
    })();
    match sent {
        Err(_) if k.is_late() => Err(Halt::Waits("the server stops".into())),
        r => Ok(r?),
    }
}
/// Writes down which shards the cluster has, when that is not what was last said: one may come and go between two full backups, and whoever brings
/// back a moment has to know whose data belongs to it (common.rs).
fn note_shards(srv: &Server, at: &mut At) -> Res<()> {
    let before = srv.db.log.last().ts;
    let now = doc(|o| shards_known(o, &srv.db));
    if at.shards.is_none() {
        // (whoever saved up to here has looked before)
        at.right = at.done.ts;
        let last = at.archive.shard_lists(&at.line)?.pop();
        // (one that is damaged is as good as none)
        at.shards = Some(last.and_then(|l| at.archive.vault.get_doc(&l.1).ok()).unwrap_or_else(|| EMPTY.to_vec()));
    }
    if at.shards.as_ref().is_none_or(|l| get(l, LIST.as_bytes()).map(|l| l.v) != get(&now, LIST.as_bytes()).map(|l| l.v)) {
        let list = doc(|o| {
            iter(&now).for_each(|e| o.el(&e));
            o.raw(TS, UNTIL.as_bytes(), &at.right.to_le_bytes());
        });
        at.archive.vault.put_doc(&format!("lines/{}/shards/{}", at.line, show_place(&srv.db.log.last())), &list)?;
        at.shards = Some(list);
    }
    at.right = at.right.max(before);
    Ok(())
}
/// Saves all that there is up to `limit`.
fn save(k: &Keeper, srv: &Server, at: &mut At, limit: u64) -> Res<()> {
    while at.done.ts < limit && at.next != NOWHERE {
        let Some(f) = collect(srv, at, limit)? else { break };
        for (s, before) in &f.leaps {
            at.archive.vault.put_doc(&Leap::name(&at.line, s, *before, s.wall), &doc(|o| o.date("before", *before)))?;
        }
        at.archive.vault.put(&Part::name(&at.line, &at.done, &f.to), &mut &f.records[..])?;
        k.note(|s| s.sent += f.records.len() as u64);
        (at.done, at.next) = (f.to, f.next);
        // (no full backup before it is known which volumes hold the files)
        if at.files.is_some() {
            k.set_reach(Some(at.reach()));
        }
    }
    Ok(())
}
/// The records after what is saved.
fn collect(srv: &Server, at: &mut At, limit: u64) -> Res<Option<Found>> {
    let log = &srv.db.log;
    // (a name in the archive has no clock time, and the log may no longer have that change)
    let mut wall = if at.done.wall != 0 { at.done.wall } else { oplog::find(log, at.done.ts, |r| r.stamp().map(|s| s.wall)).unwrap_or(0) };
    let mut leaps = vec![];
    let still = log.reading.read().unwrap();
    // `whole`: how many bytes are of whole groups, the last record of those, and what comes behind it
    let (mut out, mut whole, mut bad) = (vec![], None::<(usize, Stamp, Next)>, None);
    let mut next = at.next;
    let there = log.walk(&mut next, &mut |off, r| {
        let Some(s) = r.stamp() else { return true }; // copies the cleaner has made
        // (the parts of a group may be older than the end of it, which is what counts)
        if s.ts > limit || out.len() >= PART && whole.is_some_and(|w| w.0 == out.len()) {
            return false;
        }
        if !log.intact(off) {
            bad = Some(off);
            return false;
        }
        records::put_rec(&mut out, r);
        if wall > s.wall + WAVERS {
            leaps.push((s, wall));
        }
        wall = s.wall;
        if !r.part {
            whole = Some((out.len(), s, (log.info(off).seq.load(Acquire), off % SEG + r.size)));
        }
        true
    });
    drop(still);
    if let Some((n, to, next)) = whole {
        out.truncate(n);
        leaps.retain(|l| l.0.ts <= to.ts);
        return Ok(Some(Found { records: out, to, next, leaps }));
    }
    if let Some(off) = bad {
        return err(DAMAGED, srv.db.told(off));
    }
    if !there {
        // cleaned away since the last round: the next one looks who can go on
        at.next = NOWHERE;
    }
    Ok(None)
}
/// The log no longer has what comes after the last change saved. It goes on from now, behind a gap that only a new full
/// backup closes.
fn skip(k: &Keeper, srv: &Server, at: &mut At, limit: u64) {
    let was = at.done;
    (at.done, at.next) = end_of(srv, limit);
    say(
        'W',
        "BACKUP",
        &format!(
            "the log of changes no longer goes back to {}, where the backup in {} ended. No moment between then and the next full backup can be restored. A larger --oplogSize gives more time",
            time(second_of(&was)),
            k.plan.to
        ),
    );
    let since = second_of(&was);
    k.note(|s| s.gap = Some((s.gap.map_or(since, |g| g.0.min(since)), now_ms())));
    k.ask_full();
}
/// The last whole group of records that is not newer than `limit`, and where the log goes on behind it.
fn end_of(srv: &Server, limit: u64) -> (Stamp, Next) {
    let log = &srv.db.log;
    let still = log.reading.read().unwrap();
    let (mut at, mut end) = (log.seek(limit.saturating_sub(1)), None);
    log.walk(&mut at, &mut |off, r: &Rec| match r.stamp() {
        Some(s) if s.ts > limit => false,
        Some(s) => {
            if !r.part {
                end = Some((s, (log.info(off).seq.load(Acquire), off % SEG + r.size)));
            }
            true
        }
        None => true,
    });
    drop(still);
    end.unwrap_or_else(|| {
        let (seq, s) = log.bottom();
        (s, log.first_of(seq))
    })
}

/// Looks for the line that holds this server's past.
struct Finding<'a> {
    keeper: &'a Keeper,
    srv: &'a Server,
    archive: &'a Arc<Archive>,
    /// Nothing newer than this is saved.
    limit: u64,
    primary: bool,
}
impl Finding<'_> {
    fn at(&self, line: String, done: Stamp, next: Next) -> At {
        At { archive: self.archive.clone(), line, done, next, whole: None, files: None, shards: None, right: 0, fresh: None }
    }
    /// Finds the line, or begins a new one. It waits if the server lacks something that others have saved.
    fn line(&self, set: Option<&Standing>) -> Result<At, Halt> {
        let own = match set {
            Some(s) => s.id.clone(),
            None => own_id(self.srv)?,
        };
        // (asked for first: what another member begins from now on has the number that this one would take)
        let vault = &self.archive.vault;
        let there = vault.place.groups("lines/")?;
        let mut lines = self.archive.lines()?;
        let name = format!("{}-", crate::base::hash::hex(&own));
        if self.srv.repl.as_ref().is_some_and(|r| r.several()) && there.iter().any(|g| g.starts_with(&name) && !lines.iter().any(|l| l.id == *g)) {
            // (another member may be about to write what says whose it is)
            std::thread::sleep(crate::backups::writer::SURE);
            lines = self.archive.lines()?;
        }
        let mine: Vec<&Line> = lines.iter().filter(|l| l.set == own).collect();
        if let Some(l) = mine.last() {
            if set.is_none() {
                return Ok(self.at(l.id.clone(), STAMP0, NOWHERE));
            }
            if let Some(at) = self.go_on(l)? {
                return Ok(at);
            }
        }
        // (one that can't be read has its number all the same, and nothing may be written into it)
        let last = there.iter().filter_map(|g| g.strip_prefix(&name)?.parse::<u64>().ok()).max().unwrap_or(0);
        let id = format!("{name}{}", last + 1);
        let (done, next) = if set.is_some() { end_of(self.srv, self.limit) } else { (STAMP0, NOWHERE) };
        let (file, about) = (format!("lines/{id}/about"), self.about(done.ts, &own, set.map_or("", |s| &s.name), &lines, mine.last().and_then(|l| l.back.clone())));
        let first = vault.place.put_new(&file, &vault.sealed(&file, &about)?)?;
        if self.srv.repl.as_ref().is_some_and(|r| r.several()) {
            // where the place can't tell whether it was there already, the last one has it
            std::thread::sleep(crate::backups::writer::SURE);
            if !first || vault.get_doc(&file)? != about {
                return Err(Halt::Waits("another member has just begun to save this replica set".into()));
            }
        }
        say('I', "BACKUP", &format!("begins to save this database in {}", self.keeper.plan.to));
        Ok(At { fresh: Some(None), ..self.at(id, done, next) })
    }
    /// Where to go on in a line of this set. None: it holds another past than this server.
    fn go_on(&self, l: &Line) -> Result<Option<At>, Halt> {
        let (srv, a) = (self.srv, self.archive);
        let last = a.parts(&l.id)?.pop();
        let Some(end) = last.as_ref().map(|p| p.to).or(a.fulls(&l.id)?.last().map(|f| f.end)) else {
            let (done, next) = end_of(srv, self.limit);
            return Ok(Some(self.at(l.id.clone(), done, next)));
        };
        match records::place(&srv.db.log, &end) {
            Place::Here(p) if self.is_same(last.as_ref())? => return Ok(Some(self.at(l.id.clone(), end, p))),
            // (whoever saves looks whether another member can go on)
            Place::Gone => return Ok(Some(self.at(l.id.clone(), end, NOWHERE))),
            // a secondary may only be late
            Place::Differs if end.ts > srv.db.log.last().ts && srv.repl.as_ref().is_some_and(|r| r.several()) && !self.primary => return Err(Halt::Waits(LACKS.into())),
            _ => {}
        }
        say(
            'W',
            "BACKUP",
            &format!("this database does not have all that the backup in {} holds of it: an older state must have come back. The backup keeps that, and begins a new line for what comes now", self.keeper.plan.to),
        );
        Ok(None)
    }
    /// Is the last record that is saved the one that the log has with this optime? An older state of the data that comes back
    /// and is written to within the same second takes the same optimes again. The time in the record is more exact.
    fn is_same(&self, last: Option<&Part>) -> Res<bool> {
        let Some(p) = last else { return Ok(true) };
        let mut b = vec![];
        match self.archive.vault.get(&p.name).and_then(|mut r| r.read_to_end(&mut b)) {
            // a damaged one says nothing, and is told of by verify
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(true),
            r => _ = r?,
        }
        let recs = records::get_recs(&b)?;
        Ok(recs.last().and_then(|r| r.stamp()).is_none_or(|s| records::same_time(&self.srv.db.log, &s)))
    }
    fn about(&self, first: u64, own: &[u8], name: &str, lines: &[Line], before: Option<Vec<Back>>) -> Vec<u8> {
        let back = brought_back(&self.srv.db.dir).or(before).unwrap_or_default();
        doc(|o| {
            o.i64("number", 1 + lines.iter().map(|l| l.number).max().unwrap_or(0) as i64);
            o.raw(ARRAY, BACK.as_bytes(), &V::array(back.iter().map(|b| V::new(TS, &b.to.to_le_bytes()).owned())).b);
            if back.iter().any(|b| b.again > 1) {
                o.raw(ARRAY, TRIES.as_bytes(), &V::array(back.iter().map(|b| V::i32(b.again as i32))).b);
            }
            o.raw(TS, b"first", &first.to_le_bytes());
            o.str("archive", &self.archive.id);
            o.bin("set", 0, own);
            o.str("name", name);
            o.str("host", &self.srv.host());
            o.date("began", now_ms());
            match cluster_part::part() {
                cluster_part::Part::Config => o.str("part", "config"),
                cluster_part::Part::Shard => o.str("part", "shard"),
                _ => {}
            }
        })
    }
}
/// A server without a set has nothing but its directory to know itself by.
fn own_id(srv: &Server) -> io::Result<Vec<u8>> {
    let file = srv.db.dir.join(OWN_ID);
    match std::fs::read(&file) {
        Ok(b) if b.len() == 12 => Ok(b),
        _ => {
            let id = new_oid();
            write_own(&file, &id)?;
            Ok(id.to_vec())
        }
    }
}
