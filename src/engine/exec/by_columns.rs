//! Where a cursor can use columns in place of documents.
use crate::base::err::*;
use crate::engine::exec::cursor::{Cursor, Order};
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::TRIES;
use crate::engine::plan::Access;
use crate::language::query::M;
use crate::storage::cols::{self, Pick, Reads};
use crate::storage::store::Db;
use crate::types::bson::*;
use std::time::Instant;

impl Cursor {
    /// Has columns made for the fields of its filter, if it is worth it, and uses them.
    pub fn aid(&mut self, db: &Db, run: &mut Run, reads: Reads) -> Res<()> {
        if self.scan.cols.as_ref().is_some_and(|c| c.picks.is_some()) || !self.scans(run) || cols::blind(&self.q.filter) {
            return Ok(());
        }
        let mut names = vec![];
        cols::fields(&self.q.filter, &mut names);
        if matches!(reads, Reads::All) && !run.pooled() && self.c.look()?.ids.len() > cols::QUICK {
            run.heavy()?;
        }
        if cols::prepare(&self.c, db, &names, 0, reads, run)? {
            self.scan.cols.get_or_insert_default().picks = Some(names);
        }
        Ok(())
    }
    /// Is it about to read a whole collection, with nothing but its filter to go by?
    pub(super) fn scans(&self, run: &Run) -> bool {
        let Cursor { scan, order: Order { list, rings, .. }, .. } = self;
        self.later.is_none() && matches!(scan.access[..], [Access::Scan { .. }]) && scan.branch == 0 && !scan.done && !self.done && list.is_none() && rings.is_none() && !scan.tail && run.view.is_none() && self.c.capped.is_none()
    }
    /// How many documents it will give, when columns can tell. None: nothing has been read yet.
    pub fn reckon(&self, db: &Db, run: &mut Run) -> Res<Option<i64>> {
        if matches!(self.q.filter, M::True) || cols::parted(&self.q.filter) || cols::fickle(&self.q.filter) || self.places(run)?.is_none() || self.gone(run) {
            return Ok(None);
        }
        let mut names = vec![];
        cols::fields(&self.q.filter, &mut names);
        if !cols::prepare(&self.c, db, &names, 0, Reads::All, run)? {
            return Ok(None);
        }
        let (mut n, looked) = (0, run.count.docs);
        self.over_columns(db, run, &names, &mut |p, part, run| {
            let (some, docs) = p.count(part.start, part.end)?;
            n += some;
            run.count.docs += docs;
            Ok(true)
        })
        .map(|done| {
            if done {
                return Some(n as i64);
            }
            run.count.docs = looked;
            None
        })
    }
    /// Lets `f` look at the columns of these fields with its filter, part after part, each under another lock. False: they can't be
    /// used, or not any more, as in a snapshot once others write, or `f` said so.
    pub fn over_columns(&self, db: &Db, run: &mut Run, names: &[String], f: &mut dyn FnMut(&Pick, std::ops::Range<usize>, &mut Run) -> Res<bool>) -> Res<bool> {
        let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
        if !run.pooled() && self.c.look()?.ids.len() > cols::QUICK {
            run.heavy()?;
        }
        const LONG: std::time::Duration = cols::BRIEF;
        let (mut from, mut waits, mut part, mut told) = (0, 0, cols::PART / 4, cols::Told::default());
        loop {
            let d = self.c.look()?;
            if self.outdated(&d, run) {
                return Ok(false);
            }
            let Some(s) = d.cols.view(&d, &db.log, &names) else { return Ok(false) };
            let Some(p) = Pick::new(&s, &d, &db.log, &self.q.filter, &mut told)? else {
                if !told.more {
                    return Ok(false);
                }
                drop(s);
                drop(d);
                run.tick(1)?;
                continue;
            };
            let (to, began) = ((from + part).min(p.rows()), Instant::now());
            let Some(unsure) = p.unsure(from, to) else { return Ok(false) };
            // a wait for the disk is for when no lock is held
            if waits < TRIES && d.lacks(&db.log, unsure.iter().copied(), &mut run.limits.cold) {
                waits += 1;
                drop(p);
                drop(s);
                drop(d);
                run.tick(1)?;
                continue;
            }
            waits = 0;
            if !f(&p, from..to, run)? {
                return Ok(false);
            }
            let done = to >= p.rows();
            drop(p);
            drop(s);
            drop(d);
            if done {
                return Ok(true);
            }
            from = to;
            part = match began.elapsed() {
                // shorter parts only take longer in all, unless it is the rows that take so long
                t if t > LONG => (part / 2).max(if t > LONG * 5 { cols::PART / 8 } else { cols::PART.min(part) }),
                t if t < LONG / 4 => (part * 2).min(cols::REGION),
                _ => part,
            };
            run.tick(0)?;
        }
    }
    /// Gives each value that a field has in the documents it would give at least once. False: the columns can't tell, but may
    /// have given some of them.
    pub fn different(&self, db: &Db, run: &mut Run, path: &str, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<bool> {
        let mut names = vec![path.to_string()];
        cols::fields(&self.q.filter, &mut names);
        if cols::parted(&self.q.filter) || cols::fickle(&self.q.filter) || self.places(run)?.is_none() || !cols::prepare(&self.c, db, &names, 1, Reads::All, run)? {
            return Ok(false);
        }
        let looked = run.count.docs;
        let done = self.over_columns(db, run, &names, &mut |p, part, run| {
            let docs = cols::values(p, part, path, f)?;
            run.count.docs += docs.unwrap_or(0);
            Ok(docs.is_some())
        })?;
        if !done {
            run.count.docs = looked;
        }
        Ok(done)
    }
}
