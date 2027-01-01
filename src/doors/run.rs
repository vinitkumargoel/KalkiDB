//! Commands that a door runs for somebody: with the rights of a user, and to their end, as an event loop and the pool would together.
use super::web_server::Peer;
use crate::base::err::*;
use crate::base::{waits, work};
use crate::commands::auth;
use crate::commands::cmd::{Cx, Outcome, Server, Session, Who, handle, write_error};
use crate::commands::rights::On;
use crate::commands::status::Stats;
use crate::commands::owed::{self, Owed};
use crate::types::bson::*;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// A user who has signed in or shown a key: name and database, and the id.
pub type Known = ((String, String), [u8; 16]);

/// This machine, for what the server does by itself.
pub fn here() -> Peer {
    let ip = IpAddr::from([127, 0, 0, 1]);
    Peer { addr: "127.0.0.1:0".into(), client: ip, server: ip }
}
/// A session as if this user had signed in, for a program of this name.
pub fn session(srv: &Server, name: &str, peer: &Peer, user: Option<&Known>) -> Session {
    let about = doc(|o| {
        let a = o.begin_el(DOC, b"application");
        o.str("name", name);
        o.end(a);
    });
    let who = Arc::new(Who { addr: (&peer.addr[..]).into(), ..Default::default() });
    srv.clients.introduce(&who, &about);
    let (users, ids) = (user.iter().map(|u| u.0.clone()).collect(), user.iter().map(|u| u.1).collect());
    // no localhost exception here: the first user is made by dashboard::make_root alone
    Session { client: peer.client, server: peer.server, users, ids, ..Session::new(who, false, true) }
}
/// A session of the server itself, for the trail and the log of agents.
pub fn own_session(srv: &Server) -> Session {
    let mut s = session(srv, "KalkiDB agents", &here(), None);
    auth::be_member(&mut s);
    s
}
/// Does something with counters of its own, which then join those of the server.
pub fn counted<T>(srv: &Server, f: impl FnOnce(&Arc<Stats>) -> T) -> T {
    let stats = srv.thread_stats();
    let r = f(&stats);
    srv.retire(&stats);
    r
}
/// Runs a command to its end. None: it breaks the protocol.
pub fn command(srv: &Server, sess: &mut Session, body: &[u8]) -> Option<Vec<u8>> {
    counted(srv, |stats| command_while(srv, sess, stats, body, &|| true))
}
/// The same. Its reply, if it says that all went well.
pub fn ask(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<Vec<u8>> {
    match command(srv, sess, body) {
        Some(o) if get(&o, b"ok").is_some_and(|x| x.truthy()) => Ok(o),
        Some(o) => err(opt_int(&o, "code", 1) as i32, opt_str(&o, "errmsg").unwrap_or("")),
        None => bad("The server can't read this command"),
    }
}
/// The same for a change that must not be lost again: what too few members have confirmed has not gone well.
pub fn ask_surely(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<Vec<u8>> {
    ask(srv, sess, body).and_then(sure)
}
/// What a command has said, if enough members have confirmed it.
pub fn sure(r: Vec<u8>) -> Res<Vec<u8>> {
    match get(&r, b"writeConcernError") {
        Some(e) => err(opt_int(e.v, "code", 1) as i32, format!("This is done here, but not confirmed by enough members of the set, so it may be undone. Try again. ({})", opt_str(e.v, "errmsg").unwrap_or(""))),
        None => Ok(r),
    }
}
/// Does something with the rights that this session's user has now.
pub fn with_rights<T>(srv: &Server, sess: &mut Session, body: &[u8], db: &str, f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
    counted(srv, |stats| {
        Cx::own(srv, sess, stats, body, db, |cx| {
            cx.refresh()?;
            f(cx)
        })
    })
}
/// For a command that others make up: `f` runs them as whoever has sent it, and writes the reply. On a thread of its own, since they begin and
/// end as commands do.
pub fn as_sender(cx: &Cx, name: &str, f: impl FnOnce(&Server, &mut Session, &mut Vec<u8>) -> Res<()> + Send) -> Res<Vec<u8>> {
    let peer = Peer { addr: cx.sess.who.addr.to_string(), client: cx.sess.client, server: cx.sess.server };
    let mut sess = session(cx.srv, name, &peer, None);
    (sess.users, sess.ids) = (cx.sess.users.clone(), cx.sess.ids.clone());
    let (srv, mut o) = (cx.srv, vec![]);
    std::thread::scope(|s| s.spawn(|| f(srv, &mut sess, &mut o)).join()).unwrap_or_else(|_| bad("The command failed."))?;
    Ok(o)
}
/// Whoever may see users sees agents and API keys. The commands that change them ask for the right to change users.
pub fn may_see_users(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<()> {
    with_rights(srv, sess, body, "$external", |cx| cx.need(On::Db("$external"), "viewUser"))
}
/// Ends a reply that something has been put into: it went well, or the error takes the place of all since `at`.
pub fn end_reply(o: &mut Vec<u8>, at: usize, r: Res<()>) {
    match r {
        Ok(()) => o.f64("ok", 1.0),
        Err(e) => {
            o.truncate(at);
            write_error(&e, o);
        }
    }
}
/// Runs a command to its end, but one that waits is given up, with None, once `wanted` says no. A write that waits for other members is
/// done by then, and its reply says that they haven't confirmed it.
pub fn command_while(srv: &Server, sess: &mut Session, stats: &Stats, body: &[u8], wanted: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    const HEAD: usize = 21;
    let mut m = vec![0; HEAD];
    m[..4].copy_from_slice(&((HEAD + body.len()) as u32).to_le_bytes());
    m[12..16].copy_from_slice(&2013u32.to_le_bytes());
    m.extend_from_slice(body);
    let (mut until, mut held) = (None, None);
    loop {
        let mut o = vec![];
        waits::resume(&held);
        let r = handle(srv, sess, stats, &m, true, until, &mut o);
        drop(work::handed());
        if !matches!(r, Outcome::Later(..)) {
            waits::released(&held);
        }
        let (lsn, owes) = match r {
            Outcome::Done(l) => (l, None),
            Outcome::Owes(l, w) => (l, Some(w)),
            Outcome::Later(t, _) => {
                held = held.or(waits::held());
                std::thread::sleep(Duration::from_millis(20).min(t.saturating_duration_since(Instant::now())));
                if !wanted() {
                    waits::released(&held);
                    return None;
                }
                until = Some(t);
                continue;
            }
            Outcome::Offload | Outcome::Packs(..) | Outcome::Close => return None,
        };
        // nobody may hear of a write before it is safe
        srv.db.log.push();
        if lsn > srv.db.log.synced() {
            let start = Instant::now();
            srv.db.log.sync_past(lsn);
            owed::waited(waits::Why::Disk, start, owed::tail().as_ref(), owes.is_none());
        }
        if let Some(w) = owes {
            confirm(srv, &w, wanted, &mut o);
        }
        return Some(o.split_off(HEAD));
    }
}
/// Waits for the members that a write needs, and tells in its reply if they don't confirm it.
fn confirm(srv: &Server, w: &Owed, wanted: &dyn Fn() -> bool, o: &mut Vec<u8>) {
    let Some(r) = &srv.repl else { return };
    let done = loop {
        match r.settled(srv, w) {
            Some(r) => break r,
            None if w.until.is_some_and(|t| t <= Instant::now()) || srv.quit.load(Acquire) || !wanted() => break err(WRITE_CONCERN_TIMEOUT, "waiting for replication timed out"),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    owed::waited(waits::Why::Members, w.since, w.tail.as_ref(), true);
    if let Err(e) = done {
        w.fail(&e, o);
    }
}
