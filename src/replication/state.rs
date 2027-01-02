//! What a member knows at the moment, all of it behind one lock: who the others are, which state it is in, whom it follows.
//! What belongs to one task has a type of its own: `Kept` is also on disk, `Election` says when to stand, `Copies` whom to copy from.
use std::collections::VecDeque;
use crate::base::cluster_part;
use crate::commands::cmd::Server;
use crate::replication::config::{Config, MOST_TERM, Member};
use crate::replication::election::Election;
use crate::replication::kept::Kept;
use crate::replication::member::{Other, order};
use crate::storage::log::Stamp;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::types::bson::{get, opt_str};
use std::time::{Duration, Instant};

pub struct State {
    pub(super) kept: Kept,
    /// This member's place in the configuration.
    pub(super) me: Option<usize>,
    pub(super) role: Role,
    /// Place of the member known to be primary.
    pub(super) primary: Option<usize>,
    /// What is known of the members, by their places. This one has an entry too, which says nothing.
    pub(super) others: Vec<Other>,
    /// Nothing more is taken for being on a majority until then, so that a new member can catch up with what is. See `take_in`.
    pub(super) hold: Option<Instant>,
    /// A newer configuration, from another member.
    pub(super) offer: Option<Config>,
    pub(super) election: Election,
    /// How far others have moved the term on since this server began, and when that was.
    pub(super) moved: (i64, Instant),
    pub(super) copies: Copies,
    pub(super) health: Health,
    pub(super) news: News,
    pub(super) beats: Beats,
    /// Changes when there is progress to report to the member this one copies from.
    pub(super) tell: u64,
}
/// Older than this must not be what a member gives to those who can't know how old it is (doors/s3).
const OLDEST: Duration = Duration::from_secs(30);
/// More elections than this cannot have passed since a member last heard of the others. It is also the most that others can move the term on
/// while this server runs, beyond some for each second: many smaller steps would use up the terms as well.
const LEAP: i64 = 1 << 24;
const LEAP_A_SECOND: i64 = 10;
fn unlikely(term: i64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| eprintln!("replication: another member speaks of term {term}, which cannot be: that is ignored"));
}

