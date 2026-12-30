//! What a start finds. Full volumes have a list of what is in them (footer.rs). The newest has none yet: it is read from record to record,
//! and its contents are compared with their checksums, since a crash can leave a record whose head is on disk and whose content is not.
use super::footer::{Entry, List};
use super::volume::{HEADER, Head, Volume, id_of};
use super::walk::Found;
use super::{Blob, Blobs, DIR, Id, Known, Spot, shared};
use crate::base::lock::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// The pieces of a blob met so far, and how many there have to be.
#[derive(Default)]
struct Parts {
    met: BTreeMap<u32, Spot>,
    count: Option<u32>,
}
/// Gathers the pieces of all volumes.
struct Gather {
    blobs: HashMap<Id, Blob>,
    /// Blobs of more than one piece, which may be in several volumes.
    parts: HashMap<Id, Parts>,
}
impl Gather {
    /// Has a piece with this number been met already?
    fn has(&self, h: &Head) -> bool {
        if h.n == 0 && h.last { self.blobs.contains_key(&h.id) } else { self.parts.get(&h.id).is_some_and(|p| p.met.contains_key(&h.n)) }
    }
    fn add(&mut self, e: Entry) {
        if e.n == 0 && e.last {
            self.blobs.insert(e.id, Blob { len: e.spot.len as u64, spots: vec![e.spot].into() });
            return;
        }
        let b = self.parts.entry(e.id).or_default();
        b.met.insert(e.n, e.spot);
        if e.last {
            b.count = Some(e.n + 1);
        }
    }
    /// The blobs of which all pieces are there.
    fn whole(mut self) -> HashMap<Id, Blob> {
        for (id, p) in self.parts {
            if p.count == Some(p.met.len() as u32) {
                let spots: Vec<Spot> = p.met.into_values().collect();
                self.blobs.insert(id, Blob { len: spots.iter().map(|s| s.len as u64).sum(), spots: spots.into() });
            }
        }
        self.blobs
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
fn take_in(v: &mut Volume, len: u64, list: Option<List>, newest: bool, all: &mut Gather) -> io::Result<()> {
    if let Some(l) = &list {
        v.list.store(l.at, Release);
        v.end.store(len, Release);
        v.synced.store(len, Release);
        if v.read_list(l, |e| if shared::is_shared(&e.id) { v.note_shared(&e.id, e.spot.off) } else { all.add(e) }) {
            return Ok(());
        }
    }
    let upto = list.as_ref().map_or(len, |l| l.at);
    let (mut end, mut torn, mut holes) = (HEADER, vec![], 0);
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
            Found::Bad(off, _) => torn.push(off as u32),
            // what comes last is no hole, but what a crash cut short
            Found::Hole(_, to) => holes += (to < upto) as usize,
        }
        true
    });
    // (nor is that a piece that needs to stay)
    torn.retain(|&off| (off as u64) < end);
    if !torn.is_empty() || holes > 0 {
        eprintln!("{}: {} pieces of files are damaged, or were being written when the server stopped", v.path.display(), torn.len() + holes);
    }
    v.torn = torn;
    v.doubt = v.unread.load(Relaxed) > 0;
    if v.doubt {
        eprintln!("{}: the disk could not read all of it, so files may be missing until it can. This volume stays as it is", v.path.display());
    }
    if list.is_none() {
        // The server may have ended before it had put everything on disk, but the system still had it. From here on it counts as stored.
        v.file.sync_all()?;
        v.end.store(end, Release);
        v.synced.store(end, Release);
    }
    Ok(())
}
impl Blobs {
    /// Looks at the volumes in a data directory. Changes nothing. There need not be any.
    pub fn open(data: &Path) -> io::Result<Arc<Blobs>> {
        let dir = data.join(DIR);
        let mut found = vec![];
        for p in paths(&dir)? {
            let Some(v) = Volume::open(&p)? else { continue };
            let len = v.file.metadata()?.len();
            let list = v.find_list(len);
            found.push((v, len, list));
        }
        // room for all at once: a table that grows is copied each time, and may end up with twice the room it needs
        let count = found.iter().filter_map(|f| f.2.as_ref()).map(|l| l.blobs as usize).sum();
        let mut all = Gather { blobs: HashMap::with_capacity(count), parts: HashMap::new() };
        let mut known = Known::default();
        // in the order in which they were written: where a piece is there twice, the newer place counts
        let newest = found.len().saturating_sub(1);
        for (i, (mut v, len, list)) in found.into_iter().enumerate() {
            take_in(&mut v, len, list, i == newest, &mut all)?;
            known.volumes.insert(v.id, Arc::new(v));
        }
        known.blobs = all.whole();
        known.bytes = known.blobs.values().map(|b| b.len).sum();
        Ok(Arc::new(Blobs { dir, known: Mutex::new(known), tail: Default::default(), sync: Default::default(), packs: Default::default(), shared: Default::default(), learned: Default::default(), checks: Default::default() }))
    }
}
