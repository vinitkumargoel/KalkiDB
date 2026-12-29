//! What a member knows at the moment, all of it behind one lock: who the others are, which state it is in, whom it follows.
use crate::commands::cmd::Server;
use crate::replication::config::Config;
use crate::replication::kept::Kept;
use crate::replication::member::{Other, random_ms};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::storage::log::Stamp;
use std::time::{Duration, Instant};

pub struct State {
    pub kept: Kept,
    /// This member's place in the configuration.
    pub me: Option<usize>,
    pub role: Role,
    /// Place of the member known to be primary.
    pub primary: Option<usize>,
    /// When this member became primary: the optime and the time.
    pub elected: Option<(u64, i64)>,
    /// Does not stand for election before that.
    pub frozen: Option<Instant>,
    pub maintenance: i32,
    /// When the disk last did not answer for longer than the set does without a primary. None: it is well, and has been for a while.
    pub stuck: Option<Instant>,
    /// Members whose log no longer goes back to where this one is, and whether this one has records that no other has.
    pub gone: Vec<String>,
    pub apart: bool,
    /// The primary's machine answers, but no server does there: it has ended, and nobody need wait for a sign of life.
    pub fled: bool,
    /// What is known of the members, by their places. This one has an entry too, which says nothing.
    pub others: Vec<Other>,
    /// The last sign of life from a primary, and how long this member does without one before it stands for election.
    pub heard: Instant,
    pub patience: Duration,
    /// The set was started here, by this very process.
    pub starter: bool,
    /// A newer configuration, from another member.
    pub offer: Option<Config>,
    /// Host of the member it copies from, and of the one that replSetSyncFrom has named.
    pub source: Option<String>,
    pub asked: Option<String>,
    /// Members that have a thread for heartbeats. `beat` changes when all are to go out at once, `tell` when there is progress to report.
    pub beats: Vec<(i64, String)>,
    pub beat: u64,
    pub tell: u64,
    /// This member is primary, but fetches what another one still has before it takes writes.
    pub catching: Option<Catching>,
    /// It has said that there is no room to copy everything.
    pub(super) told: bool,
    /// When it may take over from a primary of lower priority.
    pub(super) takeover: Option<Instant>,
}
pub struct Catching {
    pub from: usize,
    pub to: Stamp,
    pub until: Option<Instant>,
}
impl State {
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
