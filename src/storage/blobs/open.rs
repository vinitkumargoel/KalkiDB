//! What a start finds. Base version: goes from head to head through all volumes. (Piece "Fast start" gives full volumes a list of what
//! is in them.)
use super::volume::{HEADER, Volume, id_of};
use super::{Blob, Blobs, DIR, Id, Known, Spot};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// The pieces of a blob met so far, and how many there have to be.
#[derive(Default)]
struct Parts {
    met: BTreeMap<u32, Spot>,
    count: Option<u32>,
}
impl Blobs {
    /// Looks at the volumes in a data directory. Changes nothing. There need not be any.
    pub fn open(data: &Path) -> io::Result<Arc<Blobs>> {
        let dir = data.join(DIR);
        let mut known = Known::default();
        let mut paths = vec![];
        match std::fs::read_dir(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            r => {
                for e in r? {
                    paths.extend(Some(e?.path()).filter(|p| id_of(p).is_some()));
                }
            }
        }
        // in the order in which they were written: where a piece is there twice, the newer place counts
        paths.sort();
        let mut parts: HashMap<Id, Parts> = HashMap::new();
        for p in &paths {
            let Some(v) = Volume::open(p)? else { continue };
            let mut off = HEADER;
            while let Some(h) = v.head(off)? {
                let whole = off + h.size() <= v.file.metadata()?.len();
                if !whole {
                    break;
                }
                let b = parts.entry(h.id).or_default();
                b.met.insert(h.n, Spot { vol: v.id, off: off as u32, len: h.len });
                if h.last {
                    b.count = Some(h.n + 1);
                }
                off += h.size();
            }
            v.end.store(off, Release);
            v.synced.store(off, Release);
            known.volumes.insert(v.id, Arc::new(v));
        }
        for (id, p) in parts {
            if p.count == Some(p.met.len() as u32) {
                let spots: Arc<[Spot]> = p.met.into_values().collect();
                known.blobs.insert(id, Blob { len: spots.iter().map(|s| s.len as u64).sum(), spots });
            }
        }
        Ok(Arc::new(Blobs { dir, known: crate::base::lock::Mutex::new(known), tail: Default::default(), sync: Default::default() }))
    }
}
