//! What the members of a replica set tell each other: that they are alive, how far each has got, and whom they vote for.
//! Elections are those of Raft, with MongoDB's additions: dry runs, priorities, and a new primary that catches up first.
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server};
use crate::replication::config::Config;
use crate::base::err::*;
use crate::engine::exec::now_ms;
use crate::storage::log::Stamp;
use crate::storage::oplog;
use crate::network::peer::Peer;
use crate::replication::repl::{repl, Repl, Role, State};
use crate::commands::session::{Concern, W};
use std::collections::VecDeque;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const NEVER: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };
/// How long a vote may take at most, and how long to listen for more once enough have come.
const VOTING: Duration = Duration::from_secs(5);
const MORE: Duration = Duration::from_millis(30);
/// A member whose disk has been at the same write for so long does not vote: it could not tell before the vote is over.
const UNHEARD: Duration = Duration::from_secs(2);

/// How long a primary's machine has to refuse connections until the others take the server there for ended. One that is started again at once
/// is there before that.
const REFUSED: Duration = Duration::from_millis(500);

/// What is known of another member.
#[derive(Clone)]
pub struct Other {
    pub id: i64,
    pub host: String,
    /// The last sign of life, and since when there have been some.
    pub heard: Option<Instant>,
    pub since: Option<Instant>,
    /// The last answer to a heartbeat, and the last heartbeat of its own, by the wall clock.
    pub answered: i64,
    pub called: i64,
    /// The newest of this member's heartbeats that it has answered, as State counts them.
    pub told: u64,
    pub role: Role,
    pub term: i64,
    pub applied: Stamp,
    pub durable: Stamp,
    pub config: (i64, i64),
    pub elected: Option<(u64, i64)>,
    /// Where it copies from.
    pub source: String,
    pub ping: i64,
    pub message: String,
    /// It knows records that tell only what is new in a document.
    pub small: bool,
    /// Not to be copied from before that.
    pub avoid: Option<Instant>,
    /// Since when its machine has refused connections, as one does on which no server runs.
    pub refused: Option<Instant>,
    /// Its data files are damaged.
    pub damaged: bool,
}
impl Other {
    pub fn new(id: i64, host: &str) -> Other {
        Other { id, host: host.into(), heard: None, since: None, answered: 0, called: 0, told: 0, role: Role::Unknown, term: -1, applied: NEVER, durable: NEVER, config: (-2, -1), elected: None, source: String::new(), ping: 0, message: String::new(), small: false, avoid: None, refused: None, damaged: false }
    }
    pub fn up(&self, within: Duration) -> bool {
        self.heard.is_some_and(|t| t.elapsed() < within)
    }
}
/// Which of two places in the logs of different members is further on.
pub fn order(s: &Stamp) -> (u32, u64) {
    (s.term, s.ts)
}
pub fn put_stamp(o: &mut Vec<u8>, key: &str, s: &Stamp) {
    let d = o.begin_el(DOC, key.as_bytes());
    o.raw(TS, b"ts", &s.ts.to_le_bytes());
    o.i64("t", s.term as i64);
    o.date("w", s.wall);
    o.end(d);
}
pub fn get_stamp(d: &[u8], key: &str) -> Stamp {
    let d = opt_doc(d, key);
    let ts = get(d, b"ts").filter(|e| e.t == TS).map_or(0, |e| rd64(e.v));
    Stamp { ts, term: opt_int(d, "t", 0) as u32, wall: get(d, b"w").filter(|e| e.t == DATE).map_or(0, |e| rd64(e.v) as i64), flags: 0 }
}
pub fn random_ms(most: i64) -> Duration {
    Duration::from_millis(rd32(&random_bytes::<4>()) as u64 % most.max(1) as u64)
}

