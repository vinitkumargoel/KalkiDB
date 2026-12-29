//! Going back: the newest records of a former primary were never on a majority, and the set has gone on without them.
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::peer::Peer;
use crate::replication::again::start_over;
use crate::replication::member::get_stamp;
use crate::replication::pull::Source;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// Records at the end of the log that are compared at once to find the last common one.
pub(super) const COMPARE: usize = 100_000;

impl Repl {
    /// The newest records here were never on a majority, and another primary has gone on without them. Finds the last common
    /// one and starts over from there.
    pub(super) fn go_back(&self, srv: &Arc<Server>, src: &Source, p: &mut Peer) -> Res<()> {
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
    /// The newest record that both have, if there is one.
    pub(super) fn find_common(&self, srv: &Server, p: &mut Peer) -> Res<Option<u64>> {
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
}
