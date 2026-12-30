//! Loops without clients of their own, for the time that the disk holds up another one.
use crate::base::sys::Sock;
use crate::base::work;
use super::conn::{Conn, queue_held};
use super::pool::Back;
use super::{Lent, Loop, Reading, TICK, Worker};
use std::sync::atomic::Ordering::*;
use std::time::Instant;

/// After so many of them without a write they sleep.
const CALM: u32 = 50;
impl Loop {
    /// There are spare loops, and this is not one of them.
    pub(super) fn guarded(&self) -> bool {
        self.guard.is_none() && !self.sending && self.all.last().is_some_and(|w| w.spare)
    }
    /// Before something that the disk may hold up: lets the spare loops have the connections, should it take long. The one whose command
    /// runs stays, as its session is away.
    pub(super) fn lend(&mut self) -> bool {
        if !self.guarded() {
            return false;
        }
        let mut l = self.me.lent.lock().unwrap();
        *l = Lent { conns: std::mem::take(&mut self.conns), sends: std::mem::take(&mut self.sends), out: std::mem::take(&mut self.out), reads: std::mem::take(&mut self.reads) };
        drop(l);
        self.me.pushes.fetch_add(1, SeqCst);
        if !self.watched.load(SeqCst) && !self.watched.swap(true, SeqCst) {
            self.all.iter().filter(|w| w.spare).for_each(|w| w.ring());
        }
        true
    }
    /// After it. `lent`: what lend() said.
    pub(super) fn take_back(&mut self, lent: bool) {
        if lent {
            self.me.pushes.fetch_add(1, SeqCst);
            let mut l = self.me.lent.lock().unwrap();
            Lent { conns: self.conns, sends: self.sends, out: self.out, reads: self.reads } = std::mem::take(&mut *l);
            if self.me.stuck.load(Relaxed) {
                self.me.stuck.store(false, Relaxed);
                work::STUCK.store(false, Relaxed); // if another one is, the spare loops say so again
            }
        }
    }
    /// A spare loop's part, once in a [TICK]: takes over the clients of a loop that is stuck, but for those whose command it has begun,
    /// and gives them back when the disk works again.
    pub(super) fn guard(&mut self) {
        let Some(g) = &mut self.guard else { return };
        if g.last.elapsed() < TICK {
            return;
        }
        g.last = Instant::now();
        let (mut wrote, mut got) = (false, Taken::default());
        for (w, seen) in self.all.iter().zip(&mut g.seen).filter(|(w, _)| !w.spare) {
            let n = w.pushes.load(SeqCst);
            let same = std::mem::replace(seen, n) == n;
            wrote |= !same || n % 2 == 1;
            if same && n % 2 == 1 {
                got.from(w, n);
            }
        }
        g.calm = if wrote { 0 } else { g.calm + 1 };
        if g.calm > CALM && self.watched.load(SeqCst) {
            self.watched.store(false, SeqCst);
            // one that has begun since may have seen that they were awake
            if self.all.iter().zip(&g.seen).any(|(w, seen)| !w.spare && w.pushes.load(SeqCst) != *seen) {
                self.watched.store(true, SeqCst);
            }
        }
        let Taken { conns, back, reads, replies } = got;
        self.me.conns.fetch_add(conns.len(), Relaxed);
        self.reads.extend(reads.into_iter().map(|mut r| {
            r.job.worker = self.me.clone();
            r
        }));
        self.join(conns);
        replies.into_iter().for_each(|fd| self.drain(fd));
        back.into_iter().for_each(|b| self.land(b));
        if self.me.conns.load(Relaxed) > 0 && !self.all.iter().any(|w| w.stuck.load(Relaxed)) {
            // evenly to all of them
            (1..=self.all.iter().filter(|w| !w.spare).count()).rev().for_each(|parts| self.balance(Some(parts)));
        }
    }
}
/// What a spare loop has taken over from others.
#[derive(Default)]
struct Taken {
    conns: Vec<(usize, Box<Conn>)>,
    /// Commands of these that have come to their end on a pool thread, or wait for a read.
    back: Vec<Back>,
    reads: Vec<Reading>,
    /// Those of them that have a reply to send.
    replies: Vec<usize>,
}
impl Taken {
    /// Takes what can go on without the loop `w`, which has stood still since its `pushes` were `n`.
    fn from(&mut self, w: &Worker, n: u64) {
        let before = self.conns.len();
        let mut l = w.lent.lock().unwrap();
        if w.pushes.load(SeqCst) != n {
            return; // it has come back just now
        }
        w.stuck.store(true, Relaxed); // until it takes back what is left here
        work::STUCK.store(true, Relaxed);
        let Lent { conns, sends, out, reads } = &mut *l;
        for (fd, c) in conns.iter_mut().enumerate() {
            if let Some(c) = c.take_if(|c| c.quiet() && !sends.iter().any(|s| s.0 == fd)) {
                w.ep.remove(fd as Sock);
                self.conns.push((fd, c));
            }
        }
        // those with replies to commands that wrote nothing
        for fd in sends.iter().map(|s| s.0).collect::<Vec<_>>() {
            // while a command runs that only reads, `out` is with that
            if sends.iter().any(|s| s.0 == fd && (s.3 || s.2 > out.len())) {
                continue;
            }
            let free = |c: &mut Box<Conn>| c.sess.is_some() && c.sleeps.is_none() && c.owes.is_none() && c.wait == 0 && !c.turned && !c.dead;
            let Some(mut c) = conns.get_mut(fd).and_then(|c| c.take_if(free)) else { continue };
            queue_held(sends, out, &mut c, fd);
            w.ep.remove(fd as Sock);
            self.conns.push((fd, c));
            self.replies.push(fd);
        }
        // and those whose command has come to its end on a pool thread, or waits for a read
        let mut take = |fd: usize| {
            let free = |c: &mut Box<Conn>| c.sleeps.is_none() && c.owes.is_none() && c.wait == 0 && !c.dead;
            let c = if sends.iter().any(|s| s.0 == fd) { None } else { conns.get_mut(fd).and_then(|c| c.take_if(free)) };
            c.map(|c| {
                w.ep.remove(fd as Sock);
                self.conns.push((fd, c));
            })
        };
        let mut inbox = w.inbox.lock().unwrap();
        for b in std::mem::take(&mut *inbox) {
            match take(b.fd) {
                Some(()) => self.back.push(b),
                None => inbox.push_back(b),
            }
        }
        drop(inbox);
        for r in std::mem::take(reads) {
            match take(r.job.fd) {
                Some(()) => self.reads.push(r),
                None => reads.push(r),
            }
        }
        self.conns.append(&mut w.moved.lock().unwrap());
        let n = self.conns.len() - before;
        let had = w.conns.fetch_sub(n, Relaxed);
        debug_assert!(had >= n, "{had} connections, of which {n} left");
    }
}
