//! Which columns a query should have, and whether they are worth it.
use crate::base::err::*;
use crate::language::query::M;
use crate::storage::log::Log;
use crate::storage::store::{Coll, Data, Db};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering::*;
use super::{ASKED, IDLE, KNOWN, LEAST, QUICK, STEP};
use super::caller::Caller;
use super::column::{Body, Column};
use super::maker::{TINY, kept, make};
use super::memory::{FULL, held, seconds};
use super::table::Store;
use super::wish::Wish;

/// Were they turned off?
pub fn off() -> bool {
    held().1 == 0
}
/// Can these paths have columns? Names that are numbers may be places in arrays.
pub(super) fn plain(p: &str) -> bool {
    if let Some((list, of)) = p.split_once('\0') {
        return plain(list) && plain(of);
    }
    !p.is_empty() && !p.starts_with(['$', '\0']) && p.split('.').all(|s| !s.is_empty() && crate::language::query::seg_index(s.as_bytes()).is_none())
}
/// Does it ask nothing of any field that could have a column?
pub fn blind(m: &M) -> bool {
    let mut f = vec![];
    fields(m, &mut f);
    f.is_empty()
}
/// Does it ask each document which shard it belongs to?
pub fn parted(m: &M) -> bool {
    match m {
        M::Part(p) => !p.all(),
        M::And(v) => v.iter().any(parted),
        _ => false,
    }
}
/// May it say something else when a document is asked again? Columns can turn out not to do after a part of the documents was
/// asked, and then all are asked anew.
pub fn fickle(m: &M) -> bool {
    m.any(&|m| match m {
        M::Sample(_) | M::Where(_) => true,
        M::Expr(e) => !e.steady(),
        _ => false,
    })
}
/// The fields that a filter asks something of.
pub fn fields(m: &M, out: &mut Vec<String>) {
    match m {
        M::And(v) | M::Or(v) => v.iter().for_each(|m| fields(m, out)),
        M::Not(m) => fields(m, out),
        M::Path(p, _) if plain(&p.s) && !out.contains(&p.s) => out.push(p.s.clone()),
        _ => {}
    }
}
/// Queries that were begun with columns, which then turned out to be of no use for them, and until when not to try again. It costs
/// twice the time.
#[derive(Default)]
pub struct Vain(Mutex<HashMap<u64, u64>>);
impl Vain {
    pub fn has(&self, query: impl FnOnce() -> u64) -> bool {
        let l = self.0.lock().unwrap();
        !l.is_empty() && l.get(&query()).is_some_and(|t| *t > seconds())
    }
    pub fn add(&self, query: u64) {
        let mut l = self.0.lock().unwrap();
        if l.len() >= KNOWN {
            l.clear();
        }
        l.insert(query, seconds() + IDLE);
    }
}
/// How many documents a query reads without columns: to make them must not cost more than what such queries take together.
#[derive(Clone, Copy)]
pub enum Reads {
    All,
    Some(usize),
    /// So many more since it said so last, and nobody knows how many will follow. Without `make`, the client waits for a part of
    /// the results, and only columns that are there are of use.
    More {
        docs: usize,
        make: bool,
    },
}
/// Are many of the documents not in memory?
pub(super) fn away(d: &Data, log: &Log) -> bool {
    const LOOKS: usize = 64;
    let n = d.ids.len();
    let gone = (0..LOOKS).filter_map(|i| d.ids.off((n / LOOKS * i) as u32)).filter(|o| !log.look_for(*o)).count();
    gone > LOOKS / 4
}
/// Sees to it that the columns for these fields are there and nearly up to date, if they are worth it. False: do without.
/// `values`: so many of them, which come first, have to give the value of each row, and without all columns there is no point. 0: they
/// are only for a filter, to which each is of use. No lock may be held. What takes long is left to another thread: the query does without
/// then, and `Asking::wish` says what to look out for.
pub fn prepare(c: &Arc<Coll>, db: &Db, paths: &[String], values: usize, reads: Reads, by: &mut impl Caller) -> Res<bool> {
    let must = values > 0;
    let last = by.asking_mut().wish.take();
    if paths.is_empty() || c.capped.is_some() || crate::types::collation::current().is_some() || held().1 == 0 || must && !paths.iter().all(|p| plain(p)) {
        return Ok(false);
    }
    let names: Vec<&str> = paths.iter().map(|p| &p[..]).filter(|p| plain(p)).collect();
    if (db.log.is_wide() || TINY) && by.stays() {
        db.log.find_strips();
    }
    // the locks are gone before it moves to another thread or makes the columns
    let next = {
        let d = c.look()?;
        choose(c, db, &d, &names, values, reads, last, by)
    };
    match next {
        Next::Without => Ok(false),
        Next::Ready => Ok(true),
        Next::Move => {
            by.heavy()?;
            Ok(false)
        }
        Next::Make => make(c, &db.log, &names, values, false, by),
    }
}
/// What comes of a wish for columns.
enum Next {
    /// The query does without them, for now or at all.
    Without,
    Ready,
    /// It begins again in another thread, where it may take longer.
    Move,
    /// They are there, or begun, and have to look at documents.
    Make,
}
#[allow(clippy::too_many_arguments)]
fn choose(c: &Arc<Coll>, db: &Db, d: &Data, names: &[&str], values: usize, reads: Reads, last: Option<Wish>, by: &mut impl Caller) -> Next {
    if d.ids.count < LEAST || d.ids.up || !d.ids.plain() || d.ids.count < d.ids.len() / 8 {
        return Next::Without;
    }
    // a scan of all that is too long for this thread is not counted before it has moved to another
    let far = matches!(reads, Reads::All) && d.ids.len() > QUICK && !by.stays();
    let Some(s) = d.cols.read() else { return Next::Without };
    if names[..values].iter().any(|p| s.is_dull(p)) {
        return Next::Without;
    }
    s.cols.iter().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.used.store(seconds(), Relaxed));
    if s.fresh(d, names) && names.iter().all(|p| s.ready(p).is_some()) {
        return Next::Ready;
    }
    drop(s);
    if far {
        return Next::Move;
    }
    let Some(mut s) = d.cols.write() else { return Next::Without };
    if s.lost(d) {
        s.clear();
    }
    if s.cols.iter().any(|c| c.wished && names.contains(&&*c.path.s)) {
        by.asking_mut().wish = Some(Wish::new(d, names, values, last, by));
        return Next::Without;
    }
    let n = d.ids.len();
    let (docs, make) = match reads {
        Reads::More { docs, make } => (docs, make),
        Reads::Some(docs) => (docs, true),
        Reads::All => (n, true),
    };
    // a command may ask more than once, but reads the documents once: that must not look like several that want a column
    let again = by.asking().counted == Some(c.id);
    if !matches!(reads, Reads::More { .. }) {
        by.asking_mut().counted = Some(c.id);
    }
    // Where the disk has to read the documents, columns cost next to nothing beside that: the first query for a field has them made
    // while it reads. And if fields are kept in files of their own, it need not read the documents at all.
    let kept = (db.log.is_wide() || TINY) && kept(c, d, &db.log, names);
    let cold = kept || db.log.is_wide() && away(d, &db.log);
    let need = n * 3 * names.iter().filter(|p| s.col(p).is_none()).map(|p| if p.contains('\0') { 4 } else { 1 }).sum::<usize>();
    let least = (if cold { n } else { ASKED * n }) - n / 4;
    let all = s.count(names, if again { 0 } else { docs }, least) && make || need == 0;
    if !all && values > 0 {
        return Next::Without;
    }
    // what takes long is for the thread that makes columns, or begins again in another thread before anything is settled here
    let here = kept || !db.maker.takes();
    if need > 0 && all {
        if n > 4 * STEP && here && !by.stays() {
            return Next::Move;
        }
        if !s.begin(names, need) {
            return Next::Without;
        }
    }
    if !names.iter().any(|p| s.col(p).is_some()) {
        return Next::Without;
    }
    if need == 0 || !all {
        s.spent += docs;
        let behind = s.behind(d, names);
        if behind > s.spent || behind > 4 * STEP && !make {
            return Next::Without;
        }
    }
    s.spent = 0;
    if s.behind(d, names) <= 4 * STEP {
        return Next::Make;
    }
    if !here {
        db.maker.give(c, names, values);
        s.cols.iter_mut().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.wished = true);
        by.asking_mut().gave = true;
        by.asking_mut().wish = Some(Wish::new(d, names, values, None, by));
        return Next::Without;
    }
    if by.stays() { Next::Make } else { Next::Move }
}
impl Store {
    /// Is it known that a column for this field would not give the values back?
    fn is_dull(&self, path: &str) -> bool {
        match self.col(path) {
            Some(i) => matches!(self.cols[i].body, Body::Hash(_)),
            None => self.dull.get(path).is_some_and(|t| *t > seconds()),
        }
    }
    /// Counts so many documents more for those of these fields that have no column. Were `least` read for each, so that they are to
    /// get one?
    fn count(&mut self, names: &[&str], docs: usize, least: usize) -> bool {
        if self.heat.len() > KNOWN {
            self.heat.clear();
        }
        let mut all = true;
        for p in names {
            if self.col(p).is_none() {
                let h = self.heat.entry(p.to_string()).or_default();
                h.0 += docs;
                all &= h.0 >= least && h.1 <= seconds();
            }
        }
        all
    }
    /// Was there no room for one of these lately?
    pub(super) fn resting(&self, names: &[&str]) -> bool {
        names.iter().any(|p| self.heat.get(*p).is_some_and(|h| h.1 > seconds()))
    }
    /// Adds empty columns for those of these fields that have none. False: there is no room for the bytes they need.
    pub(super) fn begin(&mut self, names: &[&str], need: usize) -> bool {
        let now = seconds();
        if !self.yield_some(names, need) {
            FULL.store(now, Relaxed);
            names.iter().for_each(|p| self.heat.entry(p.to_string()).or_default().1 = now + 60);
            return false;
        }
        for p in names {
            if self.col(p).is_none() {
                self.heat.remove(*p);
                self.cols.push(Column::new(p));
            }
        }
        true
    }
}
