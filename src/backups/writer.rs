//! Which of several members saves the changes.
use crate::backups::changes::At;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::member::put_stamp;
use crate::types::bson::*;
use std::io::{self};
use std::time::{Duration, Instant};

/// Tests can't wait so long.
pub(super) const QUICK: bool = cfg!(feature = "tiny-segments");
/// How often the writer says that it is there, and how long another member waits without a word from it before it takes over.
pub(super) const SIGN: Duration = Duration::from_secs(if QUICK { 1 } else { 20 });
pub(super) const SILENT: Duration = Duration::from_secs(if QUICK { 4 } else { 90 });
/// Which of several members writes. All can be started with the same option.
#[derive(Default)]
pub(super) struct Writer {
    /// The other one that does, and what it last wrote, since when.
    pub(super) host: String,
    pub(super) seen: Vec<u8>,
    pub(super) since: Option<Instant>,
    pub(super) signed: Option<Instant>,
    pub(super) me: bool,
}
impl Writer {
    pub(super) fn mine(&mut self, srv: &Server, at: &At, primary: bool) -> Res<bool> {
        if self.signed.is_some_and(|t| t.elapsed() < SIGN) {
            return Ok(self.me);
        }
        let name = format!("lines/{}/writer", at.line);
        let d = match at.archive.vault.get_doc(&name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            r => r?,
        };
        let host = opt_str(&d, "host").unwrap_or("");
        if host == srv.host() {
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
            say('I', "BACKUP", "this member saves the changes of the replica set from now on");
            self.write(srv, at, 0)?;
        }
        Ok(self.me)
    }
    pub(super) fn sign(&mut self, srv: &Server, at: &At, upto: i64) -> Res<()> {
        if self.signed.is_none_or(|t| t.elapsed() >= SIGN) || crate::base::stop::stopped() {
            self.write(srv, at, upto)?;
        }
        Ok(())
    }
    pub(super) fn write(&mut self, srv: &Server, at: &At, upto: i64) -> Res<()> {
        let upto = if upto == 0 { at.archive.told(&at.line) } else { upto };
        let d = doc(|o| {
            o.str("host", &srv.host());
            o.date("upto", upto);
            put_stamp(o, "end", &at.done);
        });
        at.archive.vault.put_doc(&format!("lines/{}/writer", at.line), &d)?;
        self.signed = Some(Instant::now());
        Ok(())
    }
}
