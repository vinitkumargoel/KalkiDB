//! Saves what can be read of damaged volumes to a new data directory, for `--repairTo`.
use super::open::paths;
use super::shared::is_shared;
use super::volume::{FORMAT, HEAD, HEADER, PLAIN, Volume, born_of, id_of, readable};
use super::walk::Found;
use super::{Blobs, DIR};
use crate::base::sys::{self, FileExt};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// What was saved.
pub struct Saved {
    pub blobs: Arc<Blobs>,
    /// Damaged places, and pieces that a crash has cut short. Whether a file needed them, only its card can tell.
    pub bad: Vec<String>,
}
impl Volume {
    /// Is there a head in it whose checksum is right?
    fn has_records(&self, len: u64) -> bool {
        let mut any = false;
        self.walk(HEADER, len, false, &mut |f| {
            any = !matches!(f, Found::Hole(..));
            !any
        });
        any
    }
}
/// Copies the intact pieces of all volumes in the data directory `from` to new volumes in `to`. Changes nothing in `from`.
pub fn repair(from: &Path, to: &Path) -> io::Result<Saved> {
    let (old, new) = (paths(&from.join(DIR))?, to.join(DIR));
    if !old.is_empty() {
        sys::private_dirs(&new)?;
        sys::sync_dir(to)?;
    }
    let mut bad = vec![];
    for p in old {
        // its id is in its name too, so nothing depends on its beginning
        let id = id_of(&p).unwrap_or(0);
        let mut v = Volume::of(id, id, FORMAT, p.clone(), File::open(&p)?);
        let len = v.file.metadata()?.len();
        if len <= HEADER {
            continue; // a crash left it before anything was in it
        }
        let mut h = [0; HEADER as usize];
        // (can't be read: then it is damaged, and the records are looked for)
        if v.file.read_exact_at(&mut h, 0).is_ok() {
            readable(&p, &h)?;
            // the checksums tell whether it has had another id, even if the header is damaged
            v.born = born_of(&h);
            // (where that is damaged, the newest one takes all there may be)
            v.format = if h[8] == PLAIN { PLAIN } else { FORMAT };
            if !v.has_records(len) {
                v.born = id;
            }
        }
        let upto = v.find_list(len).map_or(len, |l| l.at);
        let copy = Volume::create_as(&new, v.id, v.format)?;
        let (mut pos, mut done) = (HEADER, Ok(()));
        v.walk(HEADER, upto, true, &mut |f| {
            let (at, to) = match f {
                Found::Good(_, h) if is_shared(&h.id) => return true,
                Found::Good(off, h) => {
                    done = v.portable(off, &h.id).or_else(|e| if e.kind() == io::ErrorKind::InvalidData { Err(None) } else { Err(Some(e)) }).map(Some).or_else(|e| e.map_or(Ok(None), Err)).and_then(|r| {
                        // (what it needs of the volume is damaged)
                        let Some((h, content)) = r else {
                            bad.push(format!("{}: {} bytes from byte {off} on", p.display(), h.size()));
                            return Ok(());
                        };
                        copy.file.write_all_at(&h.write(copy.born, pos), pos)?;
                        copy.file.write_all_at(&content, pos + HEAD as u64)?;
                        // (the padding too: the file must not end before its last record does)
                        pos += h.size();
                        copy.file.set_len(pos)
                    });
                    return done.is_ok();
                }
                Found::Bad(off, h) => (off, off + h.size()),
                Found::Hole(from, to) => (from, to),
            };
            bad.push(format!("{}: {} bytes from byte {at} on", p.display(), to - at));
            true
        });
        done?;
        copy.end.store(pos, Release);
        copy.close()?;
    }
    Ok(Saved { blobs: Blobs::open(to)?, bad })
}
