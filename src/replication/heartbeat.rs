//! Heartbeats: members tell each other that they are alive, how far each has got, and who is primary.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::Peer;
use crate::replication::commands::repl;
use crate::replication::config::Config;
use crate::replication::member::{get_stamp, put_stamp, random_ms};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// How long a primary's machine has to refuse connections until the others take the server there for ended. One that is started again at once
/// is there before that.
pub(super) const REFUSED: Duration = Duration::from_millis(500);

impl Repl {
    /// What this member says of itself in a heartbeat, or in the answer to one. The other's config is (version, term): if it is
    /// older, the newer one comes along.
    pub(super) fn describe(&self, srv: &Server, st: &State, theirs: Option<(i64, i64)>, o: &mut Vec<u8>) {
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
    pub(super) fn learn(&self, srv: &Server, st: &mut State, d: &[u8]) {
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
    pub(super) fn beat(&self, srv: &Server, who: &(i64, String)) {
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
}
pub fn heartbeat(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let name = cx.arg.as_str().unwrap_or("");
    if name != r.name {
        return err(FAIL_POINT_ENABLED, format!("replica set names do not match, ours: {}; remote node's: {name}", r.name));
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
