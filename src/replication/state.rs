//! What a member knows at the moment, all of it behind one lock: who the others are, which state it is in, whom it follows.
//! What belongs to one task has a type of its own: `Kept` is also on disk, `Election` says when to stand, `Copies` whom to copy from.
use crate::base::cluster_part;
use crate::commands::cmd::Server;
use crate::replication::config::{Config, MOST_TERM, Member};
use crate::replication::election::Election;
use crate::replication::kept::Kept;
use crate::replication::member::Other;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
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
    /// A newer configuration, from another member.
    pub(super) offer: Option<Config>,
    pub(super) election: Election,
    pub(super) copies: Copies,
    pub(super) health: Health,
    pub(super) beats: Beats,
    /// Changes when there is progress to report to the member this one copies from.
    pub(super) tell: u64,
}
/// More elections than this cannot have passed since a member last heard of the others.
const LEAP: i64 = 1 << 24;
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
}
/// What keeps this member from its work.
#[derive(Default)]
pub(super) struct Health {
    /// How often replSetMaintenance has sent it to rest.
    pub(super) maintenance: i32,
    /// When the disk last did not answer for longer than the set does without a primary. None: it is well, and has been for a while.
    pub(super) stuck: Option<Instant>,
    /// It has said that there is no room to copy everything.
    pub(super) no_room_told: bool,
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
        State { kept, me: None, role: Role::Startup, primary: None, others: vec![], offer: None, election: Election::new(), copies: Copies::default(), health: Health::default(), beats: Beats::default(), tell: 0 }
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
    /// The other members: the place of each, what the configuration says of it, and what is known of it.
    pub(super) fn rest(&self) -> impl Iterator<Item = (usize, &Member, &Other)> {
        let members = self.kept.config.iter().flat_map(|c| &c.members);
        members.zip(&self.others).enumerate().map(|(i, (m, x))| (i, m, x)).filter(|(i, ..)| Some(*i) != self.me)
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
    /// Another member is in a later term.
    pub(super) fn see_term(&mut self, r: &Repl, srv: &Server, term: i64) {
        if term > MOST_TERM || term - self.kept.term > LEAP {
            // each election adds one. Taking this over would use up the terms that there are, for the whole set
            return unlikely(term);
        }
        if term > self.kept.term {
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
