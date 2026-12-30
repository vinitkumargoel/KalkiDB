//! $sort: holds the documents until the last has come. When they outgrow their share of memory, they go to disk in sorted runs.
use crate::base::{err::*, work::Mem};
use crate::storage::runs::{self, Items, Runs};
use crate::language::{expr::SortSpec, meta};
use crate::pipeline::{docs::order_key, env::Env, stage::Sink};

/// What a $sort holds.
pub(in crate::pipeline) struct Sorting {
    held: Items,
    seen: u64,
    /// How many documents the stages behind it want; 0 for all.
    top: usize,
    /// What was sorted before and is on disk now.
    runs: Option<Runs>,
}
impl Sorting {
    pub(in crate::pipeline) fn new(top: usize) -> Sorting {
        Sorting { held: Items::default(), seen: 0, top, runs: None }
    }
    #[inline(always)]
    pub(in crate::pipeline) fn take(&mut self, by: &SortSpec, doc: &[u8], mem: &mut Mem, env: &mut Option<Env>) -> Res<bool> {
        let mut k = vec![];
        order_key(doc, by, &mut k)?;
        self.seen += 1;
        let had = self.held.size();
        self.held.push(&k, self.seen, doc, meta::keep);
        mem.grow((self.held.size() - had) as isize)?;
        if self.top > 0 && self.held.len() >= self.top.saturating_mul(2).saturating_add(64) {
            self.held.keep(self.top);
            mem.set(self.held.size())?;
        }
        if mem.full(runs::share())
            && let Some(e) = env
        {
            e.run.heavy()?;
            self.held.spill(&mut self.runs, &e.db.log)?;
            mem.set(0)?;
        }
        Ok(true)
    }
    pub(in crate::pipeline) fn give(self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let Sorting { mut held, top, mut runs, .. } = self;
        if let Some(e) = env {
            e.run.count.sorts += 1;
            if runs.is_some() {
                held.spill(&mut runs, &e.db.log)?;
                e.run.count.spills += runs.as_ref().map_or(0, Runs::count);
            }
        }
        if let Some(r) = runs {
            drop(held);
            mem.set(0)?;
            let mut given = 0;
            return r.merge(&mut |_, doc| {
                given += 1;
                Ok(meta::give(doc, |d| sink(d, env))? && given != top)
            });
        }
        mem.settle();
        held.sort();
        for x in held.docs().take(if top > 0 { top } else { usize::MAX }) {
            if !meta::give(x, |d| sink(d, env))? {
                break;
            }
        }
        Ok(())
    }
}
