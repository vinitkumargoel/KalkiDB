//! Heartbeats: members tell each other that they are alive, how far each has got, and who is primary.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::{Peer, refused};
use crate::replication::commands::repl;
use crate::replication::config::Config;
use crate::replication::member::{NEVER, Other, get_stamp, order, process, put_stamp};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// How long a primary's machine has to refuse connections until the others take the server there for ended. One that is started again at once
/// is there before that.
const REFUSED: Duration = Duration::from_millis(500);

impl Repl {
    /// What this member says of itself in a heartbeat, or in the answer to one. The other's config is (version, term): if it is
    /// older, the newer one comes along.
    fn describe(&self, srv: &Server, st: &State, theirs: Option<(i64, i64)>, to: Option<usize>, o: &mut Vec<u8>) {
        let log = &srv.db.log;
        let c = st.kept.config.as_ref();
        o.str("set", &self.name);
        c.inspect(|c| c.put_id(o));
        o.i64("term", st.kept.term);
        o.i32("state", st.shown_role() as i32);
        o.i64("v", c.map_or(-2, |c| c.version));
        o.i64("configTerm", c.map_or(-1, |c| c.term));
        if let (Some(c), Some(me)) = (c, st.me) {
            o.i64("fromId", c.members[me].id);
            o.str("from", &c.members[me].host);
        }
        if st.role.whole() {
            put_stamp(o, "applied", &log.last());
            put_stamp(o, "durable", &log.durable());
        }
        if let Some(p) = st.primary.filter(|_| st.primary_up()) {
            o.i64("primaryId", c.unwrap().members[p].id);
        }
        if let Some((ts, at)) = st.election.won {
            o.raw(TS, b"electionTime", &ts.to_le_bytes());
            o.date("electionDate", at);
        }
        if let Some(s) = &st.copies.source {
            o.str("syncSource", s);
        }
        if let Some(why) = st.copies.failed.as_ref().or(st.copies.waits.as_ref()) {
            o.str("info", why);
        }
        if st.role == Role::Primary {
            // (see clock::told)
            o.date("clock", crate::base::clock::as_logged());
            o.date("careful", crate::base::clock::careful());
        }
        o.raw(OID, b"process", &self.process);
        o.bool("data", !log.empty());
        o.bool("small", true);
        o.bool("undo", true);
        if st.kept.forced {
            o.bool("forced", true);
        }
        if srv.db.is_hurt() {
            o.bool("damaged", true);
        }
        if to.is_some_and(|i| st.others[i].silent.is_some_and(|t| t.elapsed() > st.timeout())) {
            o.bool("unreached", true);
        }
        if st.health.full.is_some() {
            o.bool("full", true);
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
    /// Refuses what a member of another set says, which may have the same name: following it would replace all data here.
    pub(super) fn same_set(&self, st: &State, d: &[u8]) -> Res<()> {
        let id = get(d, b"setId").or_else(|| get(get(d, b"config")?.v, b"replicaSetId")).map(|e| e.v);
        if st.kept.config.as_ref().is_some_and(|c| c.is_other(id)) {
            return err(INVALID_REPLICA_SET_CONFIG, format!("this server and the other one belong to two different replica sets that are both called {}", self.name));
        }
        Ok(())
    }
    /// Takes in what another member has said of itself. `asked`: it is the answer of the server at the address of this place, whatever that
    /// server takes itself for.
    fn learn(&self, srv: &Server, st: &mut State, d: &[u8], asked: Option<usize>) {
        let place = asked.or_else(|| st.sender(d));
        let sure = asked.is_some() || place.is_none_or(|i| st.others[i].says(process(d)));
        if let Some(i) = place.filter(|_| !sure) {
            if st.doubt(i, process(d)) {
                self.beat_now(st); // it may have been started again: its answer says so
            }
            if st.others[i].process.is_some() && st.others[i].silent.is_none() {
                return; // another server answers there
            }
        }
        if let Some(c) = get(d, b"config")
            && let Ok(c) = Config::parse(c.v)
            && c.name == self.name
            && st.kept.config.as_ref().is_none_or(|old| c.newer(old))
        {
            if st.believes(place, &c) {
                st.offer = Some(c);
                self.news.notify_all();
            } else if let Some(i) = place {
                let x = &mut st.others[i];
                let why = "it has a configuration of its own, which was forced while it was apart from this set. Take it out, empty its data directory, and add it again";
                if x.message != why {
                    eprintln!("replication: {} is not heard: {why}", x.host);
                }
                *x = Other { message: why.into(), process: x.process, ..Other::new(x.id, &x.host) };
                return;
            }
        }
        let Some(i) = place else { return };
        if opt_bool(d, "forced", false)
            && !st.kept.forced
            && let Err(e) = self.update(st, |k| k.forced = true)
        {
            eprintln!("replication: cannot note that the configuration was forced: {}", e.msg);
        }
        st.see_term(self, srv, opt_int(d, "term", -1)); // (only of one that is in the set)
        if opt_bool(d, "snapshots", false) && !srv.db.log.empty() {
            srv.db.window.follow(&srv.db.log, &srv.db.dir);
        }
        let term = st.kept.term;
        let ends = (st.role == Role::Primary && srv.db.log.can_write()).then(|| srv.db.log.last());
        let x = &mut st.others[i];
        let now = Instant::now();
        if x.heard.is_none() {
            x.since = Some(now);
        }
        x.heard = Some(now);
        let was = x.role;
        x.role = Role::from(opt_int(d, "state", 6));
        x.term = opt_int(d, "term", -1);
        if x.role == Role::Primary && x.term == term && st.role != Role::Primary {
            let time = |k: &str| get(d, k.as_bytes()).filter(|e| e.t == DATE).map_or(0, |e| e.millis());
            crate::base::clock::told(time("clock"), time("careful"));
        }
        x.config = (opt_int(d, "v", -2), opt_int(d, "configTerm", -1));
        (x.applied, x.durable) = (get_stamp(d, "applied"), get_stamp(d, "durable"));
        if !sure {
            // nobody can be found there who has what this one says: that it is alive is all that counts
            (x.applied, x.durable, x.config) = (NEVER, NEVER, (-2, -1));
        }
        if ends.is_some_and(|e| order(&x.applied) > order(&e)) {
            (x.applied, x.durable) = Default::default(); // see update_position
        }
        x.elected = get(d, b"electionTime").filter(|e| e.t == TS).map(|e| (rd64(e.v), get(d, b"electionDate").filter(|e| e.t == DATE).map_or(0, |e| rd64(e.v) as i64)));
        (x.damaged, x.refused) = (opt_bool(d, "damaged", false), None);
        x.full = opt_bool(d, "full", false);
        x.cut = opt_bool(d, "unreached", false);
        x.source = opt_str(d, "syncSource").unwrap_or("").into();
        x.message.clear();
        x.info = opt_str(d, "info").unwrap_or("").into();
        (x.small, x.undo) = (opt_bool(d, "small", false), opt_bool(d, "undo", false));
        let (role, theirs, far) = (x.role, x.term, order(&x.applied));
        if st.kept.config.as_ref().is_some_and(|c| (c.version, c.term) == st.others[i].config) && st.kept.strangers.contains(&st.others[i].host) {
            let host = st.others[i].host.clone();
            _ = self.update(st, |k| k.strangers.retain(|h| *h != host)); // (else once more, next time)
        }
        if role == Role::Primary && theirs == term && Some(i) != st.me && st.role == Role::Primary && get(d, b"process").is_none_or(|p| p.v != self.process) {
            eprintln!("replication: {} is primary in term {term} as well, which cannot be right. Both make way for an election", st.others[i].host);
            self.step_down(srv, st);
        }
        if role == Role::Primary && theirs == term && Some(i) != st.me {
            if st.primary != Some(i) {
                st.primary = Some(i);
                self.moves.fetch_add(1, AcqRel); // it is the first one to copy from
                self.changed(srv);
            }
            st.hear_primary();
            // (0: it has not said how far it is)
            if far.1 > 0 {
                st.news.note(far, order(&srv.db.log.last()));
                let delay = st.me.zip(st.kept.config.as_ref()).map_or(0, |(me, c)| c.members[me].delay);
                st.news.mark(far, Duration::from_secs(delay.max(0) as u64));
                if st.kept.unsure && st.news.sure(theirs, far, order(&srv.db.log.durable())) {
                    _ = self.update(st, |k| k.unsure = false);
                }
            }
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
            if Some(i) == st.me || st.me.is_none() || st.beats.threads.contains(&who) {
                continue;
            }
            st.beats.threads.push(who.clone());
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
            let body = doc(|o| {
                o.str("replSetHeartbeat", &self.name);
                self.describe(srv, &st, st.others[i].heard.map(|_| theirs), Some(i), o);
                o.str("$db", "admin");
            });
            let seen = st.beats.round;
            drop(st);
            let start = Instant::now();
            let fresh = conn.is_none();
            let r = conn.take().map_or_else(|| Peer::dial(&who.1, most), Ok).and_then(|mut p| p.call(&body, most).map(|r| (p, r)));
            st = self.lock();
            let i = st.others.iter().position(|x| x.id == who.0 && x.host == who.1);
            let r = r.and_then(|(p, d)| self.same_set(&st, &d).map(|_| (p, d)));
            match r {
                Ok((p, d)) => {
                    conn = Some(p);
                    if let Some(i) = i {
                        st.others[i].told = seen;
                        let had = (st.others[i].config, st.others[i].process);
                        // one that has an older config gets the newer one right away
                        hurry = self.answered(srv, &mut st, i, &d, start.elapsed()) && !hurry;
                        if st.role == Role::Primary && (st.others[i].config, st.others[i].process) != had {
                            // (what waited for a majority to have the configuration need not wait any longer, and a member that was restarted counts again)
                            self.advance(srv, &st);
                            drop(st);
                            srv.wrote();
                            st = self.lock();
                        }
                        if hurry {
                            continue;
                        }
                    }
                }
                Err(e) => {
                    if let Some(i) = i {
                        let ended = self.no_answer(srv, &mut st, i, e, fresh, most);
                        pause = if ended { pause.min(REFUSED / 5) } else { pause };
                    }
                    if !fresh {
                        continue; // the old connection may just have been closed
                    }
                }
            }
            if st.beats.round == seen {
                st = self.beats.wait_timeout_while(st, pause, |s| s.beats.round == seen).unwrap().0;
            }
        }
        st.beats.threads.retain(|b| b != who);
    }
    /// Takes in the answer to a heartbeat, which came after so long. Is the other's configuration an older one?
    fn answered(&self, srv: &Server, st: &mut State, i: usize, d: &[u8], took: Duration) -> bool {
        let (v, t) = (opt_int(d, "v", -2), opt_int(d, "configTerm", -1));
        if let Some(j) = st.other(i, d) {
            self.elsewhere(srv, st, i, j, process(d));
            return false;
        }
        let x = &mut st.others[i];
        let ms = took.as_millis() as i64;
        x.ping = if x.ping == 0 { ms } else { (x.ping * 4 + ms) / 5 };
        x.silent = None;
        (x.answered, x.heard, x.config, x.process) = (now_ms(), Some(Instant::now()), (v, t), process(d));
        if v == -2 {
            (x.role, x.applied, x.durable) = (Role::Startup, NEVER, NEVER);
        } else {
            self.learn(srv, st, d, Some(i));
        }
        st.kept.config.as_ref().is_some_and(|c| v == -2 || c.newer_than(v, t))
    }
    /// The server at the address of a member, which is this process, is the one that has the place `j`: nobody is where the other one should be.
    fn elsewhere(&self, srv: &Server, st: &mut State, i: usize, j: usize, process: Option<[u8; 12]>) {
        let message = format!("the server at this address is the member {}", st.others[j].host);
        let x = &st.others[i];
        if x.message != message {
            eprintln!("replication: {} and {} lead to the same server, which counts as one member, the second. If that is so for good, take the first out of the configuration", x.host, st.others[j].host);
        }
        let x = &mut st.others[i];
        *x = Other { message, process, role: Role::Down, told: x.told, ..Other::new(x.id, &x.host) };
        if st.primary == Some(i) {
            st.primary = None;
            self.changed(srv);
        }
    }
    /// A heartbeat had no answer: `fresh`, on a new connection. Returns whether it was to the primary, on whose machine no server runs.
    fn no_answer(&self, srv: &Server, st: &mut State, i: usize, e: Err, fresh: bool, most: Duration) -> bool {
        let primary = st.primary == Some(i);
        let mut ended = false;
        if fresh {
            // No server is there: that needs no patience, as silence does, which may be the network's.
            let since = refused(&e).then(|| st.others[i].refused.unwrap_or(Instant::now()));
            st.others[i].refused = since;
            if let Some(t) = since.filter(|_| primary) {
                ended = true;
                if t.elapsed() >= REFUSED {
                    eprintln!("replication: no server runs at {} any more, which was primary", st.others[i].host);
                    st.primary = None;
                    st.election.primary_ended();
                    self.changed(srv);
                }
            }
        }
        let x = &mut st.others[i];
        if fresh {
            x.silent.get_or_insert_with(Instant::now);
        }
        x.message = e.msg;
        if !x.up(most) && x.role != Role::Down {
            (x.role, x.heard, x.since) = (Role::Down, None, None);
            if st.primary == Some(i) {
                st.primary = None;
                self.changed(srv);
            }
        }
        ended
    }
    /// The same for whoever does not hold the state.
    pub fn beat_soon(&self) {
        self.beat_now(&mut self.lock());
    }
    /// Has every heartbeat go out now.
    pub(super) fn beat_now(&self, st: &mut State) {
        st.beats.round += 1;
        self.beats.notify_all();
    }
    /// The first snapshot read in a while: every member that is up hears of it before the time is chosen, and remembers
    /// everything from then on. So the session can go on at any of them, also if this one dies at once.
    pub fn all_remember(&self, srv: &Server) {
        let mut st = self.lock();
        self.beat_now(&mut st);
        let (beat, end) = (st.beats.round, Instant::now() + Duration::from_millis(500));
        let waits = |st: &State| st.rest().any(|(.., x)| x.told < beat && x.role.whole());
        while waits(&st) && Instant::now() < end && !srv.quit.load(Acquire) {
            st = self.news.wait_timeout(st, Duration::from_millis(1)).unwrap().0;
        }
        let far = st.others.iter().map(|x| x.applied.ts).max().unwrap_or(0).max(srv.db.log.last().ts);
        srv.db.window.from(far);
    }
}
pub fn heartbeat(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let name = cx.arg.as_str().unwrap_or("");
    if name != r.name {
        return err(INCONSISTENT_REPLICA_SET_NAMES, format!("Our set name of {} does not match name {name} reported by remote node", r.name));
    }
    let mut st = r.lock();
    r.same_set(&st, cx.body)?;
    r.learn(cx.srv, &mut st, cx.body, None);
    let from = st.sender(cx.body);
    if let Some(i) = from.filter(|i| st.others[*i].says(process(cx.body))) {
        st.others[i].called = now_ms();
    }
    let theirs = get(cx.body, b"v").map(|_| (opt_int(cx.body, "v", -2), opt_int(cx.body, "configTerm", -1)));
    r.describe(cx.srv, &st, theirs.filter(|t| t.0 != -2), from, o);
    if theirs.is_some() {
        r.advance(cx.srv, &st);
        drop(st);
        cx.srv.wrote();
    }
    Ok(())
}
