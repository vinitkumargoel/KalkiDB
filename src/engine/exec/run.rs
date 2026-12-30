//! What a command may do and has done so far: every part of the engine is handed it.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::waits::{self, Why};
use crate::base::work;
use crate::engine::exec::rules::{Settings, rules};
use crate::engine::plan::Plan;
use crate::language::expr;
use crate::storage::mvcc::View;
use crate::storage::{cols, log};
use crate::types::bson::*;
use crate::types::collation;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::*;
use std::time::Instant;

/// The command being run, as the engine sees it.
pub struct Run {
    pub limits: Limits,
    pub count: Count,
    pub writes: Writes,
    pub planned: Planned,
    /// What it has asked of columns.
    pub columns: cols::Asking,
    /// A snapshot to read, instead of the newest versions.
    pub view: Option<View>,
    /// Query settings that hold for the command.
    pub settings: Option<Arc<dyn Settings>>,
    /// Whether what does not fit in memory may go to disk.
    pub on_disk: bool,
    /// How well the document being given matches a $text.
    pub score: Option<f64>,
    /// The collections that pipelines read, while a $lookup wants to know.
    pub reads: Option<Vec<crate::engine::join::Read>>,
}
impl Default for Run {
    fn default() -> Run {
        Run { limits: Limits::default(), count: Count::default(), writes: Writes::default(), planned: Planned::default(), columns: cols::Asking::default(), view: None, settings: None, on_disk: true, score: None, reads: None }
    }
}
/// How long it may go on, and in which thread. `Run::tick` looks at these.
pub struct Limits {
    pub deadline: Option<Instant>,
    /// Documents a network thread may look at before the command moves to the pool.
    pub budget: i64,
    pub killed: Option<Arc<AtomicBool>>,
    /// Set when the client has left. Only reading stops for that.
    pub gone: Option<Arc<AtomicBool>>,
    /// Documents that were not in memory. tick() waits for them, or moves the command from a network thread to one that can.
    pub cold: log::Want,
}
impl Default for Limits {
    fn default() -> Limits {
        Limits { deadline: None, budget: i64::MAX, killed: None, gone: None, cold: vec![] }
    }
}
/// What it has looked at, for the profiler, explain and statistics.
#[derive(Default)]
pub struct Count {
    pub docs: u64,
    pub keys: u64,
    /// Plans that go through a whole collection, and sorts that had to see everything first.
    pub scans: u64,
    pub sorts: u64,
    /// Times a sort was too large for memory and wrote what it had to disk.
    pub spills: u64,
}
/// What it has written, and whether it may.
#[derive(Default)]
pub struct Writes {
    /// Documents changed so far. Once there are any, the command cannot start over.
    pub changes: u64,
    /// Validators have no say in what this command stores.
    pub unchecked: bool,
    /// Why the command may not write, if it may not.
    pub blocked: Option<Box<str>>,
    /// How many documents $out or $merge added, once one of them has written any.
    pub stored: Option<i64>,
}
/// What is known of its plans, and what matters for making them.
#[derive(Default)]
pub struct Planned {
    /// The first plan, as the profiler shows it.
    pub summary: String,
    /// The last one.
    pub detail: Option<Plan>,
    /// Did an index filter decide on the plan?
    pub filtered: bool,
    /// It is the first of its kind that several indexes could serve.
    pub new: Option<u64>,
    /// The command may yet start over for what its search finds, and notes the index it used only when it will not.
    pub trying: bool,
    /// An explain asks: the plan it shows is the one that the hint leads to.
    pub explains: bool,
}
impl Run {
    pub fn tick(&mut self, looked: i64) -> Res<()> {
        if !self.limits.cold.is_empty() {
            self.fetch()?;
        }
        self.limits.budget -= looked;
        if self.limits.budget < 0 && self.writes.changes == 0 {
            return err(OFFLOAD, "");
        }
        if self.limits.deadline.is_some_and(|d| Instant::now() >= d) {
            return err(TIMEOUT, "operation exceeded time limit");
        }
        if self.limits.killed.iter().chain(&self.limits.gone).any(|k| k.load(Relaxed)) {
            return err(INTERRUPTED, "operation was interrupted");
        }
        Ok(())
    }
    #[cold]
    fn fetch(&mut self) -> Res<()> {
        if self.writes.changes == 0 && work::movable() {
            log::ask(&mut self.limits.cold);
            log::miss(&self.limits.cold);
            self.limits.cold.clear();
            return err(OFFLOAD, "");
        }
        let _wait = waits::wait(Why::Read, 0, false);
        log::fetch(&mut self.limits.cold);
        Ok(())
    }
    /// Is this already a pool thread? Its budget starts at the largest number and never gets near zero.
    pub fn pooled(&self) -> bool {
        self.limits.budget > i64::MAX / 2
    }
    /// Is there no other thread for it: because it is with the pool already, or has written something?
    pub fn stays(&self) -> bool {
        self.pooled() || self.writes.changes != 0
    }
    /// For work that is always too long for a network thread.
    pub fn heavy(&mut self) -> Res<()> {
        self.tick(if self.pooled() { 0 } else { self.limits.budget + 1 })
    }
    /// May the command write to this collection?
    pub fn free(&self, ns: &str) -> Res<()> {
        match &self.writes.blocked {
            Some(why) if rules().is_some_and(|r| r.blocked(ns)) => err(USER_WRITES_BLOCKED, &**why),
            _ => Ok(()),
        }
    }
    pub(super) fn saw(&mut self, p: &Plan) {
        if self.planned.summary.is_empty() || self.planned.summary == "IDHACK" {
            self.planned.summary = p.access.summary();
        }
        self.planned.detail = Some(p.clone());
    }
}
pub fn begin(run: &mut Run, body: &[u8]) {
    collation::set(None);
    expr::set_now(now_ms());
    // a getMore says with it how long it may wait for news, which is no limit for its work
    let ms = if iter(body).next().is_some_and(|e| e.key == b"getMore") { 0 } else { opt_int(body, "maxTimeMS", 0) };
    limit(run, ms);
}
/// Gives the command this long from now on, if ms is not 0.
pub fn limit(run: &mut Run, ms: i64) {
    if ms > 0 {
        run.limits.deadline = Some(work::came() + std::time::Duration::from_millis(ms.min(i32::MAX as i64) as u64));
    }
    work::begin(!run.pooled(), run.limits.deadline, run.limits.killed.iter().chain(&run.limits.gone).cloned().collect());
    work::capped();
}
impl cols::Caller for Run {
    fn tick(&mut self, looked: i64) -> Res<()> {
        self.tick(looked)
    }
    fn heavy(&mut self) -> Res<()> {
        self.heavy()
    }
    fn stays(&self) -> bool {
        self.stays()
    }
    fn reads_old(&self) -> bool {
        self.view.is_some()
    }
    fn docs(&self) -> u64 {
        self.count.docs
    }
    fn cold(&mut self) -> &mut log::Want {
        &mut self.limits.cold
    }
    fn asking(&self) -> &cols::Asking {
        &self.columns
    }
    fn asking_mut(&mut self) -> &mut cols::Asking {
        &mut self.columns
    }
}
