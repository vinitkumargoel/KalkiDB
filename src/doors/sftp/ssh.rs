//! Connections: who is let in, how many of them there may be, and the way of SFTP's messages between SSH and the thread that answers them.
use super::guest::Guest;
use super::talk::{ASKED, Talk};
use super::wire::MOST;
use crate::base::report;
use crate::base::threads::STACK;
use crate::base::work;
use crate::commands::admin::guesses::household;
use crate::commands::cmd::Server;
use crate::doors::limits::Meter;
use crate::doors::shares::Share;
use crate::doors::web_server::{Peer, lock};
use crate::network::passed::{self, Head};
use crate::network::proxies::Proxies;
use russh::server::{Auth, ChannelOpenHandle, Config, Handler, Msg, Session, start_stream};
use russh::{Channel, ChannelId, ChannelStream, Disconnect, Pty};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::time::{sleep, timeout};

/// Connections at a time that have not signed in: all, and from one address.
const MOST_NEW: usize = 128;
const MOST_NEW_EACH: usize = 32;
/// Those that have: all, and those of one key or user.
const MOST_IN: usize = 384;
const MOST_IN_EACH: usize = 96;
/// Sessions of SFTP, each with a thread: all, and those of one key or user. Each may come to need its stack beside what is counted, so there
/// are fewer of them on a small machine, and it doesn't matter what sets the limit there.
const SESSIONS: usize = 256;
const SESSIONS_EACH: usize = 64;
const SESSION: u64 = STACK as u64;
/// `has` are there now, and there is room for the stacks of `more`. A quarter of all is left to the other doors and the database,
/// and half of the rest to other keys.
fn sessions(machine: u64, has: usize, more: usize) -> (usize, usize) {
    let all = (machine / SESSION).clamp(16, SESSIONS as u64) as usize;
    let all = all.min((has.saturating_add(more) / 4 * 3).max(1));
    (all, SESSIONS_EACH.min((all / 2).max(1)))
}
/// Channels of one connection.
pub const CHANNELS: usize = 10;
/// So long has a program to sign in, and after that to begin a session.
const PATIENCE: Duration = Duration::from_secs(60);
/// So long has a tunnel to say where a connection comes from.
const GREETING: Duration = Duration::from_secs(5);
/// So long may it take to read an answer.
const SLOWEST: Duration = Duration::from_secs(300);
/// So much may a program ask ahead while it doesn't take the answers.
const AHEAD: usize = 4 << 20;
/// Answers go together up to this size.
const TOGETHER: usize = 64 << 10;

pub struct Door {
    srv: Arc<Server>,
    config: Arc<Config>,
    rt: Handle,
    /// What passes on connections, and has to say first on each where it comes from.
    proxies: Proxies,
    /// Connections passed on that have not said yet where they come from.
    asked: AtomicUsize,
    /// Those that have not signed in, by their address.
    new: Mutex<HashMap<IpAddr, usize>>,
    /// Those that have, by the id of their guest.
    known: Mutex<HashMap<String, usize>>,
    /// Sessions, by the id of their guest.
    sessions: Mutex<HashMap<String, usize>>,
}
impl Door {
    pub fn new(srv: Arc<Server>, config: Config, rt: Handle, proxies: Proxies) -> Door {
        Door { srv, config: Arc::new(config), rt, proxies, asked: AtomicUsize::new(0), new: Mutex::default(), known: Mutex::default(), sessions: Mutex::default() }
    }
}
/// One more under this name, if there may be one: so many of all names, and of this one. Nobody gets more than he leaves to others, so that
/// a few who take all they can get don't keep the next one out.
fn enter<K: std::hash::Hash + Eq>(all: &Mutex<HashMap<K, usize>>, k: K, most: usize, each: usize) -> bool {
    let mut all = lock(all);
    let left = most.saturating_sub(all.values().sum());
    if left == 0 || all.get(&k).is_some_and(|n| *n >= each.min(left)) {
        return false;
    }
    *all.entry(k).or_default() += 1;
    true
}
fn leave<K: std::hash::Hash + Eq>(all: &Mutex<HashMap<K, usize>>, k: &K) {
    let mut all = lock(all);
    if let Some(n) = all.get_mut(k) {
        *n -= 1;
        if *n == 0 {
            all.remove(k);
        }
    }
}

