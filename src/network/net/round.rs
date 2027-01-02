//! The rounds of an event loop: what has arrived is read, and commands run or leave for the pool.
use crate::base::sys::{self, BROKEN, ENDS, Event, Events, IN, OUT, Sock, read_spare};
use crate::base::threads::Vital;
use crate::base::waits;
use crate::base::work;
use crate::commands::cmd::{self, Outcome, Session, handle};
use crate::commands::owed::{self, Owed};
use crate::storage::log;
use crate::types::bson::rd32;
use super::conn::{Conn, Line, Sleep, queue_held, would_block};
use super::pool::{Back, Task, Packs, forget};
use super::replies::{sync_alone, written_up_to};
use super::{ACCEPTS, BACKLOG, FEW, GLANCE, LISTENER, LONG, Loop, Reading, TURN, WAKE, Worker, accept, client};
use std::io::{self, ErrorKind, Read};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// How long a loop looks out for the next message before it sleeps: a client such as Node.js, which reads many answers and then sends
/// as many commands, takes about that long between them.
const LINGER: Duration = Duration::from_micros(200);
/// For how long, and up to how many bytes, a client that asks once for many replies gets them all at once.
const MANY: Duration = Duration::from_millis(5);
const MANY_BYTES: usize = 1 << 20;
/// What handling a connection's input led to.
pub(super) enum Next {
    Go,
    Close,
    /// The message leaves for the pool with its session.
    Move(Box<Session>),
}
impl Loop {
    pub(super) fn run(&mut self, listeners: Arc<Vec<TcpListener>>) -> io::Result<()> {
        let _vital = Vital("network");
        let busy = crate::storage::gate::join();
        let mut evs = vec![Event::NONE; 256];
        sys::punctual();
        let me = self.me.clone();
        loop {
            me.rests.store(true, Relaxed);
            let ready = match self.linger(&mut evs) {
                0 => match if self.ready.is_empty() && !self.reads.is_empty() { me.ep.glance(&mut evs, GLANCE) } else { me.ep.wait(&mut evs, if self.ready.is_empty() { self.patience() } else { 0 }) } {
                    Ok(r) => r,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                },
                n => &evs[..n],
            };
            if self.srv.quit.load(Acquire) {
                return Ok(());
            }
            let ready = match ready.len() {
                n if self.baton.take(self.at, || self.pending()) => match me.ep.wait(&mut evs, 0) {
                    Ok(r) => r,
                    Err(_) => &evs[..n],
                },
                _ => ready,
            };
            me.rests.store(false, Relaxed);
            busy.fetch_add(1, SeqCst);
            self.take_in(ready, &listeners);
            if !self.reads.is_empty() {
                self.arrived();
            }
            self.go_on();
            self.hear();
            self.flush();
            self.rounds = self.rounds.wrapping_add(1);
            if self.guard.is_some() {
                self.guard();
            } else if self.rounds % 64 == 0 {
                self.balance(None);
            }
            me.parked.store(!self.parked.is_empty(), SeqCst);
            if !self.parked.is_empty() {
                self.unpark(); // the flush may have finished before the flag was up
            }
            busy.fetch_add(1, SeqCst);
            self.baton.give(self.at);
        }
    }
    /// Handles what the system says has happened.
    fn take_in(&mut self, ready: &[Event], listeners: &[TcpListener]) {
        let mut greeted = Duration::ZERO;
        let began = Instant::now();
        for (n, ev) in ready.iter().enumerate() {
            let (token, bits) = (ev.token(), ev.bits());
            match token {
                WAKE => self.woken(),
                LISTENER.. => {
                    // the listener stays ready while still more are waiting
                    let l = &listeners[(token - LISTENER) as usize];
                    _ = (0..ACCEPTS).all(|_| accept(l, &self.all, &self.srv, &self.strangers));
                }
                fd if self.srv.tls.is_some() && self.conns.get(fd as usize).is_some_and(|c| c.as_ref().is_some_and(|c| c.greets())) => {
                    // after an outage hundreds come back at once: those who are in come first, and the rest is ready again next time
                    if greeted < TURN {
                        let since = Instant::now();
                        self.event(fd as usize, bits);
                        greeted += since.elapsed();
                    }
                }
                fd => {
                    if n % 4 == 1 && self.held.is_none() && began.elapsed() > LONG {
                        self.held = client(&ready[n - 1]);
                    }
                    if self.held.is_some_and(|h| h != fd) && self.hand_over(fd as usize) {
                        continue;
                    }
                    self.event(fd as usize, bits);
                }
            }
            if self.out.len() > BACKLOG {
                self.flush();
            }
        }
        self.held = ready.last().and_then(client).filter(|_| began.elapsed() > LONG);
    }
    /// Gives a client that has waited for the command of another to a loop that has nothing to do. Else two that are always busy would
    /// share a processor while others are idle. False: it stays.
    fn hand_over(&mut self, fd: usize) -> bool {
        if self.guard.is_some() || !self.conns.get(fd).is_some_and(|c| c.as_ref().is_some_and(|c| c.quiet())) {
            return false;
        }
        let free = |w: &&Arc<Worker>| !w.spare && !w.stuck.load(Relaxed) && w.rests.load(Relaxed) && w.rests.swap(false, Relaxed);
        let Some(to) = self.all.iter().find(free).cloned() else { return false };
        let Some(c) = self.conns[fd].take() else { return false };
        self.pass(&to, fd, c);
        to.ring();
        true
    }
    fn pass(&self, to: &Worker, fd: usize, c: Box<Conn>) {
        self.me.ep.remove(fd as Sock);
        self.me.conns.fetch_sub(1, Relaxed);
        to.conns.fetch_add(1, Relaxed);
        to.moved.lock().unwrap().push((fd, c));
    }
    /// Goes on with the clients that have had their turn and sent more than fits into one.
    fn go_on(&mut self) {
        for fd in std::mem::take(&mut self.ready) {
            let Some(c) = &mut self.conns[fd] else { continue };
            if !std::mem::take(&mut c.turned) {
                continue;
            }
            // one that is busy goes on when its reply has gone
            if !c.busy() && c.wait == 0 && let Next::Close = self.again(fd) {
                self.close(fd);
            }
            if self.out.len() > BACKLOG {
                self.flush();
            }
        }
    }
    /// Takes in the news, and has those look again who wait for some or whose time is up.
    fn hear(&mut self) {
        if !self.asleep.is_empty() || !self.owed.is_empty() {
            self.flush(); // whoever wrote need not wait for those who hear of it
            let all = self.me.rung.swap(false, SeqCst);
            self.news += all as u64;
            self.settle(all);
            if all || self.next <= Instant::now() {
                self.look_again(all, false);
            }
            if self.asleep.is_empty() && self.owed.is_empty() && self.away == 0 {
                self.me.asleep.store(false, SeqCst);
            }
        }
        if !self.calm.is_empty() {
            let turn = self.srv.bell.turn.load(SeqCst);
            if turn != self.turn || self.first <= Instant::now() {
                let all = std::mem::replace(&mut self.turn, turn) != turn;
                self.look_again(all, true);
            }
        }
    }
    /// Clients that wait for each answer send the next message soon. Seeing it without having slept saves much of its time, and of the
    /// client's: whoever sends to a loop that sleeps has to wake it, which costs more than the sending, most of all in a virtual machine.
    /// But it takes the time of a processor. So it is only done while it helps, by some of the loops ([Lookout]), and whoever else could
    /// use the processor goes first.
    fn linger(&mut self, evs: &mut [Event]) -> usize {
        if self.guard.is_some() || !self.ready.is_empty() || !self.reads.is_empty() || self.rounds == 0 || self.vain >= 3 && self.rounds % 64 != 0 || !self.baton.alone(self.at) {
            return 0;
        }
        let Some(_place) = self.lookout.enter() else { return 0 };
        let t = Instant::now();
        while t.elapsed() < LINGER {
            if let Ok(r) = self.me.ep.wait(evs, 0)
                && !r.is_empty()
            {
                self.vain = 0;
                return r.len();
            }
            std::thread::yield_now();
        }
        self.vain += 1;
        0
    }
    /// Another loop that has something to do.
    fn pending(&self) -> Option<usize> {
        let n = self.all.len();
        Events::first_ready((1..n).map(|i| &self.all[(self.at + i) % n].ep)).map(|i| (self.at + 1 + i) % n)
    }
    pub(super) fn event(&mut self, fd: usize, ev: i32) {
        // closed earlier in the same round
        let Some(Some(c)) = self.conns.get_mut(fd) else { return };
        // an encrypted goodbye comes before the end of the stream, so that left() does not see the end: this does
        if ev & (BROKEN) != 0 || ev & ENDS != 0 && (c.sess.is_none() || c.sleeps.is_some()) {
            return self.close(fd);
        }
        // this event may be older than a reply that has begun to wait for the socket in the same round: it has to go on waiting
        let out = if c.wait == 0 && c.owes.is_none() && (!c.out.is_empty() || c.unsent()) { OUT } else { 0 };
        if ev & ENDS != 0 && c.busy() {
            return self.events(fd, out);
        }
        if ev & OUT != 0 {
            if c.wait > 0 || c.owes.is_some() {
                // a later reply has begun to wait for the disk or for members: unpark() or settle() sends it with the rest
                c.muted = true;
                return self.events(fd, 0);
            }
            return self.drain(fd);
        }
        if c.turned {
            return; // first what it has sent before
        }
        if c.busy() {
            let runs = c.sess.is_none() || c.sleeps.is_some();
            if runs && c.left() {
                return self.close(fd);
            }
            // it sends on without waiting for replies: read that later
            c.muted = true;
            let ev = if runs && (c.sleeps.is_some() || !matches!(c.line, Line::Plain)) { ENDS } else { 0 };
            return self.events(fd, ev | out);
        }
        if let Next::Close = self.read(fd) {
            self.close(fd);
        }
    }
    pub(super) fn read(&mut self, fd: usize) -> Next {
        let c = self.conns[fd].as_mut().unwrap();
        if !matches!(c.line, Line::Plain) {
            let mut input = std::mem::take(&mut c.input);
            let r = c.take(&self.srv, &mut self.rbuf, &mut input);
            c.input = input;
            return match r {
                Ok(true) if c.unsent() => {
                    // the handshake waits for the socket
                    c.muted = true;
                    self.events(fd, OUT);
                    Next::Go
                }
                Ok(true) => self.again(fd),
                Err(e) if would_block(&e) => Next::Go,
                _ => Next::Close,
            };
        }
        if c.input.is_empty() {
            // common case: parse straight from the shared buffer
            let mut buf = std::mem::take(&mut self.rbuf);
            let r = c.sock.read(&mut buf);
            let next = match r {
                Ok(0) => Next::Close,
                Ok(n) => {
                    let (used, next) = self.consume(fd, &buf[..n], false);
                    match &mut self.conns[fd] {
                        Some(c) if used < n => {
                            if n - used >= 4 {
                                let len = rd32(&buf[used..]) as usize;
                                if len <= c.most(&self.srv) {
                                    c.used = crate::base::spare::fit(&mut c.input, len);
                                }
                            }
                            c.input.extend_from_slice(&buf[used..n]);
                            if c.counted() { next } else { Next::Close }
                        }
                        Some(c) if c.stranger.is_some() => if c.counted() { next } else { Next::Close },
                        _ => next,
                    }
                }
                Err(ref e) if would_block(e) => Next::Go,
                Err(_) => Next::Close,
            };
            if let Ok(n) = r {
                forget(&mut buf[..n]);
            }
            self.rbuf = buf;
            return next;
        }
        let mut want = 65536;
        if c.input.len() >= 4 {
            let len = rd32(&c.input) as usize;
            if !(16..=c.most(&self.srv)).contains(&len) {
                return Next::Close;
            }
            want = want.max(len.saturating_sub(c.input.len()));
        }
        match read_spare(&c.sock, &mut c.input, want) {
            Ok(0) => return Next::Close,
            Ok(_) => {}
            Err(e) => return if would_block(&e) { Next::Go } else { Next::Close },
        }
        self.again(fd)
    }
    /// Handles whole messages in p until one leaves for the pool. Returns the bytes used.
    /// `whole`: p is one message and nothing else, and if it leaves, its caller gives it to the job (Next::Move).
    fn consume(&mut self, fd: usize, p: &[u8], whole: bool) -> (usize, Next) {
        let mut used = 0;
        let mut next = Next::Go;
        let start = self.out.len();
        let mut wait = 0;
        let (mut owes, mut sleeps) = (None, None);
        _ = work::has_written();
        let alone = self.me.conns.load(Relaxed) <= 1;
        let mut c = self.conns[fd].as_mut().unwrap();
        let (mut n, mut began, mut wrote) = (0, None, false);
        while p.len() - used >= 16 {
            let len = rd32(&p[used..]) as usize;
            if !(16..=c.most(&self.srv)).contains(&len) {
                return (used, Next::Close);
            }
            let Some(m) = p.get(used..used + len) else { break };
            if self.out.len() - start > BACKLOG {
                break; // the rest waits in c.input until these replies are gone
            }
            // a client that sends many commands in one go must not keep the others waiting
            n += 1;
            if n % 8 == 2 && !alone && began.get_or_insert_with(Instant::now).elapsed() > TURN {
                c.turned = true;
                self.ready.push(fd);
                break;
            }
            used += len;
            let mut sess = c.sess.take().unwrap();
            let (r, mark, more) = self.obey(fd, &mut sess, m, alone);
            c = self.conns[fd].as_mut().unwrap();
            let m = more.as_deref().unwrap_or(m);
            match r {
                Outcome::Done(lsn) => {
                    c.sess = Some(sess);
                    wait = wait.max(lsn);
                }
                Outcome::Owes(lsn, w) => {
                    c.sess = Some(sess);
                    wait = wait.max(lsn);
                    owes = Some(w);
                    break;
                }
                Outcome::Offload => {
                    let missed = log::missed();
                    if whole && more.is_none() && missed.is_none() {
                        next = Next::Move(sess);
                        break;
                    }
                    let job = Task::new(&self.srv, &self.me, fd, sess, m.to_vec(), None);
                    match missed {
                        Some(at) => self.reads.push(Reading { job, at, since: Instant::now(), times: 1 }),
                        None => self.pool.give(&self.srv, job),
                    }
                    break;
                }
                Outcome::Packs(lsn, kind) => {
                    wrote = work::has_written();
                    self.pool.give(&self.srv, Task::packs(&self.srv, &self.me, fd, sess, self.out.split_off(mark), Packs { kind, lsn, wrote, tail: owed::tail() }));
                    break;
                }
                Outcome::Later(until, news) => {
                    c.sess = Some(sess);
                    sleeps = Some(Sleep::new(&self.srv, m.to_vec(), until, news));
                    break;
                }
                Outcome::Close => {
                    c.sess = Some(sess);
                    return (used, Next::Close);
                }
            }
        }
        if used > 0 {
            c.meet(&self.srv);
        }
        if self.out.len() > start {
            wrote |= work::has_written();
            self.answer(fd, start, wait, wrote, owes);
        }
        if let Some(s) = sleeps {
            let seen = s.calm().then_some(self.turn); // if it is another by now, that shows this round
            self.sleep(fd, s, seen);
        }
        (used, next)
    }
    /// Runs one message, and what the session has to go on with after it. Gives what came of the last one, where in `out` its reply
    /// begins, and that message if it was not the first.
    fn obey(&mut self, fd: usize, sess: &mut Session, m: &[u8], alone: bool) -> (Outcome, usize, Option<Vec<u8>>) {
        let mut mark = self.out.len();
        work::allow(alone);
        work::from(fd);
        log::missed();
        // (its reply is complete when this ends)
        let packs = log::alone(false);
        let risky = self.guarded() && self.srv.db.log.short_of_room(m.len());
        let apart = risky && !cmd::only_reads(cmd::name_of(m));
        // the replies before it are lent too then
        let mut out = if apart { vec![] } else { std::mem::take(&mut self.out) };
        let before = if apart { mark } else { 0 };
        let lent = risky && self.lend();
        let mut r = handle(&self.srv, sess, &self.stats, m, false, None, &mut out);
        work::paid(matches!(r, Outcome::Offload));
        let (mut more, mut began) = (None, None);
        while let (Outcome::Done(_), Some(m)) = (&r, sess.next.take()) {
            mark = before + out.len();
            // (each is small, but there may be no end to them: the pool sends them one by one, and the others here have their turn)
            let long = began.get_or_insert_with(Instant::now).elapsed() > MANY || out.len() > MANY_BYTES;
            r = if long { Outcome::Offload } else { handle(&self.srv, sess, &self.stats, &m, false, None, &mut out) };
            more = Some(m);
        }
        drop(packs);
        self.take_back(lent);
        if apart {
            if let Outcome::Owes(_, w) = &mut r {
                w.shift(before as isize);
            }
            self.out.append(&mut out);
        } else {
            self.out = out;
        }
        (r, mark, more)
    }
    /// Has the replies in `out` from `start` on sent at the end of the round, or keeps them with their connection if they have to wait: for
    /// the disk to have the log up to `wait`, or for other members.
    fn answer(&mut self, fd: usize, start: usize, wait: u64, wrote: bool, owes: Option<Box<Owed>>) {
        let c = self.conns[fd].as_mut().unwrap();
        let wait = written_up_to(&self.srv.db.log, wrote, wait);
        if wait > self.srv.db.log.synced() && self.srv.repl.is_none() && self.me.conns.load(Relaxed) <= FEW && self.parked.is_empty() {
            sync_alone(&self.srv.db.log, &mut self.slow);
        }
        let late = wait > self.srv.db.log.synced();
        if !late && owes.is_none() {
            return self.sends.push((fd, start, self.out.len(), wrote));
        }
        // one that has had its turn may have replies from before in this round
        queue_held(&mut self.sends, &self.out[..start], c, fd);
        let by = c.out.len() as isize - start as isize;
        c.out.extend_from_slice(&self.out[start..]);
        self.out.truncate(start);
        if late {
            c.wait = wait;
            c.park(owed::tail());
            self.parked.push(fd);
            self.srv.db.log.ask_sync(wait);
        }
        if let Some(w) = owes {
            self.owe(fd, w, by);
        }
    }
    /// Handles input that was already read.
    pub(super) fn again(&mut self, fd: usize) -> Next {
        let c = self.conns[fd].as_mut().unwrap();
        let mut input = std::mem::take(&mut c.input);
        if input.len() >= 16
            && rd32(&input) as usize == input.len()
            && c.sess.is_some()
            && rd32(&input[12..]) == 2013
            && cmd::large(&input)
        {
            // goes as it is: with little memory there is no room for a copy of it
            let sess = c.sess.take().unwrap();
            work::allow(self.me.conns.load(Relaxed) <= 1);
            self.pool.give(&self.srv, Task::new(&self.srv, &self.me, fd, sess, input, None));
            self.conns[fd].as_mut().unwrap().counted();
            return Next::Go;
        }
        let whole = input.len() >= 4 && rd32(&input) as usize == input.len();
        let (used, next) = self.consume(fd, &input, whole);
        let c = self.conns[fd].as_mut().unwrap();
        if used < input.len() {
            c.input = input;
            c.input.drain(..used);
        } else if let Next::Move(sess) = next {
            self.pool.give(&self.srv, Task::new(&self.srv, &self.me, fd, sess, input, None));
            return if self.conns[fd].as_mut().unwrap().counted() { Next::Go } else { Next::Close };
        } else {
            forget(&mut input);
            crate::base::spare::put(input);
        }
        if c.counted() { next } else { Next::Close }
    }
    pub(super) fn close(&mut self, fd: usize) {
        let Some(c) = &mut self.conns[fd] else { return };
        if c.sess.is_none() {
            // its command is still running: the descriptor must stay ours until that is over
            c.dead = true;
            c.gone.store(true, Relaxed);
            (c.out, c.sent) = (Vec::new(), 0);
            c.held.done();
            self.me.ep.remove(fd as Sock);
            return;
        }
        if let Line::Tls(s) = &mut c.line {
            s.bye(&c.sock);
        }
        self.srv.clients.leave(c.sess.as_ref().unwrap().id);
        self.conns[fd] = None;
        self.parked.retain(|p| *p != fd);
        self.asleep.retain(|p| *p != fd);
        let n = self.owed.len();
        self.owed.retain(|p| *p != fd);
        self.srv.bell.asleep.fetch_sub(n - self.owed.len(), SeqCst);
        self.calm.retain(|p| *p != fd);
        self.me.conns.fetch_sub(1, Relaxed);
    }
    pub(super) fn events(&mut self, fd: usize, ev: i32) {
        if self.me.ep.change(fd as Sock, ev, fd as u64).is_err() {
            self.close(fd);
        }
    }
    /// Takes in finished pool commands and lets go replies whose data is now on disk.
    fn woken(&mut self) {
        self.me.ep.hear();
        let moved = std::mem::take(&mut *self.me.moved.lock().unwrap());
        self.join(moved);
        // one by one: should the disk hold up this loop at one of them, a spare loop takes the rest
        let n = self.me.inbox.lock().unwrap().len();
        for _ in 0..n {
            let Some(b) = self.me.inbox.lock().unwrap().pop_front() else { break };
            self.land(b);
        }
        self.unpark();
    }
    /// Takes in one finished command.
    pub(super) fn land(&mut self, b: Back) {
        let c = self.conns[b.fd].as_mut().unwrap();
        c.has(b.sess);
        c.meet(&self.srv);
        c.bulky = b.bulky;
        let was = c.sleeps.take();
        self.away -= was.is_some() as usize;
        let held = was.as_ref().and_then(|w| w.held);
        if let Some(mut s) = b.sleeps.filter(|_| !b.close && !c.dead) {
            s.held = held.or(s.held);
            self.sleep(b.fd, s, was.map(|w| w.seen));
            return;
        }
        waits::released(&held);
        if b.close || c.dead {
            self.close(b.fd);
            return;
        }
        queue_held(&mut self.sends, &self.out, c, b.fd);
        let by = c.out.len() as isize;
        c.reply(b.out);
        c.wrote |= b.wrote;
        if c.wait == 0 && b.lsn > self.srv.db.log.synced() {
            self.parked.push(b.fd);
            c.park(b.tail);
            self.srv.db.log.ask_sync(b.lsn);
        }
        c.wait = c.wait.max(if b.lsn > self.srv.db.log.synced() { b.lsn } else { 0 });
        let go = c.wait == 0;
        if let Some(w) = b.owes {
            self.owe(b.fd, w, by);
        } else if go {
            self.drain(b.fd);
        }
    }
    /// Connections that are this loop's from now on.
    pub(super) fn join(&mut self, new: Vec<(usize, Box<Conn>)>) {
        for (fd, c) in new {
            if self.conns.len() <= fd {
                self.conns.resize_with(fd + 1, || None);
            }
            self.conns[fd] = Some(c);
            if self.me.ep.add(fd as Sock, IN, fd as u64).is_err() {
                self.close(fd);
            }
        }
    }
    /// Hands quiet connections to the loop with the fewest. New ones go there anyway, but when many clients leave and
    /// others come at the same moment, the counts they are placed by are out of date. `parts`: a spare loop hands over one of so many
    /// parts of what it has.
    pub(super) fn balance(&mut self, parts: Option<usize>) {
        let to = self.all.iter().filter(|w| !w.spare && !w.stuck.load(Relaxed)).min_by_key(|w| w.conns.load(Relaxed));
        let Some(to) = to.cloned() else { return };
        let mine = self.me.conns.load(Relaxed);
        let mut n = parts.map_or_else(|| mine.saturating_sub(to.conns.load(Relaxed)) / 2, |p| mine.div_ceil(p));
        if n == 0 {
            return;
        }
        for fd in 0..self.conns.len() {
            let Some(c) = self.conns[fd].take_if(|c| c.quiet()) else { continue };
            self.pass(&to, fd, c);
            n -= 1;
            if n == 0 {
                break;
            }
        }
        to.ring();
    }
}
