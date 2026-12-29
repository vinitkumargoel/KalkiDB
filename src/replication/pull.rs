//! How a member gets the records it lacks from another: the thread that asks for them, the commands that hand them out, going back
//! to the last common record after a failover, and the copy of everything a new member begins with.
use crate::replication::replay::Applier;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server};
use crate::base::err::*;
use crate::base::clock::now_ms;
use crate::storage::log::{DEL, LEAST, Log, NOTE, PATCH, PUT, Patched, Rec, Stamp, Tells, splice};
use crate::replication::member::{get_stamp, order, put_stamp};
use crate::network::peer::Peer;
use crate::replication::repl::{repl, Repl, Role, State};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Bytes of records in one answer, about.
const BATCH: usize = 4 << 20;
/// How long a first copy goes on before it gets the log as well, if it has not got so many bytes before.
const LOG_EVERY: Duration = Duration::from_secs(1);
/// Bytes of documents that are kept at hand during a first copy because small changes to them come in.
const HOT: usize = 64 << 20;
/// How long a first copy waits for a source that does not answer, at least and at most. The source keeps the log for it a little longer.
const PATIENT: (Duration, Duration) = (Duration::from_secs(15), Duration::from_secs(540));
/// Records at the end of the log that are compared at once to find the last common one.
const COMPARE: usize = 100_000;
/// Milliseconds to another member from which on questions to it stay open, see `ask_for`. Test builds do it with all.
const FAR: i64 = if cfg!(feature = "tiny-segments") { 0 } else { 1 };
/// Behind records on their way: kind (and whether more of its group follow), collection, record id, sizes of document and trailer.
const HEAD: usize = 20;
/// Set in the size of a document if there is only what is new in it. Older versions take that for damage, and not for something else.
const SMALL: u32 = 1 << 31;

pub fn put_rec(o: &mut Vec<u8>, r: &Rec) {
    let small = r.kind == PATCH;
    let data = if small { splice::without_patch(r.data) } else { r.data };
    for n in [r.kind | (r.part as u32) << 8, r.coll, r.rid, data.len() as u32 | if small { SMALL } else { 0 }, r.tail.len() as u32] {
        o.extend_from_slice(&n.to_le_bytes());
    }
    o.extend_from_slice(data);
    o.extend_from_slice(r.tail);
}
pub fn get_recs(mut b: &[u8]) -> Res<Vec<Rec<'_>>> {
    let mut v = vec![];
    while !b.is_empty() {
        let cut = || Err { code: INTERNAL_ERROR, msg: "records from another member are damaged".into(), extra: vec![] };
        let h = b.get(..HEAD).ok_or_else(cut)?;
        let (k, n, t) = (rd32(h), (rd32(&h[12..]) & !SMALL) as usize, rd32(&h[16..]) as usize);
        let data = b.get(HEAD..HEAD + n).ok_or_else(cut)?;
        let tail = b.get(HEAD + n..HEAD + n + t).ok_or_else(cut)?;
        v.push(Rec { kind: k & 3, coll: rd32(&h[4..]), rid: rd32(&h[8..]), data, tail, part: k >> 8 != 0, size: crate::storage::log::rec_size(n + if t > 0 { t + 4 } else { 0 }) });
        b = &b[HEAD + n + t..];
    }
    Ok(v)
}
fn put_recs(o: &mut Vec<u8>, b: &[u8]) {
    o.bin("recs", 0, b);
    o.i64("sum", hash_bytes(9, b) as i64);
}
fn recs_of(d: &[u8]) -> Res<&[u8]> {
    let b = get(d, b"recs").filter(|e| e.t == BIN).and_then(|e| e.v.get(5..)).unwrap_or(&[]);
    if hash_bytes(9, b) != opt_int(d, "sum", 0) as u64 {
        return err(INTERNAL_ERROR, "records from another member were damaged on the way");
    }
    Ok(b)
}

// ---- the member that hands them out ----

