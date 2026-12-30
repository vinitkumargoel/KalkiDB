//! What a stage holds that needs all documents before it gives the first. When that outgrows its share of memory it goes to disk in
//! sorted runs. Every stage that holds the documents it is given should do it with this: whatever else keeps them has to fit in memory.
use crate::base::{err::*, heap, work::{self, Mem}};
use crate::pipeline::env::Env;
use crate::storage::runs::{Items, Row, Runs, Together};

pub(super) struct Spool {
    pub(super) held: Items,
    seen: u64,
    /// What it may hold in memory.
    most: usize,
    /// What was held before and is on disk now.
    runs: Option<Runs>,
}
/// A copy of a stage has no documents yet.
impl Clone for Spool {
    fn clone(&self) -> Spool {
        Spool::new(self.most)
    }
}
impl Spool {
    pub(super) fn new(most: usize) -> Spool {
        Spool { held: Items::default(), seen: 0, most, runs: None }
    }
    /// Is it time to go to disk? With no `env` it can't: a lock is held.
    pub(super) fn full(&self, mem: &mut Mem) -> bool {
        mem.full(self.most)
    }
    /// Adds a document under its key. `more` may write something after it.
    #[inline(always)]
    pub(super) fn add(&mut self, key: &[u8], doc: &[u8], more: impl FnOnce(&mut Vec<u8>), mem: &mut Mem) -> Res<()> {
        self.seen += 1;
        let had = self.held.size();
        self.held.push(key, self.seen, doc, more);
        mem.grow((self.held.size() - had) as isize)
    }
    /// Goes to disk if it is time.
    #[inline(always)]
    pub(super) fn relieve(&mut self, mem: &mut Mem, env: &mut Option<Env>) -> Res<()> {
        if self.full(mem)
            && let Some(e) = env
        {
            e.run.heavy()?;
            self.held.spill(&mut self.runs, &e.db.log)?;
            mem.set(0)?;
        }
        Ok(())
    }
    /// All that was added: what is on disk, or else what is in memory.
    pub(super) fn done(self, mem: &mut Mem, env: &mut Option<Env>) -> Res<(Option<Runs>, Items)> {
        let Spool { mut held, mut runs, .. } = self;
        if let Some(e) = env
            && runs.is_some()
        {
            held.spill(&mut runs, &e.db.log)?;
            e.run.count.spills += runs.as_ref().map_or(0, Runs::count);
            mem.set(0)?;
        } else {
            mem.settle();
        }
        Ok((runs, held))
    }
    /// Gives the documents in the order of their keys, all those at once whose keys begin with the same part, until f says stop. `part`
    /// tells how long that is. Those with equal keys come as MongoDB has them as long as all are in memory, and else as they came in.
    /// Not `sorted`: all stay as they came in.
    pub(super) fn parts(self, sorted: bool, part: fn(&[u8]) -> usize, mem: &mut Mem, env: &mut Option<Env>, f: &mut dyn FnMut(&[Row], &mut Option<Env>) -> Res<bool>) -> Res<()> {
        let of = |key: &[u8]| part(key);
        let (runs, held) = self.done(mem, env)?;
        let Some(runs) = runs else {
            let mut list = Mem::default();
            list.set(held.len() * std::mem::size_of::<Row>())?;
            let mut rows: Vec<Row> = held.rows().collect();
            if sorted {
                heap::sort(&mut rows, &|a: &Row, b: &Row| {
                    work::more(1);
                    a.key() < b.key()
                });
                work::check()?;
            }
            for p in rows.chunk_by(|a, b| a.key()[..of(a.key())] == b.key()[..of(b.key())]) {
                if !f(p, env)? {
                    break;
                }
            }
            return Ok(());
        };
        let Some(log) = env.as_ref().map(|e| &e.db.log) else { return Ok(()) };
        let (mut all, mut last, mut more) = (Together::default(), vec![], true);
        runs.merge(&mut |key, n, doc| {
            let p = &key[..of(key)];
            if !all.is_empty() && *p != last[..] {
                more = all.give(log, |rows| f(rows, env))?;
                mem.set(0)?;
            }
            if all.is_empty() {
                last.clear();
                last.extend_from_slice(p);
            }
            all.push(key, n, doc);
            mem.set(all.size())?;
            if mem.full(crate::storage::runs::share()) {
                all.spill(log)?;
                mem.set(0)?;
            }
            Ok(more)
        })?;
        if more && !all.is_empty() {
            all.give(log, |rows| f(rows, env))?;
        }
        Ok(())
    }
}
