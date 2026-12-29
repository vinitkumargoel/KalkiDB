//! What a member must still know after a restart: the file `replset` in its data directory.
use crate::replication::config::Config;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering::*;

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
    /// The first copy has yet to begin (1), or is not finished (2): the data here is to go.
    pub copying: i64,
    /// Where the first copy ended, until a majority has everything up to there. The documents were copied as they were at
    /// some time before that, so this member can't go back to an earlier place.
    pub copied: Option<u64>,
    /// It has been primary since then, so what it has may be nowhere else.
    pub led: bool,
    /// What replSetResizeOplog has set: megabytes and hours.
    pub(super) size: Option<i64>,
    pub(super) hours: Option<f64>,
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
        Ok(Kept {
            config,
            term: opt_int(d, "term", 0),
            vote: get(d, b"vote").and_then(|v| v.as_i64()),
            rollbacks: opt_int(d, "rollbacks", 1),
            cut: get(d, b"cut").and_then(|v| v.as_i64()).map(|c| c as u64),
            size: get(d, b"size").and_then(|v| v.as_i64()),
            hours: get(d, b"hours").map(|v| v.as_f64()),
            copying: opt_int(d, "copying", 0),
            copied: get(d, b"copied").and_then(|v| v.as_i64()).map(|c| c as u64),
            led: opt_bool(d, "led", false),
        })
    }
    /// Sets how much of the oplog the database keeps.
    pub(super) fn limit(&self, db: &Db) {
        self.size.iter().for_each(|&n| db.oplog.store((n as u64) << 20, Release));
        self.hours.iter().for_each(|&h| db.hours.store((h * 3600.0) as u64, Release));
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
            if self.copying != 0 {
                o.i64("copying", self.copying);
            }
            if let Some(c) = self.copied {
                o.i64("copied", c as i64);
                o.bool("led", self.led);
            }
            self.size.iter().for_each(|&n| o.i64("size", n));
            self.hours.iter().for_each(|&h| o.f64("hours", h));
        });
        crate::storage::store::write_doc(path, &d)
    }
}
