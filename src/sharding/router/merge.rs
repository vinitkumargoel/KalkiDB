//! The cursors of several shards as one.
use crate::base::err::*;
use crate::base::work;
use crate::commands::follow::Step;
use crate::commands::guard;
use crate::engine::exec::sort_key;
use crate::language::expr::SortSpec;
use crate::language::geo::Near;
use crate::language::meta;
use crate::sharding::mesh::{self, Mesh, Set};
use crate::types::bson::*;
use crate::types::collation;
use super::send::start_all;
use super::session::{options, put_common};
use super::LONG;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) fn put_asks(o: &mut Vec<u8>, asks: u8) {
    if asks & !HERE != 0 {
        o.i32("_asks", (asks & !HERE) as i32);
    }
}
/// How the documents of several shards are put in one order.
#[derive(Default)]
pub(super) struct By {
    pub(super) sort: SortSpec,
    /// By how far they are from a place, instead.
    pub(super) near: Option<Near>,
    /// What the shards have to tell of each document for `$meta`, and here the values it is sorted by.
    pub(super) asks: u8,
}
/// Only a router knows the final order.
pub(super) const HERE: u8 = meta::SORT;
impl From<SortSpec> for By {
    fn from(sort: SortSpec) -> By {
        By { sort, near: None, asks: 0 }
    }
}
impl By {
    fn is_empty(&self) -> bool {
        self.sort.is_empty() && self.near.is_none()
    }
    fn tagged(&self) -> bool {
        self.asks & !HERE != 0
    }
    /// Runs `f` on a document as the client is to see it, while what is known of it is at hand.
    fn see<T>(&self, d: &[u8], f: impl FnOnce(&[u8]) -> Res<T>) -> Res<T> {
        if self.asks == 0 {
            return f(d);
        }
        let (d, mut m) = if self.tagged() { meta::untag(d) } else { (d.to_vec(), vec![]) };
        if self.asks & meta::SORT != 0 && !self.sort.is_empty() {
            let known = m.clone();
            if m.is_empty() {
                m.extend_from_slice(EMPTY);
            }
            m.pop();
            meta::with(known, || meta::sort_values(&d, &self.sort, &mut m))?;
            m.end(0);
        }
        meta::with(m, || f(&d))
    }
    fn key(&self, d: &[u8], k: &mut Vec<u8>) -> Res<()> {
        match &self.near {
            Some(n) => encode(&V::f64(n.closest(d).map_or(f64::INFINITY, |x| x.0)).el(), k),
            None => sort_key(d, &self.sort, k)?,
        }
        Ok(())
    }
}
struct Arm {
    set: Arc<Set>,
    host: String,
    id: i64,
    buf: Vec<u8>,
    /// How many documents came in the last batch.
    n: usize,
    pos: usize,
    key: Vec<u8>,
}
pub struct Merge {
    arms: Vec<Arm>,
    db: String,
    coll: String,
    sort: By,
    skip: i64,
    /// Documents still to give; -1: no limit.
    left: i64,
    /// The first arm to look at next, where the order does not matter.
    turn: usize,
    /// It goes on when all has been given.
    tail: bool,
    /// The collation that the shards say they go by.
    pub(super) rule: collation::Rule,
}
/// Cursors at shards that nobody will ask any more.
static DEAD: Mutex<Vec<(Arc<Set>, String, String, String, i64)>> = Mutex::new(vec![]);
impl Drop for Merge {
    fn drop(&mut self) {
        let mut d = DEAD.lock().unwrap_or_else(|e| e.into_inner());
        d.extend(self.arms.iter().filter(|a| a.id != 0).map(|a| (a.set.clone(), a.host.clone(), self.db.clone(), self.coll.clone(), a.id)));
    }
}
pub fn let_go(set: &Arc<Set>, host: &str, db: &str, coll: &str, id: i64) {
    DEAD.lock().unwrap_or_else(|e| e.into_inner()).push((set.clone(), host.into(), db.into(), coll.into(), id));
}
/// What a router does by itself, for as long as it runs: it ends cursors that were given up.
pub fn chores() {
    let mut n = 0u64;
    while !crate::base::stop::stopped() {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(m) = mesh::srv().and_then(|s| s.mesh.as_ref()) {
            m.txns.expire();
            n += 1;
            if n % 10 == 0 {
                mesh::srv().iter().for_each(|s| guard::tend(s));
            }
        }
        for (set, host, db, coll, id) in std::mem::take(&mut *DEAD.lock().unwrap()) {
            work::begin(false, None, vec![]);
            let d = doc(|o| {
                o.str("killCursors", &coll);
                o.raw(ARRAY, b"cursors", &V::array([V::i64(id)]).b);
                o.str("$db", &db);
            });
            let _ = set.send(&host, &d, &[]).and_then(|s| s.answer(Duration::from_secs(5)));
        }
    }
}
impl Arm {
    fn head(&self) -> Option<&[u8]> {
        self.buf.get(self.pos..).filter(|b| !b.is_empty()).map(|b| &b[..rd32(b) as usize])
    }
    fn load(&mut self, d: &[u8], sort: &By) -> Res<()> {
        let c = opt_doc(d, "cursor");
        if opt_bool(d, "_varies", false) {
            work::vary();
        }
        self.id = opt_int(c, "id", 0);
        self.buf.clear();
        (self.n, self.pos) = (0, 0);
        for x in mesh::batch(d) {
            self.buf.extend_from_slice(x);
            self.n += 1;
        }
        // not the room that larger batches before it took
        self.buf.shrink_to(2 * self.buf.len());
        self.rekey(sort)
    }
    fn rekey(&mut self, sort: &By) -> Res<()> {
        if !sort.is_empty() {
            let mut k = std::mem::take(&mut self.key);
            k.clear();
            if let Some(d) = self.head() {
                sort.see(d, |d| sort.key(d, &mut k))?;
            }
            self.key = k;
        }
        Ok(())
    }
}
impl Merge {
    /// Gives documents to `f` until it says stop. False: all have been given.
    pub fn each(&mut self, n: usize, wait: Option<i64>, f: &mut dyn FnMut(&[u8]) -> Res<bool>) -> Res<bool> {
        let mut asked = false;
        loop {
            if self.left == 0 {
                self.arms.iter_mut().for_each(|a| (a.buf.clear(), a.pos = 0).0);
                return Ok(false);
            }
            let sorted = !self.sort.is_empty();
            let empty = |a: &Arm| a.head().is_none() && a.id != 0;
            if if sorted { self.arms.iter().any(empty) } else { self.arms.iter().all(|a| a.head().is_none()) && self.arms.iter().any(empty) } {
                if self.tail && asked {
                    return Ok(true);
                }
                asked = true;
                self.fetch(n, wait)?;
                continue;
            }
            let i = if sorted {
                self.arms.iter().enumerate().filter(|a| a.1.head().is_some()).min_by(|a, b| a.1.key.cmp(&b.1.key)).map(|x| x.0)
            } else {
                let k = self.arms.len();
                (0..k).map(|i| (i + self.turn) % k).find(|&i| self.arms[i].head().is_some())
            };
            let Some(i) = i else { return Ok(false) };
            self.turn = i;
            let a = &mut self.arms[i];
            let mut go = true;
            let size = a.head().unwrap().len();
            if self.skip > 0 {
                self.skip -= 1;
            } else {
                go = self.sort.see(a.head().unwrap(), |d| f(d))?;
                if self.left > 0 {
                    self.left -= 1;
                }
            }
            a.pos += size;
            a.rekey(&self.sort)?;
            if !go {
                return Ok(self.left != 0 && self.arms.iter().any(|a| a.id != 0 || a.head().is_some()));
            }
        }
    }
    /// Asks those that have nothing left here for their next batches, all at once.
    fn fetch(&mut self, n: usize, wait: Option<i64>) -> Res<()> {
        // what is skipped comes in larger batches, as far as they stay small
        const ROOM: usize = 256 << 10;
        let share = self.skip as usize / self.arms.iter().filter(|a| a.id != 0).count().max(1);
        let body = |a: &Arm| {
            let n = n.max(n.saturating_add(share).min(ROOM * a.n / a.buf.len().max(1)));
            doc(|o| {
                o.i64("getMore", a.id);
                o.str("collection", &self.coll);
                if n < 100_000 {
                    o.i64("batchSize", n as i64);
                }
                if let Some(w) = wait.filter(|_| self.tail) {
                    o.i64("maxTimeMS", w);
                }
                for e in elements(&options()) {
                    if matches!(e.key, b"lsid" | b"txnNumber" | b"autocommit" | b"comment") {
                        o.el(&e);
                    }
                }
                put_common(o, &self.db);
            })
        };
        let sent: Vec<(usize, Res<mesh::Sent>)> = self.arms.iter().enumerate().filter(|(_, a)| a.id != 0 && a.head().is_none()).map(|(i, a)| (i, a.set.send(&a.host, &body(a), &[]))).collect();
        for (i, s) in sent {
            let d = match s.and_then(|s| s.answer(LONG)).and_then(mesh::good) {
                Ok(d) => d,
                Err(e) => {
                    self.arms[i].id = 0;
                    return Err(e);
                }
            };
            self.arms[i].load(&d, &self.sort)?;
        }
        Ok(())
    }
    /// Are its documents followed by what is known of them?
    pub fn tagged(&self) -> bool {
        self.sort.asks != 0
    }
    /// For a pipeline that goes on here.
    pub fn fill(&mut self, out: &mut Vec<u8>) -> Res<Step> {
        let mut n = 0;
        let tagged = self.tagged();
        let more = self.each(100_000, None, &mut |d| {
            out.extend_from_slice(d);
            if tagged {
                meta::keep_apart(out);
            }
            n += 1;
            Ok(n < 256 && out.len() < 1 << 20)
        })?;
        Ok(if !more {
            Step::End
        } else if n == 0 {
            Step::Dry
        } else {
            Step::More
        })
    }
    pub fn tails(&self) -> bool {
        self.tail
    }
}

