//! Deletes documents whose TTL index says they are over. It has a thread of its own, so that a long pass keeps nothing else
//! waiting: not the cleaning of the log, not the end of transactions and cursors that took too long, and not the server's end.
use crate::base::events;
use crate::base::events::Event;
use crate::base::clock::as_logged;
use crate::types::bson::*;
use crate::types::collation::{self, Rule};
use crate::base::err::*;
use crate::engine::exec::{self, Limits, Query, Run, Target, check_live};
use crate::storage::index::Def;
use crate::language::query::{Cmp, M, P, Path};
use crate::base::report::say;
use crate::storage::store::{Coll, Db, Step};
use crate::{storage::gate, commands::cmd::buckets::kept, commands::params, commands::state, base::waits, base::work};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};

/// Neither filters of TTL indexes nor documents recurse as deep as what clients can ask for. A stack counts as memory in use where
/// a limit is set for the process.
pub const STACK: usize = 4 << 20;

/// Makes a pass every ttlMonitorSleepSecs, until `over` is raised. Whoever raises it may wake the thread.
pub fn run(db: &Db, over: &Arc<AtomicBool>) {
    let mut last = Instant::now();
    while !over.load(Acquire) {
        std::thread::park_timeout(Duration::from_secs(1));
        if (last.elapsed().as_secs() as i64) < params::int("ttlMonitorSleepSecs") || gate::shut() {
            continue;
        }
        last = Instant::now();
        if params::on("ttlMonitorEnabled") {
            pass(db, over);
            events::note(Event::TtlTime, last.elapsed().as_micros() as u64);
        }
    }
}
/// What one rule finds to delete: an index of a collection, or the collection's own expireAfterSeconds.
struct Job {
    c: Arc<Coll>,
    /// The index as it was when the pass began. None: the collection's own rule.
    index: Option<Vec<u8>>,
    secs: i64,
    filter: M,
    /// Its documents are the buckets that this time series was given, and go when it says so.
    of: Option<Arc<Coll>>,
    /// How the index compares text, which decides what is in it. What is not in it doesn't expire.
    rule: Rule,
    /// The records that were found, and how many of them have had their turn.
    found: Option<Vec<u32>>,
    at: usize,
}
impl Job {
    fn new(c: &Arc<Coll>, index: Option<Vec<u8>>, field: &str, secs: i64, mut filter: Vec<M>, rule: Rule) -> Job {
        let due = match &c.options().series {
            Some(s) if s.time == field => s.due(secs),
            _ => as_logged() - secs * 1000,
        };
        filter.push(M::Path(Path::new(field), P::Cmp(Cmp::Lte, V::date(due))));
        Job { c: c.clone(), index, secs, filter: M::And(filter), rule, of: None, found: None, at: 0 }
    }
    /// The buckets that were kept of a time series (commands/cmd/buckets/kept.rs) and whose readings have expired.
    fn kept(series: &Arc<Coll>, db: &Db) -> Option<Job> {
        let c = db.coll(&kept::home(series)).ok()??;
        let mut first = [0; 12];
        first[..4].copy_from_slice(&kept::last_of(series)?.to_be_bytes());
        let filter = M::Path(Path::new("_id"), P::Cmp(Cmp::Lt, V::new(OID, &first)));
        Some(Job { c, index: None, secs: series.options().expire?, filter, rule: None, of: Some(series.clone()), found: None, at: 0 })
    }
    fn all(c: &Arc<Coll>) -> Vec<Job> {
        let part = |d: &Def| d.partial.iter().map(|p| p.1.clone()).collect();
        let mut v: Vec<Job> = c.read().ready().filter_map(|i| Some(Job::new(c, Some(i.def.to_doc()), &i.def.key[0].0.s, i.def.ttl?, part(&i.def), i.def.rule))).collect();
        let o = c.options();
        v.extend(o.expire.map(|t| Job::new(c, None, o.series.as_ref().map_or("_id", |s| &s.time), t, vec![], None)));
        v
    }
    /// Does the rule still stand? Others have their turns in between, and meanwhile somebody may have changed it.
    fn holds(&self) -> bool {
        match &self.index {
            Some(i) => self.c.read().ready().any(|x| x.def.to_doc() == *i),
            None => self.of.as_ref().unwrap_or(&self.c).options().expire == Some(self.secs),
        }
    }
    /// Deletes until all is done, which it says, or the time or number for one turn is used up.
    fn turn(&mut self, db: &Db, over: &Arc<AtomicBool>) -> Res<bool> {
        let (time, docs) = (params::int("ttlIndexDeleteTargetTimeMS"), params::int("ttlIndexDeleteTargetDocs"));
        let (start, first) = (Instant::now(), self.at);
        let c = &self.c;
        work::begin(false, None, vec![over.clone()]);
        let mut run = Run { limits: Limits { gone: Some(over.clone()), ..Limits::default() }, ..Run::default() };
        let found = match &mut self.found {
            Some(f) => f,
            None => {
                let f = collation::under(self.rule, || exec::list(db, c, &Query { filter: self.filter.clone(), ..Default::default() }, &mut run));
                events::note(Event::TtlKeysSeen, run.count.keys);
                events::note(Event::TtlDocsSeen, run.count.docs);
                self.found.insert(f?)
            }
        };
        let (mut ready, mut at) = (0, self.at);
        while self.at < found.len() {
            ready -= (self.at - at).min(ready);
            at = self.at;
            exec::warm(db, c, &found[at..], &mut ready, &mut run)?;
            let mut d = c.change()?;
            check_live(c)?;
            let (done, mut step, mut size) = (work::done(), Step::new(), 0);
            for &rid in found[self.at..].iter().take(64) {
                if work::done() - done >= 100_000 || step.over(size) {
                    break;
                }
                self.at += 1;
                // it may be gone by now, or have been given more time
                let Some(doc) = d.doc(&db.log, rid) else { continue };
                size = doc.len();
                if !collation::under(self.rule, || exec::matches(&self.filter, doc))? {
                    continue;
                }
                let keys = |d: &Target| d.d.ready().map(|i| i.tree.len).sum::<usize>();
                let mut t = Target::new(&mut d, db, c, None);
                let was = keys(&t);
                let removed = if self.of.is_some() { kept::quietly(|| t.remove(rid, doc)) } else { t.remove(rid, doc) };
                match removed {
                    // A transaction has it, perhaps for long. The next pass looks again.
                    Err(e) if e.code == WAIT => continue,
                    // the date may be what is damaged
                    Err(e) if e.code == DAMAGED => {
                        work::hurt().into_iter().for_each(|off| db.found_hurt(off));
                        continue;
                    }
                    r => r?,
                }
                events::note(Event::TtlDeleted, 1);
                events::note(Event::TtlKeysDeleted, (was - keys(&t)) as u64 + 1); // and the _id
            }
            drop(d);
            run.tick(0)?;
            let spent = time > 0 && start.elapsed().as_millis() as i64 >= time || docs > 0 && (self.at - first) as i64 >= docs;
            if spent || self.at == found.len() {
                break;
            }
            c.give_way();
        }
        Ok(self.at == found.len())
    }
}
/// Deletes all that is due. The rules take turns, so that a large collection does not keep the others waiting.
fn pass(db: &Db, over: &Arc<AtomicBool>) {
    events::note(Event::TtlPass, 1);
    let _work = waits::work(waits::Work::Expire);
    crate::language::expr::set_now(as_logged());
    let Ok(cat) = db.catalog() else { return };
    let all: Vec<Arc<Coll>> = cat.colls.values().cloned().collect();
    drop(cat);
    // a secondary gets the deletes of its primary
    let follows = || db.log.replicated() && !db.log.can_write();
    let mut jobs: VecDeque<Job> = all.iter().flat_map(Job::all).collect();
    jobs.extend(all.iter().filter(|c| c.series).filter_map(|c| Job::kept(c, db)));
    let mut left = 0;
    while let Some(mut j) = jobs.pop_front() {
        if left == 0 {
            left = jobs.len() + 1;
            events::note(Event::TtlRound, 1);
        }
        left -= 1;
        if !params::on("ttlMonitorEnabled") {
            return;
        }
        if state::blocked(&j.c.ns) || !j.c.local() && follows() || !j.holds() {
            continue;
        }
        match j.turn(db, over) {
            Ok(true) => {}
            Ok(false) => jobs.push_back(j),
            Err(e) if e.code == INTERRUPTED => return,
            Err(e) if matches!(e.code, MOVED | NOT_PRIMARY) => {}
            Err(e) => say('W', "INDEX", &format!("ttl: {}: {}", j.c.ns, e.in_log())),
        }
    }
}