impl State {
    /// Whether every other member has said that it knows records which tell only what is new in a document. Not in a shard: whoever moves
    /// its documents wants them whole.
    pub fn note_small(&self, srv: &Server) {
        let c = self.kept.config.as_ref();
        let all = c.filter(|c| c.members.len() == self.others.len()).is_some_and(|c| c.members.iter().zip(&self.others).enumerate().all(|(i, (m, x))| Some(i) == self.me || m.arbiter || x.small));
        srv.db.log.allow_small(all && self.me.is_some() && crate::sharding::mesh::part() != crate::sharding::mesh::Part::Shard);
    }
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.kept.config.as_ref().map_or(10_000, |c| c.election_timeout) as u64)
    }
    /// The primary has given a sign of life.
    pub fn hear_primary(&mut self) {
        (self.heard, self.fled) = (Instant::now(), false);
        self.patience = self.timeout() + random_ms(self.timeout().as_millis() as i64 * 15 / 100);
    }
    /// Is the primary this member knows of still there?
    pub fn primary_up(&self) -> bool {
        self.role == Role::Primary || self.primary.is_some() && self.heard.elapsed() < self.timeout()
    }
    /// Another member is in a later term.
    pub fn see_term(&mut self, r: &Repl, srv: &Server, term: i64) {
        if term > self.kept.term {
            (self.kept.term, self.kept.vote) = (term, None);
            if self.role == Role::Primary {
                r.step_down(srv, self);
            }
            self.primary = None;
        }
    }
    /// Does this member have the whole of the set's data, up to some point?
    pub fn whole(&self) -> bool {
        self.role.whole()
    }
    /// Is this member not to be used for now?
    pub fn resting(&self) -> bool {
        self.maintenance > 0 || self.stuck.is_some()
    }
    /// The state that others are told: a secondary in maintenance, or whose disk does not answer, calls itself recovering.
    pub fn shown_role(&self) -> Role {
        if self.resting() && self.role == Role::Secondary { Role::Recovering } else { self.role }
    }
}

