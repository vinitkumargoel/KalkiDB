//! Reading what is stored, slowly and in the background, to find damage before somebody needs the file.
use super::volume::{HEADER, Volume};
use super::walk::Found;
use super::{Blobs, Id};
use crate::base::hash::hex;
use crate::base::lock::Mutex;
use crate::base::sys;
use std::collections::HashMap;
use std::sync::Arc;

/// A blob that can't be read any more, and why.
#[derive(Clone, Debug)]
pub struct Hurt {
    pub id: Id,
    pub why: String,
}
/// How far the checks are, and what they have found.
#[derive(Default)]
pub(super) struct Checks {
    /// The volume and the offset in it where the next call goes on.
    at: Mutex<(u64, u64)>,
    /// Damaged blobs, with the volume and the offset of the piece.
    hurt: Mutex<HashMap<Id, (u64, u32, String)>>,
}
impl Blobs {
    /// Checks up to so many bytes more, or a record more than that. Goes on where the last call ended, and begins anew after the last
    /// volume. Holds up nobody but another check.
    pub fn check_some(&self, bytes: u64) -> std::io::Result<()> {
        let mut at = self.checks.at.lock().unwrap();
        let mut left = bytes;
        while left > 0 {
            let next: Option<Arc<Volume>> = self.known(|k| k.volumes.values().filter(|v| v.id >= at.0).min_by_key(|v| v.id).cloned());
            let Some(v) = next else {
                *at = (0, 0);
                break;
            };
            let from = if v.id == at.0 { at.1 } else { HEADER };
            let upto = v.records_end();
            let mut bad = vec![];
            let to = v.walk(from, upto, true, &mut |f| {
                let (from, to) = match f {
                    Found::Good(_, h) => {
                        left = left.saturating_sub(h.size());
                        return left > 0;
                    }
                    Found::Bad(off, h) => (off, off + h.size()),
                    Found::Hole(from, to) => (from, to),
                };
                bad.push(from..to);
                left = left.saturating_sub(to - from);
                left > 0
            });
            // the system need not keep what nobody asked for
            sys::drop_cache(&v.file, from, to.saturating_sub(from));
            self.found_bad(&v, &bad);
            *at = if to < upto { (v.id, to) } else { (v.id + 1, HEADER) };
            if to >= upto {
                self.write_list_of(&v)?;
            }
        }
        Ok(())
    }
    /// Notes the blobs that have a piece in one of these stretches of a volume, and tells of each once. What is damaged and belongs to
    /// nobody does no harm.
    fn found_bad(&self, v: &Volume, bad: &[std::ops::Range<u64>]) {
        if bad.is_empty() {
            return;
        }
        let hit = |s: &super::Spot| s.vol == v.id && bad.iter().any(|r| r.contains(&(s.off as u64)));
        let ids: Vec<(Id, u32)> = self.known(|k| k.blobs.iter().filter_map(|(id, b)| Some((*id, b.spots.iter().find(|s| hit(s))?.off))).collect());
        let mut hurt = self.checks.hurt.lock().unwrap();
        for (id, off) in ids {
            let why = format!("{} is damaged at byte {off}", v.path.display());
            if hurt.insert(id, (v.id, off, why.clone())).is_none() {
                eprintln!("the content of a stored file is damaged: {why}. db.getSiblingDB(\"kalkidb_files\").objects.find({{\"c.i\": ObjectId(\"{}\")}}) tells which. Store that file again", hex(&id));
            }
        }
    }
    /// The damaged blobs found so far that are still there.
    pub fn hurt(&self) -> Vec<Hurt> {
        let mut hurt = self.checks.hurt.lock().unwrap();
        if hurt.is_empty() {
            return vec![];
        }
        self.known(|k| hurt.retain(|id, h| k.blobs.get(id).is_some_and(|b| b.spots.iter().any(|s| (s.vol, s.off) == (h.0, h.1)))));
        hurt.iter().map(|(id, h)| Hurt { id: *id, why: h.2.clone() }).collect()
    }
}
