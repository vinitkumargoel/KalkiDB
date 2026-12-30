//! The part of a restore that is the same wherever the changes come from: to make them once more, up to a moment, and to say what
//! the first one left out does.
use crate::backups::moment::{Before, time, wall, when};
use crate::base::err::*;
use crate::replication::replay::Applier;
use crate::storage::log::{NOTE, Rec, SEG, Stamp};
use crate::storage::store::Db;
use crate::types::bson::*;
use crate::types::show::json;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Makes changes once more, up to a moment.
pub(super) struct Replay<'a> {
    db: &'a Db,
    before: Option<Before>,
    to: Applier,
    /// Entries of the oplog that were made.
    pub(super) entries: u64,
    seen: u64,
    bytes: u64,
    told: Instant,
}
impl<'a> Replay<'a> {
    pub(super) fn new(db: &'a Db, before: Option<Before>) -> Replay<'a> {
        Replay { db, before, to: Applier::default(), entries: 0, seen: db.log.last().ts, bytes: 0, told: Instant::now() }
    }
    pub(super) fn reached(&self, s: &Stamp) -> bool {
        self.before.is_some_and(|b| b.reached(s))
    }
    /// Makes the changes of whole groups.
    pub(super) fn run(&mut self, go: &[Rec]) -> Res<()> {
        let db = self.db;
        self.to.run(db, go)?;
        for s in go.iter().filter_map(|r| r.stamp()) {
            self.entries += (s.ts != self.seen) as u64;
            self.seen = s.ts;
        }
        db.log.push();
        self.bytes += go.iter().map(|r| r.size).sum::<u64>();
        if self.bytes >= SEG {
            // as in a server: what is dead makes room, and what was dropped leaves memory
            self.bytes = 0;
            db.log.sync();
            db.committed.store(db.log.last().ts, Release);
            db.tidy()?;
        }
        if self.told.elapsed() > Duration::from_secs(5) {
            self.told = Instant::now();
            eprintln!("restore: at {}, {} entries of the oplog applied", time(wall(&db.log.last())), self.entries);
        }
        Ok(())
    }
}
/// Says in a few words what a group of records does, so that one can see whether it is the mistake.
pub(super) fn describe(db: &Db, group: &[Rec]) -> String {
    let what = |r: &Rec| {
        if r.kind == NOTE {
            let cmds = get(r.data, b"cmds");
            let cmd = cmds.iter().flat_map(|c| c.items()).next();
            return match cmd {
                Some(c) => format!("{} {}", opt_str(c.v, "ns").unwrap_or("").trim_end_matches(".$cmd"), short(opt_doc(c.v, "o"))),
                None => get(r.data, b"n").map_or("a change of users or settings".into(), |n| format!("a note, {}", short(n.v))),
            };
        }
        let ns = db.named(r.coll, u64::MAX).map_or(format!("collection {}", r.coll), |n| n.0.ns.clone());
        let kind = match r.stamp().unwrap().flags as u8 {
            crate::storage::oplog::INSERT => "insert into",
            crate::storage::oplog::DELETE => "delete from",
            crate::storage::oplog::HIDDEN => "internal change of",
            _ => "update of",
        };
        let id = get(r.doc(), b"_id").map_or(String::new(), |id| format!(" {}", short(&crate::types::bson::doc(|o| o.el(&id)))));
        format!("{kind} {ns}{id}")
    };
    let (Some(first), Some(last)) = (group.first(), group.last()) else { return String::new() };
    let more = if group.len() > 1 { format!(", and {} more in one step", group.len() - 1) } else { String::new() };
    format!("{}: {}{more}", when(&last.stamp().unwrap()), what(first))
}
fn short(d: &[u8]) -> String {
    let s = json(&El { t: DOC, key: b"", v: d });
    if s.chars().count() > 200 { s.chars().take(200).chain("...".chars()).collect() } else { s }
}
