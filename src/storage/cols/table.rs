//! All columns of a collection, side by side with the rows they are about.
use crate::types::bson::*;
use crate::base::work;
use crate::storage::log::Log;
use crate::storage::store::Data;
use std::collections::HashMap;
use std::sync::atomic::Ordering::*;
use super::{IDLE, IDLE_FULL, STEP, WORD};
use super::column::{Column, Got};
use super::memory::{FULL, USED, held, seconds};

/// How many documents were read for a field that has no column, and until when it gets none.
#[derive(Default)]
pub(super) struct Heat(pub(super) usize, pub(super) u64);
#[derive(Default)]
pub struct Store {
    pub(super) cols: Vec<Column>,
    /// Rows that have a document, and how many rows have been looked at.
    pub(super) live: Vec<u64>,
    pub(super) rows: usize,
    pub(super) heat: HashMap<String, Heat>,
    /// Fields with too many different values for a column to give them back, and until when this is taken for granted.
    pub(super) dull: HashMap<String, u64>,
    /// How many documents were read because the columns were too far behind.
    pub(super) spent: usize,
    /// What is counted in USED.
    pub(super) held: usize,
}
impl Drop for Store {
    fn drop(&mut self) {
        USED.fetch_sub(self.held, Relaxed);
    }
}
impl Store {
    pub(super) fn col(&self, path: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.path.s == path)
    }
    pub(super) fn ready(&self, path: &str) -> Option<usize> {
        self.col(path).filter(|i| self.cols[*i].rows == self.rows)
    }
    pub(super) fn tally(&mut self) {
        let n = self.cols.iter().map(Column::size).sum::<usize>() + self.live.capacity() * 8;
        USED.fetch_add(n, Relaxed);
        USED.fetch_sub(std::mem::replace(&mut self.held, n), Relaxed);
    }
    pub(super) fn clear(&mut self) {
        (self.cols, self.live, self.rows) = (vec![], vec![], 0);
        self.tally();
    }
    fn has(&self, i: usize) -> bool {
        self.live[i / WORD] >> (i % WORD) & 1 != 0
    }
    /// Has it seen all there is, for these fields?
    pub(super) fn fresh(&self, d: &Data, paths: &[&str]) -> bool {
        let n = d.ids.len();
        d.ids.plain() && d.ids.marks.upto.load(Relaxed) as usize >= n && n > 0 && self.rows == n && !d.ids.marks.any() && paths.iter().all(|p| self.col(p).is_none_or(|i| self.cols[i].rows == n))
    }
    /// How many documents it would have to look at to have seen all there is, for these fields.
    pub(super) fn behind(&self, d: &Data, paths: &[&str]) -> usize {
        let n = d.ids.len();
        self.cols.iter().filter(|c| paths.contains(&&*c.path.s)).map(|c| n - c.rows.min(n)).max().unwrap_or(0) + d.ids.marks.changed.lock().unwrap().list.len()
    }
    /// Were the marks lost, or the collection emptied?
    pub(super) fn lost(&self, d: &Data) -> bool {
        !d.ids.plain() || self.rows > 0 && (d.ids.marks.upto.load(Relaxed) as usize) < self.rows || self.rows > d.ids.len()
    }
    /// Takes note of which rows there are.
    pub(super) fn extend(&mut self, d: &Data) {
        let (ids, n) = (&d.ids, d.ids.len());
        if self.rows < n {
            self.live.resize(n.div_ceil(WORD), 0);
            let mut offs = [0; WORD];
            while self.rows < n {
                let (from, k) = (self.rows, (WORD - self.rows % WORD).min(n - self.rows));
                ids.offs(from, false, &mut offs[..k]);
                for (j, o) in offs[..k].iter().enumerate() {
                    self.live[from / WORD] |= ((*o != 0) as u64) << ((from + j) % WORD);
                }
                self.rows += k;
            }
        }
        ids.marks.upto.store(self.rows as u32, Relaxed);
    }
    /// Looks at up to `most` documents that have changed, or are new to the columns of these fields. False: there are more.
    pub(super) fn follow(&mut self, d: &Data, log: &Log, paths: &[&str], mut most: usize) -> bool {
        if self.lost(d) {
            self.clear();
        }
        let ids = &d.ids;
        // A server that may have no more memory ends when it asks for some, but it can do without columns. What else goes on needs a part.
        let wants = self.cols.iter().filter(|c| paths.contains(&&*c.path.s) || c.rows > 0).map(|c| c.wants(ids.len())).sum::<usize>();
        if wants > 0 && Vec::<u8>::new().try_reserve_exact(wants.saturating_add((work::machine() / 8).clamp(16 << 20, 1 << 30) as usize)).is_err() {
            FULL.store(seconds(), Relaxed);
            for c in self.cols.drain(..) {
                self.heat.entry(c.path.s).or_default().1 = seconds() + 60;
            }
            self.clear();
            self.tally();
            return false;
        }
        let mut c = ids.marks.changed.lock().unwrap();
        while let Some(rid) = c.list.pop() {
            c.bits[rid as usize / 64] &= !(1 << (rid % 64));
            let (i, off) = (rid as usize, ids.off(rid));
            if i < self.rows {
                let bit = 1 << (i % WORD);
                if off.is_some() { self.live[i / WORD] |= bit } else { self.live[i / WORD] &= !bit }
            }
            if let Some(o) = c.list.len().checked_sub(8).and_then(|k| ids.off(c.list[k])) {
                log.soon(o);
            }
            let doc = off.map(|o| d.at(log, rid, o));
            for col in self.cols.iter_mut() {
                if i < col.rows { _ = col.put(i, doc) } else { col.forget(i) }
            }
            most -= 1;
            if most == 0 {
                return false;
            }
        }
        if c.bits.len() > 1 << 16 {
            c.bits = vec![];
        }
        drop(c);
        let n = ids.len();
        self.extend(d);
        // those that are the farthest behind first
        let mut offs = [0; WORD];
        let wanted = |c: &Column| paths.contains(&&*c.path.s);
        while let Some(from) = self.cols.iter().filter(|c| wanted(c)).map(|c| c.rows).filter(|r| *r < n).min() {
            if most == 0 {
                break;
            }
            let next = self.cols.iter().filter(|c| wanted(c)).map(|c| c.rows).filter(|r| *r > from).min().unwrap_or(n);
            let k = (next.min(n) - from).min(WORD).min(most);
            ids.offs(from, false, &mut offs[..k]);
            // fields of the document itself are found together, and the others one by one
            let (mut flat, mut deep): (Vec<&mut Column>, Vec<&mut Column>) = (vec![], vec![]);
            for c in self.cols.iter_mut().filter(|c| wanted(c) && c.rows == from) {
                if c.path.segs.len() == 1 && flat.len() < Names::MOST { flat.push(c) } else { deep.push(c) }
            }
            let names: Vec<Box<[u8]>> = flat.iter().map(|c| c.path.segs[0].clone()).collect();
            let names = Names::new(names.iter().map(|n| &n[..]));
            let mut found = vec![El::MISSING; flat.len()];
            let seeded = flat.iter().chain(&deep).any(|c| c.got.is_some());
            flat.iter_mut().chain(&mut deep).for_each(|c| c.room(from + k, n));
            for (j, &o) in offs[..k].iter().enumerate() {
                if let Some(&o) = offs[..k].get(j + 8).filter(|o| **o != 0 && !seeded) {
                    log.near(o, 4);
                }
                let i = from + j;
                // those that all columns have already need not be read
                let doc = (o != 0 && flat.iter().chain(&deep).any(|c| !c.had(i))).then(|| d.at(log, ids.at(i as i64), o));
                if let Some(d) = doc
                    && flat.iter().any(|c| !c.had(i))
                {
                    names.get(d, &mut found);
                }
                for (c, e) in flat.iter_mut().zip(&found) {
                    if !c.had(i) {
                        c.take(i, doc.map(|_| Got::Here(*e)));
                    }
                    c.rows += 1;
                }
                for c in &mut deep {
                    if !c.had(i) {
                        c.put(i, doc);
                    }
                    c.rows += 1;
                }
            }
            most -= k;
        }
        ids.marks.upto.store(self.rows as u32, Relaxed);
        self.tally();
        self.cols.iter_mut().filter(|c| c.rows == n).for_each(|c| (c.made, c.got) = (true, None));
        self.cols.iter().filter(|c| wanted(c)).all(|c| c.rows == n)
    }
    /// Drops columns that can't tell most of their rows, as when a field lies inside arrays: to ask them first only takes time.
    pub(super) fn give_up(&mut self) {
        let vain: Vec<String> = self.cols.iter().filter(|c| c.rows >= 4 * STEP && c.odd > c.rows / 2).map(|c| c.path.s.clone()).collect();
        for p in vain {
            self.cols.retain(|c| c.path.s != p);
            *self.heat.entry(p).or_default() = Heat(0, seconds() + IDLE);
        }
    }
    /// Makes room for so many bytes among the columns of this collection that nobody has used for a while, but not these. False:
    /// that would not be enough, so all of them stay.
    pub(super) fn yield_some(&mut self, but: &[&str], bytes: usize) -> bool {
        let (used, most) = held();
        let mut lacks = (used + bytes as u64).saturating_sub(most) as usize;
        let mut old: Vec<(u64, usize, String)> =
            (self.cols.iter()).filter(|c| !but.contains(&&*c.path.s) && c.used.load(Relaxed) + IDLE_FULL <= seconds()).map(|c| (c.used.load(Relaxed), c.size(), c.path.s.clone())).collect();
        if old.iter().map(|c| c.1).sum::<usize>() < lacks {
            return false;
        }
        old.sort_unstable();
        for (_, size, path) in old {
            if lacks == 0 {
                break;
            }
            self.cols.retain(|c| c.path.s != path);
            lacks = lacks.saturating_sub(size);
        }
        self.tally();
        true
    }
}
impl Store {
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn there(&self, i: usize) -> bool {
        i < self.rows && self.has(i)
    }
}
