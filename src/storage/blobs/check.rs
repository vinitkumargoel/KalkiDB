//! Reading what is stored, slowly and in the background, to find damage before somebody needs the file.
use super::volume::{HEADER, PLAIN, Volume};
use super::walk::Found;
use super::{Blobs, Id, Known, Spot};
use crate::base::lock::Mutex;
use crate::base::report::say;
use std::collections::HashMap;
use std::sync::Arc;

/// Whose content a damaged blob is. Only those who know the cards can tell (doors/files).
#[derive(Clone, Debug, PartialEq)]
pub enum Owner {
    /// Nobody has looked yet.
    Unknown,
    /// No file's, so it does no harm. (Or its card is still on its way: see look_again.)
    Nobody,
    File {
        bucket: String,
        key: String,
    },
}
/// A blob that can't be read any more, why, and whose it is.
#[derive(Clone, Debug)]
pub struct Hurt {
    pub id: Id,
    pub why: String,
    pub owner: Owner,
}
/// A damaged piece of a blob: the first one found.
struct Seen {
    spot: Spot,
    why: String,
    owner: Owner,
}
/// How far the checks are, and what they and the readers have found.
#[derive(Default)]
pub(super) struct Checks {
    /// The volume and the offset in it where the next call goes on.
    at: Mutex<(u64, u64)>,
    /// Damaged blobs. (Taken before `known`, never after it.)
    hurt: Mutex<HashMap<Id, Seen>>,
    /// Blobs that files need and that are not here at all, with the bucket and the key of the file. Not all are named, if there are many.
    lost: Mutex<HashMap<Id, Option<(String, String)>>>,
}
impl Checks {
    /// With what a start has found damaged: the blobs, where, and in which files.
    pub(super) fn of(all: impl Iterator<Item = (Id, Spot, String)>) -> Checks {
        let hurt = all.map(|(id, spot, file)| seen(id, spot, file)).collect();
        Checks { hurt: Mutex::new(hurt), ..Checks::default() }
    }
}
fn seen(id: Id, spot: Spot, file: String) -> (Id, Seen) {
    (id, Seen { spot, why: format!("{file} is damaged at byte {}", spot.off), owner: Owner::Unknown })
}
/// So many files that lack their content are known by name.
const NAMED: usize = 1000;
impl Blobs {
    /// The same for volumes that have come later.
    pub(super) fn were_hurt(&self, all: impl Iterator<Item = (Id, Spot, String)>) {
        let mut hurt = self.checks.hurt.lock().unwrap();
        for (id, s) in all.map(|(id, spot, file)| seen(id, spot, file)) {
            hurt.entry(id).or_insert(s);
        }
    }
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
            // (its spare pieces too, if it has some, which nobody else reads while all is well)
            v.file.spread().iter().for_each(|s| s.check(if from == HEADER { 0 } else { from }, if to < upto { to } else { u64::MAX }));
            v.file.drop_cache(from, to.saturating_sub(from));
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
        let within = |off: u32| bad.iter().any(|r| r.contains(&(off as u64)));
        let hit = |s: &&Spot| s.vol == v.id && within(s.off);
        let mut found: Vec<(Id, Spot)> = self.known(|k| k.blobs.iter().filter_map(|(id, b)| Some((*id, *b.spots.iter().find(hit)?))).collect());
        // a dictionary (shared.rs) hurts all that need it, if neither of its records is whole
        if v.format > PLAIN {
            let all: Vec<(Id, Spot)> = self.known(|k| k.blobs.iter().flat_map(|(id, b)| b.spots.iter().filter(|s| s.vol == v.id && s.stored < s.len).map(|s| (*id, *s))).collect());
            let needs = |s: &Spot| v.needs_shared(s.off as u64).is_some_and(|(a, b)| within(a) || within(b));
            found.extend(all.into_iter().filter(|(id, s)| needs(s) && v.piece(s.off as u64, id).is_err()));
        }
        let mut hurt = self.checks.hurt.lock().unwrap();
        let mut new = 0;
        for (id, spot) in &found {
            let why = format!("{} is damaged at byte {}", v.path.display(), spot.off);
            hurt.entry(*id).or_insert_with(|| {
                new += 1;
                Seen { spot: *spot, why, owner: Owner::Unknown }
            });
        }
        drop(hurt);
        if new > 0 {
            say('W', "STORAGE", &format!("{} is damaged at byte {}, and maybe further on. That hurts {new} stored contents", v.path.display(), bad[0].start));
        }
    }
    /// A reader could not read this piece of a blob. (If the blob has gone since, or lies elsewhere now, all is well.)
    pub(super) fn note(&self, id: &Id, spot: &Spot, why: &std::io::Error) {
        let mut hurt = self.checks.hurt.lock().unwrap();
        if !self.known(|k| k.has(id, spot)) {
            return;
        }
        let new = Seen { spot: *spot, why: why.to_string(), owner: Owner::Unknown };
        match hurt.get_mut(id) {
            Some(s) if s.owner != Owner::Nobody && self.known(|k| k.has(id, &s.spot)) => {}
            // (it is read, so it is somebody's after all)
            _ => {
                hurt.insert(*id, new);
                drop(hurt);
                say('W', "STORAGE", &format!("a stored content can't be read: {why}"));
            }
        }
    }
    /// The damaged blobs found so far that are still there, but for those that are nobody's.
    pub fn hurt(&self) -> Vec<Hurt> {
        self.each_hurt(|all| all.iter().filter(|(_, s)| s.owner != Owner::Nobody).map(|(id, s)| Hurt { id: *id, why: s.why.clone(), owner: s.owner.clone() }).collect())
    }
    pub(super) fn damaged(&self) -> u64 {
        self.each_hurt(|all| all.values().filter(|s| s.owner != Owner::Nobody).count() as u64) + self.checks.lost.lock().unwrap().len() as u64
    }
    /// Whoever knows the cards has looked for all blobs that they name: these are not here. How many of them were not known to be lost.
    pub fn are_lost(&self, all: Vec<(Id, (String, String))>) -> usize {
        let mut lost = self.checks.lost.lock().unwrap();
        let new = all.iter().filter(|x| !lost.contains_key(&x.0)).count();
        *lost = all.into_iter().enumerate().map(|(i, (id, name))| (id, Some(name).filter(|_| i < NAMED))).collect();
        new
    }
    /// The files that lack their content, as bucket and key.
    pub fn lost(&self) -> Vec<(String, String)> {
        self.checks.lost.lock().unwrap().values().flatten().cloned().collect()
    }
    /// Nobody needs these any more.
    pub(super) fn not_lost(&self, ids: &[Id]) {
        let mut lost = self.checks.lost.lock().unwrap();
        if !lost.is_empty() {
            ids.iter().for_each(|i| _ = lost.remove(i));
        }
    }
    fn each_hurt<T>(&self, f: impl FnOnce(&HashMap<Id, Seen>) -> T) -> T {
        let mut hurt = self.checks.hurt.lock().unwrap();
        if !hurt.is_empty() {
            self.known(|k| hurt.retain(|id, s| k.has(id, &s.spot)));
        }
        f(&hurt)
    }
    /// Remembers whose this damaged blob is.
    pub fn owned(&self, id: &Id, owner: Owner) {
        if let Some(s) = self.checks.hurt.lock().unwrap().get_mut(id) {
            s.owner = owner;
        }
    }
    /// The piece of this blob that is known to be damaged.
    pub(super) fn hurt_at(&self, id: &Id) -> Option<Spot> {
        self.checks.hurt.lock().unwrap().get(id).map(|s| s.spot)
    }
    /// This piece is damaged, or, if there is none, the blob is whole after all.
    pub(super) fn hurt_is(&self, id: &Id, at: Option<(Spot, String)>) {
        let mut hurt = self.checks.hurt.lock().unwrap();
        match at {
            None => _ = hurt.remove(id),
            Some((spot, why)) => {
                let owner = hurt.remove(id).map_or(Owner::Unknown, |s| s.owner);
                hurt.insert(*id, Seen { spot, why, owner });
            }
        }
    }
    /// Now and then: what was nobody's may have got its card since, and what a disk could not read once it may read now.
    pub fn look_again(&self) {
        let all: Vec<(Id, Spot)> = self.each_hurt(|all| all.iter().map(|(id, s)| (*id, s.spot)).collect());
        for (id, spot) in all {
            let vol = self.known(|k| k.volumes.get(&{ spot.vol }).cloned());
            let good = vol.is_some_and(|v| v.piece(spot.off as u64, &id).is_ok());
            let mut hurt = self.checks.hurt.lock().unwrap();
            if good {
                hurt.remove(&id);
            } else if let Some(s) = hurt.get_mut(&id).filter(|s| s.owner == Owner::Nobody) {
                s.owner = Owner::Unknown;
            }
        }
    }
}
impl Known {
    /// Is this piece of a blob the one that counts?
    fn has(&self, id: &Id, spot: &Spot) -> bool {
        self.blobs.get(id).is_some_and(|b| b.spots.contains(spot))
    }
}
