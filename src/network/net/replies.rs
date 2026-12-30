//! How replies leave: writes go to the files first, and replies that tell of them wait for the disk.
use crate::base::sys::{IN, OUT};
use crate::base::waits::Why;
use crate::commands::owed;
use crate::storage::log;
use crate::types::bson::rd32;
use super::conn::would_block;
use super::round::Next;
use super::{BACKLOG, Loop};
use std::io::ErrorKind;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Bytes of a long reply to send before others have their turn.
const PIECE: usize = 1 << 20;
/// What the reply of a command that has just run waits for: while the disk is slow, a write waits for all that has been written.
pub(super) fn written_up_to(log: &log::Log, wrote: bool, lsn: u64) -> u64 {
    if wrote && log.lags() { lsn.max(log.written()) } else { lsn }
}
/// A flush that takes longer is not for a network thread, for a while.
const SLOW: Duration = Duration::from_millis(2);
const REST: Duration = Duration::from_secs(1);
/// Flushes for one of few connections. Waking the thread that does it for many costs a client that writes alone more than it
/// gains. The others wait meanwhile, so a slow disk is left to that thread.
pub(super) fn sync_alone(log: &log::Log, slow: &mut Option<Instant>) {
    let t = Instant::now();
    if slow.is_none_or(|s| s <= t) {
        log.sync_soon(SLOW);
        owed::waited(Why::Disk, t, owed::tail().as_ref(), true);
        *slow = (t.elapsed() > SLOW).then(|| t + REST);
    }
}
impl Loop {
    /// Hands all writes to the files before anyone is told of them. False: the disk stands still. Then the replies to writes
    /// have to wait, but not the others.
    pub(super) fn push(&mut self) -> bool {
        if self.srv.db.log.all_pushed() {
            return true;
        }
        let lent = self.lend();
        if !lent {
            self.me.pushes.fetch_add(1, Relaxed);
        }
        let done = self.srv.db.log.push_soon();
        if !lent {
            self.me.pushes.fetch_add(1, Relaxed);
        }
        self.take_back(lent);
        done
    }
    /// Keeps a connection's replies until the disk has all that has been written.
    pub(super) fn park(&mut self, fd: usize) {
        let log = &self.srv.db.log;
        let upto = log.written();
        self.conns[fd].as_mut().unwrap().wait = upto;
        self.parked.push(fd);
        log.ask_sync(upto);
    }
    pub(super) fn unpark(&mut self) {
        if self.parked.is_empty() {
            return;
        }
        let safe = self.srv.db.log.synced();
        if self.srv.db.log.gone() {
            // these writes will not get on disk, and their replies say that they are
            let lost: Vec<usize> = self.parked.iter().copied().filter(|&fd| self.conns[fd].as_ref().is_some_and(|c| c.wait > safe)).collect();
            lost.into_iter().for_each(|fd| self.close(fd));
        }
        let mut go = vec![];
        self.parked.retain(|&fd| match &self.conns[fd] {
            Some(c) if c.wait <= safe => {
                go.push(fd);
                false
            }
            c => c.is_some(),
        });
        for fd in go {
            let c = self.conns[fd].as_mut().unwrap();
            (c.wait, c.wrote) = (0, false);
            if let Some(s) = c.since.take() {
                owed::waited(Why::Disk, s.0, s.1.as_ref(), c.owes.is_none());
            }
            self.drain(fd);
        }
    }
    /// Sends what is ready, and once all has gone takes up the connection's waiting input.
    pub(super) fn drain(&mut self, fd: usize) {
        let mut sent = 0;
        loop {
            let pushed = self.push();
            let Some(c) = &mut self.conns[fd] else { return };
            if c.owes.is_some() {
                return; // settle() goes on from here
            }
            if c.wrote && !pushed {
                return self.park(fd);
            }
            c.wrote = false;
            while c.sent < c.out.len() || c.unsent() {
                let out = std::mem::take(&mut c.out);
                // while the socket has room this goes on in the next round; without, the client is slow
                let pause = sent >= PIECE && c.roomy();
                let r = if pause { Err(ErrorKind::WouldBlock.into()) } else { c.send(&out[c.sent..out.len().min(c.sent + PIECE)]) };
                c.out = out;
                match r {
                    Ok(n) => {
                        c.sent += n;
                        sent += n;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) if would_block(&e) => {
                        c.muted = true; // wants its reading switched on again afterwards
                        if !pause {
                            c.bulky = None; // others need not wait for a slow client
                            c.held.keep(&c.sock, c.out.capacity());
                        }
                        return self.events(fd, OUT);
                    }
                    Err(_) => return self.close(fd),
                }
            }
            crate::base::spare::put(std::mem::take(&mut c.out));
            c.sent = 0;
            c.bulky = None;
            c.held.done();
            if c.muted {
                c.muted = false;
                self.events(fd, IN);
            }
            let Some(c) = &self.conns[fd] else { return };
            if c.turned || c.input.len() < 16 || c.sess.is_none() || c.sleeps.is_some() || c.input.len() < rd32(&c.input) as usize {
                return;
            }
            let mark = self.out.len();
            if let Next::Close = self.again(fd) {
                return self.close(fd);
            }
            // its reply goes out right here, in order
            let mut wrote = false;
            self.sends.retain(|s| {
                wrote |= s.0 == fd && s.3;
                s.0 != fd
            });
            let c = self.conns[fd].as_mut().unwrap();
            if self.out.len() > mark {
                c.out.extend_from_slice(&self.out[mark..]);
                self.out.truncate(mark);
                c.wrote |= wrote;
            }
            if c.wait > 0 || c.owes.is_some() || c.sess.is_none() && c.out.is_empty() {
                return;
            }
        }
    }
    /// Sends the replies of this round.
    pub(super) fn flush(&mut self) {
        while !self.sends.is_empty() {
            let pushed = self.push(); // one write for all of them
            self.sending = true;
            for (fd, a, b, wrote) in std::mem::take(&mut self.sends) {
                let Some(c) = self.conns[fd].as_mut() else { continue };
                if wrote && !pushed {
                    c.out.extend_from_slice(&self.out[a..b]);
                    c.wrote = true;
                    if c.wait == 0 {
                        self.park(fd);
                    }
                    continue;
                }
                let w = if c.out.is_empty() {
                    match c.send(&self.out[a..b]) {
                        Ok(w) => w,
                        Err(e) if would_block(&e) => 0,
                        Err(_) => {
                            self.close(fd);
                            continue;
                        }
                    }
                } else {
                    0
                };
                if w < b - a || c.unsent() {
                    crate::base::spare::room(&mut c.out, b - a - w);
                    c.out.extend_from_slice(&self.out[a + w..b]);
                    c.muted = true;
                    // many clients that do not read must not fill the memory
                    c.held.keep(&c.sock, c.out.capacity());
                    self.events(fd, OUT);
                } else if b - a > BACKLOG {
                    self.drain(fd); // messages held back for this reply can go on
                }
            }
            self.sending = false;
        }
        self.out.clear();
        if self.out.capacity() > 4 << 20 {
            crate::base::spare::put(std::mem::take(&mut self.out));
        }
    }
}
