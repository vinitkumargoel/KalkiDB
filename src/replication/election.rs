//! Elections are those of Raft, with MongoDB's additions: dry runs, priorities, and a new primary that catches up first.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::Peer;
use crate::replication::commands::repl;
use crate::replication::config::{Config, MOST_TERM};
use crate::replication::member::{get_stamp, order, process, put_stamp, random_ms};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::storage::log::Stamp;
use crate::storage::oplog;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a vote may take at most, and how long to listen for more once enough have come.
const VOTING: Duration = Duration::from_secs(5);
const MORE: Duration = Duration::from_millis(30);
/// A member whose disk has been at the same write for so long does not vote: it could not tell before the vote is over.
const UNHEARD: Duration = Duration::from_secs(2);

/// Where this member is with elections: the one it has won, and when it may stand for the next.
pub(super) struct Election {
    /// When this member became primary: the optime and the time.
    pub(super) won: Option<(u64, i64)>,
    /// This member is primary, but fetches what another one still has before it takes writes.
    pub(super) catching: Option<Catching>,
    /// Does not stand for election before that.
    pub(super) frozen: Option<Instant>,
    /// The last sign of life from a primary, and how long this member does without one before it stands for election.
    pub(super) heard: Instant,
    pub(super) patience: Duration,
    /// The primary's machine answers, but no server does there: it has ended, and nobody need wait for a sign of life.
    pub(super) fled: bool,
    /// The set was started here, by this very process.
    pub(super) starter: bool,
    /// When it may take over from a primary of lower priority.
    pub(super) takeover: Option<Instant>,
}
/// What a new primary lacks: the end of the log of the member at this place.
pub(super) struct Catching {
    pub(super) from: usize,
    pub(super) to: Stamp,
    pub(super) until: Option<Instant>,
}
impl Election {
    pub(super) fn new() -> Election {
        Election { won: None, catching: None, frozen: None, heard: Instant::now(), patience: Duration::from_secs(10), fled: false, starter: false, takeover: None }
    }
    /// The primary has given a sign of life. `limit` is the set's election timeout, here and below.
    pub(super) fn hear(&mut self, limit: Duration) {
        (self.heard, self.fled) = (Instant::now(), false);
        self.patience = limit + random_ms(limit.as_millis() as i64 * 15 / 100);
    }
    /// The primary has ended, so that this member need not wait long.
    pub(super) fn primary_ended(&mut self) {
        (self.fled, self.heard, self.patience) = (true, Instant::now(), random_ms(150));
    }
    /// How much longer it must not stand. None: it may.
    pub(super) fn still_frozen(&mut self) -> Option<Duration> {
        let left = self.frozen?.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
        if left.is_none() {
            self.frozen = None;
        }
        left
    }
    /// Is it time to take over from a primary of lower priority? The more members have a higher one than this, the longer it waits.
    pub(super) fn takeover_due(&mut self, limit: Duration, above: u32) -> bool {
        let now = Instant::now();
        *self.takeover.get_or_insert_with(|| now + limit * (above + 1) + random_ms(limit.as_millis() as i64 / 10)) <= now
    }
    /// Nobody has won the round that this member has begun. `took` is how long it was, if others have answered. Then the random part begins
    /// when the round is over and is long beside it: else the next round of two candidates would end like this one.
    pub(super) fn lost(&mut self, limit: Duration, took: Duration, fled: bool) {
        let random = (limit.min(Duration::from_millis(1500)) / 3).max((took * 2).min(limit / 2));
        self.patience = if fled { Duration::from_millis(100) + random_ms(200) } else { (limit / 4).min(Duration::from_secs(1)).max(took) + random_ms(random.as_millis() as i64) };
    }
}
/// What came of asking for votes.
#[derive(Default)]
struct Votes {
    /// Votes for this member, its own included.
    granted: usize,
    /// The furthest log seen, and the place of the member that has it.
    best: Option<(usize, Stamp)>,
}
/// Answers to a ballot: the member's place, whether its vote counts, and what it said.
type Answers = mpsc::Receiver<(usize, bool, Res<Vec<u8>>)>;

