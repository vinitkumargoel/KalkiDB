//! What a command may do and has done so far: every part of the engine is handed it.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::waits::{self, Why};
use crate::base::work;
use crate::commands::state::{self, Setting};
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

/// Limits and counters of the command being run.
pub struct Run {
    pub deadline: Option<Instant>,
    /// Documents a network thread may look at before the command moves to the pool.
    pub budget: i64,
    /// Validators have no say in what this command stores.
    pub unchecked: bool,
    /// Documents changed so far. Once there are any, the command cannot start over.
    pub changes: u64,
    pub killed: Option<Arc<AtomicBool>>,
    /// Set when the client has left. Only reading stops for that.
    pub gone: Option<Arc<AtomicBool>>,
    pub docs: u64,
    pub keys: u64,
    /// Plans that go through a whole collection, and sorts that had to see everything first.
    pub scans: u64,
    pub sorts: u64,
    /// How many documents $out or $merge added, once one of them has written any.
    pub stored: Option<i64>,
    /// Times a sort was too large for memory and wrote what it had to disk, and whether it may.
    pub spills: u64,
    pub on_disk: bool,
    pub plan: String,
    pub plan_detail: Option<Plan>,
    /// A snapshot to read, instead of the newest versions.
    pub view: Option<View>,
    /// Query settings that hold for the command.
    pub settings: Option<Arc<Setting>>,
    /// Did an index filter decide on the plan?
    pub filtered: bool,
    /// It is the first of its kind that several indexes could serve.
    pub new: Option<u64>,
    /// How well the document being given matches a $text.
    pub score: Option<f64>,
    /// Why the command may not write, if it may not.
    pub blocked: Option<Box<str>>,
    /// The collections that pipelines read, while a $lookup wants to know.
    pub reads: Option<Vec<crate::engine::join::Read>>,
    /// Documents that were not in memory. tick() waits for them, or moves the command from a network thread to one that can.
    pub cold: log::Want,
    /// The command may yet start over for what its search finds, and notes the index it used only when it will not.
    pub trying: bool,
    /// An explain asks: the plan it shows is the one that the hint leads to.
    pub explains: bool,
    /// The collection whose documents have been counted for its columns, see `cols::prepare`.
    pub columned: Option<u32>,
    /// Columns that `cols::prepare` has left to be made.
    pub wish: Option<cols::Wish>,
    /// It was this command that had the columns made.
    pub gave: bool,
}
impl Default for Run {
    fn default() -> Run {
        Run { deadline: None, budget: i64::MAX, unchecked: false, changes: 0, killed: None, gone: None, docs: 0, keys: 0, scans: 0, sorts: 0, stored: None, spills: 0, on_disk: true, plan: String::new(), plan_detail: None, view: None, settings: None, filtered: false, new: None, score: None, blocked: None, reads: None, cold: vec![], trying: false, explains: false, columned: None, wish: None, gave: false }
    }
}
impl Run {
    pub fn tick(&mut self, looked: i64) -> Res<()> {
        if !self.cold.is_empty() {
            self.fetch()?;
        }
        self.budget -= looked;
        if self.budget < 0 && self.changes == 0 {
            return err(OFFLOAD, "");
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return err(TIMEOUT, "operation exceeded time limit");
        }
        if self.killed.iter().chain(&self.gone).any(|k| k.load(Relaxed)) {
            return err(INTERRUPTED, "operation was interrupted");
        }
        Ok(())
    }
    #[cold]
    fn fetch(&mut self) -> Res<()> {
        if self.changes == 0 && work::movable() {
            log::ask(&mut self.cold);
            log::miss(&self.cold);
            self.cold.clear();
            return err(OFFLOAD, "");
        }
        let _wait = waits::wait(Why::Read, 0, false);
        log::fetch(&mut self.cold);
        Ok(())
    }
    /// Is this already a pool thread? Its budget starts at the largest number and never gets near zero.
    pub fn pooled(&self) -> bool {
        self.budget > i64::MAX / 2
    }
    /// Is there no other thread for it: because it is with the pool already, or has written something?
    pub fn stays(&self) -> bool {
        self.pooled() || self.changes != 0
    }
    /// For work that is always too long for a network thread.
    pub fn heavy(&mut self) -> Res<()> {
        self.tick(if self.pooled() { 0 } else { self.budget + 1 })
    }
    /// May the command write to this collection?
    pub fn free(&self, ns: &str) -> Res<()> {
        match &self.blocked {
            Some(why) if state::blocked(ns) => err(USER_WRITES_BLOCKED, &**why),
            _ => Ok(()),
        }
    }
    pub(super) fn saw(&mut self, p: &Plan) {
        if self.plan.is_empty() || self.plan == "IDHACK" {
            self.plan = p.access.summary();
        }
        self.plan_detail = Some(p.clone());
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
        run.deadline = Some(work::came() + std::time::Duration::from_millis(ms.min(i32::MAX as i64) as u64));
    }
    work::begin(!run.pooled(), run.deadline, run.killed.iter().chain(&run.gone).cloned().collect());
    work::capped();
}
