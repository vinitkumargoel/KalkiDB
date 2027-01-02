//! What a start finds. Full volumes have a list of what is in them (footer.rs). The newest has none yet: it is read from record to record,
//! and its contents are compared with their checksums, since a crash can leave a record whose head is on disk and whose content is not.
//!
//! Whether that was a crash or the disk has damaged what a file needs, can't be told from here: only the cards know. So nothing that is found
//! here is thrown away. A piece whose content is wrong still counts as one, and is noted as damaged. Where there is not even a head, the
//! volume stays as it is until the cards have been looked at (`unsure`).
use super::check::Checks;
use super::footer::{Entry, List};
use super::twins::Twin;
use super::volume::{HEADER, Head, Volume, id_of, name};
use super::walk::Found;
use super::{Blob, Blobs, DIR, Id, Known, Spot, shared};
use crate::base::lock::Mutex;
use crate::storage::spread::{Body, Drives, Local, Places, Spread};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::sync::atomic::Ordering::*;

/// The pieces of a blob met so far, and how many there have to be.
#[derive(Default, Clone)]
pub(super) struct Parts {
    met: BTreeMap<u32, Spot>,
    count: Option<u32>,
}
impl Parts {
    /// None: it is not whole.
    fn blob(&self) -> Option<Blob> {
        let spots: Vec<Spot> = Some(&self.met).filter(|m| self.count == Some(m.len() as u32))?.values().copied().collect();
        Some(Blob { len: spots.iter().map(|s| s.len as u64).sum(), spots: spots.into() })
    }
}
/// Gathers the pieces of all volumes.
struct Gather {
    blobs: HashMap<Id, Blob>,
    /// Blobs of more than one piece, which may be in several volumes.
    parts: HashMap<Id, Parts>,
    /// The volumes on several drives.
    spread: HashMap<u64, Arc<Spread>>,
    /// Pieces on several drives that are there once more.
    twins: Vec<Twin>,
}
impl Gather {
    /// Of a piece that is there twice the later one counts: it was written when the volume of the first was cleaned. But if the server was stopped in the middle of that, it may be
    /// on fewer drives than the first, which is still what it was.
    fn is_better(&self, new: &Spot, old: &Spot) -> bool {
        let margin = |s: &Spot| self.spread.get(&{ s.vol }).map(|v| v.margin(s.off, s.stored));
        match (margin(new), margin(old)) {
            (Some(n), Some(o)) => n.0 >= o.0,
            (Some((n, most)), None) => n == most,
            _ => true,
        }
    }
    /// The same, and the other one is noted.
    fn takes(&mut self, new: &Entry, old: Spot) -> bool {
        let better = self.is_better(&new.spot, &old);
        if self.spread.contains_key(&{ old.vol }) {
            self.twins.push(Twin { id: new.id, n: new.n, spot: if better { old } else { new.spot } });
        }
        better
    }
    /// Has a piece with this number been met already?
    fn has(&self, h: &Head) -> bool {
        if h.n == 0 && h.last { self.blobs.contains_key(&h.id) } else { self.parts.get(&h.id).is_some_and(|p| p.met.contains_key(&h.n)) }
    }
    fn add(&mut self, e: Entry) {
        if e.n == 0 && e.last {
            let old = self.blobs.get(&e.id).and_then(|b| b.spots.first().copied());
            if old.is_some_and(|s| !self.takes(&e, s)) {
                return;
            }
            self.blobs.insert(e.id, Blob { len: e.spot.len as u64, spots: vec![e.spot].into() });
            return;
        }
        let old = self.parts.get(&e.id).and_then(|p| p.met.get(&e.n).copied());
        let better = old.is_none_or(|s| self.takes(&e, s));
        let b = self.parts.entry(e.id).or_default();
        if better {
            b.met.insert(e.n, e.spot);
        }
        if e.last {
            b.count = Some(e.n + 1);
        }
    }
    /// The blobs of which all pieces are there, and the pieces of others.
    fn whole(mut self) -> (HashMap<Id, Blob>, HashMap<Id, Parts>, Vec<Twin>) {
        let mut rest = HashMap::new();
        for (id, p) in self.parts {
            match p.blob() {
                Some(b) => _ = self.blobs.insert(id, b),
                None => _ = rest.insert(id, p),
            }
        }
        (self.blobs, rest, self.twins)
    }
}
/// The files of the volumes in this directory, oldest first. There need not be any.
pub(super) fn paths(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = vec![];
    match std::fs::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        r => {
            for e in r? {
                paths.extend(Some(e?.path()).filter(|p| id_of(p).is_some()));
            }
        }
    }
    paths.sort();
    Ok(paths)
}
/// Reads what is in a volume, whose file has `len` bytes. Contents are looked at in the newest one alone: the others were on disk before
/// there was a newer one. But one that could not be flushed ends too, without a list, and what is in it may be a copy of a piece (clean.rs)
/// whose content never got to the disk. So a copy from such a volume only counts if it is whole.
/// The pieces with a wrong content go to `hurt`.
fn take_in(v: &mut Volume, len: u64, list: Option<List>, newest: bool, all: &mut Gather, hurt: &mut Vec<(Id, Spot)>) -> io::Result<()> {
    if let Some(l) = &list {
        v.list.store(l.at, Release);
        v.end.store(len, Release);
        v.synced.store(len, Release);
        if v.read_list(l, |e| if shared::is_shared(&e.id) { v.note_shared(&e.id, e.spot.off) } else { all.add(e) }) {
            return Ok(());
        }
    }
    let upto = list.as_ref().map_or(len, |l| l.at);
    let (mut end, mut torn, mut holes, mut wrong, mut tail) = (HEADER, vec![], 0, 0, None);
    v.walk(HEADER, upto, newest, &mut |f| {
        match f {
            Found::Good(off, h) if list.is_none() && !newest && all.has(&h) && v.piece(off, &h.id).is_err() => torn.push(off as u32),
            Found::Good(off, h) if shared::is_shared(&h.id) => {
                v.note_shared(&h.id, off as u32);
                end = off + h.size();
            }
            Found::Good(off, h) => {
                all.add(Entry { id: h.id, n: h.n, last: h.last, spot: Spot::of(v.id, off, &h) });
                end = off + h.size();
            }
            // (it is there twice, and what needs it is looked at by itself)
            Found::Bad(off, h) if shared::is_shared(&h.id) => {
                torn.push(off as u32);
                end = off + h.size();
            }
            // (a copy that never got to the disk, and the piece is still where it was)
            Found::Bad(off, h) if all.has(&h) => torn.push(off as u32),
            Found::Bad(off, h) => {
                let spot = Spot::of(v.id, off, &h);
                all.add(Entry { id: h.id, n: h.n, last: h.last, spot });
                hurt.push((h.id, spot));
                wrong += 1;
                end = off + h.size();
            }
            Found::Hole(_, to) if to < upto => holes += 1,
            Found::Hole(from, _) => tail = Some(from),
        }
        true
    });
    // What comes last is a piece that was cut short, by a crash or by damage. (Zeros are nothing: the system may have made the file longer than
    // what it had to write.)
    if let Some(from) = tail
        && v.has_bytes(from, upto)
    {
        let cut = v.cut_short(from, upto);
        // Whoever writes next does so behind it, also behind the end that it would have had: else a start would skip what is there.
        if list.is_none() && newest && v.file.goes_on()? {
            end = cut.map_or(upto.next_multiple_of(8), |(off, h)| off + h.size());
            v.file.set_len(end)?;
        }
        match cut {
            Some((off, h)) if end > off && !all.has(&h) && !shared::is_shared(&h.id) => {
                let spot = Spot::of(v.id, off, &h);
                all.add(Entry { id: h.id, n: h.n, last: h.last, spot });
                hurt.push((h.id, spot));
                wrong += 1;
            }
            _ => holes += 1,
        }
    }
    // (nor is that a piece that needs to stay)
    torn.retain(|&off| (off as u64) < end);
    if !torn.is_empty() || holes + wrong > 0 {
        eprintln!("{}: {} pieces of files are damaged, or were being written when the server stopped", v.path.display(), torn.len() + holes + wrong);
    }
    v.unsure.store(holes > 0, Release);
    v.torn = torn;
    v.doubt = v.unread.load(Relaxed) > 0 || v.file.spread().is_some_and(|s| s.doubt());
    if v.doubt {
        eprintln!("{}: the disk could not read all of it, so files may be missing until it can. This volume stays as it is", v.path.display());
    }
    if list.is_none() {
        // The server may have ended before it had put everything on disk, but the system still had it. From here on it counts as stored.
        // (Where too few drives have all of it, that comes once it is healed: write_list_of.)
        v.end.store(end, Release);
        match v.file.sync_all() {
            Ok(()) => v.synced.store(end, Release),
            Err(_) if v.file.spread().is_some() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
impl Known {
    /// Volumes with pieces of blobs that are not whole stay for now.
    fn rest_is_unsure(&self) {
        let vols: HashSet<u64> = self.rest.values().flat_map(|p| p.met.values().map(|s| s.vol)).collect();
        vols.iter().filter_map(|v| self.volumes.get(v)).for_each(|v| v.unsure.store(true, Release));
    }
}
impl Blobs {
    /// Looks at the volumes in a data directory. Changes nothing, but that the newest one may get zeros at its end. There need not be any.
    pub fn open(data: &Path) -> io::Result<Arc<Blobs>> {
        Blobs::open_on(data, Arc::new(Local))
    }
    /// The same with drives of another kind.
    pub fn open_on(data: &Path, places: Arc<dyn Places>) -> io::Result<Arc<Blobs>> {
        let dir = data.join(DIR);
        let mut found = vec![];
        for p in paths(&dir)? {
            found.extend(Volume::open(&p)?);
        }
        let drives = Drives::load(&dir, places.clone(), false)?;
        for s in drives.iter().map(|d| d.open_all()).collect::<io::Result<Vec<_>>>()?.into_iter().flatten() {
            let v = Volume::open_file(&dir.join(name(s.id())), Body::Many(s.clone()))?;
            // (it was just begun when the server ended, and all drives say that nothing was ever in it)
            if v.is_none() && !s.doubt() && drives.as_ref().is_some_and(|d| d.all_good()) {
                s.doom();
            }
            found.extend(v);
        }
        found.sort_by_key(|v| v.id);
        let mut all = vec![];
        for v in found {
            let len = v.file.len()?;
            let list = v.find_list(len);
            all.push((v, len, list));
        }
        let found = all;
        // room for all at once: a table that grows is copied each time, and may end up with twice the room it needs
        let count = found.iter().filter_map(|f| f.2.as_ref()).map(|l| l.blobs as usize).sum();
        let mut all = Gather { blobs: HashMap::with_capacity(count), parts: HashMap::new(), spread: HashMap::new(), twins: vec![] };
        all.spread = found.iter().filter_map(|f| Some((f.0.id, f.0.file.spread()?.clone()))).collect();
        let (mut known, mut hurt) = (Known::default(), vec![]);
        // in the order in which they were written: where a piece is there twice, the newer place counts
        let newest = found.len().saturating_sub(1);
        for (i, (mut v, len, list)) in found.into_iter().enumerate() {
            take_in(&mut v, len, list, i == newest, &mut all, &mut hurt)?;
            known.volumes.insert(v.id, Arc::new(v));
        }
        let twins;
        (known.blobs, known.rest, twins) = all.whole();
        known.have_twins(twins);
        known.rest_is_unsure();
        known.needs.highest = drives.as_ref().map_or(0, |d| d.highest());
        known.bytes = known.blobs.values().map(|b| b.len).sum();
        let checks = Checks::of(hurt.into_iter().filter_map(|(id, spot)| Some((id, spot, known.volumes.get(&{ spot.vol })?.path.display().to_string()))));
        Ok(Arc::new(Blobs { dir, known: Mutex::new(known), tail: Default::default(), sync: Default::default(), since: Default::default(), packs: Default::default(), shared: Default::default(), learned: Default::default(), heir: Default::default(), checks, drives: RwLock::new(drives), places }))
    }
    /// Takes in volumes that could not be read before, or not all of them: a drive has come back.
    pub(super) fn welcome(&self, new: Vec<Arc<Spread>>) -> io::Result<()> {
        for s in new {
            let Some(mut v) = Volume::open_file(&self.dir.join(name(s.id())), Body::Many(s))? else { continue };
            let len = v.file.len()?;
            let list = v.find_list(len);
            let (mut met, mut hurt) = (Gather { blobs: HashMap::new(), parts: HashMap::new(), spread: HashMap::new(), twins: vec![] }, vec![]);
            take_in(&mut v, len, list, false, &mut met, &mut hurt)?;
            let v = Arc::new(v);
            let there: Vec<Id> = self.known(|k| {
                k.needed(); // counted before there is more
                k.volumes.insert(v.id, v.clone());
                // (what is there already stays where it is)
                let one = |(id, b): (&Id, &Blob)| Twin { id: *id, n: 0, spot: b.spots[0] };
                let mut twins: Vec<Twin> = met.blobs.iter().map(one).collect();
                twins.extend(met.parts.iter().flat_map(|(id, p)| p.met.iter().map(|(n, s)| Twin { id: *id, n: *n, spot: *s })));
                k.have_twins(twins);
                let mut whole: Vec<(Id, Blob)> = met.blobs.into_iter().collect();
                for (id, p) in met.parts {
                    let all = k.rest.entry(id).or_default();
                    all.met.extend(p.met);
                    all.count = all.count.or(p.count);
                    if let Some(b) = all.blob() {
                        k.rest.remove(&id);
                        whole.push((id, b));
                    }
                }
                whole.retain(|(id, _)| !k.blobs.contains_key(id));
                for (id, b) in &whole {
                    b.spots.iter().for_each(|s| k.opened(s));
                    k.settle(&b.spots, true);
                    k.bytes += b.len;
                    k.blobs.insert(*id, b.clone());
                }
                k.rest_is_unsure();
                whole.into_iter().map(|x| x.0).collect()
            });
            self.not_lost(&there);
            self.were_hurt(hurt.into_iter().map(|(id, spot)| (id, spot, v.path.display().to_string())));
        }
        Ok(())
    }
}
