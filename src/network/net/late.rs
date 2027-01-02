//! Commands that wait for news, replies that wait for other members, and documents that come from the disk.
use crate::base::err::{Err, WRITE_CONCERN_TIMEOUT};
use crate::base::waits::{self, Why};
use crate::base::work;
use crate::commands::cmd::{Outcome, handle};
use crate::commands::owed::{self, Owed};
use crate::network::news::News;
use crate::storage::log;
use super::conn::{Sleep, queue_held};
use super::pool::{Back, Task, Packs};
use super::replies::written_up_to;
use super::{Loop, Reading, TICK};
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Longer than this, or more often, it waits on a pool thread.
const PATIENCE: Duration = Duration::from_millis(4);
const READS: u32 = 3;
/// How long streams that have more to read may keep the thread in one round.
const ROUND: Duration = Duration::from_millis(25);
impl Loop {
    /// Lets a command wait for news. `seen`: the count of news before it looked, if it was to be told of any since.
    pub(super) fn sleep(&mut self, fd: usize, mut s: Box<Sleep>, seen: Option<u64>) {
        if seen != Some(if s.calm() { self.turn } else { self.news }) {
            s.look = Instant::now(); // there may have been some since. (ringing would send others to look too, and theirs this one again)
        }
        self.rest(fd, s.look, s.calm());
        if !s.calm() {
            self.me.asleep.store(true, SeqCst);
        }
        self.conns[fd].as_mut().unwrap().sleeps = Some(s);
    }
    fn rest(&mut self, fd: usize, look: Instant, calm: bool) {
        let (list, first) = if calm { (&mut self.calm, &mut self.first) } else { (&mut self.asleep, &mut self.next) };
        *first = if list.is_empty() { look } else { look.min(*first) };
        list.push(fd);
    }
    /// Keeps the reply just added to a connection's output until other members have its write. `by`: how far that moved it.
    pub(super) fn owe(&mut self, fd: usize, mut w: Box<Owed>, by: isize) {
        w.shift(by);
        let c = self.conns[fd].as_mut().unwrap();
        debug_assert!(w.is_last(&c.out), "a reply that waits is not where it is said to be");
        c.owes = Some(w);
        self.owed.push(fd);
        self.me.asleep.store(true, SeqCst);
        self.srv.bell.asleep.fetch_add(1, SeqCst);
        self.me.rung.store(true, SeqCst); // it may be there by now
    }
    /// Lets go the replies whose writes have got as far as asked, or no longer can.
    pub(super) fn settle(&mut self, all: bool) {
        let now = Instant::now();
        for fd in std::mem::take(&mut self.owed) {
            let Some(c) = &mut self.conns[fd] else { continue };
            let Some(w) = c.owes.take() else { continue };
            let late = w.until.is_some_and(|t| t <= now);
            let r = if all || late { self.srv.repl.as_ref().unwrap().settled(&self.srv, &w) } else { None };
            match r {
                None if self.srv.db.log.gone() => w.fail(&self.srv.db.log.lost(), &mut c.out),
                None if !late => {
                    c.owes = Some(w);
                    self.owed.push(fd);
                    continue;
                }
                None => w.fail(&Err { code: WRITE_CONCERN_TIMEOUT, msg: "waiting for replication timed out".into(), extra: vec![] }, &mut c.out),
                Some(Err(e)) => w.fail(&e, &mut c.out),
                Some(Ok(())) => {}
            }
            owed::waited(Why::Members, w.since, w.tail.as_ref(), true);
            self.srv.bell.asleep.fetch_sub(1, SeqCst);
            if c.wait == 0 {
                self.drain(fd);
            }
        }
    }
    /// Goes on with the commands whose documents have come from the disk.
    pub(super) fn arrived(&mut self) {
        for mut w in std::mem::take(&mut self.reads) {
            let took = w.since.elapsed();
            let late = took > PATIENCE;
            if !late && !log::in_memory(w.at.0, w.at.1) {
                self.reads.push(w);
                continue;
            }
            log::paced(took);
            w.job.moving.waited(Why::Read);
            if late {
                self.pool.give(&self.srv, w.job);
                continue;
            }
            let mut out = vec![];
            std::mem::replace(&mut w.job.moving, waits::leave()).arrive();
            work::allow(false);
            work::since(Some(w.job.since));
            _ = work::has_written();
            log::missed();
            let r = handle(&self.srv, &mut w.job.sess, &self.stats, &w.job.msg, false, w.job.until, &mut out);
            work::since(None);
            work::paid(matches!(r, Outcome::Offload));
            let Task { fd, sess, msg, .. } = match r {
                Outcome::Offload => {
                    w.job.moving = waits::leave();
                    w.job.at = work::held_up_at();
                    match log::missed().filter(|_| w.times < READS) {
                        Some(at) => self.reads.push(Reading { at, since: Instant::now(), times: w.times + 1, ..w }),
                        None => self.pool.give(&self.srv, w.job),
                    }
                    continue;
                }
                _ => w.job,
            };
            match r {
                Outcome::Packs(lsn, kind) => self.pool.give(&self.srv, Task::packs(&self.srv, &self.me, fd, sess, out, Packs { kind, lsn, wrote: work::has_written(), tail: owed::tail() })),
                r => self.land(Back::of(&self.srv, fd, sess, msg, r, out)),
            }
        }
    }
    /// Runs commands that wait for news once more: those that it may concern if there is any, or else those whose time is up.
    pub(super) fn look_again(&mut self, all: bool, calm: bool) {
        let now = Instant::now();
        let mut list = std::mem::take(if calm { &mut self.calm } else { &mut self.asleep });
        let srv = self.srv.clone();
        let mut heard = None;
        list.retain(|&fd| {
            let Some(s) = self.conns[fd].as_ref().and_then(|c| c.sleeps.as_ref()) else { return false };
            let go = s.look <= now
                || all
                    && match &s.news {
                        News::Of(w) => heard.get_or_insert_with(|| srv.news.open(&srv.db)).concerns(w),
                        News::At(_) => false,
                        _ => true,
                    };
            let (look, calm) = (s.look, s.calm());
            if !go {
                self.rest(fd, look, calm);
            }
            go
        });
        drop(heard);
        // streams that have much to read come last, and not all in one round: the other clients of this thread are waiting
        list.sort_by_key(|&fd| self.conns[fd].as_ref().is_some_and(|c| c.sleeps.as_ref().is_some_and(|s| matches!(s.news, News::At(_)))));
        let (mut began, mut put_off) = (None::<Instant>, vec![]);
        for fd in list {
            let Some(c) = &mut self.conns[fd] else { continue };
            if c.sleeps.as_ref().is_some_and(|s| matches!(s.news, News::At(_))) && began.get_or_insert_with(Instant::now).elapsed() > ROUND {
                put_off.push(fd);
                continue;
            }
            let Some(mut s) = c.sleeps.take() else { continue }; // it counts as waiting until the command sleeps again
            let (m, until, held) = (std::mem::take(&mut s.msg), s.until, s.held);
            waits::resume(&held);
            let mut sess = c.sess.take().unwrap();
            let mut out = vec![];
            work::allow(false);
            _ = work::has_written();
            let r = handle(&self.srv, &mut sess, &self.stats, &m, false, Some(until), &mut out);
            let wrote = work::has_written();
            work::paid(matches!(r, Outcome::Offload));
            if !matches!(r, Outcome::Later(..) | Outcome::Offload) {
                waits::released(&held);
            }
            match r {
                Outcome::Later(until, news) => {
                    c.sess = Some(sess);
                    let mut s = Sleep::new(&srv, m, until, news);
                    s.held = held.or(s.held);
                    let (look, calm) = (s.look, s.calm());
                    c.sleeps = Some(s);
                    self.rest(fd, look, calm);
                    continue;
                }
                Outcome::Offload => {
                    s.seen = if s.calm() { self.turn } else { self.news };
                    c.sleeps = Some(s);
                    self.away += 1;
                    self.pool.give(&self.srv, Task::new(&self.srv, &self.me, fd, sess, m, Some(until)));
                    continue;
                }
                Outcome::Packs(lsn, kind) => self.pool.give(&self.srv, Task::packs(&self.srv, &self.me, fd, sess, out, Packs { kind, lsn, wrote, tail: owed::tail() })),
                Outcome::Close => {
                    c.sess = Some(sess);
                    self.close(fd);
                    continue;
                }
                Outcome::Owes(lsn, w) => {
                    c.sess = Some(sess);
                    self.told(fd, out, wrote, lsn, Some(w));
                }
                Outcome::Done(lsn) => {
                    c.has(sess);
                    self.told(fd, out, wrote, lsn, None);
                }
            }
            if let Some(c) = &self.conns[fd]
                && c.wait == 0
                && c.sess.is_some()
            {
                self.drain(fd);
            }
        }
        if !put_off.is_empty() {
            // it is their turn first the next time
            put_off.append(&mut self.asleep);
            (self.asleep, self.next) = (put_off, now);
        }
    }
    /// Adds the reply of a command that has got through, and says what it waits for next.
    fn told(&mut self, fd: usize, out: Vec<u8>, wrote: bool, lsn: u64, owes: Option<Box<Owed>>) {
        let c = self.conns[fd].as_mut().unwrap();
        queue_held(&mut self.sends, &self.out, c, fd);
        let by = c.out.len() as isize;
        c.reply(out);
        c.wrote |= wrote;
        let lsn = written_up_to(&self.srv.db.log, wrote, lsn);
        if lsn > self.srv.db.log.synced() {
            c.wait = lsn;
            c.park(owed::tail());
            self.parked.push(fd);
            self.srv.db.log.ask_sync(lsn);
        }
        if let Some(w) = owes {
            self.owe(fd, w, by);
        }
    }
    /// Milliseconds until the first waiting command's time is up, or a spare loop has to look at the others.
    pub(super) fn patience(&self) -> i32 {
        let most = self.first_due();
        let watches = self.guard.is_some() && (self.watched.load(SeqCst) || self.me.conns.load(Relaxed) > 0);
        if watches && !(0..=TICK.as_millis() as i32).contains(&most) { TICK.as_millis() as i32 } else { most }
    }
    fn first_due(&self) -> i32 {
        let calm = (!self.calm.is_empty()).then_some(self.first);
        if self.asleep.is_empty() && self.owed.is_empty() {
            return calm.map_or(-1, |t| t.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32 + 1);
        }
        if self.me.rung.load(SeqCst) {
            return 0;
        }
        let first = (!self.asleep.is_empty()).then_some(self.next).into_iter().chain(calm).min();
        let owed = self.owed.iter().filter_map(|&fd| self.conns[fd].as_ref()?.owes.as_ref()?.until).min();
        first.into_iter().chain(owed).min().map_or(60_000, |t| t.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32 + 1)
    }
}
