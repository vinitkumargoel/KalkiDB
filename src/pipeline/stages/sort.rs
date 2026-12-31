//! $sort: holds the documents until the last has come. When they outgrow their share of memory, they go to disk in sorted runs.
use crate::base::{err::*, work::Mem};
use crate::storage::runs::share;
use crate::language::{expr::SortSpec, meta};
use crate::pipeline::{docs::order_key, env::Env, spool::Spool, stage::Sink};

/// What a $sort holds.
#[derive(Clone)]
pub(in crate::pipeline) struct Sorting {
    held: Spool,
    /// How many documents the stages behind it want; 0 for all.
    top: usize,
    /// Documents with this key or a higher one are not among those.
    past: Option<Vec<u8>>,
}
impl Sorting {
    pub(in crate::pipeline) fn new(top: usize) -> Sorting {
        Sorting { held: Spool::new(share()), top, past: None }
    }
    #[inline(always)]
    pub(in crate::pipeline) fn take(&mut self, by: &SortSpec, doc: &[u8], mem: &mut Mem, env: &mut Option<Env>) -> Res<bool> {
        let mut k = vec![];
        order_key(doc, by, &mut k)?;
        self.add(&k, doc, mem, env)?;
        Ok(true)
    }
    /// Takes a document that has its place in the order already.
    #[inline(always)]
    pub(in crate::pipeline) fn add(&mut self, key: &[u8], doc: &[u8], mem: &mut Mem, env: &mut Option<Env>) -> Res<()> {
        if self.past.as_ref().is_some_and(|p| *key >= p[..]) {
            return Ok(());
        }
        self.held.add(key, doc, meta::keep, mem)?;
        let held = &mut self.held.held;
        if self.top > 0 && held.len() >= self.top.saturating_mul(2).saturating_add(64) {
            self.past = held.keep(self.top).or(self.past.take());
            mem.set(held.size())?;
        }
        self.held.relieve(mem, env)
    }
    pub(in crate::pipeline) fn full(&self, mem: &mut Mem) -> bool {
        self.held.full(mem)
    }
    pub(in crate::pipeline) fn give(self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let top = if self.top > 0 { self.top } else { usize::MAX };
        let (runs, mut held) = self.held.done(mem, env)?;
        if let Some(r) = runs {
            let mut given = 0;
            return r.merge(&mut |_, _, doc| {
                given += 1;
                Ok(meta::give(doc, |d| sink(d, env))? && given != top)
            });
        }
        held.sort();
        for x in held.docs().take(top) {
            if !meta::give(x, |d| sink(d, env))? {
                break;
            }
        }
        Ok(())
    }
}
