//! The threads that run what would keep an event loop too long, and the queue of commands that wait for one of them.
use crate::base::cluster_part::Part;
use crate::base::threads::{STACK, Vital};
use crate::base::waits;
use crate::base::work::{self, Bulky, Mem};
use crate::commands::admin::guesses::household;
use crate::commands::cmd::{end_idle, Outcome, Server, Session, handle, pack};
use crate::commands::owed::{self, Owed, Tail};
use crate::commands::status::Stats;
use crate::types::bson::{hash_bytes, rd32};
use super::conn::Sleep;
use super::replies::written_up_to;
use super::{AT_ONE, MAX_EXTRA, MAX_POOL, MAX_WAITERS, Worker};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A finished pool command on its way back to its connection.
pub(super) struct Back {
    pub(super) fd: usize,
    pub(super) sess: Box<Session>,
    pub(super) out: Vec<u8>,
    pub(super) lsn: u64,
    pub(super) close: bool,
    pub(super) wrote: bool,
    /// It waits for news instead.
    pub(super) sleeps: Option<Box<Sleep>>,
    pub(super) owes: Option<Box<Owed>>,
    pub(super) bulky: Option<Bulky>,
    pub(super) tail: Option<Tail>,
}
/// How to compress the reply of a command that is done, and what comes with it.
pub(super) struct Packs {
    pub(super) kind: u8,
    pub(super) lsn: u64,
    pub(super) wrote: bool,
    pub(super) tail: Option<Tail>,
}
pub(super) struct Task {
    pub(super) worker: Arc<Worker>,
    pub(super) fd: usize,
    pub(super) sess: Box<Session>,
    pub(super) msg: Vec<u8>,
    pub(super) until: Option<Instant>,
    /// The command is done, and `msg` is its reply.
    pub(super) packs: Option<Packs>,
    /// Its time limit counts from here, however long it waits for a thread.
    pub(super) since: Instant,
    /// When that is over, if it has one.
    pub(super) ends: Option<Instant>,
    /// Whose it is, see whose().
    who: u64,
    /// The collection that is too busy for a network thread, if it moved for that.
    pub(super) at: u32,
    /// Accounts for `msg`.
    pub(super) _held: Mem,
    pub(super) moving: waits::Moving,
}
impl Task {
    pub(super) fn new(srv: &Server, worker: &Arc<Worker>, fd: usize, sess: Box<Session>, msg: Vec<u8>, until: Option<Instant>) -> Task {
        let mut held = Mem::default();
        held.input(msg.len());
        let since = Instant::now();
        let ends = limit_of(&msg).and_then(|l| since.checked_add(l));
        let who = whose(srv, &sess);
        Task { worker: worker.clone(), fd, who, sess, msg, until, packs: None, since, ends, at: work::held_up_at(), _held: held, moving: waits::leave() }
    }
    pub(super) fn packs(srv: &Server, worker: &Arc<Worker>, fd: usize, sess: Box<Session>, reply: Vec<u8>, p: Packs) -> Task {
        Task { packs: Some(p), at: 0, ends: None, ..Task::new(srv, worker, fd, sess, reply, None) }
    }
    /// Closes the connection instead of running its command.
    fn refuse(self) {
        self.worker.inbox.lock().unwrap().push_back(Back { fd: self.fd, sess: self.sess, out: vec![], lsn: 0, close: true, wrote: false, sleeps: None, owes: None, bulky: None, tail: None });
        self.worker.ring();
    }
}
/// The time limit a command brings along.
fn limit_of(msg: &[u8]) -> Option<Duration> {
    let body = msg.get(21..).filter(|b| rd32(&msg[12..]) == 2013 && msg[20] == 0 && b.len() > 4)?;
    let n = crate::types::bson::get(body, b"maxTimeMS")?.as_i64().filter(|n| *n > 0)?;
    // the limit of a getMore is how long it waits for news
    let more = crate::types::bson::iter(body).next().is_some_and(|e| e.key == b"getMore");
    (!more).then(|| Duration::from_millis(n as u64))
}
/// Commands that wait for a thread. Users take turns, so that one who has sent hundreds does not keep the others waiting.
#[derive(Default)]
struct Line {
    /// Those whose turn it is before all others.
    first: VecDeque<Task>,
    by: HashMap<u64, VecDeque<Task>>,
    /// Whoever has some in `by`, in the order of their turns.
    turns: VecDeque<u64>,
    n: usize,
    /// How many of each user are running. Of nobody in particular (0) there may be any number.
    running: HashMap<u64, usize>,
}
impl Line {
    fn len(&self) -> usize {
        self.n
    }
    fn push_front(&mut self, j: Task) {
        self.n += 1;
        self.first.push_front(j);
    }
    fn push_back(&mut self, j: Task) {
        self.n += 1;
        let q = self.by.entry(j.who).or_default();
        if q.is_empty() {
            self.turns.push_back(j.who);
        }
        q.push_back(j);
    }
    /// Has this user as many threads as one may have? The rest are for others, however long theirs take.
    fn full(&self, who: u64) -> bool {
        who != 0 && self.running.get(&who).is_some_and(|n| *n >= Pool::most() / 4 * 3)
    }
    /// How many of them a thread could take now.
    fn ready(&self) -> usize {
        let most = Pool::most() / 4 * 3;
        if self.n == 0 || self.running.values().all(|n| *n < most) {
            return self.n;
        }
        self.n - self.running.keys().filter(|w| self.full(**w)).filter_map(|w| self.by.get(w)).map(VecDeque::len).sum::<usize>()
    }
    fn starts(&mut self, who: u64) {
        *self.running.entry(who).or_default() += 1;
    }
    /// True: this user had as many threads as one may have, so more of theirs may be ready now.
    fn ends(&mut self, who: u64) -> bool {
        let was = self.full(who);
        if let Some(n) = self.running.get_mut(&who) {
            *n -= 1;
            if *n == 0 {
                self.running.remove(&who);
            }
        }
        was
    }
    /// The next one, which counts as running from now on.
    fn pop(&mut self) -> Option<Task> {
        let j = if let Some(j) = self.first.pop_front() {
            j
        } else {
            let i = (0..self.turns.len()).find(|i| !self.full(self.turns[*i]))?;
            let who = self.turns.remove(i)?;
            let q = self.by.get_mut(&who)?;
            let j = q.pop_front()?;
            if q.is_empty() {
                self.by.remove(&who);
            } else {
                self.turns.push_back(who);
            }
            j
        };
        self.n -= 1;
        self.starts(j.who);
        Some(j)
    }
    /// Takes out one that `which` picks.
    fn pick(&mut self, which: impl Fn(&Task) -> bool) -> Option<Task> {
        let j = if let Some(i) = self.first.iter().position(&which) {
            self.first.remove(i)?
        } else {
            let (who, i) = self.by.iter().find_map(|(w, q)| q.iter().position(&which).map(|i| (*w, i)))?;
            let q = self.by.get_mut(&who)?;
            let j = q.remove(i)?;
            if q.is_empty() {
                self.by.remove(&who);
                self.turns.retain(|w| *w != who);
            }
            j
        };
        self.n -= 1;
        Some(j)
    }
    fn iter(&self) -> impl Iterator<Item = &Task> {
        self.first.iter().chain(self.by.values().flatten())
    }
    /// Takes out all of them.
    fn clear(&mut self) -> VecDeque<Task> {
        (self.n, self.turns) = (0, VecDeque::new());
        std::mem::take(&mut self.first).into_iter().chain(std::mem::take(&mut self.by).into_values().flatten()).collect()
    }
}
/// Whose command it is: the user's, or without users the address's. 0: of a member of the cluster, who speaks for any number of users.
fn whose(srv: &Server, sess: &Session) -> u64 {
    if srv.auth && sess.ids.iter().any(crate::commands::auth::is_member) {
        return 0;
    }
    let h = match sess.users.first() {
        Some(u) => hash_bytes(hash_bytes(1, u.0.as_bytes()), u.1.as_bytes()),
        None if sess.client.is_loopback() => 1,
        None => match household(sess.client) {
            IpAddr::V4(a) => hash_bytes(2, &a.octets()),
            IpAddr::V6(a) => hash_bytes(2, &a.octets()),
        },
    };
    h.max(1)
}
#[derive(Default)]
struct Queue {
    jobs: Line,
    idle: usize,
    threads: usize,
    /// Commands that show or end others, while all threads are taken.
    urgent: VecDeque<Task>,
    /// Threads for these alone.
    extra: usize,
    /// One of these is there from the beginning, as no other can be started when the system allows no more. It waits for the next one.
    stands: bool,
    /// A new thread is on its way. When it has its first command it starts the next one, if that is needed: with many busy
    /// threads this can take long, and a network thread should not have to do it for a hundred commands in a row.
    starting: bool,
    /// How many commands threads have, or will get next, that wait for the same collection; and those beyond AT_ONE.
    /// They would only wait there too, and nobody could do anything else.
    at: HashMap<u32, usize>,
    later: VecDeque<Task>,
}
impl Queue {
    /// Takes out the first command whose time is over. Otherwise says when that will be so for the next one.
    fn over(&mut self) -> Result<Task, Option<Instant>> {
        let now = Instant::now();
        let late = |j: &Task| j.ends.is_some_and(|e| e <= now);
        if let Some(i) = self.later.iter().position(late) {
            let mut j = self.later.remove(i).unwrap();
            j.at = 0;
            return Ok(j);
        }
        if let Some(j) = self.jobs.pick(late) {
            return Ok(j);
        }
        Err(self.jobs.iter().chain(&self.later).filter_map(|j| j.ends).min())
    }
    /// Takes in a command. False: it has to wait for others at the same collection. `released`: others that waited for that
    /// are to run now too, so one thread is not enough to wake.
    fn add(&mut self, j: Task, first: bool, released: &mut bool) -> bool {
        if work::claims() {
            *released = !self.later.is_empty();
            // they may wait for a transaction, whose next command may be among those
            for j in std::mem::take(&mut self.later) {
                *self.at.entry(j.at).or_default() += 1;
                self.jobs.push_back(j);
            }
        } else if j.at != 0 && self.at.get(&j.at).is_some_and(|n| *n >= AT_ONE) {
            self.later.push_back(j);
            return false;
        }
        if j.at != 0 {
            *self.at.entry(j.at).or_default() += 1;
        }
        if first { self.jobs.push_front(j) } else { self.jobs.push_back(j) }
        true
    }
    /// One at that collection is done. Returns the next for the same thread.
    fn next(&mut self, at: u32) -> Option<Task> {
        if at == 0 {
            return None;
        }
        let j = self.later.iter().position(|j| j.at == at).and_then(|i| self.later.remove(i));
        if j.is_none()
            && let Some(n) = self.at.get_mut(&at)
        {
            *n -= 1;
            if *n == 0 {
                self.at.remove(&at);
            }
        }
        j
    }
    /// Is another thread to be started?
    fn short(&self) -> bool {
        !self.starting && self.jobs.ready() > self.idle && self.threads < Pool::most()
    }
    fn starts(&mut self) {
        self.starting = true;
        self.threads += 1;
    }
    /// Lets the network threads know whether a command that comes now would have to wait for a thread.
    fn tell(&self) {
        work::taken(self.jobs.ready() >= self.idle && self.threads >= Pool::most());
    }
}
#[derive(Default)]
pub(super) struct Pool {
    queue: Mutex<Queue>,
    more: Condvar,
    /// For the thread that watches the time of those who wait.
    news: Condvar,
    /// For the one that is there for urgent commands.
    calls: Condvar,
}
impl Pool {
    /// How many threads there may be.
    fn most() -> usize {
        if crate::base::cluster_part::part() == Part::None && !work::claims() { MAX_POOL } else { MAX_WAITERS }
    }
    pub(super) fn give(self: &Arc<Pool>, srv: &Arc<Server>, j: Task) {
        let urgent = work::is_urgent();
        let mut g = self.queue.lock().unwrap();
        let extra = urgent && g.idle == 0 && (g.stands || g.threads >= Pool::most());
        if extra {
            g.urgent.push_back(j);
            if std::mem::take(&mut g.stands) {
                self.calls.notify_one();
                return;
            }
            if g.extra >= MAX_EXTRA {
                return; // they take it next
            }
            g.extra += 1;
            drop(g);
            return self.start(srv, true);
        }
        let ends = j.ends.is_some();
        let mut released = false;
        let waits = !g.add(j, urgent, &mut released);
        g.tell();
        if released {
            self.more.notify_all();
        }
        if ends && (waits || g.jobs.len() > g.idle) {
            self.news.notify_one();
        }
        if waits {
            return;
        }
        if !g.short() {
            self.more.notify_one();
            return;
        }
        g.starts();
        drop(g);
        self.start(srv, false);
    }
    /// Gives a command's place at a collection to the next one, see `work::on_settled`.
    fn leave(self: &Arc<Pool>, srv: &Arc<Server>, at: u32) {
        let mut g = self.queue.lock().unwrap();
        let Some(j) = g.next(at) else { return };
        g.jobs.push_front(j);
        if g.short() {
            g.starts();
            drop(g);
            self.start(srv, false);
        } else {
            self.more.notify_one();
        }
    }
    /// With its first thread on the way.
    pub(super) fn open(srv: &Arc<Server>) -> io::Result<Arc<Pool>> {
        let pool = Arc::new(Pool::default());
        pool.queue.lock().unwrap().starts();
        pool.hire(srv, false)?;
        // (both from the beginning: once they are needed, the system may allow no more threads)
        for (name, run) in [("late", Pool::watch as fn(&Arc<Pool>, &Arc<Server>)), ("urgent", |p, s| p.stand(s))] {
            let (p, s) = (pool.clone(), srv.clone());
            std::thread::Builder::new().name(name.into()).stack_size(STACK).spawn(move || run(&p, &s))?;
        }
        let (p, srv) = (pool.clone(), srv.clone());
        let of = srv.clone();
        work::on_settled(move |at| p.leave(&srv, at));
        work::on_crowd(move || {
            static ONE: AtomicBool = AtomicBool::new(false);
            // one at a time does it for all who need some
            if ONE.swap(true, SeqCst) {
                return;
            }
            let srv = of.clone();
            let done = std::thread::Builder::new().name("idle".into()).stack_size(STACK).spawn(move || {
                end_idle(&srv);
                ONE.store(false, SeqCst);
            });
            if done.is_err() {
                ONE.store(false, SeqCst);
            }
        });
        Ok(pool)
    }
    fn hire(self: &Arc<Pool>, srv: &Arc<Server>, extra: bool) -> io::Result<()> {
        let (p, s) = (self.clone(), srv.clone());
        std::thread::Builder::new().name("pool".into()).stack_size(STACK).spawn(move || if extra { p.run_urgent(&s) } else { p.run(&s) }).map(|_| ())
    }
    /// Starts a thread that the queue has counted already.
    fn start(self: &Arc<Pool>, srv: &Arc<Server>, extra: bool) {
        let hired = if extra || crate::base::work::room_for_thread() { self.hire(srv, extra) } else { Err(io::ErrorKind::OutOfMemory.into()) };
        let Err(e) = hired else { return };
        // another thread gets to it, if there is one
        let mut g = self.queue.lock().unwrap();
        let left = if extra {
            g.extra -= 1;
            if g.extra == 0 { std::mem::take(&mut g.urgent) } else { VecDeque::new() }
        } else {
            g.threads -= 1;
            g.starting = false;
            if g.threads == 0 {
                g.at.clear();
                let mut all = g.jobs.clear();
                all.append(&mut g.later);
                all
            } else {
                VecDeque::new()
            }
        };
        drop(g);
        if !left.is_empty() {
            crate::base::report::say('E', "NETWORK", &format!("closing {} connections: no thread can be started for their commands: {e}", left.len()));
            left.into_iter().for_each(Task::refuse);
        }
    }
    /// Answers those whose time ends while they wait for a thread.
    fn watch(self: &Arc<Pool>, srv: &Arc<Server>) {
        let _vital = Vital("late");
        let stats = srv.thread_stats();
        let mut g = self.queue.lock().unwrap();
        loop {
            match g.over() {
                Ok(j) => {
                    drop(g);
                    let at = j.at;
                    Pool::work(srv, &stats, j);
                    g = self.queue.lock().unwrap();
                    if let Some(j) = g.next(at) {
                        g.jobs.push_front(j);
                        self.more.notify_one();
                    }
                }
                Err(Some(t)) => g = self.news.wait_timeout(g, t.saturating_duration_since(Instant::now())).unwrap().0,
                Err(None) => g = self.news.wait(g).unwrap(),
            }
        }
    }
    /// Urgent commands, for as long as the server runs.
    fn stand(&self, srv: &Arc<Server>) {
        let _vital = Vital("pool");
        let stats = srv.thread_stats();
        loop {
            let mut g = self.queue.lock().unwrap();
            while g.urgent.is_empty() {
                g.stands = true;
                g = self.calls.wait(g).unwrap();
            }
            g.stands = false;
            let j = g.urgent.pop_front().unwrap();
            drop(g);
            Pool::work(srv, &stats, j);
        }
    }
    fn run_urgent(&self, srv: &Arc<Server>) {
        let _vital = Vital("pool");
        let stats = srv.thread_stats();
        loop {
            let mut g = self.queue.lock().unwrap();
            let Some(j) = g.urgent.pop_front() else {
                g.extra -= 1;
                break;
            };
            drop(g);
            Pool::work(srv, &stats, j);
        }
        srv.retire(&stats);
    }
    fn run(self: &Arc<Pool>, srv: &Arc<Server>) {
        let _vital = Vital("pool");
        // The network threads answer everyone else meanwhile, so they come first when there are too few processors.
        crate::base::sys::patient(crate::base::sys::NICE);
        crate::base::turns::play();
        let stats = srv.thread_stats();
        self.queue.lock().unwrap().starting = false;
        loop {
            let short;
            let job = {
                let mut g = self.queue.lock().unwrap();
                g.idle += 1;
                g.tell();
                let wait = |g, s| self.more.wait_timeout_while(g, Duration::from_secs(s), |g: &mut Queue| g.jobs.ready() == 0).unwrap().0;
                let mut g = wait(g, 1);
                if g.jobs.ready() == 0 {
                    if work::was_big() {
                        g.idle -= 1;
                        drop(g);
                        work::trim();
                        g = self.queue.lock().unwrap();
                        g.idle += 1;
                    }
                    g = wait(g, 9);
                }
                g.idle -= 1;
                match g.jobs.pop() {
                    Some(j) => {
                        g.tell();
                        short = g.short();
                        if short {
                            g.starts();
                        }
                        j
                    }
                    // the last one stays: there may be no memory for another when a command needs it
                    None if g.threads == 1 => continue,
                    None => {
                        g.threads -= 1;
                        break;
                    }
                }
            };
            if short {
                self.start(srv, false);
            }
            let mut next = Some(job);
            while let Some(job) = next {
                work::takes_place(job.at);
                let who = job.who;
                Pool::work(srv, &stats, job);
                let at = work::leaves_place();
                let mut g = self.queue.lock().unwrap();
                next = g.next(at);
                let was_full = g.jobs.ends(who);
                if let Some(j) = &next {
                    g.jobs.starts(j.who);
                    // now that this user has one less, another may be ready
                    if was_full && g.idle > 0 && g.jobs.ready() > 0 {
                        self.more.notify_one();
                    }
                }
            }
        }
        srv.retire(&stats);
        work::trim();
    }
    fn work(srv: &Arc<Server>, stats: &Stats, job: Task) {
        let Task { worker, fd, mut sess, mut msg, until, packs, since, ends: _, who: _, at: _, _held, moving } = job;
        let mut out = vec![];
        moving.arrive();
        work::since(Some(since));
        _ = work::has_written();
        let r = if let Some(p) = packs {
            waits::over();
            p.tail.into_iter().for_each(owed::set_tail);
            if p.wrote {
                work::wrote();
            }
            pack(p.kind, 0, &mut msg);
            std::mem::swap(&mut msg, &mut out);
            crate::base::spare::put(std::mem::take(&mut msg));
            Outcome::Done(p.lsn)
        } else {
            // (its reply is complete when this ends)
            let _packs = crate::storage::log::alone(true);
            handle(srv, &mut sess, stats, &msg, true, until, &mut out)
        };
        work::since(None);
        worker.inbox.lock().unwrap().push_back(Back::of(srv, fd, sess, msg, r, out));
        worker.ring();
    }
}
/// Clears a message with a new password in it, before its memory is used for something else.
pub(super) fn forget(msg: &mut [u8]) {
    let name = msg.get(26..).unwrap_or_default();
    if name.starts_with(b"createUser\0") || name.starts_with(b"updateUser\0") {
        zeroize::Zeroize::zeroize(msg);
    }
}
impl Back {
    /// What has come of a command.
    pub(super) fn of(srv: &Arc<Server>, fd: usize, sess: Box<Session>, mut msg: Vec<u8>, r: Outcome, out: Vec<u8>) -> Back {
        let (mut lsn, mut close, mut sleeps, mut owes) = (0, false, None, None);
        if !matches!(r, Outcome::Later(..)) {
            forget(&mut msg);
        }
        match r {
            Outcome::Done(l) => {
                crate::base::spare::put(msg);
                lsn = l
            }
            Outcome::Owes(l, w) => {
                crate::base::spare::put(msg);
                (lsn, owes) = (l, Some(w))
            }
            Outcome::Later(until, news) => sleeps = Some(Sleep::new(srv, msg, until, news)),
            _ => {
                crate::base::spare::put(msg);
                close = true
            }
        }
        let wrote = work::has_written();
        lsn = written_up_to(&srv.db.log, wrote, lsn);
        Back { fd, sess, out, lsn, close, wrote, sleeps, owes, bulky: work::handed(), tail: owed::tail() }
    }
}
