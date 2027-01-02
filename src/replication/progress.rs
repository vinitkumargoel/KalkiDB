//! How far each member has got, what a majority has, and which writes that settles.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::owed::Owed;
use crate::commands::session::{Concern, W};
use crate::replication::commands::repl;
use crate::replication::config::Config;
use crate::replication::member::{Other, get_stamp, order};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::time::Instant;

/// How far the logs of the members go, by their places, as far as that counts. 0: it proves nothing.
struct Reached(Vec<u64>);
impl Reached {
    /// The newest optime that a majority has.
    fn by_majority(&self, c: &Config) -> Option<u64> {
        let mut v: Vec<u64> = c.members.iter().zip(&self.0).filter(|(m, _)| m.vote() && !m.arbiter).map(|x| *x.1).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.get(c.write_majority() - 1).copied()
    }
    /// Is a write from this optime where its concern asks? The majority is not found here: the commit point tells of that.
    fn meets(&self, c: &Config, w: &W, ts: u64) -> bool {
        let there = |i: usize| !c.members[i].arbiter && self.0[i] >= ts;
        let tags = |need: &[(String, i64)]| need.iter().all(|(k, n)| c.tag_values(k, there) as i64 >= *n);
        match w {
            W::N(n) => (0..self.0.len()).filter(|&i| there(i)).count() as i64 >= *n,
            W::Mode(m) if m == "majority" => false,
            W::Mode(m) => c.modes.iter().find(|x| x.0 == *m).is_some_and(|x| tags(&x.1)),
            W::Tags(t) => tags(t),
        }
    }
}

/// A named concern has to be in the configuration.
fn known_mode(c: &Config, w: &W) -> Res<()> {
    match w {
        W::Mode(m) if m != "majority" && !c.modes.iter().any(|x| x.0 == *m) => err(UNKNOWN_REPL_WRITE_CONCERN, format!("No write concern mode named '{m}' found in replica set configuration")),
        _ => Ok(()),
    }
}

