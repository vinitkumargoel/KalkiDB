//! The walk through all documents of a collection, in the order they came or the other way.
use crate::base::err::*;
use crate::engine::exec::scan::{Go, Scan, Walk};
use crate::engine::plan::Access;
use std::ops::ControlFlow::{Break, Continue};

impl Scan {
    pub(super) fn walk_all(&mut self, w: &mut Walk) -> Res<Go> {
        let Some(&Access::Scan { back }) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let (d, log, m) = (w.d, w.log, w.m);
        let at = &mut self.at;
        // at.rid is the record looked at last
        const AHEAD: usize = 8;
        let (ids, end) = (&d.ids, d.ids.len().min(self.end) as i64);
        let step = if back { -1 } else { 1 };
        let mut place = if at.begun { ids.place(at.rid) as i64 + step } else if back { end - 1 } else { 0 };
        let just = m.just();
        let mut offs = [0; 64 + AHEAD];
        loop {
            let rest = if back { place + 1 } else { end - place }.max(0) as usize;
            if rest == 0 {
                self.next_branch();
                return Ok(Continue(()));
            }
            let known = rest.min(offs.len());
            let mut rid = ids.at(place);
            ids.offs(place as usize, back, &mut offs[..known]);
            for i in 0..rest.min(64) {
                if w.left <= 0 {
                    return Ok(Break(true));
                }
                let off = offs[i];
                if i + AHEAD < known && offs[i + AHEAD] != 0 {
                    log.near(offs[i + AHEAD], 4);
                }
                if off != 0 && self.asked.lacks(log, off, &mut w.run.limits.cold) {
                    return Ok(Break(true));
                }
                (at.begun, at.rid) = (true, rid);
                rid = rid.wrapping_add_signed(step as i32);
                if off == 0 {
                    w.left -= (i % 16 == 0) as i64;
                    continue;
                }
                w.left -= w.per;
                w.run.count.docs += 1;
                let doc = d.at(log, at.rid, off);
                if just.is_some_and(|j| j.test(doc) == Some(false)) {
                    continue;
                }
                if !w.give(at.rid, doc, &mut self.seen)? {
                    return Ok(Break(false));
                }
                w.weigh();
            }
            place += step * rest.min(64) as i64;
        }
    }
    /// The same for a capped collection, whose oldest documents go while it is read, and for whoever waits at the end for more.
    pub(super) fn walk_capped(&mut self, w: &mut Walk) -> Res<Go> {
        let Some(&Access::Scan { back }) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let (d, log) = (w.d, w.log);
        let at = &mut self.at;
        // at.rid is the record looked at last
        let ids = &d.ids;
        if at.begun && ids.up && ids.off(at.rid).is_none() {
            return err(CAPPED_POSITION_LOST, format!("CollectionScan died due to position in capped collection being deleted. Last seen record id: RecordId({})", at.rid as i64 + 1));
        }
        let (mut place, end) = (if at.begun { ids.place(at.rid) as i64 } else if back { ids.len() as i64 } else { -1 }, ids.len() as i64);
        loop {
            place += if back { -1 } else { 1 };
            if place < 0 || place >= end {
                if self.tail {
                    self.dry = true;
                    return Ok(Break(true));
                }
                self.next_branch();
                return Ok(Continue(()));
            }
            if w.left <= 0 {
                return Ok(Break(true));
            }
            let rid = ids.at(place);
            let off = ids.off(rid);
            if off.is_some_and(|off| self.asked.lacks(log, off, &mut w.run.limits.cold)) {
                return Ok(Break(true));
            }
            if !ids.up || off.is_some() {
                (at.begun, at.rid) = (true, rid);
            }
            let Some(off) = off else {
                // In a capped collection the position is always a document's. A pause amid what was removed would
                // begin there again, for ever if this took long enough.
                w.left -= (!ids.up && rid % 16 == 0) as i64;
                continue;
            };
            w.looked();
            if let Some(o) = ids.off(if back { rid.wrapping_sub(8) } else { rid.saturating_add(8) }) {
                log.soon(o);
            }
            w.run.count.docs += 1;
            if !w.give(rid, d.at(log, rid, off), &mut self.seen)? {
                return Ok(Break(false));
            }
        }
    }
}
