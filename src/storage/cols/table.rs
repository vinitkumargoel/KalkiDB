//! All columns of a collection, side by side with the rows they are about.
use crate::types::bson::*;
use crate::base::work;
use crate::storage::log::Log;
use crate::storage::store::Data;
use std::collections::HashMap;
use std::sync::atomic::Ordering::*;
use super::{IDLE, IDLE_FULL, STEP, WORD};
use super::column::{Column, Got};
use super::lists::List;
use super::memory::{FULL, held, seconds};

/// How many documents were read for a field that has no column, and until when it gets none.
#[derive(Default)]
pub(super) struct Heat(pub(super) usize, pub(super) u64);
#[derive(Default)]
pub struct Store {
    pub(super) cols: Vec<Column>,
    /// Those that have columns for fields of their items.
    pub(super) lists: Vec<List>,
    /// Rows that have a document, and how many rows have been looked at.
    pub(super) live: Vec<u64>,
    pub(super) rows: usize,
    pub(super) heat: HashMap<String, Heat>,
    /// Fields with too many different values for a column to give them back, and until when this is taken for granted.
    pub(super) dull: HashMap<String, u64>,
    /// How many documents were read because the columns were too far behind.
    pub(super) spent: usize,
    /// What is counted in base::work.
    pub(super) held: usize,
}
impl Drop for Store {
    fn drop(&mut self) {
        work::columns(-(self.held as isize));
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
        let Store { cols, lists, .. } = self;
        lists.retain(|l| cols.iter().any(|c| c.list() == Some(&l.path.s)));
        let n = self.cols.iter().map(Column::size).sum::<usize>() + self.lists.iter().map(List::size).sum::<usize>() + self.live.capacity() * 8;
        work::columns(n as isize - std::mem::replace(&mut self.held, n) as isize);
    }
    pub(super) fn clear(&mut self) {
        (self.cols, self.lists, self.live, self.rows) = (vec![], vec![], vec![], 0);
        self.tally();
    }
    fn has(&self, i: usize) -> bool {
        self.live[i / WORD] >> (i % WORD) & 1 != 0
    }
    /// Has it seen all there is, for these fields?
    pub(super) fn fresh(&self, d: &Data, paths: &[&str]) -> bool {
        let n = d.ids.len();
        d.ids.plain() && d.ids.marks.upto.load(Relaxed) as usize >= n && n > 0 && self.rows == n && !d.ids.marks.any() && paths.iter().all(|p| self.col(p).is_none_or(|i| self.cols[i].rows == n)) && self.late(paths) == 0
    }
    /// Rows of the lists of these fields that have changed since it looked at them.
    fn late(&self, paths: &[&str]) -> usize {
        self.lists.iter().filter(|l| l.is_in(paths)).map(|l| l.late.len()).sum()
    }
    /// How many documents it would have to look at to have seen all there is, for these fields.
    pub(super) fn behind(&self, d: &Data, paths: &[&str]) -> usize {
        let n = d.ids.len();
        self.cols.iter().filter(|c| paths.contains(&&*c.path.s)).map(|c| n - c.rows.min(n)).max().unwrap_or(0) + self.late(paths) + d.ids.marks.changed.lock().unwrap().list.len()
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
    /// How many places a column needs for so many rows.
    fn places(&self, c: &Column, rows: usize) -> usize {
        match c.list() {
            Some(p) => self.lists.iter().find(|l| l.path.s == p).map_or(rows.saturating_mul(4), |l| l.guess(rows)),
            None => rows,
        }
    }
    /// Lists that moved have left places behind. When they are too many all move together again.
    fn tidy(&mut self) {
        let Store { lists, cols, .. } = self;
        for l in lists.iter_mut().filter(|l| l.sparse()) {
            let from = l.pack();
            for c in cols.iter_mut().filter(|c| c.list() == Some(&l.path.s)) {
                c.gather(&from);
            }
        }
    }
    /// Is there memory for what these columns need, and for what else goes on? A server that may have no more ends when it asks for some, but
    /// it can do without columns: if not, all are dropped.
    fn affords(&mut self, paths: &[&str], rows: usize) -> bool {
        let wants = self.cols.iter().filter(|c| paths.contains(&&*c.path.s) || c.rows > 0).map(|c| c.wants(self.places(c, rows))).sum::<usize>();
        if wants == 0 || Vec::<u8>::new().try_reserve_exact(wants.saturating_add((work::machine() / 8).clamp(16 << 20, 1 << 30) as usize)).is_ok() {
            return true;
        }
        FULL.store(seconds(), Relaxed);
        for c in self.cols.drain(..) {
            self.heat.entry(c.path.s).or_default().1 = seconds() + 60;
        }
        self.clear();
        false
    }
    /// Looks at up to `most` documents that have changed, or are new to the columns of these fields. False: there are more.
    pub(super) fn follow(&mut self, d: &Data, log: &Log, paths: &[&str], most: usize) -> bool {
        let before = work::hurt();
        let all = self.go_on(d, log, paths, most);
        let Some(off) = work::hurt() else {
            before.into_iter().for_each(work::met_hurt);
            return all;
        };
        // What it took from a damaged document is not to be told to those who don't read that one. Nobody gets to know which values those
        // are, so all go, and for a while the documents themselves are read for these.
        work::met_hurt(off);
        self.clear();
        self.dull.extend(paths.iter().map(|p| (p.to_string(), seconds() + IDLE)));
        false
    }
    fn go_on(&mut self, d: &Data, log: &Log, paths: &[&str], most: usize) -> bool {
        if self.lost(d) {
            self.clear();
        }
        let n = d.ids.len();
        if !self.affords(paths, n) {
            return false;
        }
        for p in self.cols.iter().filter_map(Column::list) {
            if !self.lists.iter().any(|l| l.path.s == p) {
                self.lists.push(List::new(p));
            }
        }
        let Some(most) = self.changed(d, log, paths, most).and_then(|most| self.changed_lists(d, log, paths, most)) else { return false };
        self.tidy();
        self.extend(d);
        self.read_on(d, log, paths, most);
        d.ids.marks.upto.store(self.rows as u32, Relaxed);
        self.tally();
        self.cols.iter_mut().filter(|c| c.rows == n).for_each(|c| (c.made, c.got) = (true, None));
        self.cols.iter().filter(|c| paths.contains(&&*c.path.s)).all(|c| c.rows == n)
    }
    /// Looks at changed documents again, and says how many more it may look at. None: no more, and there may be others.
    fn changed(&mut self, d: &Data, log: &Log, paths: &[&str], mut most: usize) -> Option<usize> {
        let (ids, mut list) = (&d.ids, vec![]);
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
            for col in self.cols.iter_mut().filter(|c| c.list().is_none()) {
                if i < col.rows { _ = col.put(i, doc) } else { col.forget(i) }
            }
            for l in self.lists.iter_mut().filter(|l| i < l.rows) {
                if l.is_in(paths) { l.anew(i, doc, &mut self.cols, ids.len(), &mut list) } else { l.later(i) }
            }
            most -= 1;
            if most == 0 {
                return None;
            }
        }
        if c.bits.len() > 1 << 16 {
            c.bits = vec![];
        }
        Some(most)
    }
    /// The same for the lists of these fields, in documents that changed when nobody asked for them.
    fn changed_lists(&mut self, d: &Data, log: &Log, paths: &[&str], mut most: usize) -> Option<usize> {
        let (ids, mut list) = (&d.ids, vec![]);
        for l in self.lists.iter_mut().filter(|l| l.is_in(paths)) {
            while let Some(rid) = l.late.pop() {
                l.bits[rid as usize / 64] &= !(1 << (rid % 64));
                if let Some(o) = l.late.len().checked_sub(8).and_then(|k| ids.off(l.late[k])) {
                    log.soon(o);
                }
                l.anew(rid as usize, ids.off(rid).map(|o| d.at(log, rid, o)), &mut self.cols, ids.len(), &mut list);
                most -= 1;
                if most == 0 {
                    return None;
                }
            }
            (l.late, l.bits) = (vec![], vec![]);
        }
        Some(most)
    }
    /// Reads up to `most` documents that are new to the columns of these fields.
    fn read_on(&mut self, d: &Data, log: &Log, paths: &[&str], mut most: usize) {
        let (ids, n) = (&d.ids, d.ids.len());
        // those that are the farthest behind first
        let (mut offs, mut list) = ([0; WORD], vec![]);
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
            let mut lists: Vec<(&mut List, Vec<&mut Column>)> = self.lists.iter_mut().map(|l| (l, vec![])).collect();
            for c in self.cols.iter_mut().filter(|c| wanted(c) && c.rows == from) {
                if let Some(i) = c.list().and_then(|p| lists.iter().position(|l| l.0.path.s == p)) {
                    lists[i].1.push(c);
                    continue;
                }
                if c.path.segs.len() == 1 && flat.len() < Names::MOST { flat.push(c) } else { deep.push(c) }
            }
            let names: Vec<Box<[u8]>> = flat.iter().map(|c| c.path.segs[0].clone()).collect();
            let names = Names::new(names.iter().map(|n| &n[..]));
            let mut found = vec![El::MISSING; flat.len()];
            let listed = lists.iter().any(|l| !l.1.is_empty());
            let seeded = flat.iter().chain(&deep).any(|c| c.got.is_some());
            flat.iter_mut().chain(&mut deep).for_each(|c| c.room(from + k, n));
            for (j, &o) in offs[..k].iter().enumerate() {
                if let Some(&o) = offs[..k].get(j + 8).filter(|o| **o != 0 && !seeded) {
                    log.near(o, 4);
                }
                let i = from + j;
                // those that all columns have already need not be read
                let doc = (o != 0 && (listed || flat.iter().chain(&deep).any(|c| !c.had(i)))).then(|| d.at(log, ids.at(i as i64), o));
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
                    c.slots = c.rows;
                }
                for c in &mut deep {
                    if !c.had(i) {
                        c.put(i, doc);
                    }
                    c.rows += 1;
                    c.slots = c.rows;
                }
                for (l, of) in lists.iter_mut().filter(|l| !l.1.is_empty()) {
                    l.read(i, doc, of, n, &mut list);
                }
            }
            most -= k;
        }
    }
    /// Drops columns that can't tell most of their rows, as when a field lies inside arrays: to ask them first only takes time.
    pub(super) fn give_up(&mut self) {
        let odd = |c: &Column| c.list().is_some_and(|p| self.lists.iter().any(|l| l.path.s == p && l.odd > c.rows / 2));
        let vain: Vec<String> = self.cols.iter().filter(|c| c.rows >= 4 * STEP && (c.odd > c.slots / 2 || odd(c))).map(|c| c.path.s.clone()).collect();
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
