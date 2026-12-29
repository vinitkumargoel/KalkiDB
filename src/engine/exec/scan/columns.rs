//! A scan that asks columns first which documents can match.
use crate::base::err::*;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{At, CHUNK, Go, Scan, Walk};
use crate::engine::plan::Access;
use crate::storage::cols::{self, Pick};
use std::ops::ControlFlow::{Break, Continue};

/// A scan that asks columns which documents can't match.
#[derive(Default)]
pub(in crate::engine::exec) struct ByColumns {
    /// The fields whose columns tell. None: they are of no more use.
    pub(in crate::engine::exec) picks: Option<Vec<String>>,
    pub(in crate::engine::exec) picked: Picked,
    /// Where the scan was before these.
    pub(in crate::engine::exec) before: At,
}
impl ByColumns {
    pub(in crate::engine::exec) fn helps(&self) -> bool {
        self.picks.is_some() || self.picked.at < self.picked.list.len()
    }
}
/// Records that the columns say may match, up to where the scan has got.
#[derive(Default)]
pub(in crate::engine::exec) struct Picked {
    /// Each with the number of documents up to it.
    pub(in crate::engine::exec) list: Vec<(u32, u32)>,
    /// How many of them were looked at, and how many documents have been passed until then.
    pub(in crate::engine::exec) at: usize,
    pub(in crate::engine::exec) passed: u32,
    /// All documents in this part.
    pub(in crate::engine::exec) docs: u32,
    /// How often the next part is twice as long: whoever wants few documents should not have to wait for a long one.
    pub(in crate::engine::exec) more: u8,
    /// What is known of the filter.
    pub(in crate::engine::exec) told: cols::Told,
}
impl Picked {
    pub(in crate::engine::exec) fn pass(&mut self, docs: u32, run: &mut Run) {
        run.count.docs += (docs - self.passed) as u64;
        self.passed = docs;
    }
}
impl Scan {
    /// Forgets which records the columns have named, before the client is waited for: that may take long, and there may be many such cursors.
    pub(in crate::engine::exec) fn settle(&mut self) {
        let Some(c) = &mut self.cols else { return };
        if c.picked.at < c.picked.list.len() {
            self.at = match c.picked.at.checked_sub(1) {
                Some(n) => At { begun: true, rid: c.picked.list[n].0, ..At::default() },
                None => std::mem::take(&mut c.before),
            };
        }
        // what is known of the filter stays
        let told = std::mem::take(&mut c.picked.told);
        c.picked = Picked { told, ..Picked::default() };
    }
}
impl Scan {
    /// Looks at the next document that may match, or for more of these in the next part of the collection.
    pub(super) fn walk_columns(&mut self, w: &mut Walk) -> Res<Go> {
        let Some(&Access::Scan { back }) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let (d, log, m) = (w.d, w.log, w.m);
        let at = &mut self.at;
        // at.rid is the last record of the part that was looked at in the columns
        let by = &mut **self.cols.as_mut().unwrap();
        let p = &mut by.picked;
        if let Some(&(rid, docs)) = p.list.get(p.at) {
            if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, p.list[p.at..].iter().map(|x| x.0), w.run) {
                return Ok(Break(true));
            }
            p.at += 1;
            w.left -= w.per;
            if let Some(o) = p.list.get(p.at + 8).and_then(|r| d.ids.off(r.0)) {
                log.soon(o);
            }
            p.pass(docs, w.run);
            if let Some(doc) = d.doc(log, rid) && !w.give(rid, doc, &mut self.seen)? {
                return Ok(Break(false));
            }
            return Ok(Continue(()));
        }
        // those after the last that may match
        p.pass(p.docs, w.run);
        let (ids, end) = (&d.ids, d.ids.len().min(self.end));
        let rest = match (at.begun, back) {
            (false, true) => 0..end,
            (true, true) => 0..ids.place(at.rid).min(end),
            (false, false) => 0..end,
            (true, false) => (ids.place(at.rid) + 1).min(end)..end,
        };
        if rest.is_empty() {
            self.next_branch();
            return Ok(Continue(()));
        }
        let most = (cols::REGION / 64 << p.more).min(cols::REGION);
        p.more = (p.more + 1).min(6);
        let part = if back { rest.end.saturating_sub(most).max(rest.start)..rest.end } else { rest.start..rest.end.min(rest.start + most) };
        let names: Vec<&str> = by.picks.iter().flatten().map(|p| &p[..]).collect();
        let view = d.cols.view(d, log, &names);
        let Some(pick) = view.as_ref().map(|s| Pick::new(s, d, log, m, &mut p.told)).transpose()?.flatten().filter(|p| p.rows() >= part.end) else {
            if view.is_some() && p.told.more {
                return Ok(Break(true));
            }
            by.picks = None;
            return Ok(Continue(()));
        };
        p.list.clear();
        (p.at, p.passed, p.docs) = (0, 0, 0);
        p.docs = pick.maybe(part.start, part.end, &mut p.list)?;
        if back {
            p.list.reverse();
            p.list.iter_mut().for_each(|x| x.1 = p.docs - x.1 + 1);
        }
        by.before = std::mem::take(at);
        (at.begun, at.rid) = (true, ids.at(if back { part.start } else { part.end - 1 } as i64));
        w.left -= CHUNK / 4;
        Ok(Continue(()))
    }
}
