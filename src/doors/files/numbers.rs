//! How many files the buckets have and how much they are.
//!
//! Nothing is counted along with the writes: the database counts cards from its columns (storage/cols), 20 ms for a million of them, on
//! every member of a set, and what it says is always what is there. Only the first count after a start has to read the cards.
use super::{Card, Files, OBJECTS, PARTS, UPLOADS, room};
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::doors::web_server::lock;
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

/// Older versions of files. (There are none, and no such collection, before a bucket is told to keep them.)
pub(super) const VERSIONS: &str = "versions";
/// What is in a bucket.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Numbers {
    /// The files that are there now.
    pub files: u64,
    pub bytes: u64,
    /// Their older versions.
    pub old_files: u64,
    pub old_bytes: u64,
    /// The parts of uploads that have not ended.
    pub part_bytes: u64,
}
impl Numbers {
    /// All that takes room on the disk.
    pub(super) fn all_bytes(&self) -> u64 {
        self.bytes + self.old_bytes + self.part_bytes
    }
}
/// All buckets at one moment.
#[derive(Default)]
pub struct Counted {
    pub buckets: HashMap<String, Numbers>,
    /// Uploads in parts that have not ended, and what has come of them.
    pub uploads: u64,
    pub upload_bytes: u64,
}

// ---- counting ----

/// `match` and `group` of an aggregation: for each group its name, how many documents it has, and the sum of a field.
fn sums(srv: &Server, sess: &mut Session, coll: &str, filter: &[u8], by: &str, size: &str) -> Res<Vec<(V<'static>, u64, u64)>> {
    let group = doc(|o| {
        o.str("_id", by);
        o.doc("files", &doc(|o| o.i32("$sum", 1)));
        o.doc("bytes", &doc(|o| o.str("$sum", size)));
    });
    let mut stages = vec![doc(|o| o.doc("$group", &group))];
    if !is_empty(filter) {
        stages.insert(0, doc(|o| o.doc("$match", filter)));
    }
    let r = super::ask(srv, sess, |o| {
        o.str("aggregate", coll);
        o.raw(ARRAY, b"pipeline", &V::array(stages.into_iter().map(|s| V::own(DOC, s))).b);
        o.doc("cursor", &doc(|o| o.i32("batchSize", i32::MAX)));
    })?;
    let one = |d: El| {
        let id = get(d.v, b"_id")?;
        Some((V::own(id.t, id.v.to_vec()), opt_int(d.v, "files", 0).max(0) as u64, opt_int(d.v, "bytes", 0).max(0) as u64))
    };
    Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(one).collect())
}
fn of_bucket(name: Option<&str>) -> Vec<u8> {
    name.map_or(EMPTY.to_vec(), |b| doc(|o| o.str("b", b)))
}
/// Counts all buckets, or one.
pub(super) fn count(srv: &Server, sess: &mut Session, only: Option<&str>) -> Res<Counted> {
    let mut c = Counted::default();
    // (the parts first: an upload that ends meanwhile is counted twice then, and not forgotten)
    let r = super::ask(srv, sess, |o| {
        o.str("find", UPLOADS);
        o.doc("filter", &of_bucket(only));
        o.doc("projection", &doc(|o| o.i32("b", 1)));
        o.i32("batchSize", i32::MAX);
        o.bool("singleBatch", true);
    })?;
    let one = |d: El| Some((get(d.v, b"_id")?.v.to_vec(), opt_str(d.v, "b")?.to_string()));
    let uploads: HashMap<Vec<u8>, String> = get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(one).collect();
    c.uploads = uploads.len() as u64;
    if !uploads.is_empty() {
        let ids = V::array(uploads.keys().map(|u| V::new(OID, u))).b.into_owned();
        let theirs = if only.is_some() { doc(|o| o.doc("u", &doc(|o| o.raw(ARRAY, b"$in", &ids)))) } else { EMPTY.to_vec() };
        for (u, _, bytes) in sums(srv, sess, PARTS, &theirs, "$u", "$z")? {
            c.upload_bytes += bytes;
            if let Some(b) = uploads.get(&u.b[..]) {
                c.buckets.entry(b.clone()).or_default().part_bytes += bytes;
            }
        }
    }
    let name = |v: &V| v.el().as_str().unwrap_or("").to_string();
    for (b, files, bytes) in sums(srv, sess, OBJECTS, &of_bucket(only), "$b", "$n")? {
        let n = c.buckets.entry(name(&b)).or_default();
        (n.files, n.bytes) = (files, bytes);
    }
    // (a mark that a file was deleted is no file)
    let mut old = of_bucket(only);
    old.pop();
    old.doc("gone", &doc(|o| o.bool("$ne", true)));
    old.push(0);
    let n = old.len() as u32;
    old[..4].copy_from_slice(&n.to_le_bytes());
    for (b, files, bytes) in sums(srv, sess, VERSIONS, &old, "$b", "$n")? {
        let n = c.buckets.entry(name(&b)).or_default();
        (n.old_files, n.old_bytes) = (files, bytes);
    }
    Ok(c)
}
/// The last count of all buckets: of which server, when it began and how long it took.
struct Last {
    of: usize,
    at: Instant,
    took: Duration,
    all: Arc<Counted>,
}
static LAST: Mutex<Option<Last>> = Mutex::new(None);
/// Held by whoever counts.
static COUNTING: Mutex<()> = Mutex::new(());
/// A count that takes longer is used again for a while.
const LONG: Duration = Duration::from_millis(10);
/// So long does somebody who asks wait for a count that another one has begun.
const PATIENCE: Duration = Duration::from_secs(2);

/// What all buckets have now, or had a moment ago if counting takes long. None: that is not known yet, as the server has just started.
pub fn counted(srv: &Server) -> Res<Option<Arc<Counted>>> {
    let (me, asked) = (srv as *const Server as usize, Instant::now());
    // (where it takes long, counting has a twentieth of the time at most, however often somebody asks)
    let good = |l: &Last| l.at >= asked || l.took > LONG && l.at.elapsed() < l.took * 20;
    let last = |old: bool| lock(&LAST).as_ref().filter(|l| l.of == me && (old || good(l))).map(|l| l.all.clone());
    let _mine = loop {
        if let Some(c) = last(false) {
            return Ok(Some(c));
        }
        match COUNTING.try_lock() {
            Ok(g) => break g,
            Err(TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(TryLockError::WouldBlock) if asked.elapsed() > PATIENCE => return Ok(last(true)),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if let Some(c) = last(false) {
        return Ok(Some(c));
    }
    let at = Instant::now();
    let all = Arc::new(count(srv, &mut super::own(srv), None)?);
    *lock(&LAST) = Some(Last { of: me, at, took: at.elapsed(), all: all.clone() });
    Ok(Some(all))
}

/// See Files::changed.
pub(super) fn changed(files: &mut Files, was: Option<&Card>, _now: Option<&Card>) {
    files.room = None;
    if let Some(c) = was {
        room::freed(&files.srv, &c.bucket);
    }
}
/// Is there room for this file in its bucket? An error: no. If there is, it is taken until the file is written.
pub(super) fn fits(files: &mut Files, card: &Card) -> Res<()> {
    files.room = None;
    files.room = files.take_room(&card.bucket, room::What::File(&card.key), card.size, Some(card))?;
    Ok(())
}
