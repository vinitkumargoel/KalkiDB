//! One connection: how it talks, what it holds, and where its command is.
use crate::base::sys;
use crate::base::waits;
use crate::base::work::{Bulky, Mem};
use crate::commands::cmd::{MAX_STRANGER, Server, Session, Who};
use crate::commands::owed::{Owed, Tail};
use crate::network::news::{News, Waits};
use crate::network::passed::{self, Head};
use crate::network::tls::Secure;
use super::strangers::Entry;
use crate::network::unread::Unread;
use crate::types::bson::MAX_MSG;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// How a connection talks.
pub(super) enum Line {
    /// Nothing has arrived yet that would tell.
    New,
    Plain,
    Tls(Box<Secure>),
}
pub(super) struct Conn {
    /// Accounts for `out` while the client does not take it. Before `sock`, so that it goes first.
    pub(super) held: Unread,
    /// Its entry with those who have not said who they are, for as long as that is so. Before `sock` too.
    pub(super) stranger: Option<Entry>,
    /// Bytes it has sent that say nothing yet, such as a part of its TLS greeting.
    pub(super) early: usize,
    /// Someone who passes on connections is at the other end (--proxy), and may say first whose this is: what has come of that.
    pub(super) front: Option<Vec<u8>>,
    pub(super) sock: TcpStream,
    pub(super) line: Line,
    /// Away while a pool thread runs the connection's command.
    pub(super) sess: Option<Box<Session>>,
    pub(super) input: Vec<u8>,
    pub(super) out: Vec<u8>,
    pub(super) sent: usize,
    /// The reply in `out` waits for the log to be on disk up to here.
    pub(super) wait: u64,
    /// Since when it does, and for which command.
    pub(super) since: Option<Box<(Instant, Option<Tail>)>>,
    /// Events are switched off, because more input came while a command was running.
    pub(super) muted: bool,
    pub(super) dead: bool,
    /// `out` is a long reply, and the client has taken all of it so far as fast as it came.
    pub(super) bulky: Option<Bulky>,
    /// A command whose reply is in `out` has changed something.
    pub(super) wrote: bool,
    /// Accounts for `input`: a long message that never gets complete.
    pub(super) taken: Mem,
    /// `input` is a buffer that has been used before (spare), so that all of it takes memory, however little has arrived.
    pub(super) used: bool,
    /// It waits in `ready`.
    pub(super) turned: bool,
    /// A command that waits for news, and until when. Without `sess`: a pool thread looks again for it, and this keeps its place.
    pub(super) sleeps: Option<Box<Sleep>>,
    /// The last reply in `out` waits until other members have its write.
    pub(super) owes: Option<Box<Owed>>,
    /// The session's flag that tells a running command its client has left.
    pub(super) gone: Arc<AtomicBool>,
}
/// A command that waits for news: its message, for how long, and which.
pub(super) struct Sleep {
    pub(super) msg: Vec<u8>,
    pub(super) until: Instant,
    pub(super) news: News,
    /// It looks again then in any case.
    pub(super) look: Instant,
    /// Counts it, if any news will do.
    pub(super) _waits: Option<Waits>,
    /// Why it can't go on and since when, if that is no more than having nothing to tell.
    pub(super) held: waits::Held,
    /// The loop's count of its news when a pool thread took it to look again.
    pub(super) seen: u64,
}
impl Sleep {
    pub(super) fn new(srv: &Arc<Server>, msg: Vec<u8>, until: Instant, news: News) -> Box<Sleep> {
        let _waits = matches!(news, News::Any).then(|| Waits::new(srv));
        Box::new(Sleep { msg, until, look: news.look(until), news, _waits, held: waits::held(), seen: 0 })
    }
    /// Only news of the replica set counts, or none.
    pub(super) fn calm(&self) -> bool {
        matches!(self.news, News::Set | News::At(_))
    }
}
impl Conn {
    /// Its reply waits for the disk from now on, if it doesn't already.
    pub(super) fn park(&mut self, t: Option<Tail>) {
        self.since.get_or_insert_with(|| Box::new((Instant::now(), t)));
    }
    /// Has the session back after a command, and maybe with a message to go on with.
    pub(super) fn has(&mut self, mut sess: Box<Session>) {
        if let Some(m) = sess.next.take() {
            self.input.splice(..0, m);
        }
        self.sess = Some(sess);
    }
    /// A command of its has been handled. It is no stranger after that, or where there are users once it has signed in.
    pub(super) fn meet(&mut self, srv: &Server) {
        if self.stranger.is_some() && (!srv.auth || self.sess.as_ref().is_some_and(|s| !s.users.is_empty())) {
            self.stranger = None;
        }
    }
    /// Counts the input that waits here. False: the clients together have sent more than there is memory for.
    pub(super) fn counted(&mut self) -> bool {
        if let Some(e) = &self.stranger {
            let waits = !self.busy() && !self.turned && !(self.input.is_empty() && self.early == 0);
            e.has(self.input.len() + self.early, waits);
        }
        let whole = self.used && !self.input.is_empty();
        let fits = self.taken.input(if whole { self.input.capacity() } else { self.input.len() });
        if !fits {
            crate::base::report::say('W', "NETWORK", "closing a connection: there is too little memory left for the message it sends");
        }
        fits
    }
    /// Adds a reply.
    pub(super) fn reply(&mut self, out: Vec<u8>) {
        if self.out.is_empty() {
            self.out = out;
        } else {
            self.out.extend_from_slice(&out);
            crate::base::spare::put(out);
        }
    }
    /// Longest message taken from this client.
    pub(super) fn most(&self, srv: &Server) -> usize {
        if srv.auth && self.sess.as_ref().is_some_and(|s| s.users.is_empty()) { MAX_STRANGER } else { MAX_MSG }
    }
    /// Reads what has arrived into `v`, through `buf`. False: the client has closed the connection.
    pub(super) fn take(&mut self, srv: &Server, buf: &mut [u8], v: &mut Vec<u8>) -> io::Result<bool> {
        let n = self.sock.read(buf)?;
        if n == 0 {
            return Ok(false);
        }
        let whole;
        let mut p = &buf[..n];
        if let Some(mut had) = self.front.take() {
            had.extend_from_slice(p);
            match passed::head(&had) {
                Head::Part => {
                    self.early = had.len();
                    self.front = Some(had);
                    return Ok(true);
                }
                Head::Broken => return Ok(false),
                Head::None => {}
                Head::Whole(n, from) => {
                    had.drain(..n);
                    self.comes_from(srv, from);
                }
            }
            self.early = 0;
            whole = had;
            p = &whole;
            if p.is_empty() {
                return Ok(true);
            }
        }
        let n = p.len();
        if let Line::New = self.line {
            self.line = match (crate::network::tls::hello(p), &srv.tls) {
                (true, Some(t)) => Line::Tls(Box::new(Secure::new(t, p)?)),
                (true, None) => return Ok(false), // it would wait for an answer to its greeting
                (false, Some(t)) if t.mode() == 3 => return Ok(false),
                (false, _) => Line::Plain,
            };
        }
        let had = v.len();
        match &mut self.line {
            Line::Tls(s) => {
                if let Some(met) = s.take(&self.sock, p, srv.tls.as_ref().unwrap(), v)? {
                    // still here: no command can have run before the handshake was over
                    let sess = self.sess.as_mut().unwrap();
                    (sess.cert, sess.line) = (met.cert, met.bound);
                }
                self.early = if v.len() > had { 0 } else { self.early + n };
            }
            _ => v.extend_from_slice(p),
        }
        Ok(true)
    }
    /// The one at the other end passes it on from there.
    fn comes_from(&mut self, srv: &Server, from: Option<SocketAddr>) {
        let Some(sess) = &mut self.sess else { return };
        sess.local = false;
        let Some(from) = from else { return };
        let who = Arc::new(Who { addr: from.to_string(), ..Default::default() });
        srv.clients.known(sess.id, &who);
        (sess.who, sess.client) = (who, from.ip());
        self.stranger = self.stranger.take().map(|e| e.comes_from(from.ip()));
    }
    /// Sends as much of p as the client takes for now.
    pub(super) fn send(&mut self, p: &[u8]) -> io::Result<usize> {
        match &mut self.line {
            Line::Tls(s) => s.send(&self.sock, p),
            _ => self.sock.write(p),
        }
    }
    /// Encrypted bytes still wait for the socket.
    pub(super) fn unsent(&self) -> bool {
        matches!(&self.line, Line::Tls(s) if s.unsent())
    }
    /// Will the socket say at once that it takes more?
    pub(super) fn roomy(&self) -> bool {
        sys::takes_more(&self.sock)
    }
    /// Is the next thing it sends a part of its greeting?
    pub(super) fn greets(&self) -> bool {
        match &self.line {
            Line::New => true,
            Line::Plain => false,
            Line::Tls(s) => s.greets(),
        }
    }
    /// Has the other side closed? Looks without taking any input.
    pub(super) fn left(&self) -> bool {
        matches!(self.sock.peek(&mut [0]), Ok(0))
    }
    pub(super) fn busy(&self) -> bool {
        self.sess.is_none() || self.sleeps.is_some() || !self.out.is_empty() || self.unsent()
    }
    /// Between commands, with nothing half read or unsent.
    pub(super) fn quiet(&self) -> bool {
        !self.busy() && self.input.is_empty() && self.wait == 0 && !self.muted && !self.dead
    }
}
pub(super) fn would_block(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}
/// Moves what this round still holds back for a connection (`sends`, see Loop) to the end of its own output. Whoever adds to that
/// output, or sends it, has to do this first: a later reply would overtake these otherwise, and drain() would forget them.
pub(super) fn queue_held(sends: &mut Vec<(usize, usize, usize, bool)>, out: &[u8], c: &mut Conn, fd: usize) {
    sends.retain(|&(to, a, b, wrote)| {
        if to == fd {
            c.out.extend_from_slice(&out[a..b]);
            c.wrote |= wrote;
        }
        to != fd
    });
}
