//! What a member must still know after a restart: the file `replset` in its data directory.
use crate::replication::config::Config;
use crate::storage::log::MINDS;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::io;
use std::path::Path;

/// What the next start does with the data that is here, before a member copies everything from another. The numbers are in the file.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Copying {
    /// It is the member's own.
    #[default]
    No = 0,
    /// The copy has yet to begin: what is here is moved aside.
    Aside = 1,
    /// It is half a copy, and is deleted.
    Half = 2,
}
/// What must survive a restart. On disk before anyone is told.
#[derive(Default, Clone)]
pub struct Kept {
    pub config: Option<Config>,
    pub term: i64,
    /// The member voted for in that term.
    pub vote: Option<i64>,
    /// Counts rollbacks.
    pub(super) rollbacks: i64,
    /// Everything newer than this optime has to go at the next start.
    pub cut: Option<u64>,
    /// The data here is to go before the next start, as the first copy takes its place.
    pub copying: Copying,
    /// Where the first copy ended, until a majority has everything up to there. The documents were copied as they were at
    /// some time before that, so this member can't go back to an earlier place.
    pub copied: Option<u64>,
    /// How many first copies have begun since one came to its end.
    pub(super) tries: i64,
    /// It has been primary since then, so what it has may be nowhere else.
    pub led: bool,
    /// The data here was lost and copied anew, or is an older copy of the folder, so that this member may have confirmed what it doesn't have. It
    /// gives no vote on its own word until a primary has shown that it has everything.
    pub unsure: bool,
    /// Members that were added and have not taken over the set's configuration yet.
    pub strangers: Vec<String>,
    /// What replSetResizeOplog has set: megabytes and hours.
    pub(super) size: Option<i64>,
    pub(super) hours: Option<f64>,
    /// The set has had a configuration that was forced, for which no majority was asked: that is how a copy of a member begins a set of its own.
    pub(super) forced: bool,
}
impl Kept {
    pub(super) fn read(path: &Path) -> io::Result<Kept> {
        let b = match std::fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Kept { rollbacks: 1, ..Default::default() }),
            r => r?,
        };
        let Some(d) = crate::storage::store::sealed(&b) else { return Err(io::Error::other("replset: the file is damaged")) };
        let config = match get(d, b"config") {
            Some(c) => Some(Config::stored(c.v).map_err(|e| io::Error::other(format!("replset: {}", e.msg)))?),
            None => None,
        };
        let has_config = config.as_ref().is_some_and(|c| c.members.len() > 1);
        Ok(Kept {
            config,
            term: opt_int(d, "term", 0),
            vote: get(d, b"vote").and_then(|v| v.as_i64()),
            rollbacks: opt_int(d, "rollbacks", 1),
            cut: get(d, b"cut").and_then(|v| v.as_i64()).map(|c| c as u64),
            size: get(d, b"size").and_then(|v| v.as_i64()),
            hours: get(d, b"hours").map(|v| v.as_f64()),
            copying: [Copying::No, Copying::Half].into_iter().find(|c| *c as i64 == opt_int(d, "copying", 0)).unwrap_or(Copying::Aside),
            copied: get(d, b"copied").and_then(|v| v.as_i64()).map(|c| c as u64),
            tries: opt_int(d, "tries", 0),
            led: opt_bool(d, "led", false),
            unsure: opt_bool(d, "unsure", false) || has_config && Kept::copied_folder(path, d),
            strangers: get(d, b"strangers").iter().flat_map(|a| a.items()).filter_map(|h| h.as_str().map(str::to_string)).collect(),
            forced: opt_bool(d, "forced", false),
        })
    }
    /// Was the folder put here by somebody who copied it from elsewhere, or restored it? Then it has other files than the one that this was written
    /// in, and they are younger.
    fn copied_folder(path: &Path, d: &[u8]) -> bool {
        let (Some(at), Some(was)) = (get(d, b"at").and_then(|v| v.as_i64()), get(d, b"lock").and_then(|v| v.as_i64())) else { return false };
        let copied = file_id(&path.with_file_name("lock")).is_some_and(|now| now.0 != was) && file_id(path).is_some_and(|f| f.1 > at + 2000);
        if copied {
            eprintln!("replication: this folder was copied here. The member gives no vote of its own until it has all that the primary has, as it may be older than what the member once confirmed");
        }
        copied
    }
    /// Has the next start begin with a new copy of everything. What is here is moved aside if somebody may miss it.
    pub(super) fn copy_again(&mut self, keep: bool) {
        (self.copying, self.copied, self.cut) = (if keep { Copying::Aside } else { Copying::Half }, None, None);
    }
    /// Sets how much of the oplog the database keeps.
    pub(super) fn limit(&self, db: &Db) {
        self.size.iter().for_each(|&n| db.keep_oplog((n as u64) << 20));
        self.hours.iter().for_each(|&h| db.keep_seconds((h * 3600.0) as u64));
    }
    pub(super) fn write(&self, path: &Path) -> io::Result<()> {
        let d = doc(|o| {
            if let Some(c) = &self.config {
                o.doc("config", &c.to_doc());
            }
            o.i64("term", self.term);
            if let Some(v) = self.vote {
                o.i64("vote", v);
            }
            o.i64("rollbacks", self.rollbacks);
            if let Some(c) = self.cut {
                o.i64("cut", c as i64);
            }
            if self.copying != Copying::No {
                o.i64("copying", self.copying as i64);
            }
            if let Some(c) = self.copied {
                o.i64("copied", c as i64);
                o.bool("led", self.led);
            }
            if self.tries != 0 {
                o.i64("tries", self.tries);
            }
            if self.unsure {
                o.bool("unsure", true);
            }
            if !self.strangers.is_empty() {
                o.raw(ARRAY, b"strangers", &V::array(self.strangers.iter().map(|h| V::str(h))).b);
            }
            if let Some((id, _)) = file_id(&path.with_file_name("lock")) {
                o.i64("at", crate::base::clock::now_ms());
                o.i64("lock", id);
            }
            if self.forced {
                o.bool("forced", true);
            }
            self.size.iter().for_each(|&n| o.i64("size", n));
            self.hours.iter().for_each(|&h| o.f64("hours", h));
            o.bool(MINDS, true);
        });
        crate::storage::store::write_doc(path, &d)
    }
}
/// The number of a file, which a copy of it does not have, and when it was put there, in milliseconds.
#[cfg(unix)]
fn file_id(path: &Path) -> Option<(i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.ino() as i64, m.ctime() * 1000 + m.ctime_nsec() / 1_000_000))
}
#[cfg(not(unix))]
fn file_id(_: &Path) -> Option<(i64, i64)> {
    None
}
