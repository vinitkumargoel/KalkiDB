//! `rawData`: a time series as MongoDB stores it, in buckets. mongodump reads those and mongorestore writes them.
use crate::base::err::*;
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::insert::insert_all;
use crate::commands::table::BUCKETS;
use crate::engine::exec;
use crate::storage::{admit::fit, bucket::Given, store::{Coll, duplicate}};
use crate::types::bson::*;

impl Cx<'_> {
    /// Does the command ask for buckets in place of readings?
    pub fn raw(&self) -> bool {
        opt_bool(self.body, "rawData", false)
    }
    /// Refuses to work on readings when buckets are meant.
    pub(super) fn takes_buckets(&self) -> Res<()> {
        let inner = if self.arg.t == DOC { self.arg.v } else { EMPTY };
        if !(self.raw() || opt_bool(inner, "rawData", false)) || self.command.has(BUCKETS) {
            return Ok(());
        }
        let own = self.arg.as_str().or_else(|| iter(inner).next().and_then(|e| e.as_str())).map(|c| format!("{}.{c}", self.db));
        let all = get(self.body, b"nsInfo").into_iter().flat_map(|l| l.items()).filter_map(|n| opt_str(n.v, "ns").map(String::from));
        for ns in own.into_iter().chain(all) {
            if exec::find_any(&self.srv.db, &self.run, &ns)?.is_some_and(|c| c.series) {
                return err(INVALID_OPTIONS, format!("Command {} does not support the rawData option on the time-series collection {ns}, whose measurements this server does not store in buckets", self.name));
            }
        }
        Ok(())
    }
}
/// Inserts the readings of buckets, each with its place in the command, and reports how every bucket fared.
pub(super) fn insert_buckets<'d>(cx: &mut Cx, ns: &str, c: &Coll, docs: impl Iterator<Item = (usize, &'d [u8])>, ordered: bool, report: &mut impl FnMut(usize, Res<()>) -> Res<()>) -> Res<()> {
    let Some(series) = c.options().series.clone() else { return Ok(()) };
    // there are many readings in a bucket, and after the first change the command could not move
    cx.run.heavy()?;
    for (i, bucket) in docs {
        if cx.held.is_some() && cx.done(i).is_some() {
            report(i, Ok(()))?;
            continue;
        }
        let r = series.readings(bucket).and_then(|r| missing(cx, c, bucket, r)).and_then(|left| match left.split_last() {
            None => {
                let mut e = duplicate(ns, None, bucket, b"");
                e.msg = format!("E11000 duplicate key error collection: {ns} dup key: {} found value: {{}}", crate::types::show::json(&El { t: DOC, key: b"", v: &doc(|o| get(bucket, b"_id").iter().for_each(|x| o.el(x))) }));
                e.extra.doc("foundValue", EMPTY);
                Err(e)
            }
            Some((last, others)) => {
                // Only with the last one is the statement done. Whoever repeats it before that finds the others there.
                let held = cx.held.take();
                let r = insert_all(cx, ns, &mut others.iter().map(|d| (i, &d[..])).peekable(), true, &mut |_, r| r);
                cx.held = held;
                r.and_then(|()| insert_all(cx, ns, &mut std::iter::once((i, &last[..])).peekable(), true, &mut |_, r| r))
            }
        });
        let failed = r.is_err();
        report(i, r)?;
        if failed && ordered {
            break;
        }
    }
    Ok(())
}
/// Those of a bucket's readings that are not there yet. MongoDB knows a bucket by its _id; here it is known by what was in it.
fn missing(cx: &mut Cx, c: &Coll, bucket: &[u8], mut readings: Vec<Vec<u8>>) -> Res<Vec<Vec<u8>>> {
    let id = get(bucket, b"_id").map_or(&b""[..], |i| i.v);
    let from_empty = c.look()?.ids.count == 0;
    let is_new = c.buckets.lock().unwrap().get_or_insert_with(|| Given::new(from_empty)).is_new(id);
    if is_new || from_empty {
        return Ok(readings);
    }
    for all in readings.chunks_mut(64) {
        let stored = all.iter().map(|r| fit(c, r, None, true)).collect::<Res<Vec<_>>>()?;
        let mut found = vec![false; stored.len()];
        for tries in 0..=exec::TRIES {
            let d = c.look()?;
            let mut lacks = false;
            for id in stored.iter().filter_map(|r| get(r, b"_id")) {
                lacks |= d.lacks_id(&cx.srv.db.log, &id, &mut cx.run.limits.cold);
            }
            if !lacks || tries == exec::TRIES {
                stored.iter().zip(&mut found).for_each(|(r, f)| *f = d.holds(&cx.srv.db.log, r));
                break;
            }
            drop(d);
            cx.run.tick(0)?;
        }
        drop(stored);
        all.iter_mut().zip(found).filter(|x| x.1).for_each(|(r, _)| r.clear());
        cx.run.tick(64)?;
    }
    readings.retain(|r| !r.is_empty());
    Ok(readings)
}