/// What a connection and its sessions know of each other.
struct Line {
    door: Arc<Door>,
    peer: Peer,
    /// It counts among the new ones.
    new: AtomicBool,
    /// Whose it is, once it counts as that.
    who: OnceLock<String>,
    /// Its sessions, and when the last one ended or it signed in.
    sessions: AtomicUsize,
    idle: Mutex<Instant>,
}
impl Line {
    /// It isn't a new one any more.
    fn old(&self) {
        if self.new.swap(false, AcqRel) {
            leave(&self.door.new, &household(self.peer.client));
        }
    }
    /// It is that guest's from now on. False: he has too many of them.
    fn known(&self, who: String) -> bool {
        self.old();
        *lock(&self.idle) = Instant::now();
        let ok = self.who.get().is_none() && enter(&self.door.known, who.clone(), MOST_IN, MOST_IN_EACH);
        if ok {
            _ = self.who.set(who);
        }
        ok
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        self.old();
        self.who.get().iter().for_each(|w| leave(&self.door.known, w));
    }
}

pub async fn accept(door: Arc<Door>, l: TcpListener) {
    loop {
        let Ok((sock, from)) = l.accept().await else {
            // (as when no more files can be open: some will be closed)
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        if door.srv.quit.load(Acquire) {
            return;
        }
        if crate::base::sys::scarce(&sock, 8) {
            continue;
        }
        let client = from.ip().to_canonical();
        if !door.proxies.has(client) {
            admit(&door, sock, from);
            continue;
        }
        if door.asked.fetch_add(1, AcqRel) >= MOST_NEW {
            door.asked.fetch_sub(1, AcqRel);
            continue;
        }
        let door = door.clone();
        tokio::spawn(async move {
            let mut sock = sock;
            let said = timeout(GREETING, sender(&mut sock)).await;
            door.asked.fetch_sub(1, AcqRel);
            match said {
                Ok(Some(real)) => admit(&door, sock, real.unwrap_or(from)),
                _ => untold(client),
            }
        });
    }
}
/// Lets a connection in that comes from there, if there is room.
fn admit(door: &Arc<Door>, sock: TcpStream, from: SocketAddr) {
    let client = from.ip().to_canonical();
    if !enter(&door.new, household(client), MOST_NEW, MOST_NEW_EACH) {
        return;
    }
    let server = sock.local_addr().map_or(client, |a| a.ip().to_canonical());
    let line = Arc::new(Line { door: door.clone(), peer: Peer { addr: from.to_string(), client, server }, new: AtomicBool::new(true), who: OnceLock::new(), sessions: AtomicUsize::new(0), idle: Mutex::new(Instant::now()) });
    tokio::spawn(serve(line, sock));
}
/// What a tunnel says of where a connection comes from, without a byte of what follows. Inside, None: from the tunnel itself. Outside: it
/// says nothing of the kind.
async fn sender(sock: &mut TcpStream) -> Option<Option<SocketAddr>> {
    let mut b = Vec::with_capacity(128);
    loop {
        match passed::head(&b) {
            Head::Part => b.push(sock.read_u8().await.ok()?),
            Head::Whole(_, from) => return Some(from),
            Head::None | Head::Broken => return None,
        }
    }
}
/// Tells the log that one of --sftpProxy doesn't say whose connections it brings.
fn untold(by: IpAddr) {
    static TOLD: LazyLock<Mutex<Meter>> = LazyLock::new(Mutex::default);
    if lock(&TOLD).tells() {
        report::say('W', "ACCESS", &format!("sftp: closed a connection from {by}, which --sftpProxy names: it did not begin with a header of the PROXY protocol (docs/tunnels.md)"));
    }
}
async fn serve(line: Arc<Line>, sock: TcpStream) {
    _ = sock.set_nodelay(true);
    let visitor = Visitor { line: line.clone(), guest: None, channels: HashMap::new() };
    let Ok(Ok((handle, session))) = timeout(PATIENCE, start_stream(line.door.config.clone(), sock, visitor)).await else { return };
    let watch = async {
        loop {
            sleep(ASKED).await;
            let idle = line.sessions.load(Acquire) == 0 && lock(&line.idle).elapsed() > PATIENCE;
            if idle || line.door.srv.quit.load(Acquire) {
                _ = timeout(ASKED, handle.disconnect(Disconnect::ByApplication, "Nothing was asked for.".into(), "en".into())).await;
                // (whoever doesn't take his leave is dropped)
                return sleep(ASKED).await;
            }
        }
    };
    tokio::select! {
        _ = session => {}
        () = watch => {}
    }
}

struct Visitor {
    line: Arc<Line>,
    guest: Option<Guest>,
    /// Those that have not said yet what they are for.
    channels: HashMap<ChannelId, Channel<Msg>>,
}
impl Visitor {
    /// Someone wants a shell, or a command to run.
    fn only_sftp(&mut self, id: ChannelId, session: &mut Session) -> Result<(), russh::Error> {
        self.channels.remove(&id);
        session.channel_success(id)?;
        session.extended_data(id, 1, &b"This server stores files. It speaks SFTP, and has no shell and no other commands.\r\n"[..])?;
        session.exit_status_request(id, 1)?;
        session.eof(id)?;
        session.close(id)
    }
}
impl Handler for Visitor {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, russh::Error> {
        let (srv, peer, user, password) = (self.line.door.srv.clone(), self.line.peer.clone(), user.to_string(), zeroize::Zeroizing::new(password.to_string()));
        // (it takes some milliseconds of a processor, which the other connections shall not wait for)
        let found = tokio::task::spawn_blocking(move || Guest::sign_in(&srv, &peer, &user, &password)).await;
        match found {
            Ok(Ok(g)) => {
                self.guest = Some(g).filter(|g| self.line.known(g.id()));
                Ok(Auth::Accept)
            }
            r => {
                if let Ok(Err(wait)) = r {
                    sleep(wait).await;
                }
                Ok(Auth::reject())
            }
        }
    }
    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), russh::Error> {
        if self.guest.is_none() {
            session.disconnect(Disconnect::TooManyConnections, "This key or user has too many connections here already.", "en")?;
        }
        Ok(())
    }
    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), russh::Error> {
        if self.guest.is_some() {
            self.channels.insert(channel.id(), channel);
            reply.accept().await;
        }
        Ok(())
    }
    async fn channel_close(&mut self, id: ChannelId, _: &mut Session) -> Result<(), russh::Error> {
        self.channels.remove(&id);
        Ok(())
    }
    async fn pty_request(&mut self, id: ChannelId, _: &str, _: u32, _: u32, _: u32, _: u32, _: &[(Pty, u32)], session: &mut Session) -> Result<(), russh::Error> {
        session.channel_failure(id)
    }
    async fn env_request(&mut self, id: ChannelId, _: &str, _: &str, session: &mut Session) -> Result<(), russh::Error> {
        session.channel_failure(id)
    }
    async fn x11_request(&mut self, id: ChannelId, _: bool, _: &str, _: &str, _: u32, session: &mut Session) -> Result<(), russh::Error> {
        session.channel_failure(id)
    }
    async fn shell_request(&mut self, id: ChannelId, session: &mut Session) -> Result<(), russh::Error> {
        self.only_sftp(id, session)
    }
    async fn exec_request(&mut self, id: ChannelId, _: &[u8], session: &mut Session) -> Result<(), russh::Error> {
        self.only_sftp(id, session)
    }
    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), russh::Error> {
        let (Some(guest), Some(channel)) = (self.guest.clone().filter(|_| name == "sftp"), self.channels.remove(&id)) else { return session.channel_failure(id) };
        let who = guest.id();
        let has = lock(&self.line.door.sessions).values().sum();
        let (all, each) = sessions(work::machine(), has, work::threads_to_come());
        if !enter(&self.line.door.sessions, who.clone(), all, each) {
            return session.channel_failure(id);
        }
        self.line.sessions.fetch_add(1, AcqRel);
        let place = Seat { line: self.line.clone(), who };
        let talk = Conversation { talk: Talk::new(guest), rt: self.line.door.rt.clone(), line: channel.into_stream(), over: false, ssh: session.handle(), id, share: super::HELD.of(place.who.clone()), _seat: place };
        // (when it can't begin, its place is given back)
        match std::thread::Builder::new().name("sftp session".into()).stack_size(STACK).spawn(move || {
            // (the end of a channel is told to the client by a task, and a task needs to know its runtime)
            let rt = talk.rt.clone();
            let _in = rt.enter();
            talk.hold()
        }) {
            Ok(_) => session.channel_success(id),
            Err(_) => session.channel_failure(id),
        }
    }
}
/// The place of a session among all.
struct Seat {
    line: Arc<Line>,
    who: String,
}
impl Drop for Seat {
    fn drop(&mut self) {
        leave(&self.line.door.sessions, &self.who);
        *lock(&self.line.idle) = Instant::now();
        self.line.sessions.fetch_sub(1, AcqRel);
    }
}