/// Where a member that asks again and again will go on: behind this optime and so many records, at this place in the log.
#[derive(Clone, Copy)]
pub struct Mark {
    after: (u32, u64),
    skip: usize,
    at: (u64, u64),
}
pub enum Place {
    Here((u64, u64)),
    /// The log no longer goes back that far.
    Gone,
    /// There is no such record here.
    Differs,
}
/// Finds the end of the record with this optime.
pub fn place(log: &Log, after: &Stamp) -> Place {
    let (seq, before) = log.bottom();
    let mut at = log.seek(after.ts.saturating_sub(1));
    if at.0 <= seq {
        if before.ts > after.ts {
            return Place::Gone;
        }
        if at.0 < seq {
            at = log.first_of(seq);
        }
        if order(&before) == order(after) {
            return Place::Here(log.first_of(seq));
        }
    }
    let mut found = None;
    let there = log.walk(&mut at, &mut |off, r| match r.stamp() {
        Some(s) if s.ts == after.ts => {
            if s.term == after.term && !r.part {
                found = Some((log.info(off).seq.load(Acquire), off % crate::storage::log::SEG + r.size));
            }
            true
        }
        Some(s) => s.ts < after.ts,
        None => true,
    });
    match found {
        Some(p) => Place::Here(p),
        None if !there => Place::Gone,
        None => Place::Differs,
    }
}
/// Hands out the records after an optime, and waits for new ones if there are none.
pub fn pull(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let (srv, b) = (cx.srv, cx.body);
    let log = &srv.db.log;
    let (who, after, skip, known) = (opt_int(b, "id", -1), get_stamp(b, "after"), opt_int(b, "skip", 0) as usize, opt_int(b, "known", 0) as u64);
    {
        let mut st = r.lock();
        st.see_term(r, srv, opt_int(b, "term", -1));
        if !matches!(st.role, Role::Primary | Role::Secondary | Role::Recovering) || log.last().ts == 0 {
            return err(NOT_READY, format!("this member has nothing to copy: it is in state {}", st.role.name()));
        }
    }
    let _still = log.reading.read().unwrap();
    let mark = r.marks.lock().unwrap().get(&who).copied().filter(|m| m.after == order(&after) && m.skip == skip);
    let mut out = vec![];
    let mut broken = None;
    let mut verdict = "";
    let mut next = Mark { after: order(&after), skip, at: (0, 0) };
    if order(&log.last()) < order(&after) {
        verdict = "behind";
    } else {
        let (at, mut pass) = match mark {
            Some(m) => (Some(m.at), 0),
            None => match place(log, &after) {
                Place::Here(p) => (Some(p), skip),
                Place::Gone => (verdict = "gone", (None, 0)).1,
                Place::Differs => (verdict = "differs", (None, 0)).1,
            },
        };
        if let Some(mut at) = at {
            let there = log.walk(&mut at, &mut |off, r| {
                let Some(s) = r.stamp() else { return true }; // copies the cleaner has made
                if pass > 0 {
                    pass -= 1;
                    return true;
                }
                if out.len() >= BATCH {
                    return false;
                }
                if !log.intact(off) {
                    broken = Some(off);
                    return false;
                }
                put_rec(&mut out, r);
                if r.part { next.skip += 1 } else { (next.after, next.skip) = (order(&s), 0) }
                true
            });
            next.at = at;
            if let Some(off) = broken.filter(|_| out.is_empty()) {
                drop(_still);
                return err(DAMAGED, srv.db.told(off));
            }
            if !there {
                r.marks.lock().unwrap().remove(&who);
                verdict = "again";
            }
        }
    }
    drop(_still);
    let safe = srv.db.committed.load(Acquire);
    let most = Duration::from_millis(opt_int(b, "wait", 0).max(0) as u64);
    if verdict.is_empty() {
        r.marks.lock().unwrap().insert(who, next);
        // (only who has finished its copy waits for more)
        srv.db.copies_on(who, next.at.0, out.is_empty() && !most.is_zero());
        if out.is_empty()
            && safe <= known
            && !most.is_zero()
            && let Some(e) = cx.later(most)
        {
            return Err(e);
        }
    }
    let st = r.lock();
    if !verdict.is_empty() {
        o.str("verdict", verdict);
    }
    put_recs(o, &out);
    o.i64("safe", safe as i64);
    put_stamp(o, "last", &log.last());
    o.i64("term", st.kept.term);
    if let (true, Some(p), Some(c)) = (st.primary_up(), st.primary, &st.kept.config) {
        o.i64("primaryId", c.members[p].id);
    }
    Ok(())
}
/// The commit point in an answer to `pull` that has nothing else to tell. The member that gets it is still where it was, so its
/// next request would differ in nothing but that.
pub fn only_news(body: &[u8], reply: &[u8]) -> Option<u64> {
    let asked = iter(body).next().is_some_and(|e| e.key == b"_pullRecords") && opt_int(body, "wait", 0) > 0;
    let none = asked && get(reply, b"verdict").is_none() && get(reply, b"recs").is_some_and(|e| e.v.len() == 5);
    let safe = none.then(|| opt_int(reply, "safe", 0) as u64)?;
    (safe > opt_int(body, "known", 0) as u64).then_some(safe)
}
/// Finds the newest of the given records that is here too.
pub fn common(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    repl(cx)?;
    let log = &cx.srv.db.log;
    // oldest first: optime and term
    let list: Vec<(u64, u32)> = get(cx.body, b"at").and_then(|e| e.v.get(5..)).unwrap_or(&[]).chunks_exact(12).map(|b| (rd64(b), rd32(&b[8..]))).collect();
    let Some(first) = list.first() else { return Ok(()) };
    let (_, before) = log.bottom();
    let mut found = list.iter().rev().find(|x| **x == (before.ts, before.term)).copied();
    let _still = log.reading.read().unwrap();
    let mut n = 0;
    let mut at = log.seek(first.0.saturating_sub(1));
    log.walk(&mut at, &mut |_, r| {
        let Some(s) = r.stamp() else { return true };
        while n < list.len() && list[n].0 < s.ts {
            n += 1;
        }
        if n < list.len() && list[n] == (s.ts, s.term) {
            found = found.max(Some(list[n]));
        }
        n < list.len()
    });
    if let Some((ts, term)) = found {
        put_stamp(o, "last", &Stamp { ts, term, wall: 0, flags: 0 });
    }
    Ok(())
}
/// Hands out everything there is, for a new member: first the catalog, then the documents of one collection after the other.
pub fn copy(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let db = &cx.srv.db;
    if !r.lock().whole() || db.log.last().ts == 0 {
        return err(NOT_READY, "this member has nothing to copy");
    }
    let Some(id) = cx.arg.as_i64().filter(|n| *n > 0) else {
        let who = opt_int(cx.body, "id", -1);
        if who >= 0 {
            db.copying(who, db.log.here().0);
        }
        let sessions = db.sessions.export(); // before the optime: what they do after it is in the log
        let (cat, at) = db.export()?;
        o.doc("catalog", &cat);
        put_stamp(o, "at", &at);
        o.doc("sessions", &sessions);
        return Ok(());
    };
    let c = db.catalog()?.colls.values().find(|c| c.id as i64 == id).cloned();
    let mut out = vec![];
    let mut next = -1;
    let mut asof = 0;
    if let Some(c) = c {
        let d = c.look()?;
        asof = db.log.last().ts; // nothing changes the collection while it is locked
        let from = opt_int(cx.body, "from", -1);
        let start = if from < 0 { 0 } else { (d.ids.from_start(from as u32) + 1).max(0) as usize };
        for p in start..d.ids.len() {
            let rid = d.ids.at(p as i64);
            let Some(doc) = d.doc(&db.log, rid) else { continue };
            // the copy would get a checksum of its own, and pass for intact
            if let Some(off) = d.ids.off(rid).filter(|o| !db.log.intact(*o)) {
                drop(d);
                return err(DAMAGED, format!("{} Replace or delete it first", db.told(off)));
            }
            put_rec(&mut out, &Rec { kind: PUT, coll: c.id, rid, data: doc, size: 0, tail: &[], part: false });
            if out.len() >= BATCH {
                next = rid as i64;
                break;
            }
        }
    }
    put_recs(o, &out);
    o.i64("next", next);
    o.i64("asof", asof as i64);
    put_stamp(o, "last", &db.log.last());
    Ok(())
}