impl Repl {
    /// The places of the members' logs that count in this term: on disk, or only applied. A place in an older term proves nothing.
    fn reached(&self, srv: &Server, st: &State, disk: bool) -> Reached {
        let (Some((first, _)), term) = (st.election.won, st.kept.term as u32) else { return Reached(vec![0; st.others.len()]) };
        let own = if disk { srv.db.log.durable() } else { srv.db.log.last() };
        let at = |(i, x): (usize, &Other)| match disk {
            _ if Some(i) == st.me => own,
            true => x.durable,
            false => x.applied,
        };
        // nobody has more of the primary's log than the primary itself: such a place proves nothing either
        let end = srv.db.log.last().ts;
        Reached(st.others.iter().enumerate().map(at).map(|s| if s.term == term && (first..=end).contains(&s.ts) { s.ts } else { 0 }).collect())
    }
    /// Has a majority of those who vote now got all that was once confirmed as being on a majority? When members went, those that are left need
    /// not have it, and then another change could make them enough to choose a primary without it.
    pub(super) fn has_all(&self, srv: &Server, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return true };
        c.members.len() < 2 || self.reached(srv, st, c.journal).by_majority(c).is_some_and(|ts| ts > 0 && ts >= srv.db.committed())
    }
    /// The same for what a change to `new` leaves of those who vote, if it only takes votes away: all of them that have data have everything,
    /// so whoever they choose has it too. Without this, nobody could take the vote of a member that is gone for good when a majority
    /// needs it.
    pub(super) fn left_have_all(&self, srv: &Server, st: &State, new: &Config) -> bool {
        let Some(c) = &st.kept.config else { return true };
        let at = self.reached(srv, st, c.journal).0;
        let least = srv.db.committed().max(1);
        new.members.iter().filter(|m| m.vote()).all(|m| {
            let was = c.members.iter().position(|o| (o.id, &o.host, o.arbiter) == (m.id, &m.host, m.arbiter) && o.vote());
            was.is_some_and(|i| m.arbiter || at[i] >= least)
        })
    }
    /// Has the member at this place all that was ever confirmed as being on a majority?
    pub(super) fn has_committed(&self, srv: &Server, st: &State, i: usize) -> bool {
        self.reached(srv, st, false).0[i] >= srv.db.committed().max(1)
    }
    /// Moves the commit point on when a majority has got further. Not before a majority has the configuration that says what one is: until then
    /// others go by the one before it, and could choose a primary that lacks what this one would confirm.
    pub(super) fn advance(&self, srv: &Server, st: &State) {
        let Some(c) = st.kept.config.as_ref().filter(|_| st.role == Role::Primary && srv.db.log.can_write()) else { return };
        if !self.spread(st) || st.hold.is_some_and(|t| t > Instant::now()) {
            return;
        }
        if let Some(ts) = self.reached(srv, st, c.journal).by_majority(c) {
            self.committed(srv, ts);
        }
    }
    /// Everything up to ts is on a majority. Call `wrote` once no lock is held.
    pub(super) fn committed(&self, srv: &Server, ts: u64) {
        if srv.db.commit_to(ts) {
            // what a majority has stays readable while newer writes come in
            let mut base = self.base.lock().unwrap();
            if let Some(s) = srv.db.log.snapshot(Some(srv.db.committed())) {
                *base = Some(s);
            }
        }
    }
    /// Has a write got as far as its concern asks? None: not yet.
    pub fn settled(&self, srv: &Server, w: &Owed) -> Option<Res<()>> {
        if w.concern.majority() && srv.db.committed() >= w.ts {
            return Some(Ok(()));
        }
        let st = self.lock();
        if st.role != Role::Primary || st.kept.term != w.term {
            return Some(err(STEPPED_DOWN, "Primary stepped down while waiting for replication"));
        }
        let c = st.kept.config.as_ref()?;
        if let Err(e) = known_mode(c, &w.concern.w) {
            return Some(Err(e)); // another configuration has taken it away since
        }
        self.reached(srv, &st, w.concern.j).meets(c, &w.concern.w, w.ts).then_some(Ok(()))
    }
    /// There is something new to report.
    pub(super) fn tell(&self, st: &mut State) {
        st.tell += 1;
        self.told.notify_all();
    }
    /// The log reached the disk: works out what is now safe on a majority.
    pub fn commit(&self, srv: &Server) {
        if self.several() {
            let mut st = self.lock();
            self.advance(srv, &st);
            self.tell(&mut st);
            drop(st);
            srv.wrote();
            return;
        }
        let safe = srv.db.log.safe_ts.load(Acquire);
        if srv.db.commit_to(safe) {
            srv.wrote();
        }
    }
    /// How far a write has to get that says nothing about it. With an arbiter among few members a majority may be out of reach.
    pub fn usual(&self) -> Concern {
        let st = self.lock();
        let few = st.kept.config.as_ref().is_some_and(|c| c.is_thin());
        Concern { w: if few { W::N(1) } else { W::Mode("majority".into()) }, j: false, most: 0, from: crate::commands::session::IMPLICIT }
    }
    /// Could a write ever reach as many members as this asks for?
    pub fn can_meet(&self, w: &W) -> Res<()> {
        let st = self.lock();
        let Some(c) = &st.kept.config else { return Ok(()) };
        let data = c.members.iter().filter(|m| !m.arbiter);
        let short = || err(UNSATISFIABLE_WRITE_CONCERN, "Not enough data-bearing nodes");
        let values = |tag: &str| c.tag_values(tag, |i| !c.members[i].arbiter) as i64;
        match w {
            W::N(n) if *n > data.count() as i64 => short(),
            W::N(_) => Ok(()),
            W::Mode(_) => known_mode(c, w),
            W::Tags(t) => {
                if let Some((k, _)) = t.iter().find(|t| values(&t.0) == 0) {
                    return err(NO_SUCH_KEY, format!("No replica set tag key {k} in config"));
                }
                if t.iter().any(|(k, n)| values(k) < *n) { short() } else { Ok(()) }
            }
        }
    }
}
pub fn update_position(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    st.see_term(r, cx.srv, opt_int(cx.body, "term", -1));
    o.i64("term", st.kept.term);
    if opt_int(cx.body, "term", -1) < st.kept.term {
        return Ok(()); // it was in an older term, whose places prove nothing in this one
    }
    let (first, end) = (st.role == Role::Primary && cx.srv.db.log.can_write(), cx.srv.db.log.last());
    let mut strange = false;
    for d in get(cx.body, b"at").iter().flat_map(|a| a.items()) {
        let id = opt_int(d.v, "id", -1);
        let Some(i) = st.others.iter().position(|x| x.id == id).filter(|i| Some(*i) != st.me) else { continue };
        // the one that had this id before may be meant, by somebody who doesn't know yet that it has gone. (Older versions don't name the address:
        // they are believed once all that are there know who the members are)
        if !opt_str(d.v, "host").map_or_else(|| st.all_know(), |h| h == st.others[i].host) {
            continue;
        }
        // what another process says of itself is no word about the one that answers at this address
        if is_another(st.others[i].process.as_ref(), d.v) {
            strange = true;
            continue;
        }
        let x = &mut st.others[i];
        for (now, new) in [(&mut x.applied, get_stamp(d.v, "applied")), (&mut x.durable, get_stamp(d.v, "durable"))] {
            // (a primary does not remember a place beyond the end of its own log: it would count once the log gets there)
            if order(&new) > order(now) && !(first && order(&new) > order(&end)) {
                *now = new;
            }
        }
    }
    if strange {
        r.beat_now(&mut st); // it may have been started again: its answer says so
    }
    r.advance(cx.srv, &st);
    r.tell(&mut st);
    drop(st);
    cx.srv.wrote();
    Ok(())
}
/// Does this message come from another process than the one that is known at the address? One of an older version says nothing of it.
pub(super) fn is_another(known: Option<&[u8; 12]>, d: &[u8]) -> bool {
    known.is_some_and(|k| get(d, b"process").is_some_and(|p| p.v != k))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Five members: three with data and a vote, an arbiter, and one without a vote.
    fn set() -> Config {
        let m = |id: i32, more: &dyn Fn(&mut Vec<u8>)| {
            doc(|o| {
                o.i32("_id", id);
                o.str("host", &format!("h{id}:1"));
                more(o);
            })
        };
        let at = |name: &'static str| move |o: &mut Vec<u8>| o.doc("tags", &doc(|o| o.str("room", name)));
        let silent = |o: &mut Vec<u8>| {
            o.i32("votes", 0);
            o.i32("priority", 0);
        };
        let all = [m(0, &at("a")), m(1, &at("a")), m(2, &at("b")), m(3, &|o| o.bool("arbiterOnly", true)), m(4, &silent)];
        Config::parse(&doc(|o| {
            o.str("_id", "rs");
            o.raw(ARRAY, b"members", &V::array(all.iter().map(|d| V::new(DOC, d))).b);
        }))
        .unwrap()
    }
    #[test]
    fn a_majority_is_of_members_with_data_and_a_vote() {
        let c = set();
        assert_eq!(c.write_majority(), 3);
        assert_eq!(Reached(vec![9, 7, 5, 0, 9]).by_majority(&c), Some(5));
        assert_eq!(Reached(vec![9, 7, 0, 9, 9]).by_majority(&c), Some(0));
    }
    #[test]
    fn a_concern_is_met_by_members_that_have_the_write() {
        let (c, at) = (set(), Reached(vec![9, 7, 5, 9, 9]));
        let room = |n| W::Tags(vec![("room".into(), n)]);
        // the arbiter has no data, whatever it says
        assert!(at.meets(&c, &W::N(2), 9) && !at.meets(&c, &W::N(3), 9) && at.meets(&c, &W::N(3), 7));
        // two members in one room are one value of the tag
        assert!(at.meets(&c, &room(1), 7) && !at.meets(&c, &room(2), 7) && at.meets(&c, &room(2), 5));
        assert!(!at.meets(&c, &W::Mode("majority".into()), 1));
        // nor does one that the configuration does not have
        assert!(!at.meets(&c, &W::Mode("gone".into()), 1) && known_mode(&c, &W::Mode("gone".into())).is_err());
    }
}
