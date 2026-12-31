//! What a query knows of columns that are still being made.
use crate::base::err::*;
use crate::storage::store::Data;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};
use super::{News, STEP};
use super::caller::Caller;
use super::column::Body;

/// Is it worth it for a query to begin again with columns, after it has read `done` of `all` documents?
pub fn early(done: u64, all: u64) -> bool {
    done <= all / 2
}
/// A query reads for so long before it tells from that how long it would take: the first documents are no measure.
const SOME: Duration = Duration::from_millis(8);
/// What a query waits for that has begun to read the documents, because the columns for it are still being made. Once they are there
/// it may be faster to begin again with them.
pub struct Wish {
    news: Arc<News>,
    seen: u64,
    names: Vec<String>,
    values: usize,
    /// How long this thread had worked when it began, and whether it has thought about waiting.
    began: Duration,
    since: Instant,
    thought: bool,
    /// How many documents the command had read by then.
    pub from: u64,
    /// The columns were already being made for an earlier query, so more of the kind are likely to come.
    again: bool,
    /// Columns are sure to do for the query, so that it may wait for them.
    pub sure: bool,
}
impl Wish {
    pub(super) fn new(d: &Data, names: &[&str], values: usize, last: Option<Wish>, by: &impl Caller) -> Wish {
        let news = d.cols.news.clone();
        if let Some(w) = last.filter(|w| Arc::ptr_eq(&w.news, &news) && w.names == names && w.values == values && w.seen == news.turns.load(Acquire)) {
            return w;
        }
        Wish { from: by.docs(), again: !by.asking().gave, seen: news.turns.load(Acquire), news, names: names.iter().map(|n| n.to_string()).collect(), values, began: crate::base::sys::worked(), since: Instant::now(), thought: false, sure: true }
    }
    /// Is there something new since the last look?
    #[inline]
    pub fn rings(&self) -> bool {
        self.news.turns.load(Relaxed) != self.seen || !self.thought && self.news.left.load(Relaxed) != 0 && self.since.elapsed() >= SOME
    }
    /// Where the query and the thread that makes the columns are in each other's way, the query waits if it would take half as long again
    /// by itself. If it is not the first to want them, it may also lose a quarter, once, for those that follow. It has read `done` documents of `all`. No lock may be held.
    pub fn wait(&mut self, done: u64, all: u64, by: &mut impl Caller) -> Res<()> {
        let left = self.news.left.load(Relaxed);
        if self.thought || left == 0 || self.since.elapsed() < SOME || self.news.turns.load(Acquire) != self.seen {
            return Ok(());
        }
        self.thought = true;
        let mine = (crate::base::sys::worked() - self.began).as_nanos() as u64 / done.max(1) * all.saturating_sub(done);
        let most = if self.again { mine / 4 * 5 } else { mine / 3 * 2 };
        if !self.sure || most < left {
            return Ok(());
        }
        self.news.wanted.fetch_add(1, Relaxed);
        let end = Instant::now() + Duration::from_nanos(left * 2);
        let mut r = Ok(());
        while r.is_ok() && self.news.turns.load(Acquire) == self.seen && Instant::now() < end {
            std::thread::sleep(Duration::from_micros(500));
            r = by.tick(0);
        }
        self.news.wanted.fetch_sub(1, Relaxed);
        r
    }
    /// Are they there now, up to a few rows that whoever uses them adds?
    pub fn came(&mut self, d: &Data) -> bool {
        let turns = self.news.turns.load(Acquire);
        if std::mem::replace(&mut self.seen, turns) == turns {
            return false;
        }
        let Some(s) = d.cols.read() else { return false };
        let names: Vec<&str> = self.names.iter().map(|n| &n[..]).collect();
        let has = |(i, p): (usize, &&str)| s.col(p).is_some_and(|c| i >= self.values || !matches!(s.cols[c].body, Body::Hash(_)));
        s.rows > 0 && !s.lost(d) && s.behind(d, &names) <= STEP && names.iter().enumerate().all(has)
    }
}