/// Opens a cursor at each of these shards.
pub(super) fn open(m: &Mesh, to: &[(&str, Vec<u8>)], sort: impl Into<By>, skip: i64, limit: i64, tail: bool) -> Res<Merge> {
    let mut g = Merge { arms: vec![], db: String::new(), coll: String::new(), sort: sort.into(), skip, left: if limit > 0 { limit } else { -1 }, turn: 0, tail, rule: None };
    let sent: Vec<(Arc<Set>, Res<mesh::Sent>)> = to.iter().map(|(s, _)| m.set(s)).collect::<Res<Vec<_>>>()?.into_iter().zip(start_all(m, to, true)).collect();
    let mut bad = None;
    for (set, s) in sent {
        let host = s.as_ref().map_or(String::new(), |s| s.host.clone());
        match s.and_then(|s| s.answer(LONG)).and_then(mesh::good) {
            Ok(d) => {
                let c = opt_doc(&d, "cursor");
                if let Some((db, coll)) = opt_str(c, "ns").and_then(|n| n.split_once('.')) {
                    (g.db, g.coll) = (db.into(), coll.into());
                }
                let mut a = Arm { set, host, id: 0, buf: vec![], n: 0, pos: 0, key: vec![] };
                a.load(&d, &g.sort)?;
                g.arms.push(a);
                g.rule = collation::in_options(opt_doc(&d, "_rule"))?;
            }
            Err(e) => _ = bad.get_or_insert(e),
        }
    }
    // the others' cursors end with `g`
    bad.map_or(Ok(g), Err)
}
