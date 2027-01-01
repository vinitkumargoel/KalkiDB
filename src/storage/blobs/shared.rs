//! What many files have in common, as the fonts, the logo and the layout of invoices that one program makes: kept once in each volume, as
//! a dictionary for zstd. It is found in the background, so that no upload waits for that.
//!
//! Files are cut where their content says so, and pieces of that kind that three files have go into the dictionary. A volume has all
//! dictionaries that its records refer to, twice, so that it needs no other volume, and one bad place on a disk doesn't take all files
//! with it. Such a record is that of a blob with an id of its own kind, which no card names.
use super::packing::{self, FAST, WELL};
use super::volume::{HEADER, Head, sum};
use super::walk::Found;
use super::{Blobs, Id, Spot};
use crate::types::bson::hash_bytes;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use zstd_safe::{CDict, DDict};

/// The most a dictionary has.
const MOST: usize = if cfg!(feature = "tiny-segments") { 64 << 10 } else { 512 << 10 };
/// Below this there is nothing to share.
const LEAST: usize = 4 << 10;
/// So many files have to have a part.
const OFTEN: u8 = 3;
/// So many parts are remembered to find them again.
const KNOWN: usize = 300_000;
/// So much is looked through in one go.
const LOT: u64 = 64 << 20;
/// Dictionaries that are kept in memory for readers.
const KEPT: usize = 16;