impl Repl {
    /// What this member says of itself in a heartbeat, or in the answer to one. The other's config is (version, term): if it is
    /// older, the newer one comes along.
    fn describe(&self, srv: &Server, st: &State, theirs: Option<(i64, i64)>, o: &mut Vec<u8>) {
        let log = &srv.db.log;
        let c = st.kept.config.as_ref();
        o.str("set", &self.name);
        o.i64("term", st.kept.term);
        o.i32("state", st.shown_role() as i32);
        o.i64("v", c.map_or(-2, |c| c.version));
        o.i64("configTerm", c.map_or(-1, |c| c.term));
        if let (Some(c), Some(me)) = (c, st.me) {
            o.i64("fromId", c.members[me].id);
            o.str("from", &c.members[me].host);
        }
        if st.whole() {
            put_stamp(o, "applied", &log.last());
            put_stamp(o, "durable", &log.durable());
        }
        if let Some(p) = st.primary.filter(|_| st.primary_up()) {
            o.i64("primaryId", c.unwrap().members[p].id);
        }
        if let Some((ts, at)) = st.elected {
            o.raw(TS, b"electionTime", &ts.to_le_bytes());
            o.date("electionDate", at);
        }
        if let Some(s) = &st.source {
            o.str("syncSource", s);
        }
        o.bool("data", !log.empty());
        o.bool("small", true);
        if srv.db.is_hurt() {
            o.bool("damaged", true);
        }
        if srv.db.window.used() {
            o.bool("snapshots", true);
        }
        if let (Some(c), Some((v, t))) = (c, theirs)
            && (v == -2 || c.newer_than(v, t))
        {
            o.doc("config", &c.to_doc());
        }
    }
    /// Takes in what another member has said of itself.
    fn learn(&self, srv: &Server, st: &mut State, d: &[u8]) {
        st.see_term(self, srv, opt_int(d, "term", -1));
        if let Some(c) = get(d, b"config")
            && let Ok(c) = Config::parse(c.v)
            && c.name == self.name
            && st.kept.config.as_ref().is_none_or(|old| c.newer(old))
        {
            st.offer = Some(c);
            self.news.notify_all();
        }
        let Some(i) = get(d, b"fromId").and_then(|e| e.as_i64()).and_then(|id| st.others.iter().position(|x| x.id == id)) else { return };
        if opt_bool(d, "snapshots", false) && !srv.db.log.empty() {
            srv.db.window.follow(&srv.db.log, &srv.db.dir);
        }
        let term = st.kept.term;
        let x = &mut st.others[i];
        let now = Instant::now();
        if x.heard.is_none() {
            x.since = Some(now);
        }
        x.heard = Some(now);
        let was = x.role;
        x.role = Role::from(opt_int(d, "state", 6));
        x.term = opt_int(d, "term", -1);
        x.config = (opt_int(d, "v", -2), opt_int(d, "configTerm", -1));
        (x.applied, x.durable) = (get_stamp(d, "applied"), get_stamp(d, "durable"));
        x.elected = get(d, b"electionTime").filter(|e| e.t == TS).map(|e| (rd64(e.v), get(d, b"electionDate").filter(|e| e.t == DATE).map_or(0, |e| rd64(e.v) as i64)));
        (x.damaged, x.refused) = (opt_bool(d, "damaged", false), None);
        x.source = opt_str(d, "syncSource").unwrap_or("").into();
        x.message.clear();
        x.small = opt_bool(d, "small", false);
        let (role, theirs) = (x.role, x.term);
        if role == Role::Primary && theirs == term && Some(i) != st.me {
            if st.primary != Some(i) {
                st.primary = Some(i);
                self.moves.fetch_add(1, AcqRel); // it is the first one to copy from
                self.changed(srv);
            }
            st.hear_primary();
        } else if role != Role::Primary && st.primary == Some(i) {
            st.primary = None;
            self.changed(srv);
        }
        if was != role {
            self.news.notify_all();
        }
        st.note_small(srv);
    }
    /// Starts a thread for each member that has none yet.
    pub fn tend(&self, srv: &Arc<Server>, st: &mut State) {
        for (i, x) in st.others.iter().enumerate() {
            let who = (x.id, x.host.clone());
            if Some(i) == st.me || st.me.is_none() || st.beats.contains(&who) {
                continue;
            }
            st.beats.push(who.clone());
            let srv = srv.clone();
            let t = std::thread::Builder::new().name("heartbeat".into()).stack_size(256 << 10).spawn(move || srv.repl.as_ref().unwrap().beat(&srv, &who));
            t.expect("a thread for heartbeats");
        }
    }
    /// Tells one other member how things are, again and again.
    fn beat(&self, srv: &Server, who: &(i64, String)) {
        let mut conn: Option<Peer> = None;
        let mut hurry = false;
        let mut st = self.lock();
        while !srv.quit.load(Acquire) {
            let Some(i) = st.others.iter().position(|x| x.id == who.0 && x.host == who.1).filter(|i| st.me.is_some_and(|me| me != *i)) else { break };
            let c = st.kept.config.as_ref().unwrap();
            let most = Duration::from_millis(c.heartbeat_timeout.min(c.election_timeout) as u64);
            let mut pause = Duration::from_millis(c.heartbeat.min(c.election_timeout / 2).max(1) as u64);
            let theirs = st.others[i].config;
            let body = oplog::doc(|o| {
                o.str("replSetHeartbeat", &self.name);
                self.describe(srv, &st, st.others[i].heard.map(|_| theirs), o);
                o.str("$db", "admin");
            });
            let seen = st.beat;
            drop(st);
            let start = Instant::now();
            let fresh = conn.is_none();
            let r = conn.take().map_or_else(|| Peer::dial(&who.1, most), Ok).and_then(|mut p| p.call(&body, most).map(|r| (p, r)));
            st = self.lock();
            let i = st.others.iter().position(|x| x.id == who.0 && x.host == who.1);
            match r {
                Ok((p, d)) => {
                    conn = Some(p);
                    if let Some(i) = i {
                        (st.others[i].answered, st.others[i].told) = (now_ms(), seen);
                        let ms = start.elapsed().as_millis() as i64;
                        st.others[i].ping = if st.others[i].ping == 0 { ms } else { (st.others[i].ping * 4 + ms) / 5 };
                        let (v, t) = (opt_int(&d, "v", -2), opt_int(&d, "configTerm", -1));
                        (st.others[i].heard, st.others[i].config) = (Some(Instant::now()), (v, t));
                        if v == -2 {
                            st.others[i].role = Role::Startup;
                        }
                        self.learn(srv, &mut st, &d);
                        // one that has an older config gets the newer one right away
                        let old = st.kept.config.as_ref().is_some_and(|c| v == -2 || c.newer_than(v, t));
                        hurry = old && !hurry;
                        if hurry {
                            continue;
                        }
                    }
                }
                Err(e) => {
                    if let Some(i) = i.filter(|_| fresh) {
                        // No server is there: that needs no patience, as silence does, which may be the network's.
                        let now = Instant::now();
                        let since = crate::network::peer::refused(&e).then(|| st.others[i].refused.unwrap_or(now));
                        st.others[i].refused = since;
                        if let Some(t) = since.filter(|_| st.primary == Some(i)) {
                            pause = pause.min(REFUSED / 5);
                            if now - t >= REFUSED {
                                eprintln!("replication: no server runs at {} any more, which was primary", who.1);
                                (st.primary, st.fled, st.heard, st.patience) = (None, true, now, random_ms(150));
                                self.changed(srv);
                            }
                        }
                    }
                    if let Some(i) = i {
                        st.others[i].message = e.msg;
                        if !st.others[i].up(most) && st.others[i].role != Role::Down {
                            (st.others[i].role, st.others[i].heard, st.others[i].since) = (Role::Down, None, None);
                            if st.primary == Some(i) {
                                st.primary = None;
                                self.changed(srv);
                            }
                        }
                    }
                    if !fresh {
                        continue; // the old connection may just have been closed
                    }
                }
            }
            if st.beat == seen {
                st = self.beats.wait_timeout_while(st, pause, |s| s.beat == seen).unwrap().0;
            }
        }
        st.beats.retain(|b| b != who);
    }
    /// Has every heartbeat go out now.
    pub fn beat_now(&self, st: &mut State) {
        st.beat += 1;
        self.beats.notify_all();
    }

