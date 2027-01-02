//! The copy of everything that a new member begins with.
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::peer::Peer;
use crate::replication::again::start_over;
use crate::replication::copied::Copied;
use crate::replication::kept::Copying;
use crate::replication::member::{get_stamp, order};
use crate::replication::pull::{Ask, BATCH, Source};
use crate::replication::records::{Arrived, get_recs, recs_of};
use crate::replication::repl::Repl;
use crate::storage::log::{NOTE, PUT, Stamp};
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// How long a first copy goes on before it gets the log as well, if it has not got so many bytes before.
const LOG_EVERY: Duration = Duration::from_secs(1);
/// How long a first copy waits for a source that does not answer, at least and at most. The source keeps the log for it a little longer.
const PATIENT: (Duration, Duration) = (Duration::from_secs(15), Duration::from_secs(540));

impl Repl {
    /// Copies everything: the documents as they are met, and the log from where that began. Whatever changed in between, the
    /// newest record of each document wins when the files are read, which is what happens in the end. Comes back only with an error, as
    /// long as nothing has been written; else the process starts over.
    pub(super) fn first_copy(&self, srv: &Arc<Server>, src: &Source, peer: &mut Peer) -> Res<()> {
        let db = &srv.db;
        let set = |c: Copying| self.update(&mut self.lock(), |k| k.copying = c);
        if !db.log.empty() || !db.catalog()?.colls.is_empty() {
            // data from before this server was a member, or half a copy
            let half = self.lock().kept.copying == Copying::Half;
            set(if half { Copying::Half } else { Copying::Aside })?;
            start_over(srv, "making way for a copy of the set's data");
        }
        // (written now, because a copy may fail for a disk without any room)
        let tries = self.lock().kept.tries;
        self.update(&mut self.lock(), |k| (k.copying, k.tries) = (Copying::Half, tries + 1))?;
        eprintln!("replication: copying everything from {}", src.host);
        let began = Instant::now();
        let process = process_of(peer)?;
        let mut copy = FirstCopy { repl: self, srv, src, peer, process, began, after: NOTHING, arrived: Arrived::default(), copied: Copied::default(), documents: 0 };
        let first = copy.documents_of(0, 0)?;
        let begin = get_stamp(&first, "at");
        let catalog = opt_doc(&first, "catalog");
        db.log.begin_after(begin)?;
        db.import(catalog, begin.ts)?;
        for part in crate::storage::txn::in_parts(opt_doc(&first, "sessions")) {
            db.log.keep(NOTE, 0, 0, &part)?;
        }
        copy.after = begin;
        let end = match copy.everything(catalog, begin) {
            Ok(end) => end,
            Err(e) => {
                let why = format!("the first copy from {} failed: {}", src.host, e.in_log());
                self.rest(srv, &why, rest_after(tries))?;
                start_over(srv, &why)
            }
        };
        db.log.sync();
        // Whoever is primary had all that this member can have confirmed before it lost its data, and has said so with its first entry of the term:
        // a copy that goes up to there has it all. So has one that has as much as all others. Otherwise a primary has to show it first.
        let whole = {
            let st = self.lock();
            st.vouched(&end) || st.primary_up() && st.primary.is_some_and(|p| st.others[p].host == src.host) && i64::from(end.term) == st.kept.term
        };
        self.update(&mut self.lock(), |k| (k.copying, k.copied, k.tries, k.led, k.unsure) = (Copying::No, Some(end.ts), 0, false, !whole))?;
        start_over(srv, &format!("copied {} documents", copy.documents))
    }
    /// Waits before another copy, which costs the others as much as this one did, and tells the set why.
    fn rest(&self, srv: &Server, why: &str, long: Duration) -> Res<()> {
        eprintln!("replication: {why}; trying again in {} s", long.as_secs());
        let mut st = self.lock();
        st.copies.failed = Some(why.into());
        self.beat_now(&mut st);
        drop(st);
        let began = Instant::now();
        while began.elapsed() < long {
            if srv.quit.load(Acquire) {
                return err(INTERRUPTED_AT_SHUTDOWN, "the server is shutting down");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}
/// How long to wait after a first copy that failed, when so many have before it: each time twice as long, and never more than five minutes.
fn rest_after(tries: i64) -> Duration {
    Duration::from_secs((1 << tries.clamp(0, 9)).min(300))
}
const NOTHING: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };

/// A first copy that is going on.
struct FirstCopy<'a> {
    repl: &'a Repl,
    srv: &'a Server,
    src: &'a Source,
    peer: &'a mut Peer,
    /// The process that it began with. Another one there may have undone changes.
    process: [u8; 12],
    began: Instant,
    /// The log is here up to this record.
    after: Stamp,
    arrived: Arrived,
    copied: Copied,
    /// How many have been copied.
    documents: u64,
}
impl FirstCopy<'_> {
    /// Asks for the documents of a collection behind a record id, or with 0 for what comes before all collections.
    fn documents_of(&mut self, coll: i64, from: i64) -> Res<Vec<u8>> {
        let b = doc(|o| {
            o.i64("_copyData", coll);
            if let Some(c) = &self.repl.lock().kept.config {
                c.put_id(o);
            }
            o.i64("from", from);
            o.i64("id", self.src.id);
            o.str("$db", "admin");
        });
        self.peer.call_while(&b, Duration::from_secs(60), &|| !self.srv.quit.load(Acquire))
    }
    /// Copies the documents of all collections, and the log up to the end of that. Returns that end.
    fn everything(&mut self, catalog: &[u8], begin: Stamp) -> Res<Stamp> {
        let db = &self.srv.db;
        let mut upto = begin;
        // the log comes now and then, as after each of many small collections it would take as long as they do
        let (mut drained, mut fresh) = (Instant::now(), 0);
        for e in get(catalog, b"colls").iter().flat_map(|a| a.items()) {
            let (id, mut from) = (opt_int(e.v, "id", 0), -1);
            loop {
                // Never ask for this ahead, while records of the log are on their way or not yet written. Of a document's records
                // the last one in the files wins, so a copy from before a change, written behind it, undoes the change, and
                // nothing notices: a version that sent its requests ahead lost data in this way.
                let d = self.with_patience(|c| c.documents_of(id, from))?;
                for r in get_recs(recs_of(&d)?)? {
                    r.sound()?;
                    let off = db.log.keep(PUT, r.coll, r.rid, r.data)?;
                    self.copied.document(&db.log, &r, off, Some(opt_int(&d, "asof", i64::MAX) as u64));
                    self.documents += 1;
                }
                upto = get_stamp(&d, "last");
                fresh += d.len();
                if fresh >= BATCH || drained.elapsed() >= LOG_EVERY {
                    self.log_up_to(&upto)?;
                    (drained, fresh) = (Instant::now(), 0);
                }
                from = opt_int(&d, "next", -1);
                if from < 0 {
                    break;
                }
            }
        }
        self.log_up_to(&upto)?;
        Ok(upto)
    }
    /// Gets the log up to a record. It goes along with the documents, so that the other's does not move on too far.
    fn log_up_to(&mut self, upto: &Stamp) -> Res<()> {
        let log = &self.srv.db.log;
        loop {
            let d = self.with_patience(|c| {
                let ask = Ask { me: c.src.id, after: c.after, skip: c.arrived.skip, wait: Duration::ZERO, moves: None };
                c.repl.ask_for(c.srv, c.peer, &ask)
            })?;
            match opt_str(&d, "verdict") {
                Some("again") => continue,
                Some(v) => return err(INTERNAL_ERROR, format!("the log moved on meanwhile ({v})")),
                None => {}
            }
            let more = recs_of(&d)?;
            let copied = &mut self.copied;
            let last = self.arrived.take(more, |recs| {
                for group in recs.split_inclusive(|r| !r.part) {
                    copied.records(log, group)?;
                }
                Ok(recs.last().and_then(|r| r.stamp()))
            })?;
            self.after = last.unwrap_or(self.after);
            self.copied.reached(self.after.ts);
            if order(&self.after) >= order(upto) {
                return Ok(());
            }
            if more.is_empty() {
                std::thread::sleep(Duration::from_millis(5)); // the end of a transaction is being written
            }
        }
    }
    /// Asks until there is an answer. A broken connection is no reason to begin again: the source keeps what this member needs next, for as
    /// long as it runs.
    fn with_patience(&mut self, ask: impl Fn(&mut Self) -> Res<Vec<u8>>) -> Res<Vec<u8>> {
        loop {
            match ask(self) {
                Err(e) if e.code == HOST_UNREACHABLE && !self.srv.quit.load(Acquire) => self.connect_again(e)?,
                r => return r,
            }
        }
    }
    fn connect_again(&mut self, e: Err) -> Res<()> {
        let since = Instant::now();
        eprintln!("replication: the first copy waits for {}: {}", self.src.host, e.in_log());
        // no longer than the copy has taken so far, as another member may be there to begin again with
        let most = self.began.elapsed().clamp(PATIENT.0, PATIENT.1);
        while since.elapsed() < most && !self.srv.quit.load(Acquire) {
            std::thread::sleep(Duration::from_millis(200));
            let Ok(mut new) = Peer::dial(&self.src.host, Duration::from_secs(5)) else { continue };
            match process_of(&mut new) {
                Ok(id) if id == self.process => {
                    new.patient = true;
                    *self.peer = new;
                    eprintln!("replication: the first copy goes on after {} s", since.elapsed().as_secs());
                    return Ok(());
                }
                Ok(_) => return err(INTERNAL_ERROR, "it has started again meanwhile"), // and may have undone changes
                Err(_) => {}
            }
        }
        Err(e)
    }
}
/// Which process answers there? It is another one after a restart.
fn process_of(p: &mut Peer) -> Res<[u8; 12]> {
    let d = p.call(
        &doc(|o| {
            o.i32("_isSelf", 1);
            o.str("$db", "admin");
        }),
        Duration::from_secs(5),
    )?;
    get(&d, b"id").and_then(|e| e.v.try_into().ok()).map_or_else(|| err(INTERNAL_ERROR, "it does not say which process it is"), Ok)
}
