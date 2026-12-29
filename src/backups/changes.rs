//! Saves the changes to an archive, seconds after they were made.
use crate::backups::archive::{Archive, Line, Part, wrong};
use crate::backups::keeper::{Keeper, note};
use crate::backups::writer::Writer;
use crate::base::clock::now_ms;
use crate::base::cluster_part;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::member::order;
use crate::replication::records::{self, Place};
use crate::replication::role::Role;
use crate::storage::log::{NOTE, Rec, Stamp};
use crate::storage::oplog;
use crate::types::bson::*;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// Bytes of records in one object, about.
pub(super) const PART: usize = 8 << 20;
/// Which archive this data directory has been saved to.
pub(super) const KNOWN: &str = "saved-to";
/// Where the writer is.
pub(super) struct At {
    pub(super) archive: Arc<Archive>,
    pub(super) line: String,
    /// The last record that is saved.
    pub(super) done: Stamp,
    /// Where the log goes on behind it.
    pub(super) next: (u64, u64),
}
impl Keeper {
    /// Saves the changes for as long as the server runs.
    /// Saves the changes for as long as the server runs.
    pub(super) fn follow(&self, srv: &Server) {
        let (mut at, mut told, mut wait) = (None, None, Duration::ZERO);
        let mut writer = Writer::default();
        loop {
            let last = self.over.load(Acquire); // one more round, for what came last
            match self.round(srv, &mut at, &mut writer) {
                Ok(waits) => {
                    if told.take().is_some() {
                        say('I', "BACKUP", &format!("the backup in {} goes on", self.plan.to));
                    }
                    let mut s = self.status.lock().unwrap();
                    (s.error, s.waits, wait) = (None, waits, Duration::ZERO);
                }
                Err(e) => {
                    // the place may be another one when it is back
                    at = None;
                    *self.at.lock().unwrap() = None;
                    self.status.lock().unwrap().error = Some(e.msg.clone());
                    self.failed(&e.msg, &mut told);
                    wait = (wait * 2).clamp(Duration::from_secs(1), Duration::from_secs(60));
                }
            }
            if last {
                return;
            }
            self.nap(wait.max(Duration::from_secs(self.plan.every)));
        }
    }
    /// Opens the archive, or begins one.
    pub(super) fn archive(&self, srv: &Server) -> io::Result<Arc<Archive>> {
        let known = srv.db.dir.join(KNOWN);
        let was = std::fs::read_to_string(&known).unwrap_or_default();
        let (id, to) = was.split_once('\n').unwrap_or(("", ""));
        let a = match Archive::open(&self.plan.to, self.plan.key.clone())? {
            Some(a) => a,
            None if to == self.plan.to => {
                return Err(wrong(format!(
                    "{} is empty, but this server has saved to it before. See whether its disk is mounted. If the backup is to begin anew there, delete the file {}",
                    self.plan.to,
                    known.display()
                )));
            }
            None => Archive::begin(&self.plan.to, self.plan.key.clone())?,
        };
        if (id, to) != (&a.id, &self.plan.to) {
            note(&known, format!("{}\n{}", a.id, self.plan.to).as_bytes())?;
        }
        Ok(Arc::new(a))
    }
    /// Saves what is new. Returns why there is nothing to do, if it is not that all is done.
    pub(super) fn round(&self, srv: &Server, at: &mut Option<At>, writer: &mut Writer) -> Res<Option<String>> {
        let log = &srv.db.log;
        let set = match &srv.repl {
            None => None,
            Some(r) => match r.standing() {
                None => return Ok(Some("the replica set has not been started: run rs.initiate()".into())),
                Some(s) if !s.role.whole() => return Ok(Some(format!("this member is in state {}", s.role.name()))),
                Some(s) => Some((s.id, s.name, s.role == Role::Primary)),
            },
        };
        let archive = match at {
            Some(a) => a.archive.clone(),
            None => self.archive(srv)?,
        };
        let now = now_ms();
        // (whether this member saves or another one: the secondaries can't)
        if cluster_part::part() != cluster_part::Part::None && log.can_write() && now - log.last().wall >= self.plan.every as i64 * 1000 {
            // The sets of a cluster are restored to one and the same moment. Of one where nothing changes only a record tells
            // that there is nothing more before it. (Should this one be deposed just now, the next primary does it.)
            let _ = log.put(NOTE, 0, 0, &oplog::notice("noop write so that the backup knows the time"));
            log.ask_sync(log.written());
        }
        // what is not on this disk yet may be gone after a power cut, and what no majority has after a failover
        let newest = log.last().ts;
        let limit = if set.is_some() { log.durable().ts.min(srv.db.committed.load(Acquire)) } else { 0 };
        if at.is_none() {
            let (id, name, primary) = set.clone().unwrap_or_default();
            let Some(line) = self.line(srv, &archive, &id, &name, limit, primary)? else { return Ok(Some("this member lacks what another one has saved already".into())) };
            self.last_full.store(archive.fulls(&line.line)?.last().map_or(0, |f| f.wall), Release);
            self.status.lock().unwrap().full = self.last_full.load(Acquire);
            *at = Some(line);
        }
        let at = at.as_mut().unwrap();
        let several = srv.repl.as_ref().is_some_and(|r| r.several());
        if several && !writer.mine(srv, at, set.as_ref().is_some_and(|s| s.2))? {
            *self.at.lock().unwrap() = None;
            let other = writer.host.clone();
            // where it goes on from is looked for again when it is this one's turn
            let r = at.archive.told(&at.line);
            self.status.lock().unwrap().upto = r;
            at.next = (0, 0);
            return Ok(Some(format!("{other} saves the changes of this replica set")));
        }
        if at.next == (0, 0) && set.is_some() {
            // others have written meanwhile
            let parts = archive.parts(&at.line)?;
            let end = parts.iter().map(|p| p.to).max_by_key(order).unwrap_or(at.done);
            if order(&end) > order(&at.done) {
                at.done = end;
            }
            match records::place(log, &at.done) {
                Place::Here(p) => at.next = p,
                _ if at.done.ts > limit => return Ok(Some("this member lacks what another one has saved already".into())),
                _ => self.skip(srv, at, limit)?,
            }
        }
        if set.is_some() {
            while at.done.ts < limit {
                let Some((d, to, next)) = self.collect(srv, at, limit)? else { break };
                archive.vault.put(&Part::name(&at.line, &at.done, &to), &mut &d[..])?;
                self.status.lock().unwrap().sent += d.len() as u64;
                (at.done, at.next) = (to, next);
                *self.at.lock().unwrap() = Some((archive.clone(), at.line.clone(), at.done));
            }
        }
        *self.at.lock().unwrap() = Some((archive.clone(), at.line.clone(), at.done));
        let full = self.last_full.load(Acquire);
        let upto = match () {
            // without a log only full backups save anything, and without a full backup changes are of no use
            _ if set.is_none() || full == 0 => full,
            _ if at.done.ts >= newest => now,
            // the rest is not on the disk yet, or no majority has it
            _ => ((at.done.ts >> 32) as i64 * 1000).max(self.status.lock().unwrap().upto),
        };
        writer.sign(srv, at, upto)?;
        self.status.lock().unwrap().upto = upto;
        Ok((full == 0).then(|| "the first full backup is not done yet, and nothing can be restored without one".into()))
    }
    /// The records after what is saved, and where they end.
    #[allow(clippy::type_complexity)]
    pub(super) fn collect(&self, srv: &Server, at: &mut At, limit: u64) -> Res<Option<(Vec<u8>, Stamp, (u64, u64))>> {
        let log = &srv.db.log;
        let still = log.reading.read().unwrap();
        let (mut out, mut whole, mut bad) = (vec![], None, None);
        let mut next = at.next;
        let there = log.walk(&mut next, &mut |off, r| {
            let Some(s) = r.stamp() else { return true }; // copies the cleaner has made
            // (the parts of a group may be older than the end of it, which is what counts)
            if s.ts > limit || whole.as_ref().is_some_and(|w: &(usize, Stamp, (u64, u64))| w.0 == out.len()) && out.len() >= PART {
                return false;
            }
            if !log.intact(off) {
                bad = Some(off);
                return false;
            }
            records::put_rec(&mut out, r);
            if !r.part {
                whole = Some((out.len(), s, (log.info(off).seq.load(Acquire), off % crate::storage::log::SEG + r.size)));
            }
            true
        });
        drop(still);
        if let Some((n, to, next)) = whole {
            out.truncate(n);
            return Ok(Some((out, to, next)));
        }
        if let Some(off) = bad {
            return err(DAMAGED, srv.db.told(off));
        }
        if !there {
            // cleaned away since the last round
            self.skip(srv, at, limit)?;
        }
        Ok(None)
    }
    /// The log no longer has what comes after the last change saved. It goes on from now, behind a gap that only a new full
    /// backup closes.
    pub(super) fn skip(&self, srv: &Server, at: &mut At, limit: u64) -> Res<()> {
        let was = at.done;
        (at.done, at.next) = end_of(srv, limit);
        say(
            'W',
            "BACKUP",
            &format!(
                "the log of changes no longer goes back to {}, where the backup in {} ended. No moment between then and the next full backup can be restored. A larger --oplogSize gives more time",
                when(&was),
                self.plan.to
            ),
        );
        self.ask.store(true, Release);
        Ok(())
    }
    /// Is the last record that is saved the one that the log has with this optime? An older state of the data that comes back
    /// and is written to within the same second takes the same optimes again. The time in the record is more exact.
    pub(super) fn same(&self, srv: &Server, a: &Archive, last: Option<&Part>) -> Res<bool> {
        let Some(p) = last else { return Ok(true) };
        let mut b = vec![];
        match a.vault.get(&p.name).and_then(|mut r| r.read_to_end(&mut b)) {
            // a damaged one says nothing, and is told of by verify
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(true),
            r => _ = r?,
        }
        let recs = records::get_recs(&b)?;
        Ok(recs.last().and_then(|r| r.stamp()).is_none_or(|s| crate::backups::forward::same(&srv.db.log, &s)))
    }
    /// Finds the line that holds this server's past, or begins a new one. None: the server lacks something that others have saved.
    pub(super) fn line(&self, srv: &Server, a: &Arc<Archive>, set: &[u8], name: &str, limit: u64, primary: bool) -> Res<Option<At>> {
        // a server without a set has nothing but its directory to know itself by
        let mut own = set.to_vec();
        if own.is_empty() {
            let file = srv.db.dir.join("archive-id");
            own = match std::fs::read(&file) {
                Ok(b) if b.len() == 12 => b,
                _ => {
                    let id = crate::types::bson::new_oid();
                    note(&file, &id)?;
                    id.to_vec()
                }
            };
        }
        let lines = a.lines()?;
        let mine: Vec<&Line> = lines.iter().filter(|l| l.set == own).collect();
        if let Some(l) = mine.last() {
            if set.is_empty() {
                return Ok(Some(At { archive: a.clone(), line: l.id.clone(), done: STAMP0, next: (0, 0) }));
            }
            let last = a.parts(&l.id)?.pop();
            let end = last.as_ref().map(|p| p.to).or(a.fulls(&l.id)?.last().map(|f| f.end));
            let at = |done, next| Ok(Some(At { archive: a.clone(), line: l.id.clone(), done, next }));
            match end {
                None => {
                    let (done, next) = end_of(srv, limit);
                    return at(done, next);
                }
                Some(e) => match records::place(&srv.db.log, &e) {
                    Place::Here(p) if self.same(srv, a, last.as_ref())? => return at(e, p),
                    Place::Gone => {
                        let mut v = At { archive: a.clone(), line: l.id.clone(), done: e, next: (0, 0) };
                        self.skip(srv, &mut v, limit)?;
                        return Ok(Some(v));
                    }
                    // a secondary may only be late
                    Place::Differs if e.ts > srv.db.log.last().ts && srv.repl.as_ref().is_some_and(|r| r.several()) && !primary => return Ok(None),
                    _ => say(
                        'W',
                        "BACKUP",
                        &format!("this database does not have all that the backup in {} holds of it: an older state must have come back. The backup keeps that, and begins a new line for what comes now", self.plan.to),
                    ),
                },
            }
        }
        let id = format!("{}-{}", crate::base::hash::hex(&own), mine.len() + 1);
        let d = doc(|o| {
            o.bin("set", 0, &own);
            o.str("name", name);
            o.str("host", &srv.host());
            o.date("began", now_ms());
            match cluster_part::part() {
                cluster_part::Part::Config => o.str("part", "config"),
                cluster_part::Part::Shard => o.str("part", "shard"),
                _ => {}
            }
        });
        a.vault.put_doc(&format!("lines/{id}/about"), &d)?;
        let (done, next) = if set.is_empty() { (STAMP0, (0, 0)) } else { end_of(srv, limit) };
        say('I', "BACKUP", &format!("begins to save this database in {}", self.plan.to));
        Ok(Some(At { archive: a.clone(), line: id, done, next }))
    }
}
pub(super) const STAMP0: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };
pub(super) fn when(s: &Stamp) -> String {
    crate::types::date_format::iso((s.ts >> 32) as i64 * 1000, "Z").unwrap_or_default()
}
/// The last whole group of records that is not newer than `limit`, and where the log goes on behind it.
pub(super) fn end_of(srv: &Server, limit: u64) -> (Stamp, (u64, u64)) {
    let log = &srv.db.log;
    let _still = log.reading.read().unwrap();
    let (mut at, mut end) = (log.seek(limit.saturating_sub(1)), None);
    log.walk(&mut at, &mut |off, r: &Rec| match r.stamp() {
        Some(s) if s.ts > limit => false,
        Some(s) => {
            if !r.part {
                end = Some((s, (log.info(off).seq.load(Acquire), off % crate::storage::log::SEG + r.size)));
            }
            true
        }
        None => true,
    });
    drop(_still);
    end.unwrap_or_else(|| {
        let (seq, s) = log.bottom();
        (s, log.first_of(seq))
    })
}
