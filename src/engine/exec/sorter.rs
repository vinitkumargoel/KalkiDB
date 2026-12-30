//! Puts what a sort finds in order, in memory or on disk.
use crate::base::err::*;
use crate::storage::runs::{Runs, SORT_MEM, share};
use crate::base::work::Mem;
use crate::engine::exec::ranks::Found;
use crate::engine::exec::run::Run;
use crate::storage::log::Log;

/// Takes keys with their records, and keeps only those that can still be among the first `top`.
pub(super) struct Sorter<'a> {
    log: &'a Log,
    top: usize,
    items: Vec<(Box<[u8]>, Found)>,
    /// The bytes these take.
    size: usize,
    /// No key after this one is wanted.
    worst: Option<Box<[u8]>>,
    held: Mem,
    /// What does not fit in memory goes to disk, sorted. None has yet.
    runs: Option<Runs>,
    /// This much may stay in memory.
    most: usize,
    /// More than SORT_MEM is an error, as MongoDB has it where a sort may not use the disk.
    bounded: bool,
}
impl Sorter<'_> {
    /// `near`: it is for a $near, which MongoDB sets no bound.
    pub(super) fn new<'a>(log: &'a Log, top: usize, near: bool, run: &Run) -> Sorter<'a> {
        let mut held = Mem::default();
        if run.on_disk {
            held.share();
        }
        Sorter { log, top, items: vec![], size: 0, worst: None, held, runs: None, most: share(), bounded: !run.on_disk && !near }
    }
    #[inline(always)]
    pub(super) fn add(&mut self, key: &[u8], found: Found) -> Res<()> {
        if self.worst.as_ref().is_some_and(|w| *key > w[..]) {
            return Ok(());
        }
        self.size += key.len() + 40;
        self.items.push((key.into(), found));
        if self.top < 100_000 && self.items.len() > self.top * 2 + 256 {
            self.items.select_nth_unstable(self.top);
            self.items.truncate(self.top + 1);
            self.worst = self.items.iter().max().map(|x| x.0.clone());
            self.size = self.items.iter().map(|x| x.0.len() + 40).sum();
        }
        if self.items.len() % 1024 == 0 {
            self.weigh()?;
        }
        if self.size > SORT_MEM && self.bounded {
            return err(QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED, "Sort exceeded memory limit of 104857600 bytes, but did not opt in to external sorting.");
        }
        Ok(())
    }
    /// Has the memory counted that it takes now.
    fn weigh(&mut self) -> Res<()> {
        self.held.set(self.size.max(self.items.capacity() * size_of::<(Box<[u8]>, Found)>()))
    }
    /// Goes to disk if that is due. For when no lock is held.
    pub(super) fn relieve(&mut self, run: &mut Run) -> Res<()> {
        if !run.on_disk {
            return Ok(());
        }
        self.weigh()?;
        if self.held.full(self.most) {
            run.heavy()?;
            self.spill()?;
            self.size = 0;
            self.held.set(0)?;
        }
        Ok(())
    }
    fn spill(&mut self) -> Res<()> {
        self.items.sort_unstable();
        Runs::add(&mut self.runs, self.log, self.size, self.items.iter().map(|(k, (rid, at))| (&k[..], (*rid as u64) << 32 | *at as u64, &[][..])))?;
        self.items = vec![];
        Ok(())
    }
    /// The first records in order.
    pub(super) fn finish(mut self, run: &mut Run) -> Res<Vec<Found>> {
        if self.runs.is_some() {
            self.spill()?;
        }
        let Some(runs) = self.runs else {
            self.held.settle();
            self.items.sort_unstable();
            self.items.truncate(self.top);
            return Ok(self.items.into_iter().map(|x| x.1).collect());
        };
        run.count.spills += runs.count();
        let mut list = vec![];
        // the list takes far less than the indexes do, so it must not fail either
        self.held = Mem::default();
        self.held.share();
        runs.merge(&mut |rid, _| {
            list.push(((rid >> 32) as u32, rid as u32));
            if list.len() % 65536 == 0 {
                self.held.set(list.len() * size_of::<Found>())?;
            }
            Ok(list.len() < self.top)
        })?;
        Ok(list)
    }
}