// ---- the member that asks ----

/// Starts this process over: what is on disk is all that counts. The clients connect again.
pub fn start_over(srv: &Server, why: &str) -> ! {
    if crate::base::report::is_inside() {
        crate::base::fail::stop(format_args!("replication has to start over: {why}")); // the process is not ours
    }
    srv.db.log.sync();
    again(why)
}
/// The same for a process that has not opened its data.
pub fn again(why: &str) -> ! {
    eprintln!("replication: starting over: {why}");
    crate::commands::diary::stop("starting over");
    let mut args = std::env::args_os();
    let name = args.next().unwrap_or_default();
    let e = crate::base::sys::again(crate::base::sys::program(), name, args);
    crate::base::fail::stop(format_args!("cannot start over: {e}"))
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
struct Source {
    id: i64,
    host: String,
    moves: u64,
}
impl Repl {
    /// Picks the member to copy from. None: there is nobody, or no need.
    fn source(&self, srv: &Server, st: &mut State) -> Option<Source> {
        let (c, me) = (st.kept.config.as_ref()?, st.me?);
        let catching = st.role == Role::Primary && st.catching.is_some();
        if c.members[me].arbiter || st.stuck.is_some() || !(catching || matches!(st.role, Role::Secondary | Role::Startup2 | Role::Recovering)) {
            return None;
        }
        let (mine, limit, now) = (order(&srv.db.log.last()), st.timeout(), Instant::now());
        let own = &c.members[me].host;
        let good = |i: usize, strict: bool| {
            let x = &st.others[i];
            let m = &c.members[i];
            i != me && !m.arbiter && x.up(limit) && matches!(x.role, Role::Primary | Role::Secondary) && x.avoid.is_none_or(|t| t <= now) && (x.role == Role::Primary && !catching || order(&x.applied) > mine && x.source != *own) && !(strict && (m.hidden && !c.members[me].hidden || m.delay > c.members[me].delay))
        };
        let far = |strict: bool| (0..c.members.len()).filter(|&i| good(i, strict)).max_by_key(|&i| (order(&st.others[i].applied), -st.others[i].ping));
        let i = if catching {
            Some(st.catching.as_ref().unwrap().from).filter(|&i| good(i, false)).or_else(|| far(false))
        } else {
            let asked = st.asked.as_ref().and_then(|h| c.members.iter().position(|m| m.host == *h)).filter(|&i| good(i, false));
            let first = st.primary.filter(|&p| p != me && good(p, false));
            asked.or(first).or_else(|| if c.chaining || st.primary.is_none() { far(true).or_else(|| far(false)) } else { None })
        }?;
        Some(Source { id: c.members[me].id, host: c.members[i].host.clone(), moves: self.moves.load(Acquire) })
    }
    /// Copies from others for as long as the server runs.
    pub fn follow(&self, srv: &Arc<Server>) {
        let mut said = String::new();
        while !srv.quit.load(Acquire) {
            let src = {
                let mut st = self.lock();
                let s = self.source(srv, &mut st);
                let host = s.as_ref().map(|s| s.host.clone());
                if st.source != host {
                    st.source = host;
                    self.tell(&mut st);
                }
                let Some(s) = s else {
                    drop(self.news.wait_timeout(st, Duration::from_millis(100)).unwrap());
                    continue;
                };
                s
            };
            let limit = self.lock().timeout();
            let r = Peer::dial(&src.host, limit).and_then(|mut p| self.stream(srv, &src, &mut p));
            if let Err(e) = r {
                let msg = format!("copying from {}: {}", src.host, e.msg);
                if said != msg {
                    eprintln!("replication: {msg}");
                    said = msg;
                }
                let mut st = self.lock();
                if e.code == HOST_UNREACHABLE && self.moves.load(Acquire) == src.moves {
                    self.beat_now(&mut st); // if it has ended, the heartbeats find out at once
                }
                if self.moves.load(Acquire) == src.moves
                    && let Some(x) = st.others.iter_mut().find(|x| x.host == src.host)
                {
                    x.avoid = Some(Instant::now() + Duration::from_millis(500));
                }
                drop(st);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    /// Asks for the records after a place. While it waits it looks whether it should stop: `moves` has changed since.
    #[allow(clippy::too_many_arguments)]
    fn ask_for(&self, srv: &Server, moves: Option<u64>, me: i64, p: &mut Peer, after: &Stamp, skip: usize, wait: Duration) -> Res<Vec<u8>> {
        let (term, limit, far) = {
            let st = self.lock();
            let from = st.source.as_ref().and_then(|h| st.others.iter().find(|x| x.host == *h));
            (st.kept.term, st.timeout(), from.is_some_and(|x| x.ping >= FAR))
        };
        let body = doc(|o| {
            o.i32("_pullRecords", 1);
            o.i64("id", me);
            o.i64("term", term);
            put_stamp(o, "after", after);
            o.i64("skip", skip as i64);
            o.i64("known", srv.db.committed.load(Acquire) as i64);
            o.i64("wait", wait.as_millis() as i64);
            o.str("$db", "admin");
        });
        // A source a millisecond or more away goes on waiting for records after a mere word of the commit point: what it was asked
        // still holds, as no record has come since. Nearby that saves nothing, and more writes go together without it.
        let go = || moves.is_none_or(|m| self.moves.load(Acquire) == m) && !srv.quit.load(Acquire);
        let d = if p.more || far && !wait.is_zero() { p.call_more(&body, wait + limit, &go) } else { p.call_while(&body, wait + limit, &go) }?;
        let mut st = self.lock();
        st.see_term(self, srv, opt_int(&d, "term", -1));
        // a member that sees the primary is as good as the primary
        if opt_int(&d, "term", -1) == st.kept.term
            && let Some(id) = get(&d, b"primaryId").and_then(|e| e.as_i64())
            && let Some(i) = st.others.iter().position(|x| x.id == id).filter(|i| Some(*i) != st.me)
        {
            if st.primary != Some(i) {
                st.primary = Some(i);
                self.changed(srv);
            }
            st.hear_primary();
        }
        Ok(d)
    }
    fn stream(&self, srv: &Arc<Server>, src: &Source, p: &mut Peer) -> Res<()> {
        let db = &srv.db;
        if db.log.last().ts == 0 || self.lock().role == Role::Startup2 {
            return self.first_copy(srv, src, p);
        }
        // what a former primary has open ends now, or its claims would be in the way
        while db.sessions.open() {
            if self.moves.load(Acquire) != src.moves || srv.quit.load(Acquire) {
                return Ok(()); // not to go on: records applied now would run into those claims
            }
            db.sessions.kill(db, None);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut to = Applier::default();
        to.beside = Some(db.clone());
        // records of a group whose end has yet to come
        let mut pending: Vec<u8> = vec![];
        let mut skip = 0;
        while self.moves.load(Acquire) == src.moves && !srv.quit.load(Acquire) {
            let after = db.log.last();
            let wait = Duration::from_millis((self.lock().timeout().as_millis() as u64 / 2).min(2000));
            let d = self.ask_for(srv, Some(src.moves), src.id, p, &after, skip, wait)?;
            match opt_str(&d, "verdict") {
                None => {}
                Some("differs") => return self.go_back(srv, src, p),
                Some("behind") => {
                    // the primary always knows better, whatever it has
                    let last = get_stamp(&d, "last");
                    if order(&last) < order(&after) {
                        return err(INTERNAL_ERROR, format!("it is behind this member, at {:?}", order(&last)));
                    }
                    // it has got further since, but whether from where this member is has not been looked at
                    continue;
                }
                Some("gone") => {
                    self.no_way(srv, &src.host, false);
                    return err(INTERNAL_ERROR, "its log does not go back as far as this member's end");
                }
                Some(_) => continue,
            }
            {
                let mut st = self.lock();
                (st.gone, st.apart) = (vec![], false);
                if st.role == Role::Recovering {
                    st.role = Role::Secondary;
                    self.changed(srv);
                }
            }
            let more = recs_of(&d)?;
            pending.extend_from_slice(more);
            let recs = get_recs(&pending)?;
            let mut whole = recs.iter().rposition(|r| !r.part).map_or(0, |i| i + 1);
            skip = recs.len() - whole;
            let bytes = recs[..whole].iter().map(|r| HEAD + r.data.len() + r.tail.len()).sum::<usize>();
            let mut done = 0;
            while done < whole {
                let n = self.due(&recs[done..whole]);
                if n == 0 {
                    // a member that is to stay behind
                    if self.moves.load(Acquire) != src.moves || srv.quit.load(Acquire) {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                {
                    let _here = db.sessions.promises.copying.lock().unwrap();
                    to.run(db, &recs[done..done + n])?;
                }
                done += n;
                self.applied(srv);
            }
            if std::mem::take(&mut to.settings) {
                crate::commands::state::load(db)?;
            }
            // (once there is a user, nobody gets in without one any more)
            if srv.auth && !srv.settled.load(Relaxed) && !db.catalog()?.users.is_empty() {
                srv.settled.store(true, Relaxed);
            }
            whole = bytes;
            drop(recs);
            pending.drain(..whole);
            if pending.is_empty() {
                pending = vec![]; // a large transaction leaves no large buffer
            }
            // up to its own end this member now has the same records as the other
            self.committed(srv, (opt_int(&d, "safe", 0) as u64).min(db.log.last().ts));
            srv.wrote();
            let mut st = self.lock();
            if st.kept.copied.is_some_and(|c| c <= db.committed.load(Acquire)) {
                self.update(&mut st, |k| k.copied = None)?;
            }
        }
        Ok(())
    }
    /// How many of these records this member may have by now. Whole groups only.
    fn due(&self, recs: &[Rec]) -> usize {
        let st = self.lock();
        let delay = match (&st.kept.config, st.me) {
            (Some(c), Some(me)) => c.members[me].delay,
            _ => 0,
        };
        if delay == 0 {
            return recs.len();
        }
        let upto = now_ms() - delay * 1000;
        let n = recs.iter().position(|r| r.stamp().unwrap().wall > upto).unwrap_or(recs.len());
        recs[..n].iter().rposition(|r| !r.part).map_or(0, |i| i + 1)
    }
    /// New records are in the log: has them put on disk, and tells everyone who waits.
    fn applied(&self, srv: &Server) {
        let log = &srv.db.log;
        log.ask_sync(log.written());
        let mut st = self.lock();
        self.tell(&mut st);
        if st.catching.is_some() {
            self.news.notify_all();
        }
        drop(st);
        srv.wrote();
    }

    // ---- going back ----

    /// The newest records here were never on a majority, and another primary has gone on without them. Finds the last common
    /// one and starts over from there.
    fn go_back(&self, srv: &Arc<Server>, src: &Source, p: &mut Peer) -> Res<()> {
        let db = &srv.db;
        {
            let mut st = self.lock();
            if st.role == Role::Primary {
                return err(INTERNAL_ERROR, "its records differ from those of this primary");
            }
            st.role = Role::Rollback;
            self.changed(srv);
        }
        let r = self.find_common(srv, p);
        let mut st = self.lock();
        match r {
            // the documents came as they were when the copy ended, and maybe with changes that are undone now
            Ok(cut) if st.kept.copied.is_some_and(|c| cut.is_none_or(|x| x < c)) => {
                if st.role != Role::Rollback {
                    return Ok(());
                }
                self.update(&mut st, |k| (k.copying, k.copied) = (if k.led { 1 } else { 2 }, None))?;
                start_over(srv, "the first copy has changes that never reached a majority; making way for another copy")
            }
            Ok(Some(cut)) => {
                if st.role != Role::Rollback {
                    return Ok(());
                }
                self.update(&mut st, |k| k.cut = Some(cut))?;
                // nothing that depends on the records that go may leave any more
                start_over(srv, &format!("undoing changes after {}:{} that never reached a majority; now at {}:{}", cut >> 32, cut as u32, db.log.last().ts >> 32, db.log.last().ts as u32))
            }
            r => {
                st.role = Role::Recovering;
                self.changed(srv);
                drop(st);
                r?;
                self.no_way(srv, &src.host, true);
                err(INTERNAL_ERROR, "there is no common record left in the logs, so this member cannot go back")
            }
        }
    }
    /// The log of this member's source can't bring it up to date. `apart`: because this one has records that the other lacks. Once that is so with
    /// all others, recover() has everything copied again.
    fn no_way(&self, srv: &Server, host: &str, apart: bool) {
        let mut st = self.lock();
        if st.role == Role::Secondary {
            st.role = Role::Recovering;
            self.changed(srv);
        }
        if !st.gone.iter().any(|h| h == host) {
            st.gone.push(host.into());
        }
        st.apart |= apart;
        self.news.notify_all();
    }
    /// The newest record that both have, if there is one.
    fn find_common(&self, srv: &Server, p: &mut Peer) -> Res<Option<u64>> {
        let log = &srv.db.log;
        let safe = srv.db.committed.load(Acquire);
        let mut own: Vec<(u64, u32)> = vec![];
        {
            let _still = log.reading.read().unwrap();
            let (seq, before) = log.bottom();
            let mut at = log.seek(safe.saturating_sub(1));
            if at.0 <= seq {
                at = log.first_of(seq);
                own.push((before.ts, before.term));
            }
            log.walk(&mut at, &mut |_, r| {
                if let Some(s) = r.stamp().filter(|s| s.ts >= safe && !r.part) {
                    own.push((s.ts, s.term));
                }
                true
            });
        }
        while !own.is_empty() {
            let part = own.split_off(own.len().saturating_sub(COMPARE));
            let b: Vec<u8> = part.iter().flat_map(|(ts, t)| ts.to_le_bytes().into_iter().chain(t.to_le_bytes())).collect();
            let d = p.call(
                &doc(|o| {
                    o.i32("_commonRecord", 1);
                    o.bin("at", 0, &b);
                    o.str("$db", "admin");
                }),
                Duration::from_secs(30),
            )?;
            let s = get_stamp(&d, "last");
            if s.ts != 0 {
                return Ok(Some(s.ts));
            }
        }
        Ok(None)
    }

    // ---- the first copy ----

    /// Copies everything: the documents as they are met, and the log from where that began. Whatever changed in between, the
    /// newest record of each document wins when the files are read, which is what happens in the end.
    fn first_copy(&self, srv: &Arc<Server>, src: &Source, p: &mut Peer) -> Res<()> {
        let db = &srv.db;
        let set = |n: i64| -> Res<()> {
            let mut st = self.lock();
            self.update(&mut st, |k| k.copying = n)?;
            Ok(())
        };
        if !db.log.empty() || !db.catalog()?.colls.is_empty() {
            // data from before this server was a member, or half a copy
            set(if self.lock().kept.copying == 2 { 2 } else { 1 })?;
            start_over(srv, "making way for a copy of the set's data");
        }
        set(2)?;
        let ask = |p: &mut Peer, id: i64, from: i64| {
            let b = doc(|o| {
                o.i64("_copyData", id);
                o.i64("from", from);
                o.i64("id", src.id);
                o.str("$db", "admin");
            });
            p.call_while(&b, Duration::from_secs(60), &|| !srv.quit.load(Acquire))
        };
        eprintln!("replication: copying everything from {}", src.host);
        let began = Instant::now();
        let source = process_of(p)?;
        // A broken connection is no reason to begin again: the source keeps what this member needs next, for as long as it runs.
        let back = |p: &mut Peer, e: Err| -> Res<()> {
            if e.code != HOST_UNREACHABLE || srv.quit.load(Acquire) {
                return Err(e);
            }
            let since = Instant::now();
            eprintln!("replication: the first copy waits for {}: {}", src.host, e.msg);
            // no longer than the copy has taken so far, as another member may be there to begin again with
            let most = began.elapsed().clamp(PATIENT.0, PATIENT.1);
            while since.elapsed() < most && !srv.quit.load(Acquire) {
                std::thread::sleep(Duration::from_millis(200));
                let Ok(mut new) = Peer::dial(&src.host, Duration::from_secs(5)) else { continue };
                match process_of(&mut new) {
                    Ok(id) if id == source => {
                        *p = new;
                        eprintln!("replication: the first copy goes on after {} s", since.elapsed().as_secs());
                        return Ok(());
                    }
                    Ok(_) => return err(INTERNAL_ERROR, "it has started again meanwhile"), // and may have undone changes
                    Err(_) => {}
                }
            }
            Err(e)
        };
        let d = ask(p, 0, 0)?;
        let begin = get_stamp(&d, "at");
        let cat = opt_doc(&d, "catalog");
        db.log.begin_after(begin)?;
        db.import(cat, begin.ts)?;
        for part in crate::storage::txn::in_parts(opt_doc(&d, "sessions")) {
            db.log.keep(NOTE, 0, 0, &part)?;
        }
        let (mut upto, mut after, mut skip) = (begin, begin, 0);
        let mut half: Vec<u8> = vec![];
        let copied = std::cell::RefCell::new(Copied::default());
        // the log goes along, so that the other's does not move on too far
        let mut drain = |p: &mut Peer, upto: &Stamp| -> Res<()> {
            loop {
                let d = loop {
                    match self.ask_for(srv, None, src.id, p, &after, skip, Duration::ZERO) {
                        Ok(d) => break d,
                        Err(e) => back(p, e)?,
                    }
                };
                match opt_str(&d, "verdict") {
                    Some("again") => continue,
                    Some(v) => return err(INTERNAL_ERROR, format!("the log moved on meanwhile ({v})")),
                    None => {}
                }
                let b = recs_of(&d)?;
                half.extend_from_slice(b);
                let recs = get_recs(&half)?;
                let whole = recs.iter().rposition(|r| !r.part).map_or(0, |i| i + 1);
                let mut i = 0;
                while i < whole {
                    let n = recs[i..].iter().position(|r| !r.part).unwrap() + 1;
                    copied.borrow_mut().records(&db.log, &recs[i..i + n])?;
                    i += n;
                }
                if whole > 0 {
                    after = recs[whole - 1].stamp().unwrap();
                }
                skip = recs.len() - whole;
                let bytes = recs[..whole].iter().map(|r| HEAD + r.data.len() + r.tail.len()).sum::<usize>();
                drop(recs);
                half.drain(..bytes);
                copied.borrow_mut().early.retain(|_, ts| *ts > after.ts);
                if order(&after) >= order(upto) {
                    return Ok(());
                }
                if b.is_empty() {
                    std::thread::sleep(Duration::from_millis(5)); // the end of a transaction is being written
                }
            }
        };
        let mut n = 0;
        // the log comes now and then, as after each of many small collections it would take as long as they do
        let (mut drained, mut fresh) = (Instant::now(), 0);
        let r = (|| {
            for e in get(cat, b"colls").iter().flat_map(|a| a.items()) {
                let (id, mut from) = (opt_int(e.v, "id", 0), -1);
                loop {
                    // Never ask for this ahead, while records of the log are on their way or not yet written. Of a document's records
                    // the last one in the files wins, so a copy from before a change, written behind it, undoes the change, and
                    // nothing notices: a version that sent its requests ahead lost data in this way.
                    let d = loop {
                        match ask(p, id, from) {
                            Ok(d) => break d,
                            Err(e) => back(p, e)?,
                        }
                    };
                    for r in get_recs(recs_of(&d)?)? {
                        let off = db.log.keep(PUT, r.coll, r.rid, r.data)?;
                        copied.borrow_mut().document(&db.log, &r, off, Some(opt_int(&d, "asof", i64::MAX) as u64));
                        n += 1;
                    }
                    upto = get_stamp(&d, "last");
                    fresh += d.len();
                    if fresh >= BATCH || drained.elapsed() >= LOG_EVERY {
                        drain(p, &upto)?;
                        (drained, fresh) = (Instant::now(), 0);
                    }
                    from = opt_int(&d, "next", -1);
                    if from < 0 {
                        break;
                    }
                }
            }
            drain(p, &upto)
        })();
        if let Err(e) = r {
            start_over(srv, &format!("the first copy from {} failed: {}", src.host, e.msg));
        }
        db.log.sync();
        {
            let mut st = self.lock();
            self.update(&mut st, |k| (k.copying, k.copied, k.led) = (0, Some(upto.ts), false))?;
        }
        start_over(srv, &format!("copied {n} documents"))
    }
}
/// The large documents of a first copy, for records that tell only what is new in one: what they belong to has to be known then.
#[derive(Default)]
struct Copied {
    /// Where each is, and its latest patch.
    at: HashMap<(u32, u32), (u64, Option<u64>)>,
    /// Documents that came with all changes up to an optime which the log has not reached yet.
    early: HashMap<(u32, u32), u64>,
    /// Those with patches as they are now, some of them, and how large these are.
    now: HashMap<(u32, u32), Vec<u8>>,
    size: usize,
    /// How large all documents with patches are.
    patched: u64,
}
impl Copied {
    /// There is a new version of a document. `asof`: the other member had it at that time, and it may be ahead of the log here.
    fn document(&mut self, log: &Log, r: &Rec, off: u64, asof: Option<u64>) {
        self.gone(log, r);
        if r.data.len() >= LEAST {
            self.at.insert((r.coll, r.rid), (off, None));
            asof.map(|ts| self.early.insert((r.coll, r.rid), ts));
        }
    }
    fn gone(&mut self, log: &Log, r: &Rec) {
        let key = (r.coll, r.rid);
        if let Some((off, Some(_))) = self.at.remove(&key) {
            self.patched -= log.rec(off).data.len() as u64;
        }
        self.early.remove(&key);
        self.size -= self.now.remove(&key).map_or(0, |d| d.len());
    }
    /// Writes down a group of records.
    fn records(&mut self, log: &Log, g: &[Rec]) -> Res<()> {
        if let [r] = g
            && r.kind == PATCH
        {
            return self.small(log, r);
        }
        if g.iter().any(|r| r.kind == PATCH) {
            return err(INTERNAL_ERROR, "a record is not known to this version");
        }
        for (r, p) in g.iter().zip(log.copy_all(g)?) {
            match r.kind {
                PUT => self.document(log, r, p.off, None),
                DEL => self.gone(log, r),
                _ => {}
            }
        }
        Ok(())
    }
    fn small(&mut self, log: &Log, r: &Rec) -> Res<()> {
        let key = (r.coll, r.rid);
        // what has not been copied yet will come with this change, and what has been may have it
        let there = self.at.get(&key).copied().filter(|_| self.early.get(&key).is_none_or(|ts| *ts < r.stamp().unwrap().ts));
        let Some((off, was)) = there else { return log.copy_patch(r, &[]).map(|_| ()) };
        if self.size > HOT {
            (self.now, self.size) = Default::default();
        }
        let mut doc = match self.now.remove(&key) {
            Some(d) => {
                self.size -= d.len();
                d
            }
            None => log.version(off, was.unwrap_or(0)).into_owned(),
        };
        let Some(steps) = splice::Steps::read(r.data).filter(|s| s.fit(&doc)) else { return err(INTERNAL_ERROR, "a change does not fit the document that has been copied") };
        let base = log.rec(off).data.len() as u64;
        // (all of these will be in memory when the copy is opened)
        let room = was.is_some() || log.has_room((self.patched + base) as usize * 2);
        let small = if room { log.patch(r.coll, r.rid, off, was, &doc, true, &steps.edits, Tells::Copy(r))? } else { None };
        splice::apply(&mut doc, &steps.edits);
        if let Some(Patched::Elsewhere(p) | Patched::Here(p)) = small {
            self.at.insert(key, (off, Some(p.off)));
            self.patched += if was.is_none() { base } else { 0 };
        } else {
            let p = log.copy(&Rec { kind: PUT, data: &doc, ..*r })?;
            self.document(log, &Rec { kind: PUT, data: &doc, ..*r }, p.off, None);
        }
        self.size += doc.len();
        self.now.insert(key, doc);
        Ok(())
    }
}
/// Before the data is opened: moves away what the first copy is to replace.
pub fn make_way(dir: &std::path::Path, copying: i64) -> std::io::Result<()> {
    let to = dir.join(format!("before-first-copy-{}", now_ms()));
    let mut moved = false;
    for f in std::fs::read_dir(dir)?.flatten() {
        let name = f.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".idx") || name == "start" {
            std::fs::remove_file(f.path())?; // of no use without the rest
            continue;
        }
        if !(name.ends_with(".seg") || name == "list" || name == "snapshots" || name.starts_with("catalog")) {
            continue;
        }
        if copying == 2 {
            std::fs::remove_file(f.path())?; // half a copy
            continue;
        }
        if !moved {
            std::fs::create_dir(&to)?;
            moved = true;
        }
        std::fs::rename(f.path(), to.join(&*name))?;
    }
    if moved {
        eprintln!("replication: the data this server had before the copy is in {}", to.display());
    }
    Ok(())
}