/// The id of a dictionary: no blob is begun in that second, which is in the year 2106.
pub(super) fn id_of(hash: u64) -> Id {
    let mut id = [0xFF; 12];
    id[4..].copy_from_slice(&hash.to_le_bytes());
    id
}
pub(super) fn is_shared(id: &Id) -> bool {
    id[..4] == [0xFF; 4]
}
/// Pictures and films have nothing in common with each other.
fn is_picture(d: &[u8]) -> bool {
    [&b"\xFF\xD8\xFF"[..], b"\x89PNG", b"GIF8"].iter().any(|m| d.starts_with(m)) || d.get(4..8) == Some(b"ftyp") || d.get(8..12) == Some(b"WEBP")
}
/// Cuts content into parts of 600 bytes or so, at places that depend on the bytes before them alone.
fn parts(mut d: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    const SHORT: usize = 128;
    const LONG: usize = 8 << 10;
    static GEAR: OnceLock<[u64; 256]> = OnceLock::new();
    let gear = GEAR.get_or_init(|| std::array::from_fn(|i| hash_bytes(9, &[i as u8])));
    std::iter::from_fn(move || {
        let most = d.len().min(LONG);
        if most == 0 {
            return None;
        }
        let (mut h, mut n) = (0u64, SHORT.min(most));
        while n < most {
            h = (h << 1).wrapping_add(gear[d[n] as usize]);
            n += 1;
            if h >> 55 == 0 {
                break;
            }
        }
        let (a, b) = d.split_at(n);
        d = b;
        Some((hash_bytes(10, a), a))
    })
}
/// A dictionary for reading.
pub(super) struct Dict {
    pub(super) hash: u64,
    pub(super) to_read: DDict<'static>,
}
static READ: std::sync::Mutex<Vec<Arc<Dict>>> = std::sync::Mutex::new(vec![]);
/// See fork::renew.
#[cfg(feature = "embed")]
pub(super) fn forked() {
    crate::base::fork::renew(&READ, vec![]);
}
impl Dict {
    /// The one with this hash, which `get` gives when it is not in memory. Those used last stay there.
    pub(super) fn find(hash: u64, get: impl FnOnce() -> Option<Vec<u8>>) -> Option<Arc<Dict>> {
        let mut all = READ.lock().unwrap_or_else(|e| e.into_inner());
        let d = match all.iter().position(|d| d.hash == hash) {
            Some(i) => all.remove(i),
            None => {
                let raw = get().filter(|r| hash_bytes(8, r) == hash)?;
                Arc::new(Dict { hash, to_read: DDict::try_create(&raw)? })
            }
        };
        all.insert(0, d.clone());
        all.truncate(KEPT);
        Some(d)
    }
}
#[cfg(test)]
pub(super) fn forget() {
    READ.lock().unwrap().clear();
}
/// The dictionary for new files.
pub(super) struct Shared {
    pub(super) hash: u64,
    pub(super) raw: Vec<u8>,
    has: HashSet<u64>,
    fast: CDict<'static>,
    well: OnceLock<Option<CDict<'static>>>,
    /// Its record, but for the place: the head, with room for it before the bytes.
    pub(super) head: Head,
    pub(super) record: Vec<u8>,
}
impl Shared {
    fn new(raw: Vec<u8>, has: HashSet<u64>) -> Option<Shared> {
        let hash = hash_bytes(8, &raw);
        let fast = CDict::try_create(&raw, FAST)?;
        let (record, len) = packing::pack_behind(super::volume::HEAD, &raw, WELL, true).map_or_else(|| ([&[0; super::volume::HEAD][..], &raw].concat(), 0), |z| (z, raw.len() as u32));
        let b = &record[super::volume::HEAD..];
        let head = Head { id: id_of(hash), n: 0, last: true, len: b.len() as u32, raw: len, sum: sum(b) };
        Some(Shared { hash, raw, has, fast, well: OnceLock::new(), head, record })
    }
    pub(super) fn at_level(&self, level: i32) -> Option<&CDict<'static>> {
        if level == FAST { Some(&self.fast) } else { self.well.get_or_init(|| CDict::try_create(&self.raw, WELL)).as_ref() }
    }
    /// Has this content enough of it?
    pub(super) fn helps(&self, d: &[u8]) -> bool {
        if is_picture(d) {
            return false;
        }
        let mut same = 0;
        parts(d).any(|(h, p)| {
            same += if self.has.contains(&h) { p.len() } else { 0 };
            same > d.len() / 16
        })
    }
}
/// A part that several files have.
struct Part {
    hash: u64,
    bytes: Vec<u8>,
    uses: u32,
}
/// What has been learned so far.
#[derive(Default)]
pub(super) struct Learned {
    /// How far the volumes have been looked through.
    at: (u64, u64),
    /// The parts seen, in which file last, and in how many.
    seen: HashMap<u64, (Id, u8)>,
    common: Vec<Part>,
    place: HashMap<u64, usize>,
    /// Bytes of `common` that the dictionary doesn't have.
    fresh: usize,
}
impl Learned {
    fn look(&mut self, id: &Id, d: &[u8]) {
        if is_picture(d) {
            return;
        }
        if self.seen.len() > KNOWN {
            self.seen.clear();
        }
        for (h, p) in parts(d) {
            if let Some(i) = self.place.get(&h) {
                self.common[*i].uses += 1;
                continue;
            }
            let s = self.seen.entry(h).or_insert((*id, 1));
            if s.0 != *id {
                *s = (*id, s.1 + 1);
            }
            if s.1 >= OFTEN {
                self.seen.remove(&h);
                self.add(h, p, OFTEN as u32);
                self.fresh += p.len();
            }
        }
    }
    fn add(&mut self, hash: u64, p: &[u8], uses: u32) {
        self.place.insert(hash, self.common.len());
        self.common.push(Part { hash, bytes: p.to_vec(), uses });
    }
    /// A new dictionary, if there is enough that the old one lacks.
    fn make(&mut self, old: usize) -> Option<Shared> {
        if self.fresh < LEAST.max(old / 8) {
            return None;
        }
        // what is used most stays, and stands at the end, where it is reached with the fewest bits
        self.common.sort_by_key(|p| std::cmp::Reverse(p.uses));
        let mut size = 0;
        self.common.retain(|p| {
            size += p.bytes.len();
            size <= MOST
        });
        self.common.reverse();
        self.common.iter_mut().for_each(|p| p.uses = p.uses.div_ceil(2));
        self.place = self.common.iter().enumerate().map(|(i, p)| (p.hash, i)).collect();
        self.fresh = 0;
        Shared::new(self.common.iter().flat_map(|p| p.bytes.iter().copied()).collect(), self.place.keys().copied().collect())
    }
}
impl Blobs {
    pub(super) fn shared(&self) -> Option<Arc<Shared>> {
        self.shared.lock().unwrap().clone()
    }
    /// Looks through what has come since the last time, for what files have in common. True: there is a new dictionary.
    pub(super) fn learn(&self) -> bool {
        let mut l = self.learned.lock().unwrap();
        let old = self.shared();
        if old.is_none() && l.at == (0, 0) {
            self.remember(&mut l);
        }
        let mut left = LOT;
        while left > 0 {
            let next = self.known(|k| k.volumes.values().filter(|v| v.id >= l.at.0).min_by_key(|v| v.id).cloned());
            let Some(v) = next else { break };
            let from = if v.id == l.at.0 { l.at.1 } else { HEADER };
            let upto = v.records_end();
            let mut found = vec![];
            let to = v.walk(from, upto, false, &mut |f| {
                if let Found::Good(at, h) = f {
                    left = left.saturating_sub(h.size());
                    if h.n == 0 && !is_shared(&h.id) {
                        found.push((h.id, Spot::of(v.id, at, &h)));
                    }
                }
                left > 0
            });
            for (id, s) in found {
                // (of a picture that is stored as it is the first bytes are enough)
                if s.stored == s.len && v.begins(s.off as u64).is_none_or(|b| is_picture(&b)) {
                    continue;
                }
                if let Ok(d) = v.piece(s.off as u64, &id) {
                    l.look(&id, &d);
                }
            }
            l.at = (v.id, to.max(from));
            // (the newest one may still grow)
            if to < upto || !self.known(|k| k.volumes.keys().any(|&id| id > v.id)) {
                break;
            }
            l.at = (v.id + 1, HEADER);
        }
        let Some(new) = l.make(old.map_or(0, |d| d.raw.len())) else { return false };
        *self.shared.lock().unwrap() = Some(Arc::new(new));
        true
    }
    /// After a start: goes on with the newest dictionary there is.
    fn remember(&self, l: &mut Learned) {
        let mut all: Vec<_> = self.known(|k| k.volumes.values().cloned().collect());
        all.sort_by_key(|v| std::cmp::Reverse(v.id));
        let newest = all.iter().find_map(|v| {
            let (hash, at) = v.shared.lock().unwrap().iter().max_by_key(|x| x.1.0).map(|x| (*x.0, *x.1))?;
            v.shared_raw(hash, at)
        });
        let Some(raw) = newest else { return };
        for (h, p) in parts(&raw) {
            if !l.place.contains_key(&h) {
                l.add(h, p, OFTEN as u32);
            }
        }
        let has = l.place.keys().copied().collect();
        *self.shared.lock().unwrap() = Shared::new(raw, has).map(Arc::new);
    }
}