    /// The first snapshot read in a while: every member that is up hears of it before the time is chosen, and remembers
    /// everything from then on. So the session can go on at any of them, also if this one dies at once.
    pub fn all_remember(&self, srv: &Server) {
        let mut st = self.lock();
        self.beat_now(&mut st);
        let (beat, end) = (st.beat, Instant::now() + Duration::from_millis(500));
        let waits = |st: &State| st.others.iter().enumerate().any(|(i, x)| Some(i) != st.me && x.told < beat && x.role.whole());
        while waits(&st) && Instant::now() < end && !srv.quit.load(Acquire) {
            st = self.news.wait_timeout(st, Duration::from_millis(1)).unwrap().0;
        }
        let far = st.others.iter().map(|x| x.applied.ts).max().unwrap_or(0).max(srv.db.log.last().ts);
        srv.db.window.from(far);
    }

    // ---- elections ----

    /// Asks everyone who may vote. Returns the votes for this member, its own included, and the furthest log seen.
    fn ask(&self, srv: &Server, term: i64, dry: bool) -> (usize, Option<(usize, Stamp)>) {
        let start = Instant::now();
        let (mut open, rx, need, mut votes, most) = {
            let st = self.lock();
            let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return (0, None) };
            let body = oplog::doc(|o| {
                o.i32("replSetRequestVotes", 1);
                o.str("setName", &self.name);
                o.bool("dryRun", dry);
                o.i64("term", term);
                o.i64("candidateId", c.members[me].id);
                o.f64("priority", c.members[me].priority);
                if dry && st.fled {
                    o.bool("primaryEnded", true);
                }
                o.i64("configVersion", c.version);
                o.i64("configTerm", c.term);
                put_stamp(o, "lastApplied", &srv.db.log.last());
                o.str("$db", "admin");
            });
            let most = st.timeout().min(VOTING);
            let (tx, rx) = mpsc::channel();
            let mut open = vec![];
            // those without a vote are asked too: one of them may have writes the others lack
            for (i, m) in c.members.iter().enumerate().filter(|(i, _)| *i != me) {
                let (tx, host, body, counts) = (tx.clone(), m.host.clone(), body.clone(), m.vote());
                let t = std::thread::Builder::new().name("vote".into()).stack_size(256 << 10).spawn(move || {
                    let r = Peer::dial(&host, most).and_then(|mut p| p.call(&body, most));
                    _ = tx.send((i, counts, r));
                });
                if t.is_ok() {
                    open.push(i);
                }
            }
            (open, rx, c.majority(), (c.members[me].vote()) as usize, most)
        };
        let last = Instant::now() + most;
        let (mut enough, mut best) = (None, None::<(usize, Stamp)>);
        while !open.is_empty() {
            let now = Instant::now();
            let end = if votes >= need {
                *enough.get_or_insert(now + if dry { Duration::ZERO } else { MORE })
            } else if best.is_some() {
                // Those silent for so long that they count as gone get as much time again as the others took. Waiting for them to
                // the last would have two candidates that voted for themselves try again at the same moment, for ever.
                let st = self.lock();
                let gone = open.iter().filter_map(|&i| st.others.get(i)?.heard).max().map_or(now, |t| t + st.timeout());
                gone.max(now + (now - start).max(MORE))
            } else {
                last
            };
            let Ok((i, counts, r)) = rx.recv_timeout(end.min(last).saturating_duration_since(Instant::now())) else { break };
            open.retain(|x| *x != i);
            let Ok(d) = r else { continue };
            votes += (counts && opt_bool(&d, "voteGranted", false)) as usize;
            let far = get_stamp(&d, "applied");
            if best.is_none_or(|b| order(&far) > order(&b.1)) {
                best = Some((i, far));
            }
            let mut st = self.lock();
            if let Some(x) = st.others.get_mut(i) {
                (x.heard, x.since) = (Some(Instant::now()), x.since.or(Some(Instant::now())));
            }
            st.see_term(self, srv, opt_int(&d, "term", -1));
            if st.kept.term > term {
                return (0, None);
            }
        }
        (votes, best)
    }
    /// Stands for election. True: this member is primary now, though it may have to catch up before it takes writes.
    pub fn stand(&self, srv: &Server, dry: bool, why: &str) -> bool {
        let need = |st: &State| st.kept.config.as_ref().map_or(usize::MAX, |c| c.majority());
        let fit = |st: &State| st.role == Role::Secondary && !st.resting() && st.me.is_some_and(|me| st.kept.config.as_ref().unwrap().members[me].electable());
        let term = self.lock().kept.term;
        if dry && self.ask(srv, term, true).0 < need(&self.lock()) {
            return false;
        }
        {
            let mut st = self.lock();
            if !fit(&st) || st.kept.term != term {
                return false;
            }
            let me = st.me.unwrap();
            // on disk before anyone hears of it: this member must not vote for somebody else in this term
            let kept = self.update(&mut st, |k| {
                k.term += 1;
                k.vote = Some(k.config.as_ref().unwrap().members[me].id);
            });
            if let Err(e) = kept {
                eprintln!("replication: cannot stand for election: {}", e.msg);
                return false;
            }
        }
        eprintln!("replication: standing for election in term {}: {why}", term + 1);
        let (votes, best) = self.ask(srv, term + 1, false);
        let mut st = self.lock();
        if votes < need(&st) || !fit(&st) || st.kept.term != term + 1 {
            return false;
        }
        let me = st.me;
        (st.role, st.primary, st.frozen) = (Role::Primary, me, None);
        let ahead = best.filter(|b| order(&b.1) > order(&srv.db.log.last()));
        let wait = st.kept.config.as_ref().unwrap().catch_up;
        st.catching = ahead.filter(|_| wait != 0).map(|(from, to)| crate::replication::repl::Catching { from, to, until: (wait > 0).then(|| Instant::now() + Duration::from_millis(wait as u64)) });
        // the thread that copies must have stopped, or go on with what is missing
        self.moves.fetch_add(1, AcqRel);
        if st.catching.is_none() {
            self.reign(srv, &mut st);
        }
        self.beat_now(&mut st);
        self.changed(srv);
        true
    }

    // ---- how far everyone has got ----

    /// The places of the members' logs that count in this term: on disk, or only applied. A place in an older term proves nothing.
    fn reached(&self, srv: &Server, st: &State, disk: bool) -> Vec<u64> {
        let (Some((first, _)), term) = (st.elected, st.kept.term as u32) else { return vec![0; st.others.len()] };
        let own = if disk { srv.db.log.durable() } else { srv.db.log.last() };
        let at = |i: usize, x: &Other| if Some(i) == st.me { own } else if disk { x.durable } else { x.applied };
        st.others.iter().enumerate().map(|(i, x)| at(i, x)).map(|s| if s.term == term && s.ts >= first { s.ts } else { 0 }).collect()
    }
    /// Moves the commit point on when a majority has got further.
    pub fn advance(&self, srv: &Server, st: &State) {
        let Some(c) = st.kept.config.as_ref().filter(|_| st.role == Role::Primary && srv.db.log.can_write()) else { return };
        let at = self.reached(srv, st, c.journal);
        let mut v: Vec<u64> = c.members.iter().zip(at).filter(|(m, _)| m.vote() && !m.arbiter).map(|x| x.1).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(&ts) = v.get(c.write_majority() - 1) {
            self.committed(srv, ts);
        }
    }
    /// Everything up to ts is on a majority. Call `wrote` once no lock is held.
    pub fn committed(&self, srv: &Server, ts: u64) {
        if srv.db.committed.fetch_max(ts, SeqCst) < ts {
            // what a majority has stays readable while newer writes come in
            let mut base = self.base.lock().unwrap();
            if let Some(s) = srv.db.log.snapshot(Some(srv.db.committed.load(Acquire))) {
                *base = Some(s);
            }
        }
    }
    /// Has a write got as far as its concern asks? None: not yet.
    pub fn settled(&self, srv: &Server, w: &Owed) -> Option<Res<()>> {
        if w.concern.majority() && srv.db.committed.load(Acquire) >= w.ts {
            return Some(Ok(()));
        }
        let st = self.lock();
        if st.role != Role::Primary || st.kept.term != w.term {
            return Some(err(STEPPED_DOWN, "Primary stepped down while waiting for replication"));
        }
        let c = st.kept.config.as_ref()?;
        let at = self.reached(srv, &st, w.concern.j);
        let there = |i: usize| !c.members[i].arbiter && at[i] >= w.ts;
        let tags = |need: &[(String, i64)]| {
            need.iter().all(|(k, n)| {
                let mut v: Vec<&str> = (0..at.len()).filter(|&i| there(i)).flat_map(|i| c.members[i].tags.iter().filter(|t| t.0 == *k).map(|t| &t.1[..])).collect();
                v.sort_unstable();
                v.dedup();
                v.len() as i64 >= *n
            })
        };
        let done = match &w.concern.w {
            W::N(n) => (0..at.len()).filter(|&i| there(i)).count() as i64 >= *n,
            W::Mode(m) if m == "majority" => false,
            W::Mode(m) => c.modes.iter().find(|x| x.0 == *m).is_none_or(|x| tags(&x.1)),
            W::Tags(t) => tags(t),
        };
        done.then_some(Ok(()))
    }
    /// Tells the member this one copies from how far it, and those that copy from it, have got. A second report may follow while
    /// the first is unanswered: what is applied goes out at once, and what is on disk needs not wait for the answer to that.
    pub fn report(&self, srv: &Server) {
        // the connection, and until when each report on its way has time to be answered
        let mut conn: Option<(String, Peer, VecDeque<Instant>)> = None;
        let mut st = self.lock();
        let mut told = 0;
        while !srv.quit.load(Acquire) {
            let to = st.source.clone().filter(|_| st.whole() && st.me.is_some() && st.tell != told);
            if to.is_some() {
                conn.take_if(|c| to.as_ref() != Some(&c.0));
            }
            let out = conn.as_ref().map_or(0, |c| c.2.len());
            if to.is_none() {
                // nobody waits for an answer, so it is only looked for when there is nothing else to do
                let (g, t) = self.told.wait_timeout(st, Duration::from_millis(if out > 0 { 10 } else { 1000 })).unwrap();
                st = g;
                if out == 0 || !t.timed_out() {
                    continue;
                }
            }
            let most = st.timeout();
            let body = to.as_ref().filter(|_| out < 2).map(|to| {
                told = st.tell;
                oplog::doc(|o| {
                    o.i32("replSetUpdatePosition", 1);
                    o.i64("term", st.kept.term);
                    let a = o.begin_el(ARRAY, b"at");
                    for (n, (i, x)) in st.others.iter().enumerate().filter(|(i, x)| Some(*i) == st.me || x.host != *to && x.applied.ts > 0).enumerate() {
                        let own = Some(i) == st.me;
                        let d = o.begin_el(DOC, &idx(n));
                        o.i64("id", x.id);
                        put_stamp(o, "applied", &if own { srv.db.log.last() } else { x.applied });
                        put_stamp(o, "durable", &if own { srv.db.log.durable() } else { x.durable });
                        o.end(d);
                    }
                    o.end(a);
                    o.str("$db", "admin");
                })
            });
            drop(st);
            let mut go = || {
                if let (Some(to), None) = (&to, &conn) {
                    conn = Some((to.clone(), Peer::dial(to, most)?, VecDeque::new()));
                }
                let (_, peer, ends) = conn.as_mut().unwrap();
                if let Some(b) = &body {
                    ends.push_back(Instant::now() + most);
                    return peer.send(b, &[], most).map(|_| None);
                }
                let now = Instant::now();
                if to.is_none() && ends[0] > now && peer.quiet() {
                    return Ok(None);
                }
                // it may have been here for long
                let d = peer.recv(ends[0].max(now + Duration::from_millis(50)), &|| true).and_then(crate::sharding::mesh::good)?;
                ends.pop_front();
                Ok(Some(opt_int(&d, "term", -1)))
            };
            let r: Res<Option<i64>> = go();
            if r.is_err() {
                conn = None;
                std::thread::sleep(Duration::from_millis(20));
            }
            st = self.lock();
            match r {
                Ok(t) => t.iter().for_each(|&t| st.see_term(self, srv, t)),
                Err(_) => told = told.wrapping_sub(1), // once more
            }
        }
    }
    /// There is something new to report.
    pub fn tell(&self, st: &mut State) {
        st.tell += 1;
        self.told.notify_all();
    }
}

