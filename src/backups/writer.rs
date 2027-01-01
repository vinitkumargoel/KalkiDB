//! Which of several members saves the changes.
use crate::backups::archive::{WHOLE, whole_of, writer_of};
use crate::backups::changes::At;
use crate::backups::cluster::shards_known;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::member::{get_stamp, put_stamp};
use crate::types::bson::*;
use std::io;
use std::time::{Duration, Instant};

/// Tests can't wait so long.
const QUICK: bool = cfg!(feature = "tiny-segments");
/// How often the writer says that it is there, and how long another member waits without a word from it before it takes over.
const SIGN: Duration = Duration::from_secs(if QUICK { 1 } else { 20 });
const SILENT: Duration = Duration::from_secs(if QUICK { 4 } else { 90 });
/// Whoever takes over sees after this time whether another one has done so too. The last one has it.
pub(super) const SURE: Duration = Duration::from_millis(if QUICK { 300 } else { 2000 });
/// Stands for what can't be read.
const DAMAGED: &str = "damaged";
/// What this member calls itself in the archive: its address in the set, which no other member has. (Several machines may well have the
/// same host name, as copies of one have.)
pub(super) fn own_name(srv: &Server) -> String {
    srv.repl.as_ref().and_then(|r| r.own_address()).unwrap_or_else(|| srv.host())
}
/// Which of several members writes. All can be started with the same option.
#[derive(Default)]
pub(super) struct Writer {
    /// The other one that does, and what it last wrote, since when.
    host: String,
    seen: Vec<u8>,
    since: Option<Instant>,
    signed: Option<Instant>,
    me: bool,
}
impl Writer {
    /// The one that saves the changes, if it is not this member.
    pub(super) fn other(&self) -> &str {
        &self.host
    }
    /// Is it this member's turn? It takes over from one that has been silent for too long.
    pub(super) fn is_me(&mut self, srv: &Server, at: &mut At, primary: bool) -> Res<bool> {
        if self.signed.is_some_and(|t| t.elapsed() < SIGN) {
            return Ok(self.me);
        }
        let d = match at.archive.vault.get_doc(&writer_of(&at.line)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            // Nobody can be read from it. If another one is there it writes it anew before long, and else this one does
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                if self.since.is_none() || !opt_bool(&self.seen, DAMAGED, false) {
                    say('W', "BACKUP", &format!("{e}. It only says which member saves the changes, and is written anew"));
                }
                doc(|o| o.bool(DAMAGED, true))
            }
            r => r?,
        };
        let host = opt_str(&d, "host").unwrap_or("");
        if host == own_name(srv) {
            self.me = true;
            return Ok(true);
        }
        if d != self.seen || self.since.is_none() {
            (self.host, self.seen, self.since) = (host.into(), d, Some(Instant::now()));
        }
        // a secondary has more time for it, so the primary leaves it to one
        let most = if self.seen.is_empty() { Duration::ZERO } else { SILENT } + if primary { SIGN } else { Duration::ZERO };
        self.me = self.since.unwrap().elapsed() >= most;
        if self.me {
            // It has yet to see which files are there. All that the changes name was, unless the other one said that it was behind
            at.whole = (!self.seen.is_empty()).then(|| whole_of(&self.seen).unwrap_or_else(|| get_stamp(&self.seen, "end")));
            self.write(srv, at, 0)?;
            // Another one may have thought the same just now, above all when a backup begins. Both would send all files, until they notice
            std::thread::sleep(SURE);
            let d = at.archive.vault.get_doc(&writer_of(&at.line))?;
            let host = opt_str(&d, "host").unwrap_or("");
            if host != own_name(srv) {
                (self.host, self.seen, self.since, self.me) = (host.into(), d, Some(Instant::now()), false);
                return Ok(false);
            }
            say('I', "BACKUP", "this member saves the changes of the replica set from now on");
        }
        Ok(self.me)
    }
    /// Says now and then that this member is there, and up to when everything is saved.
    pub(super) fn sign(&mut self, srv: &Server, at: &At, upto: i64) -> Res<()> {
        if self.signed.is_none_or(|t| t.elapsed() >= SIGN) || crate::base::stop::stopped() {
            self.write(srv, at, upto)?;
        }
        Ok(())
    }
    /// Has the next sign() say something, however short ago the last one was.
    pub(super) fn forget(&mut self) {
        self.signed = None;
    }
    /// Says it now. `upto` 0: as it was.
    pub(super) fn write(&mut self, srv: &Server, at: &At, upto: i64) -> Res<()> {
        let upto = if upto == 0 { at.archive.told(&at.line) } else { upto };
        let d = doc(|o| {
            o.str("host", &own_name(srv));
            o.date("upto", upto);
            put_stamp(o, "end", &at.done);
            if let Some(w) = &at.whole {
                put_stamp(o, WHOLE, w);
            }
            shards_known(o, &srv.db);
        });
        at.archive.vault.put_doc(&writer_of(&at.line), &d)?;
        self.signed = Some(Instant::now());
        Ok(())
    }
}
