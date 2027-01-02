//! `rawData`: a time series as MongoDB stores it, in buckets. mongodump reads those and mongorestore writes them.
//! Each bucket that comes is also kept as it is, for those who change or delete it later (kept.rs).
use crate::base::err::*;
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::insert::insert_all;
use crate::commands::cmd::writes::Wrote;
use crate::commands::table::BUCKETS;
use crate::engine::exec;
use crate::storage::{admit::fit, bucket::Given, options::Series, store::{Coll, duplicate}};
use crate::types::bson::*;
use kept::To;
use std::sync::Arc;
pub mod kept;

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
        let all = self.named_ns().into_iter().map(String::from);
        for ns in own.into_iter().chain(all) {
            if exec::find_any(&self.srv.db, &self.run, &ns)?.is_some_and(|c| c.series) && !self.one_by_one()? {
                return err(INVALID_OPTIONS, format!("Command {} does not support the rawData option on the time-series collection {ns}, whose measurements this server does not store in buckets", self.name));
            }
        }
        Ok(())
    }
    /// Does it only replace and delete whole buckets by their _ids, as those do who copy a MongoDB, or make indexes?
    fn one_by_one(&self) -> Res<bool> {
        if get(self.body, b"autocommit").is_some() {
            return Ok(false);
        }
        Ok(match self.name {
            "createIndexes" => true,
            "update" => self.docs("updates")?.0.all(|s| {
                let u = get(s, b"u").filter(|u| u.t == DOC).map_or(EMPTY, |u| u.v);
                by_id(s).is_some() && get(u, b"control").is_some() && get(u, b"data").is_some() && !opt_bool(s, "multi", false)
            }),
            "delete" => self.docs("deletes")?.0.all(|s| by_id(s).is_some()),
            _ => false,
        })
    }
    /// The time series whose buckets, and not readings, the command writes.
    pub(super) fn of_buckets(&self, ns: &str) -> Res<Option<Arc<Coll>>> {
        if self.raw() { Ok(exec::find_any(&self.srv.db, &self.run, ns)?.filter(|c| c.series)) } else { Ok(None) }
    }
}
/// The _id of the one bucket that a statement is for.
fn by_id(s: &[u8]) -> Option<El<'_>> {
    let q = get(s, b"q").filter(|q| q.t == DOC)?;
    let mut all = iter(q.v);
    all.next().filter(|e| e.key == b"_id" && e.t == OID && all.next().is_none())
}
/// Puts a bucket in the place of another one with this _id.
pub(super) fn replace_bucket(cx: &mut Cx, c: &Arc<Coll>, s: &[u8]) -> Res<Wrote> {
    let (Some(id), Some(u)) = (by_id(s), get(s, b"u")) else { return Ok(Wrote::default()) };
    cx.run.free(&c.ns)?;
    if get(u.v, b"_id").is_some_and(|x| (x.t, x.v) != (id.t, id.v)) {
        return err(ID_MISMATCH, "Plan executor error during update :: caused by :: After applying the update, the (immutable) field '_id' was found to have been altered");
    }
    // (a replacement may leave the _id out)
    let new = doc(|o| {
        o.el(&id);
        iter(u.v).filter(|e| e.key != b"_id").for_each(|e| o.el(&e));
    });
    let mut did = Wrote::default();
    kept::change(cx, c, &id, false, |cx, old| {
        match old {
            None if !opt_bool(s, "upsert", false) => return if kept::unknown(cx, c)? { Ok(To::Same) } else { err(INVALID_OPTIONS, unknown(c)) },
            None => did = Wrote { n: 1, modified: 0, made: Some(V::new(id.t, id.v)) },
            Some(old) => did = Wrote { n: 1, modified: (old != new) as i64, made: None },
        }
        Ok(To::New(new))
    })
    .map_err(ended)?;
    Ok(did)
}
/// Deletes a bucket, and says how many there were.
pub(super) fn delete_bucket(cx: &mut Cx, c: &Arc<Coll>, s: &[u8]) -> Res<i64> {
    let Some(id) = by_id(s) else { return Ok(0) };
    cx.run.free(&c.ns)?;
    let mut n = 0;
    kept::change(cx, c, &id, false, |cx, old| match old {
        Some(_) => {
            n = 1;
            Ok(To::Gone)
        }
        None if kept::unknown(cx, c)? => Ok(To::Same),
        None => err(INVALID_OPTIONS, unknown(c)),
    })
    .map_err(ended)?;
    Ok(n)
}
fn ended(e: Err) -> Err {
    if e.code == MOVED { Err { code: QUERY_PLAN_KILLED, msg: "query plan killed :: collection dropped".into(), extra: vec![] } } else { e }
}
pub fn unknown(c: &Coll) -> String {
    format!("The buckets of the time-series collection {} are not known here, only its measurements. They are once the collection has been restored with this version of the server.", c.ns)
}
/// The specification of an index on readings, of one on buckets as MongoDB has it.
pub fn index_on_readings(s: &Series, spec: &[u8]) -> Vec<u8> {
    if let Some(given) = get(spec, b"originalSpec").filter(|o| o.t == DOC && get(o.v, b"key").is_some()) {
        return given.v.to_vec();
    }
    let keys = doc(|o| {
        let mut done: Vec<String> = vec![];
        for e in iter(opt_doc(spec, "key")) {
            let k = String::from_utf8_lossy(e.key).into_owned();
            let (name, of_data) = match (&s.meta, k.strip_prefix("meta")) {
                (Some(m), Some(rest)) if rest.is_empty() || rest.starts_with('.') => (format!("{m}{rest}"), false),
                _ => match ["control.min.", "control.max.", "data."].iter().find_map(|p| k.strip_prefix(p)) {
                    Some(f) => (f.to_string(), true),
                    None => (k, false),
                },
            };
            // (the least and the largest value of a field stand for it together)
            if of_data && done.contains(&name) {
                continue;
            }
            match e.as_str() {
                Some("2dsphere_bucket") => o.str(&name, "2dsphere"),
                _ => o.raw(e.t, name.as_bytes(), e.v),
            }
            done.push(name);
        }
    });
    doc(|o| iter(spec).for_each(|e| if e.key == b"key" { o.doc("key", &keys) } else { o.el(&e) }))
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
        let left = series.readings(bucket).and_then(|r| match kept::readings(cx, c, &series, bucket)? {
            // It is there, and what it lacks has been deleted since, unless the readings have been changed by themselves.
            Some(now) => if lacking(cx, c, now)?.is_empty() { Ok(vec![]) } else { lacking(cx, c, r) },
            None => missing(cx, c, bucket, r),
        });
        let sound = left.is_ok();
        let r = left.and_then(|left| match left.split_last() {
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
        let there = r.is_ok() || sound && matches!(&r, Err(e) if e.code == DUP);
        let r = if there { kept::came(cx, c, bucket).and(r) } else { r };
        let failed = r.is_err();
        report(i, r)?;
        if failed && ordered {
            break;
        }
    }
    Ok(())
}
/// Those of a bucket's readings that are not there yet. MongoDB knows a bucket by its _id; here it is known by what was in it.
fn missing(cx: &mut Cx, c: &Coll, bucket: &[u8], readings: Vec<Vec<u8>>) -> Res<Vec<Vec<u8>>> {
    let id = get(bucket, b"_id").map_or(&b""[..], |i| i.v);
    let from_empty = c.look()?.ids.count == 0;
    let is_new = c.buckets.lock().unwrap().get_or_insert_with(|| Given::new(from_empty)).is_new(id);
    if is_new || from_empty { Ok(readings) } else { lacking(cx, c, readings) }
}
/// Those of these readings that are not there.
fn lacking(cx: &mut Cx, c: &Coll, mut readings: Vec<Vec<u8>>) -> Res<Vec<Vec<u8>>> {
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
