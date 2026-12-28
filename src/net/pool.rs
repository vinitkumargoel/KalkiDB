//! The threads that run what would keep an event loop too long, and the queue of commands that wait for one of them.
use super::*;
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
pub(super) struct Job {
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
    /// The collection that is too busy for a network thread, if it moved for that. Or MANY, for a long command.
    pub(super) at: u32,
    /// Accounts for `msg`.
    pub(super) _held: Mem,
    pub(super) moving: waits::Moving,
    /// It has looked at more than a network thread may.
    long: bool,
}
impl Job {
    pub(super) fn new(worker: &Arc<Worker>, fd: usize, sess: Box<Session>, msg: Vec<u8>, until: Option<Instant>) -> Job {
        let mut held = Mem::default();
        held.input(msg.len());
        let since = Instant::now();
        let ends = limit_of(&msg).and_then(|l| since.checked_add(l));
        let mut j = Job { worker: worker.clone(), fd, sess, msg, until, packs: None, since, ends, at: 0, _held: held, moving: waits::leave(), long: false };
        j.why();
        j
    }
    /// Notes why the command moves, just after it has given up here.
    pub(super) fn why(&mut self) {
        (self.at, self.long) = (crate::work::held_up_at(), crate::turns::is_long());
        if self.long && self.at == 0 && crate::mesh::part() == Part::None {
            self.at = MANY;
        }
    }
    pub(super) fn packs(worker: &Arc<Worker>, fd: usize, sess: Box<Session>, reply: Vec<u8>, p: Packs) -> Job {
        Job { packs: Some(p), at: 0, long: false, ends: None, ..Job::new(worker, fd, sess, reply, None) }
    }
    /// Closes the connection instead of running its command.
    fn refuse(self) {
        self.worker.inbox.lock().unwrap().push(Back { fd: self.fd, sess: self.sess, out: vec![], lsn: 0, close: true, wrote: false, sleeps: None, owes: None, bulky: None, tail: None });
        self.worker.ring();
    }
}
/// The time limit a command brings along.
fn limit_of(msg: &[u8]) -> Option<Duration> {
    let body = msg.get(21..).filter(|b| rd32(&msg[12..]) == 2013 && msg[20] == 0 && b.len() > 4)?;
    let n = crate::bson::get(body, b"maxTimeMS")?.as_i64().filter(|n| *n > 0)?;
    // the limit of a getMore is how long it waits for news
    let more = crate::bson::iter(body).next().is_some_and(|e| e.key == b"getMore");
    (!more).then(|| Duration::from_millis(n as u64))
}
#[derive(Default)]
pub(super) struct Queue {
    jobs: VecDeque<Job>,
    idle: usize,
    threads: usize,
    /// Commands that show or end others, while all threads are taken.
    urgent: VecDeque<Job>,
    /// Threads for these alone.
    extra: usize,
    /// A new thread is on its way. When it has its first command it starts the next one, if that is needed: with many busy
    /// threads this can take long, and a network thread should not have to do it for a hundred commands in a row.
    starting: bool,
    /// How many commands threads have, or will get next, that wait for the same collection; and those beyond AT_ONE.
    /// They would only wait there too, and nobody could do anything else.
    at: HashMap<u32, usize>,
    later: VecDeque<Job>,
    /// A thread waits to tell those whose time is over before they get a thread.
    watched: bool,
}
/// Stands for long commands in place of a collection (`Job::at`), as only so many of them may have a thread.
const MANY: u32 = u32::MAX;
impl Queue {
    /// Takes out the first command whose time is over. Otherwise says when that will be so for the next one.
    fn over(&mut self) -> Result<Job, Option<Instant>> {
        let now = Instant::now();
        let late = |j: &Job| j.ends.is_some_and(|e| e <= now);
        if let Some(i) = self.later.iter().position(late) {
            let mut j = self.later.remove(i).unwrap();
            j.at = 0;
            return Ok(j);
        }
        if let Some(i) = self.jobs.iter().position(late) {
            return Ok(self.jobs.remove(i).unwrap());
        }
        Err(self.jobs.iter().chain(&self.later).filter_map(|j| j.ends).min())
    }
    /// Have as many of them threads as may?
    fn full(&self, at: u32) -> bool {
        at != 0 && self.at.get(&at).is_some_and(|n| *n >= if at == MANY { MAX_LONG } else { AT_ONE })
    }
    /// Takes in a command. False: it has to wait for others at the same collection. `released`: others that waited for that
    /// are to run now too, so one thread is not enough to wake.
    fn add(&mut self, j: Job, first: bool, released: &mut bool) -> bool {
        if crate::work::claims() {
            *released = !self.later.is_empty();
            // they may wait for a transaction, whose next command may be among those
            for j in std::mem::take(&mut self.later) {
                *self.at.entry(j.at).or_default() += 1;
                self.jobs.push_back(j);
            }
        } else if self.full(j.at) {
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
    fn next(&mut self, at: u32) -> Option<Job> {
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
        !self.starting && self.jobs.len() > self.idle && self.threads < Pool::most()
    }
    pub(super) fn starts(&mut self) {
        self.starting = true;
        self.threads += 1;
    }
    /// Lets the network threads know whether a command that comes now would have to wait for a thread.
    fn tell(&self) {
        crate::work::taken(self.jobs.len() >= self.idle && self.threads >= Pool::most());
    }
}
thread_local! {
    /// The collection for which the running command has one of the places (AT_ONE).
    static PLACE: Cell<u32> = const { Cell::new(0) };
}
/// Lets go of a place at a collection.
pub(super) static LEAVE: OnceLock<Box<dyn Fn(u32) + Send + Sync>> = OnceLock::new();
/// The running command got into its collection and has worked for a while, so its place goes to the next one: slow reports would keep
/// those who want to write waiting for as long as they run.
pub fn settled() {
    if PLACE.get() == MANY {
        return;
    }
    let at = PLACE.replace(0);
    if at != 0
        && let Some(f) = LEAVE.get()
    {
        f(at);
    }
}
#[derive(Default)]
pub(super) struct Pool {
    pub(super) queue: Mutex<Queue>,
    more: Condvar,
    /// For the thread that watches the time of those who wait.
    news: Condvar,
}
impl Pool {
    /// How many threads there may be.
    fn most() -> usize {
        if crate::mesh::part() == Part::None && !crate::work::claims() { MAX_POOL } else { MAX_WAITERS }
    }
    pub(super) fn give(self: &Arc<Pool>, srv: &Arc<Server>, j: Job) {
        let urgent = crate::work::is_urgent();
        let mut g = self.queue.lock().unwrap();
        let extra = urgent && g.idle == 0 && g.threads >= Pool::most();
        if extra {
            g.urgent.push_back(j);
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
            if g.watched {
                self.news.notify_one();
            } else {
                let (p, s) = (self.clone(), srv.clone());
                g.watched = std::thread::Builder::new().name("late".into()).stack_size(STACK).spawn(move || p.watch(&s)).is_ok();
            }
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
    /// See `settled`.
    pub(super) fn leave(self: &Arc<Pool>, srv: &Arc<Server>, at: u32) {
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
    pub(super) fn hire(self: &Arc<Pool>, srv: &Arc<Server>, extra: bool) -> io::Result<()> {
        let (p, s) = (self.clone(), srv.clone());
        std::thread::Builder::new().name("pool".into()).stack_size(STACK).spawn(move || if extra { p.run_urgent(&s) } else { p.run(&s) }).map(|_| ())
    }
    /// Starts a thread that the queue has counted already.
    fn start(self: &Arc<Pool>, srv: &Arc<Server>, extra: bool) {
        let Err(e) = self.hire(srv, extra) else { return };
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
                let mut all = std::mem::take(&mut g.jobs);
                all.append(&mut g.later);
                all
            } else {
                VecDeque::new()
            }
        };
        drop(g);
        if !left.is_empty() {
            crate::server::say('E', "NETWORK", &format!("closing {} connections: no thread can be started for their commands: {e}", left.len()));
            left.into_iter().for_each(Job::refuse);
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
                Err(None) => break,
            }
        }
        g.watched = false;
        drop(g);
        srv.retire(&stats);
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
        // SAFETY: a plain call; 0 is this thread.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, NICE) };
        crate::turns::play();
        let stats = srv.thread_stats();
        self.queue.lock().unwrap().starting = false;
        loop {
            let short;
            let job = {
                let mut g = self.queue.lock().unwrap();
                g.idle += 1;
                g.tell();
                let wait = |g, s| self.more.wait_timeout_while(g, Duration::from_secs(s), |g: &mut Queue| g.jobs.is_empty()).unwrap().0;
                let mut g = wait(g, 1);
                if g.jobs.is_empty() {
                    if crate::work::was_big() {
                        g.idle -= 1;
                        drop(g);
                        trim();
                        g = self.queue.lock().unwrap();
                        g.idle += 1;
                    }
                    g = wait(g, 9);
                }
                g.idle -= 1;
                match g.jobs.pop_front() {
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
                PLACE.set(job.at);
                Pool::work(srv, &stats, job);
                let at = PLACE.replace(0);
                next = if at == 0 { None } else { self.queue.lock().unwrap().next(at) };
            }
        }
        srv.retire(&stats);
        trim();
    }
    fn work(srv: &Arc<Server>, stats: &Stats, job: Job) {
        let Job { worker, fd, mut sess, mut msg, until, packs, since, ends: _, at: _, _held, moving, long } = job;
        let mut out = vec![];
        moving.arrive();
        crate::work::since(Some(since));
        _ = crate::work::has_written();
        crate::turns::long(long);
        let r = if let Some(p) = packs {
            waits::over();
            p.tail.into_iter().for_each(waits::set_tail);
            if p.wrote {
                crate::work::wrote();
            }
            pack(p.kind, 0, &mut msg);
            std::mem::swap(&mut msg, &mut out);
            crate::spare::put(std::mem::take(&mut msg));
            Outcome::Done(p.lsn)
        } else {
            handle(srv, &mut sess, stats, &msg, true, until, &mut out)
        };
        crate::work::since(None);
        worker.inbox.lock().unwrap().push(Back::of(srv, fd, sess, msg, r, out));
        worker.ring();
    }
}
impl Back {
    /// What has come of a command.
    pub(super) fn of(srv: &Arc<Server>, fd: usize, sess: Box<Session>, msg: Vec<u8>, r: Outcome, out: Vec<u8>) -> Back {
        let (mut lsn, mut close, mut sleeps, mut owes) = (0, false, None, None);
        match r {
            Outcome::Done(l) => lsn = l,
            Outcome::Owes(l, w) => (lsn, owes) = (l, Some(w)),
            Outcome::Later(until, news) => sleeps = Some(Sleep::new(srv, msg, until, news)),
            _ => close = true,
        }
        let wrote = crate::work::has_written();
        lsn = written_up_to(&srv.db.log, wrote, lsn);
        Back { fd, sess, out, lsn, close, wrote, sleeps, owes, bulky: crate::work::handed(), tail: waits::tail() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_commands_leave_threads_to_others() {
        let with = |at: u32, n: usize| Queue { at: [(at, n)].into(), ..Default::default() };
        assert!(!with(MANY, MAX_LONG - 1).full(MANY) && with(MANY, MAX_LONG).full(MANY));
        assert!(!with(7, AT_ONE - 1).full(7) && with(7, AT_ONE).full(7));
        // what has no such place never waits for one, and those of one kind do not count for another
        assert!(!with(MANY, MAX_LONG).full(0) && !with(MANY, MAX_LONG).full(7) && !with(7, AT_ONE).full(MANY));
    }
}
