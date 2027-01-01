//! Saves what can be read of damaged volumes to a new data directory, for `--repairTo`.
use super::open::paths;
use super::shared::is_shared;
use super::volume::{FORMAT, HEAD, HEADER, Volume, id_of, name, readable};
use super::walk::Found;
use super::{Blobs, DIR};
use crate::base::sys;
use crate::storage::spread::{Body, Drives, How, Local};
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
    /// The drives that could not be read, with the reason.
    pub away: Vec<String>,
}
/// Copies the intact pieces of all volumes in the data directory `from` to new volumes in `to`. Changes nothing in `from`.
pub fn repair(from: &Path, to: &Path) -> io::Result<Saved> {
    let (dir, new) = (from.join(DIR), to.join(DIR));
    let mut old: Vec<_> = paths(&dir)?.into_iter().map(|p| (p, None)).collect();
    let (mut away, mut drives) = (0, vec![]);
    if let Some(d) = Drives::load(&dir, Arc::new(Local), true)? {
        old.extend(d.open_all()?.into_iter().map(|s| (dir.join(name(s.id())), Some(s))));
        old.sort_by(|a, b| a.0.cmp(&b.0));
        let s = d.shown();
        away = s.away;
        drives.extend(s.drives.iter().filter(|d| !d.leaves && !matches!(d.how, How::Good | How::Faulty)).map(|d| format!("{}: {}", d.place, d.why)));
    }
    if !old.is_empty() {
        sys::private_dirs(&new)?;
        sys::sync_dir(to)?;
    }
    let mut bad = vec![];
    if away > 0 {
        bad.push(format!("{away} volumes of stored files, of which too many drives are missing,"));
    }
    for (p, spread) in old {
        // its id is in its name too, so nothing depends on its beginning
        let id = id_of(&p).unwrap_or(0);
        let file = match spread {
            Some(s) => Body::Many(s),
            None => File::open(&p)?.into(),
        };
        let mut v = Volume::of(id, id, FORMAT, p.clone(), file);
        let len = v.file.len()?;
        if len <= HEADER {
            continue; // a crash left it before anything was in it
        }
        let mut h = [0; HEADER as usize];
        // (can't be read: then it is damaged, and the records are looked for)
        if v.file.read_exact_at(&mut h, 0).is_ok() {
            readable(&p, &h)?;
            if !v.find_born(&h, len) {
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
    Ok(Saved { blobs: Blobs::open(to)?, bad, away: drives })
}