/// A reply that waits until its write has got as far as was asked.
pub struct Owed {
    pub ts: u64,
    pub term: i64,
    pub concern: Concern,
    pub until: Option<Instant>,
    /// Where the reply begins in the connection's output, and where its document does.
    pub at: usize,
    pub doc: usize,
    /// Without the wait the whole command has failed, as with linearizable reads.
    pub whole: bool,
    /// The driver may send the command again.
    pub retry: bool,
    /// Since when, and for which command.
    pub since: Instant,
    pub tail: Option<crate::base::waits::Tail>,
}
impl Owed {
    /// Changes the reply, the last one in `out`, to say that the wait has failed.
    pub fn fail(&self, e: &Err, out: &mut Vec<u8>) {
        if self.whole {
            out.truncate(self.doc + 4);
            crate::commands::cmd::write_error(e, out);
        } else {
            out.pop();
            self.concern.put_error(e, out);
            if self.retry && crate::storage::txn::retriable(e.code) {
                out.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
            }
        }
        out.end(self.doc);
        let n = (out.len() - self.at) as u32;
        out[self.at..self.at + 4].copy_from_slice(&n.to_le_bytes());
    }
}

// ---- what other members ask ----

pub fn heartbeat(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let name = cx.arg.as_str().unwrap_or("");
    if name != r.name {
        return err(192, format!("replica set names do not match, ours: {}; remote node's: {name}", r.name));
    }
    let mut st = r.lock();
    r.learn(cx.srv, &mut st, cx.body);
    if let Some(i) = get(cx.body, b"fromId").and_then(|e| e.as_i64()).and_then(|id| st.others.iter().position(|x| x.id == id)) {
        st.others[i].called = now_ms();
    }
    let theirs = get(cx.body, b"v").map(|_| (opt_int(cx.body, "v", -2), opt_int(cx.body, "configTerm", -1)));
    r.describe(cx.srv, &st, theirs.filter(|t| t.0 != -2), o);
    if theirs.is_some() {
        r.advance(cx.srv, &st);
        drop(st);
        cx.srv.wrote();
    }
    Ok(())
}
pub fn request_votes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let b = cx.body;
    let (term, who, dry) = (opt_int(b, "term", -1), opt_int(b, "candidateId", -1), opt_bool(b, "dryRun", false));
    let mut st = r.lock();
    let mine = cx.srv.db.log.last();
    let last = get_stamp(b, "lastApplied");
    let no = 'no: {
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { break 'no "this member has no configuration yet".to_string() };
        if opt_str(b, "setName") != Some(&r.name) {
            break 'no "candidate's set name differs from ours".into();
        }
        if term < st.kept.term {
            break 'no format!("candidate's term ({term}) is lower than mine ({})", st.kept.term);
        }
        if c.newer_than(opt_int(b, "configVersion", -1), opt_int(b, "configTerm", -1)) {
            break 'no "candidate's config is older than mine".into();
        }
        if !matches!(st.role, Role::Arbiter | Role::Primary | Role::Secondary | Role::Recovering) {
            // it may have been part of a majority for something it no longer has
            break 'no format!("this member is still in state {}", st.role.name());
        }
        if st.role != Role::Arbiter && order(&last) < order(&mine) {
            break 'no "candidate's data is staler than mine".into();
        }
        if !dry && term == st.kept.term && st.kept.vote.is_some_and(|v| v != who) {
            break 'no format!("already voted for another candidate ({}) this term ({term})", st.kept.vote.unwrap());
        }
        if cx.srv.db.log.stuck() > UNHEARD {
            break 'no "this member's disk does not answer, so it cannot note its vote".into();
        }
        // the candidate has given up on the primary early; one that others can reach stays
        if opt_bool(b, "primaryEnded", false) && st.primary_up() && st.primary.is_none_or(|p| c.members[p].id != who && st.others[p].refused.is_none()) {
            break 'no "this member can still reach the primary".into();
        }
        if c.members[me].arbiter && st.primary.is_some_and(|p| st.primary_up() && c.members[p].id != who && c.members[p].priority >= get(b, b"priority").map_or(0.0, |p| p.as_f64())) {
            break 'no "can see a healthy primary of equal or greater priority".into();
        }
        String::new()
    };
    if opt_bool(b, "primaryEnded", false) {
        r.beat_now(&mut st); // to see for itself, before it is asked again
    }
    if !dry {
        st.see_term(r, cx.srv, term);
        if no.is_empty() {
            r.update(&mut st, |k| (k.term, k.vote) = (term, Some(who)))?; // on disk before the answer
            st.hear_primary(); // gives the winner time to say so
        }
    }
    o.i64("term", st.kept.term);
    o.bool("voteGranted", no.is_empty());
    o.str("reason", &no);
    // (whoever wins need not wait for what a dead disk holds)
    if st.whole() && cx.srv.db.log.stuck() <= UNHEARD {
        put_stamp(o, "applied", &mine);
    }
    Ok(())
}
pub fn update_position(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    st.see_term(r, cx.srv, opt_int(cx.body, "term", -1));
    o.i64("term", st.kept.term);
    if opt_int(cx.body, "term", -1) < st.kept.term {
        return Ok(()); // it was in an older term, whose places prove nothing in this one
    }
    for d in get(cx.body, b"at").iter().flat_map(|a| a.items()) {
        let id = opt_int(d.v, "id", -1);
        let Some(i) = st.others.iter().position(|x| x.id == id).filter(|i| Some(*i) != st.me) else { continue };
        let x = &mut st.others[i];
        for (now, new) in [(&mut x.applied, get_stamp(d.v, "applied")), (&mut x.durable, get_stamp(d.v, "durable"))] {
            if order(&new) > order(now) {
                *now = new;
            }
        }
    }
    r.advance(cx.srv, &st);
    r.tell(&mut st);
    drop(st);
    cx.srv.wrote();
    Ok(())
}
