//! The buckets that a time series was given, as they came. Who copies a MongoDB without end sends each change of a bucket as what differs in
//! it, down to single bytes, and deletes it by its _id: that says nothing to whoever only has the readings. So every bucket that comes is
//! kept beside them, in a collection of the config database for each time series, named after its UUID: it stays with one that is renamed
//! and goes with one that is dropped. Others of a replica set get it too, but change streams don't tell of it, and the oplog only when such a
//! collection is made or dropped, as of one that moves between shards.
use crate::base::err::*;
use crate::base::hash::uuid_text;
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::insert::insert_all;
use crate::engine::exec;
use crate::storage::{admit::fit, oplog, options::{Options, Series}, store::{Coll, Db}};
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::Arc;

/// What the names of these collections begin with.
pub const KEPT: &str = "config.seriesBuckets.";

pub fn home(c: &Coll) -> String {
    format!("{KEPT}{}", uuid_text(&c.uuid))
}
/// Drops those whose time series is no longer there. Called after collections have been dropped.
pub fn tidy(db: &Db) -> Res<()> {
    let (mut kept, mut there) = (vec![], std::collections::HashSet::new());
    for c in db.catalog()?.colls.values() {
        match c.ns.strip_prefix(KEPT) {
            Some(of) => kept.push((c.ns.clone(), of.to_string())),
            None if c.series => _ = there.insert(uuid_text(&c.uuid)),
            None => {}
        }
    }
    kept.retain(|k| !there.contains(&k.1));
    kept.iter().try_for_each(|k| quietly(|| db.drop_coll(&k.0)).map(|_| ()))
}
/// Changes that are no part of what the command was asked for, and that nobody is told of.
pub fn quietly<T>(f: impl FnOnce() -> T) -> T {
    let (was, said) = (oplog::last(), oplog::aside((true, true)));
    let r = f();
    oplog::aside(said);
    oplog::wrote(was.0, was.1);
    r
}
/// A bucket as it is kept: {_id, now, was}.
pub struct Kept(Vec<u8>);
impl Kept {
    pub fn now(&self) -> &[u8] {
        opt_doc(&self.0, "now")
    }
    /// The one whose readings are in the collection. It is an older one while `now` can't be read, see change().
    fn stored(&self) -> Option<&[u8]> {
        match get(&self.0, b"was") {
            None => Some(self.now()),
            Some(w) => Some(w.v).filter(|_| w.t == DOC),
        }
    }
}
pub fn find(cx: &mut Cx, c: &Coll, id: &El) -> Res<Option<Kept>> {
    let Some(k) = cx.srv.db.coll(&home(c))? else { return Ok(None) };
    let log = &cx.srv.db.log;
    for tries in 0..=exec::TRIES {
        let d = k.look()?;
        if tries == exec::TRIES || !d.lacks_id(log, id, &mut cx.run.limits.cold) {
            return Ok(d.find_id(log, id).and_then(|rid| d.doc(log, rid)).map(|d| Kept(d.to_vec())));
        }
        drop(d);
        cx.run.tick(0)?;
    }
    Ok(None)
}
/// Keeps a bucket, or forgets it. `was`: the last one that could be read, if this one can't be. Some(None): there was none.
fn keep(cx: &mut Cx, c: &Coll, id: &El, now: Option<&[u8]>, was: Option<Option<&[u8]>>) -> Res<()> {
    let (db, ns) = (&cx.srv.db, home(c));
    let new = now.map(|now| {
        doc(|o| {
            o.el(&El { key: b"_id", ..*id });
            o.doc("now", now);
            match was {
                Some(Some(w)) => o.doc("was", w),
                Some(None) => o.raw(NULL, b"was", &[]),
                None => {}
            }
        })
    });
    loop {
        let k = match db.coll(&ns)? {
            Some(k) => k,
            None if new.is_none() => return Ok(()),
            None => quietly(|| db.create(&ns, Options::default()))?,
        };
        let mut d = k.change()?;
        if k.is_dropped() {
            // it goes with its time series
            exec::check_live(c)?;
            continue;
        }
        let old = d.find_id(&db.log, id);
        return quietly(|| match (old, &new) {
            (Some(rid), Some(new)) => d.replace(&db.log, &k, rid, new),
            (Some(rid), None) => d.remove(&db.log, &k, rid),
            (None, Some(new)) => d.insert(&db.log, &k, new).map(|_| ()),
            (None, None) => Ok(()),
        });
    }
}
/// The readings of a bucket that is to be inserted, if it is there already, perhaps as a newer one.
pub fn readings(cx: &mut Cx, c: &Coll, s: &Series, bucket: &[u8]) -> Res<Option<Vec<Vec<u8>>>> {
    let Some(id) = get(bucket, b"_id") else { return Ok(None) };
    find(cx, c, &id)?.map(|k| k.stored().map_or(Ok(vec![]), |b| s.readings(b))).transpose()
}
/// A bucket has been inserted, and its readings are there.
pub fn came(cx: &mut Cx, c: &Coll, bucket: &[u8]) -> Res<()> {
    let Some(id) = get(bucket, b"_id") else { return Ok(()) };
    let _turn = c.changing.lock().unwrap();
    // (whoever restores an older copy beside newer readings changes none of these)
    if find(cx, c, &id)?.is_some() { Ok(()) } else { keep(cx, c, &id, Some(bucket), None) }
}
/// What becomes of a bucket.
pub enum To {
    New(Vec<u8>),
    Gone,
    Same,
}
/// Changes a bucket, with its readings. `make` is given what it is now, if it is known. `passing`: it may be one that nobody can read. Who goes through a log
/// again from an earlier point has a newer bucket than the first changes expect, and it is right again once the last of them has come.
pub fn change(cx: &mut Cx, c: &Arc<Coll>, id: &El, passing: bool, make: impl FnOnce(&mut Cx, Option<&[u8]>) -> Res<To>) -> Res<()> {
    let Some(series) = c.options().series.clone() else { return Ok(()) };
    cx.run.heavy()?;
    let _turn = c.changing.lock().unwrap();
    let old = find(cx, c, id)?;
    let new = match make(cx, old.as_ref().map(Kept::now))? {
        To::Same => return Ok(()),
        To::Gone => None,
        To::New(b) => Some(b),
    };
    let new = new.as_deref();
    let stored = old.as_ref().and_then(Kept::stored);
    let after = match new.map(|n| series.readings(n)) {
        None => vec![],
        Some(Ok(r)) => r,
        Some(Err(e)) if !passing => return Err(e),
        Some(Err(_)) => return keep(cx, c, id, new, Some(stored)),
    };
    let before = match stored {
        Some(b) => series.readings(b)?,
        None => vec![],
    };
    // First the readings: if the server ends in between, the same change does the rest when it comes again.
    move_to(cx, c, &before, &after)?;
    keep(cx, c, id, new, None)
}
/// Inserts the readings that are new and removes those that are gone.
fn move_to(cx: &mut Cx, c: &Arc<Coll>, before: &[Vec<u8>], after: &[Vec<u8>]) -> Res<()> {
    // how often each is there: several may be the same
    let mut n: HashMap<&[u8], (usize, usize)> = HashMap::new();
    before.iter().for_each(|r| n.entry(r).or_default().0 += 1);
    after.iter().for_each(|r| n.entry(r).or_default().1 += 1);
    let mut seen = std::collections::HashSet::new();
    let (mut more, mut less) = (vec![], vec![]);
    for r in after.iter().chain(before).map(|r| &r[..]) {
        let (was, is) = n[r];
        if was == is || !seen.insert(r) {
            continue;
        }
        let have = copies(cx, c, r)?.len();
        if is > was {
            more.extend(std::iter::repeat_n(r, is.saturating_sub(have)));
        } else {
            less.push((r, (was - is).min(have.saturating_sub(is))));
        }
    }
    cx.run.heavy()?;
    let held = cx.held.take();
    let r = insert_all(cx, &c.ns, &mut more.iter().map(|d| (0, *d)).peekable(), true, &mut |_, r| r).and_then(|_| less.iter().try_for_each(|(r, n)| remove(cx, c, r, *n)));
    cx.held = held;
    r
}
/// Where readings of these very bytes are.
fn copies(cx: &mut Cx, c: &Coll, reading: &[u8]) -> Res<Vec<u32>> {
    let stored = fit(c, reading, None, true)?;
    let Some(id) = get(&stored, b"_id") else { return Ok(vec![]) };
    let log = &cx.srv.db.log;
    for _ in 0..exec::TRIES {
        let d = c.look()?;
        if !d.lacks_id(log, &id, &mut cx.run.limits.cold) {
            return Ok(d.copies(log, &stored));
        }
        drop(d);
        cx.run.tick(0)?;
    }
    Ok(c.look()?.copies(log, &stored))
}
fn remove(cx: &mut Cx, c: &Arc<Coll>, reading: &[u8], n: usize) -> Res<()> {
    let stored = fit(c, reading, None, true)?;
    let db = &cx.srv.db;
    let mut left = n;
    while left > 0 {
        cx.run.tick(0)?;
        let mut d = c.change()?;
        exec::check_live(c)?;
        let Some(&rid) = d.copies(&db.log, &stored).first() else { return Ok(()) };
        match d.remove(&db.log, c, rid) {
            Err(e) if e.code == WAIT => {
                drop(d);
                db.wait()?;
            }
            r => {
                r?;
                cx.run.writes.changes += 1;
                left -= 1;
            }
        }
    }
    Ok(())
}
/// Is this a bucket, and no reading? That would have a time at its top.
pub fn is_bucket(s: &Series, d: &[u8]) -> bool {
    let part = |k: &[u8]| get(d, k).is_some_and(|e| e.t == DOC);
    get(d, b"_id").is_some_and(|i| i.t == OID) && part(b"control") && part(b"data") && get(d, s.time.as_bytes()).is_none()
}
/// Nothing is known of a bucket that is to be changed or deleted. Is that as it should be? Its readings may be there, from a version of the
/// server that didn't keep buckets, and then nobody can tell which of them are meant.
pub fn unknown(cx: &Cx, c: &Coll) -> Res<bool> {
    Ok(cx.srv.db.coll(&home(c))?.is_some() || c.look()?.ids.count == 0)
}
/// Are all readings of this bucket so old that they have expired, and the bucket with them?
pub fn is_over(c: &Coll, id: &El) -> bool {
    last_of(c).is_some_and(|last| id.t == OID && id.v[..4] < last.to_be_bytes()[..])
}
/// Buckets of earlier seconds than this, which begin their _ids, have expired.
pub fn last_of(c: &Coll) -> Option<u32> {
    let o = c.options();
    let now = crate::base::clock::now_ms() / 1000;
    // (of a time that an _id can't tell, its first bit is set)
    Some((now - o.expire? - o.series.as_ref()?.span()).clamp(0, i32::MAX as i64) as u32)
}
