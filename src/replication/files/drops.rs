//! Content that the primary has let go of goes on the other members too, within seconds: a file that is replaced again and again would fill
//! their disks before the sweep comes by (doors/files/tend.rs), which finds what is missed here, as when a member is away.
//!
//! The primary drops blobs once a majority has the change that no card names them after. Another member may still have the old card, so it
//! waits until it has all that the primary had then, and knows that nobody can take that back.
//!
//! With `--backupTo` the members are told just the same, but all of it waits (waiting.rs), as a rule for the sweep, which takes an hour or two: the
//! member that saves the changes may have been away and still has to fetch what they name, also if it has been replaced since. And when it is lost,
//! another one goes on, which needs the same.
use super::{ANSWER, SOON, Shared, id_of};
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::replication::commands::repl;
use crate::replication::role::Role;
use crate::storage::blobs::Id;
use crate::types::bson::*;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// So many are told at a time, and so many are remembered at most. The sweep finds the others.
const AT_ONCE: usize = 10_000;
const MOST: usize = 500_000;
/// How long the thread that tells of them stays when there are none.
const IDLE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Drops {
    /// What the others are to be told of.
    tell: Vec<Id>,
    /// Somebody is there who does it.
    teller: bool,
    /// What the primary has told of: what this member has to have first, and the blobs. How many these are in all.
    wait: VecDeque<(u64, Vec<Id>)>,
    waiting: usize,
}

/// The primary has let these blobs go, after a majority had the change that made them useless.
pub fn dropped(srv: &Arc<Server>, ids: &[Id]) {
    let Some(r) = srv.repl.as_ref().filter(|r| r.several() && !ids.is_empty()) else { return };
    let mut d = r.files.drops.lock().unwrap();
    let room = MOST.saturating_sub(d.tell.len()).min(ids.len());
    d.tell.extend_from_slice(&ids[..room]);
    if d.teller {
        r.files.dropped.notify_one();
        return;
    }
    let srv = srv.clone();
    let run = move || srv.repl.as_ref().unwrap().files.tell_drops(&srv);
    d.teller = std::thread::Builder::new().name("files".into()).stack_size(1 << 20).spawn(run).is_ok();
}
/// _filesDrop: the primary has let go of these blobs, when its log was so far.
pub(in crate::replication) fn told(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let Some(at) = get(cx.body, b"at").filter(|t| t.t == TS).map(|t| rd64(t.v)) else { return bad("_filesDrop needs a time") };
    let ids: Vec<Id> = cx.arg.items().filter_map(|i| id_of(&i)).collect();
    let mut d = r.files.drops.lock().unwrap();
    if d.waiting + ids.len() <= MOST {
        d.waiting += ids.len();
        d.wait.push_back((at, ids));
    }
    Ok(())
}
/// Lets go of what the primary has told of, as far as this member has come. Called every second or so.
pub fn drop_told(srv: &Arc<Server>) {
    let Some(r) = srv.repl.as_ref() else { return };
    if r.files.drops.lock().unwrap().wait.is_empty() || !matches!(r.lock().role, Role::Primary | Role::Secondary) {
        return;
    }
    let far = srv.db.committed().min(srv.db.log.last().ts);
    let ready: Vec<Id> = {
        let mut d = r.files.drops.lock().unwrap();
        let (now, later): (VecDeque<_>, VecDeque<_>) = d.wait.drain(..).partition(|w| w.0 <= far);
        d.wait = later;
        let ready: Vec<Id> = now.into_iter().flat_map(|w| w.1).collect();
        d.waiting -= ready.len();
        ready
    };
    if srv.db.blobs.is_heir() {
        return super::waiting::add(srv, &ready); // (they may be needed for the backup yet)
    }
    srv.db.blobs.remove(&ready);
}
impl Shared {
    fn tell_drops(&self, srv: &Server) {
        let r = srv.repl.as_ref().unwrap();
        let mut d = self.drops.lock().unwrap();
        while !srv.quit.load(Acquire) {
            if d.tell.is_empty() {
                let (g, _) = self.dropped.wait_timeout_while(d, IDLE, |d| d.tell.is_empty()).unwrap();
                d = g;
                if d.tell.is_empty() {
                    break;
                }
                // (those of many small files go together)
                drop(d);
                std::thread::sleep(SOON * 4);
                d = self.drops.lock().unwrap();
            }
            let n = d.tell.len().min(AT_ONCE);
            let ids: Vec<Id> = d.tell.drain(..n).collect();
            drop(d);
            // (what made them useless is in the log up to here, and other changes maybe)
            let at = srv.db.log.last().ts;
            let body = doc(|o| {
                o.raw(ARRAY, b"_filesDrop", &V::array(ids.iter().map(|i| V::new(OID, i))).b);
                o.raw(TS, b"at", &at.to_le_bytes());
                o.str("$db", "admin");
            });
            for host in r.holders(None) {
                // (one that doesn't get it finds them in the sweep)
                _ = self.ask(&host, &body, ANSWER, &|| r.is_up(&host) && !srv.quit.load(Acquire));
            }
            d = self.drops.lock().unwrap();
        }
        d.teller = false;
    }
}