/// Whom this member copies from.
#[derive(Default)]
pub(super) struct Copies {
    /// Host of the member it copies from, and of the one that replSetSyncFrom has named.
    pub(super) source: Option<String>,
    pub(super) asked: Option<String>,
    /// Members whose log no longer goes back to where this one is, and whether this one has records that no other has.
    pub(super) gone: Vec<String>,
    pub(super) apart: bool,
    /// Why its first copy failed, while it waits to begin another.
    pub(super) failed: Option<String>,
    /// What a member with a delay waits for, where that is not what one would expect.
    pub(super) waits: Option<String>,
}
/// What keeps this member from its work.
#[derive(Default)]
pub(super) struct Health {
    /// How often replSetMaintenance has sent it to rest.
    pub(super) maintenance: i32,
    /// When the disk last did not answer for longer than the set does without a primary. None: it is well, and has been for a while.
    pub(super) stuck: Option<Instant>,
    /// Since when the disk has had no room for new writes. None: it has.
    pub(super) full: Option<Instant>,
    /// It has said that there is no room to copy everything.
    pub(super) no_room_told: bool,
}
/// How old what this member has can be.
#[derive(Default)]
pub(super) struct News {
    /// It had all that the primary had at this moment.
    all: Option<Instant>,
    /// How far the primary was, and when: this member doesn't have all of that yet.
    next: Option<((u32, u64), Instant)>,
    /// How far the primary was at some times, for a member with a delay.
    marks: VecDeque<(Instant, (u32, u64))>,
    /// How far the primary of this term was when it was first heard.
    goal: Option<(i64, (u32, u64))>,
}
impl News {
    /// The primary is so far now, and this member so far.
    pub(super) fn note(&mut self, primary: (u32, u64), own: (u32, u64)) {
        let now = Instant::now();
        let (far, at) = *self.next.get_or_insert((primary, now));
        if own >= far {
            self.all = Some(at);
            self.next = (own < primary).then_some((primary, now));
        }
        if own >= primary {
            self.all = Some(now);
        }
    }
    /// The same for a member that is to stay so far behind.
    pub(super) fn mark(&mut self, primary: (u32, u64), delay: Duration) {
        if delay.is_zero() {
            self.marks.clear();
            return;
        }
        let now = Instant::now();
        if self.marks.back().is_none_or(|m| m.1 != primary && now - m.0 > delay / 200) {
            self.marks.push_back((now, primary));
        }
        while self.marks.get(1).is_some_and(|m| now - m.0 >= delay) {
            self.marks.pop_front();
        }
    }
    /// Has the primary had this for so long? It knows no clock but this member's own.
    pub(super) fn is_old(&self, at: (u32, u64), delay: Duration) -> bool {
        self.marks.iter().take_while(|m| m.0.elapsed() >= delay).any(|m| at <= m.1)
    }
    /// The primary of this term is so far, and this member's disk so far. Has it all by now that the primary had when it was first heard? That is
    /// everything this member can ever have said that it had.
    pub(super) fn sure(&mut self, term: i64, primary: (u32, u64), own: (u32, u64)) -> bool {
        if self.goal.is_none_or(|g| g.0 != term) {
            self.goal = Some((term, primary));
        }
        self.goal.is_some_and(|g| own >= g.1)
    }
    /// This member was the primary until now.
    pub(super) fn was_primary(&mut self) {
        *self = News { all: Some(Instant::now()), ..News::default() };
    }
}
#[derive(Default)]
pub(super) struct Beats {
    /// Members that have a thread for heartbeats.
    pub(super) threads: Vec<(i64, String)>,
    /// Changes when all heartbeats are to go out at once.
    pub(super) round: u64,
}
impl State {
    /// What a member knows that has just started.
    pub(super) fn new(kept: Kept) -> State {
        State { kept, me: None, role: Role::Startup, primary: None, others: vec![], hold: None, offer: None, election: Election::new(), moved: (0, Instant::now()), copies: Copies::default(), health: Health::default(), news: News::default(), beats: Beats::default(), tell: 0 }
    }
    /// Whether every other member has said that it knows records which tell only what is new in a document. Not in a shard: whoever moves
    /// its documents wants them whole.
    pub(super) fn note_small(&self, srv: &Server) {
        let c = self.kept.config.as_ref();
        let all = c.filter(|c| c.members.len() == self.others.len()).is_some_and(|_| self.rest().all(|(_, m, x)| m.arbiter || x.small));
        let all = all && self.me.is_some() && cluster_part::part() != cluster_part::Part::Shard;
        srv.db.log.allow_small(all);
        srv.db.log.allow_undo(all && self.rest().all(|(_, m, x)| m.arbiter || x.undo));
    }
    /// The place of the member that says this of itself. After a change of address there are two servers for a while that go by one id: the one that
    /// has left doesn't know it yet, and what it says holds for itself alone, not for the one that has its place now.
    pub(super) fn sender(&self, d: &[u8]) -> Option<usize> {
        let id = get(d, b"fromId")?.as_i64()?;
        self.others.iter().position(|x| x.id == id && opt_str(d, "from") == Some(&x.host))
    }
    /// Which other member the server is that gives this answer at the address of a member: two addresses lead to one server then. It counts for its
    /// own place alone, or it would have two votes, and a write that only it has would be on two members.
    pub(super) fn other(&self, i: usize, d: &[u8]) -> Option<usize> {
        self.sender(d).filter(|j| *j != i)
    }
    /// Another process than the one at this member's address has spoken in its name. True if the address is to be asked again.
    pub(super) fn doubt(&mut self, i: usize, process: Option<[u8; 12]>) -> bool {
        std::mem::replace(&mut self.others[i].doubt, process) != process
    }
    /// May this configuration be taken from the member at this place? One that has been added and has not taken over this set's own yet may have been
    /// used apart, and bring what somebody has forced on it there: the others would follow it and be no members any more.
    pub(super) fn believes(&self, place: Option<usize>, c: &Config) -> bool {
        let (Some(own), Some(me)) = (&self.kept.config, self.me) else { return true };
        let known = place.is_some_and(|i| Some(i) == self.me || !self.kept.strangers.contains(&self.others[i].host));
        let me = &own.members[me];
        known || c.term != -1 && c.members.iter().any(|m| m.id == me.id || m.host == me.host)
    }
    /// May a member that has lost what it had speak for one whose log ends there? Yes if all others that have data are there, and none has more.
    /// Else one that is away may have what this member once confirmed.
    pub(super) fn vouched(&self, last: &Stamp) -> bool {
        let limit = self.timeout();
        self.rest().filter(|(_, m, _)| m.vote() && !m.arbiter).all(|(_, _, x)| x.up(limit) && order(&x.applied) <= order(last))
    }
    /// The other members: the place of each, what the configuration says of it, and what is known of it.
    pub(super) fn rest(&self) -> impl Iterator<Item = (usize, &Member, &Other)> {
        let members = self.kept.config.iter().flat_map(|c| &c.members);
        members.zip(&self.others).enumerate().map(|(i, (m, x))| (i, m, x)).filter(|(i, ..)| Some(*i) != self.me)
    }
    /// Have all others that are there the same configuration as this member?
    pub(super) fn all_know(&self) -> bool {
        let (own, limit) = (self.kept.config.as_ref().map(|c| (c.version, c.term)), self.timeout());
        self.rest().all(|(.., x)| !x.up(limit) || Some(x.config) == own)
    }
    /// Those of them that could be primary now.
    pub(super) fn heirs(&self) -> impl Iterator<Item = (usize, &Member, &Other)> {
        let limit = self.timeout();
        self.rest().filter(move |(_, m, x)| m.electable() && x.up(limit) && x.role == Role::Secondary)
    }
    pub(super) fn timeout(&self) -> Duration {
        Duration::from_millis(self.kept.config.as_ref().map_or(10_000, |c| c.election_timeout) as u64)
    }
    /// The primary has given a sign of life.
    pub(super) fn hear_primary(&mut self) {
        self.election.hear(self.timeout());
    }
    /// Is the primary this member knows of still there?
    pub(super) fn primary_up(&self) -> bool {
        self.role == Role::Primary || self.primary.is_some() && self.election.heard.elapsed() < self.timeout()
    }
    /// Can what this member has be older than its readers may be told? It may not have heard of keys that were deleted and files that were
    /// closed: because it can't reach the primary, there is none, or it is behind, perhaps on purpose.
    pub(super) fn too_old(&self) -> bool {
        let pause = Duration::from_millis(self.kept.config.as_ref().map_or(0, |c| c.heartbeat).max(0) as u64);
        self.role != Role::Primary && self.news.all.is_none_or(|t| t.elapsed() > OLDEST + pause * 2)
    }
    /// Another member is in a later term.
    pub(super) fn see_term(&mut self, r: &Repl, srv: &Server, term: i64) {
        let by = term.saturating_sub(self.kept.term).max(0);
        let most = LEAP + self.moved.1.elapsed().as_secs() as i64 * LEAP_A_SECOND;
        if term > MOST_TERM || by > LEAP || self.moved.0 + by > most {
            // each election adds one. Taking this over would use up the terms that there are, for the whole set
            return unlikely(term);
        }
        if term > self.kept.term {
            self.moved.0 += by;
            (self.kept.term, self.kept.vote) = (term, None);
            if self.role == Role::Primary {
                r.step_down(srv, self);
            }
            self.primary = None;
        }
    }
    /// Is this member not to be used for now?
    pub(super) fn resting(&self) -> bool {
        self.health.maintenance > 0 || self.health.stuck.is_some()
    }
    /// The state that others are told: a secondary in maintenance, or whose disk does not answer, calls itself recovering.
    pub(super) fn shown_role(&self) -> Role {
        if self.resting() && self.role == Role::Secondary { Role::Recovering } else { self.role }
    }
}