impl Repl {
    /// What this member sends to those who may vote.
    fn ballot(&self, srv: &Server, st: &State, c: &Config, me: usize, term: i64, dry: bool) -> Vec<u8> {
        doc(|o| {
            o.i32("replSetRequestVotes", 1);
            o.str("setName", &self.name);
            o.bool("dryRun", dry);
            o.i64("term", term);
            o.i64("candidateId", c.members[me].id);
            o.f64("priority", c.members[me].priority);
            if dry && st.election.fled {
                o.bool("primaryEnded", true);
            }
            o.i64("configVersion", c.version);
            o.i64("configTerm", c.term);
            c.put_id(o);
            o.raw(OID, b"process", &self.process);
            put_stamp(o, "lastApplied", &srv.db.log.last());
            o.str("$db", "admin");
        })
    }
    /// Asks everyone who may vote.
    fn ask(&self, srv: &Server, term: i64, dry: bool) -> Votes {
        let start = Instant::now();
        let (mut open, answers, need, own, most) = {
            let st = self.lock();
            let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return Votes::default() };
            let most = st.timeout().min(VOTING);
            let (open, answers) = send_ballots(&st, &self.ballot(srv, &st, c, me, term, dry), most);
            (open, answers, c.majority(), c.members[me].vote(), most)
        };
        let last = Instant::now() + most;
        let mut enough = None;
        let mut votes = Votes { granted: own as usize, best: None };
        let mut voters = vec![self.process];
        while !open.is_empty() {
            let now = Instant::now();
            let end = if votes.granted >= need {
                *enough.get_or_insert(now + if dry { Duration::ZERO } else { MORE })
            } else if votes.best.is_some() {
                // Those silent for so long that they count as gone get as much time again as the others took. Waiting for them to
                // the last would have two candidates that voted for themselves try again at the same moment, for ever.
                let st = self.lock();
                let gone = open.iter().filter_map(|&i| st.others.get(i)?.heard).max().map_or(now, |t| t + st.timeout());
                gone.max(now + (now - start).max(MORE))
            } else {
                last
            };
            let Ok((i, counts, r)) = answers.recv_timeout(end.min(last).saturating_duration_since(Instant::now())) else { break };
            open.retain(|x| *x != i);
            let Ok(d) = r else { continue };
            // (each server has one vote, however many addresses lead to it)
            if self.lock().other(i, &d).is_some() || process(&d).is_some_and(|p| voters.contains(&p)) {
                continue;
            }
            voters.extend(process(&d));
            votes.granted += (counts && opt_bool(&d, "voteGranted", false)) as usize;
            let far = get_stamp(&d, "applied");
            if votes.best.is_none_or(|b| order(&far) > order(&b.1)) {
                votes.best = Some((i, far));
            }
            let mut st = self.lock();
            if let Some(x) = st.others.get_mut(i) {
                (x.heard, x.since) = (Some(Instant::now()), x.since.or(Some(Instant::now())));
            }
            st.see_term(self, srv, opt_int(&d, "term", -1));
            if st.kept.term > term {
                return Votes::default();
            }
        }
        votes
    }
    /// Stands for election. True: this member is primary now, though it may have to catch up before it takes writes.
    pub(super) fn stand(&self, srv: &Server, dry: bool, why: &str) -> bool {
        let need = |st: &State| st.kept.config.as_ref().map_or(usize::MAX, |c| c.majority());
        let fit = |st: &State| st.role == Role::Secondary && !st.resting() && st.me.is_some_and(|me| st.kept.config.as_ref().unwrap().members[me].electable()) && (!st.kept.unsure || st.vouched(&srv.db.log.last()));
        let by = |st: &State| st.kept.config.as_ref().map(|c| (c.version, c.term));
        let (term, asked) = {
            let st = self.lock();
            if !fit(&st) {
                return false;
            }
            (st.kept.term, by(&st))
        };
        if dry && self.ask(srv, term, true).granted < need(&self.lock()) {
            return false;
        }
        {
            let mut st = self.lock();
            if !fit(&st) || st.kept.term != term {
                return false;
            }
            if term >= MOST_TERM {
                eprintln!("replication: cannot stand for election: there is no term after {term}");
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
        let votes = self.ask(srv, term + 1, false);
        let mut st = self.lock();
        // (a newer configuration may need fewer votes than the one that these were asked for with, and another primary may have been chosen by it)
        if votes.granted < need(&st) || by(&st) != asked || !fit(&st) || st.kept.term != term + 1 {
            return false;
        }
        (st.role, st.primary, st.election.frozen) = (Role::Primary, st.me, None);
        let ahead = votes.best.filter(|b| order(&b.1) > order(&srv.db.log.last()));
        let wait = st.kept.config.as_ref().unwrap().catch_up;
        st.election.catching = ahead.filter(|_| wait != 0).map(|(from, to)| Catching { from, to, until: (wait > 0).then(|| Instant::now() + Duration::from_millis(wait as u64)) });
        // the thread that copies must have stopped, or go on with what is missing
        self.moves.fetch_add(1, AcqRel);
        if st.election.catching.is_none() {
            self.reign(srv, &mut st);
        }
        self.beat_now(&mut st);
        self.changed(srv);
        true
    }
    /// The elected member begins to take writes.
    pub fn reign(&self, srv: &Server, st: &mut State) {
        st.election.catching = None;
        let term = st.kept.term;
        let mut next = st.kept.clone();
        next.led = true;
        let c = next.config.as_mut().unwrap();
        if c.term != -1 || term == 1 {
            c.term = term;
        }
        let log = &srv.db.log;
        let r = self.keep(&next).and_then(|_| {
            st.kept = next;
            let reopen = self.reopen.get();
            let _still = reopen.map(|_| srv.db.sessions.promises.copying.lock().unwrap());
            reopen.map_or(Ok(()), |f| f(srv))?;
            log.allow(Some(term as u32));
            let p = log.reign(&oplog::notice("new primary"))?;
            if reopen.is_some() {
                srv.db.sessions.promises.reigns(p.ts);
            }
            Ok(p)
        });
        match r {
            Ok(p) => {
                st.election.won = Some((p.ts, now_ms()));
                self.moves.fetch_add(1, AcqRel);
                self.sweep.store(true, Release);
                log.ask_sync(log.written());
                eprintln!("replication: primary in term {term}");
                self.beat_now(st);
                self.changed(srv);
            }
            Err(e) => {
                eprintln!("replication: could not become primary: {}", e.msg);
                self.step_down(srv, st);
                st.election.frozen = Some(Instant::now() + Duration::from_secs(1));
            }
        }
    }
    /// Stops being primary.
    pub fn step_down(&self, srv: &Server, st: &mut State) {
        srv.db.log.allow(None);
        (st.role, st.primary, st.election.won, st.election.catching) = (Role::Secondary, None, None, None);
        st.hear_primary();
        st.news.was_primary();
        eprintln!("replication: no longer primary");
        self.purge.store(true, Release);
        self.moves.fetch_add(1, AcqRel);
        self.beat_now(st);
        self.changed(srv);
    }
}
/// Sends a ballot to all others, each on a thread of its own. Returns the places of those who have it, and where the answers come. Those
/// without a vote are asked too: one of them may have writes the others lack.
fn send_ballots(st: &State, ballot: &[u8], most: Duration) -> (Vec<usize>, Answers) {
    let (tx, rx) = mpsc::channel();
    let mut open = vec![];
    for (i, m, _) in st.rest() {
        let (tx, host, body, counts) = (tx.clone(), m.host.clone(), ballot.to_vec(), m.vote());
        let t = std::thread::Builder::new().name("vote".into()).stack_size(256 << 10).spawn(move || {
            let r = Peer::dial(&host, most).and_then(|mut p| p.call(&body, most));
            _ = tx.send((i, counts, r));
        });
        if t.is_ok() {
            open.push(i);
        }
    }
    (open, rx)
}
/// What a candidate says of itself.
struct Candidate<'a> {
    id: i64,
    term: i64,
    set: Option<&'a str>,
    set_id: Option<&'a [u8]>,
    /// Version and term of its configuration.
    config: (i64, i64),
    last: Stamp,
    priority: f64,
    /// It only asks whether it would win.
    dry: bool,
    /// It has given up on the primary early, as no server runs there any more.
    primary_ended: bool,
    process: Option<[u8; 12]>,
}
impl Candidate<'_> {
    fn read(b: &[u8]) -> Candidate<'_> {
        Candidate {
            id: opt_int(b, "candidateId", -1),
            term: opt_int(b, "term", -1),
            set: opt_str(b, "setName"),
            set_id: get(b, b"setId").map(|e| e.v),
            config: (opt_int(b, "configVersion", -1), opt_int(b, "configTerm", -1)),
            last: get_stamp(b, "lastApplied"),
            priority: get(b, b"priority").map_or(0.0, |p| p.as_f64()),
            dry: opt_bool(b, "dryRun", false),
            primary_ended: opt_bool(b, "primaryEnded", false),
            process: process(b),
        }
    }
    /// Why it does not get this member's vote, whose log ends at `mine` and whose disk has been at the same write for so long. None: it does.
    fn refusal(&self, set: &str, st: &State, mine: &Stamp, stuck: Duration) -> Option<String> {
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return Some("this member has no configuration yet".into()) };
        if self.set != Some(set) {
            return Some("candidate's set name differs from ours".into());
        }
        if c.is_other(self.set_id) || !c.members.iter().any(|m| m.id == self.id) {
            return Some("the candidate is not a member of this set".into());
        }
        if self.term > MOST_TERM {
            return Some("there is no such term".into());
        }
        if self.term < st.kept.term {
            return Some(format!("candidate's term ({}) is lower than mine ({})", self.term, st.kept.term));
        }
        if c.newer_than(self.config.0, self.config.1) {
            return Some("candidate's config is older than mine".into());
        }
        if !matches!(st.role, Role::Arbiter | Role::Primary | Role::Secondary | Role::Recovering) {
            // it may have been part of a majority for something it no longer has
            return Some(format!("this member is still in state {}", st.role.name()));
        }
        if st.role != Role::Arbiter && order(&self.last) < order(mine) {
            return Some("candidate's data is staler than mine".into());
        }
        // (nobody asks twice in a term: another server may go by the same id)
        if let Some(v) = st.kept.vote.filter(|_| !self.dry && self.term == st.kept.term) {
            return Some(format!("already voted for a candidate ({v}) this term ({})", self.term));
        }
        if st.kept.unsure && !c.members[me].arbiter && !st.vouched(&self.last) {
            return Some("this member has lost what it had, and no primary has shown yet that it has everything again".into());
        }
        if stuck > UNHEARD {
            return Some("this member's disk does not answer, so it cannot note its vote".into());
        }
        // one that others can reach stays
        if self.primary_ended && st.primary_up() && st.primary.is_none_or(|p| c.members[p].id != self.id && st.others[p].refused.is_none()) {
            return Some("this member can still reach the primary".into());
        }
        if c.members[me].arbiter && st.primary.is_some_and(|p| st.primary_up() && c.members[p].id != self.id && c.members[p].priority >= self.priority) {
            return Some("can see a healthy primary of equal or greater priority".into());
        }
        None
    }
}
pub fn request_votes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let who = Candidate::read(cx.body);
    let mut st = r.lock();
    let log = &cx.srv.db.log;
    let mine = log.last();
    let place = st.others.iter().position(|x| x.id == who.id);
    // it may have been that member once. Whoever is at the address now would vote, and be primary, beside it
    let stranger = place.filter(|&i| Some(i) != st.me && !st.others[i].says(who.process) && st.others[i].process.is_some() && st.others[i].silent.is_none());
    let mut refusal = who.refusal(&r.name, &st, &mine, log.stuck());
    if let Some(i) = stranger {
        refusal = Some("another server answers at the address of that member".into());
        if st.doubt(i, who.process) {
            r.beat_now(&mut st);
        }
    }
    if who.primary_ended {
        r.beat_now(&mut st); // to see for itself, before it is asked again
    }
    if !who.dry {
        if place.is_some() && stranger.is_none() {
            st.see_term(r, cx.srv, who.term);
        }
        // (a term that it does not take over is too far off for a vote)
        refusal = refusal.or_else(|| (st.kept.term != who.term).then(|| "its term is too far ahead of mine".into()));
        if refusal.is_none() {
            r.update(&mut st, |k| (k.term, k.vote) = (who.term, Some(who.id)))?; // on disk before the answer
            st.hear_primary(); // gives the winner time to say so
        }
    }
    o.i64("term", st.kept.term);
    o.bool("voteGranted", refusal.is_none());
    o.str("reason", refusal.as_deref().unwrap_or(""));
    o.raw(OID, b"process", &r.process);
    if let Some(me) = st.me {
        o.i64("fromId", st.others[me].id);
        o.str("from", &st.others[me].host);
    }
    // (whoever wins need not wait for what a dead disk holds)
    if st.role.whole() && log.stuck() <= UNHEARD {
        put_stamp(o, "applied", &mine);
    }
    Ok(())
}