struct Conversation {
    talk: Talk,
    rt: Handle,
    line: ChannelStream<Msg>,
    /// No more messages will come.
    over: bool,
    ssh: russh::server::Handle,
    id: ChannelId,
    /// For what was asked ahead.
    share: Share,
    _seat: Seat,
}
impl Conversation {
    fn hold(mut self) {
        let well = self.messages();
        let (ssh, id, rt) = (self.ssh.clone(), self.id, self.rt.clone());
        if self.talk.ended {
            report::say('I', "ACCESS", &format!("sftp: closed a session of {} from {}: it was stopped, has expired, is gone or has another password", self.talk.guest.id(), self.talk.guest.peer.client));
            let bye = ssh.disconnect(Disconnect::ByApplication, "This key or user is not let in any more.".into(), "en".into());
            _ = rt.block_on(async { timeout(ASKED, bye).await });
            return;
        }
        let end = async {
            _ = ssh.exit_status_request(id, !well as u32).await;
            _ = ssh.eof(id).await;
            _ = ssh.close(id).await;
        };
        _ = rt.block_on(async { timeout(ASKED * 5, end).await });
    }
    /// Answers messages until the program has no more of them. False: something went wrong before that.
    fn messages(&mut self) -> bool {
        let (mut came, mut at, mut o) = (Vec::with_capacity(TOGETHER), 0, vec![]);
        loop {
            while let Some(m) = message(&came[at..]) {
                let Some(m) = m else { return false };
                at += 4 + m.len();
                if !self.talk.answer(m, &mut o) {
                    return false;
                }
                if o.len() >= TOGETHER && !self.send(&mut o, &mut came) {
                    return false;
                }
            }
            came.drain(..at);
            at = 0;
            if came.len() <= TOGETHER {
                came.shrink_to(TOGETHER * 2);
                self.share.set(0);
            }
            if !self.send(&mut o, &mut came) {
                return false;
            }
            if message(&came).is_some() {
                continue;
            }
            if self.over {
                return came.is_empty();
            }
            came.reserve(TOGETHER);
            match self.rt.block_on(async { timeout(ASKED, self.line.read_buf(&mut came)).await }) {
                Ok(Ok(0)) => return came.is_empty(),
                Ok(Ok(_)) => {}
                Ok(Err(_)) => return false,
                // nothing has come: is he still welcome?
                Err(_) => _ = self.talk.stay_now_and_then(),
            }
            if self.talk.ended || self.talk.guest.srv.quit.load(Acquire) {
                return false;
            }
        }
    }
    /// Sends the answers. What comes meanwhile goes into `came`: where that waited, the whole connection would stand still, and with it the
    /// word of the other side that it has room for more of the answers.
    fn send(&mut self, o: &mut Vec<u8>, came: &mut Vec<u8>) -> bool {
        if o.is_empty() {
            return true;
        }
        let (mut from, mut to) = tokio::io::split(&mut self.line);
        let (over, rt, share) = (&mut self.over, &self.rt, &mut self.share);
        let both = async {
            let mut write = std::pin::pin!(to.write_all(o));
            loop {
                // (without room for more it waits, which ends when the other side takes its answers, or after a while)
                let more = !*over && came.len() < AHEAD && (came.len() < TOGETHER || share.set(came.len() * 2));
                tokio::select! {
                    sent = &mut write => return sent.is_ok(),
                    n = from.read_buf(came), if more => match n {
                        Ok(0) => *over = true,
                        Ok(_) => {}
                        Err(_) => return false,
                    },
                }
            }
        };
        let r = rt.block_on(async { timeout(SLOWEST, both).await }).unwrap_or(false);
        o.clear();
        // (an answer with content is large, and most have none)
        o.shrink_to(TOGETHER);
        r
    }
}
/// The first message in there, if all of it has come. Some(None): it is longer than any may be, or has nothing in it.
fn message(b: &[u8]) -> Option<Option<&[u8]>> {
    let n = u32::from_be_bytes(b.get(..4)?.try_into().ok()?) as usize;
    if n == 0 || n > MOST { Some(None) } else { b.get(4..4 + n).map(Some) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sessions_by_memory() {
        let any = |machine| sessions(machine, 3, usize::MAX);
        assert_eq!([any(0), any(512 << 20), any(1 << 30), any(u64::MAX)], [(16, 8), (32, 16), (64, 32), (256, 64)]);
    }
    #[test]
    fn one_key_leaves_stacks_to_others() {
        // (room for so many stacks in all)
        let mut has = [0, 0, 0];
        for (key, gets) in [(0, 7), (1, 7), (2, 1)] {
            while {
                let n = has.iter().sum::<usize>();
                let (all, each) = sessions(1 << 30, n, 20 - n);
                n < all && has[key] < each
            } {
                has[key] += 1;
            }
            assert_eq!(has[key], gets);
        }
    }
    #[test]
    fn messages_are_taken_apart() {
        assert_eq!([message(&[]), message(&[0, 0, 0]), message(&[0, 0, 0, 2, 9])], [None, None, None]);
        assert_eq!(message(&[0, 0, 0, 2, 9, 8, 7]), Some(Some(&[9u8, 8][..])));
        assert_eq!([message(&[0; 4]), message(&[255; 4])], [Some(None), Some(None)]);
    }
    #[test]
    fn there_is_a_place_for_the_next_one() {
        let all = Mutex::new(HashMap::new());
        let got: Vec<usize> = (0..8).map(|k| (0..999).take_while(|_| enter(&all, k, MOST_IN, MOST_IN_EACH)).count()).collect();
        assert_eq!(got, [96, 96, 96, 48, 24, 12, 6, 3]);
    }
    #[test]
    fn places_are_given_back() {
        let all = Mutex::new(HashMap::new());
        assert!(enter(&all, 1, 3, 2) && enter(&all, 1, 3, 2) && !enter(&all, 1, 3, 2) && enter(&all, 2, 3, 2) && !enter(&all, 3, 3, 2));
        leave(&all, &1);
        assert!(enter(&all, 3, 3, 2));
        (0..5).for_each(|k| (0..2).for_each(|_| leave(&all, &k)));
        assert!(lock(&all).is_empty());
    }
}
