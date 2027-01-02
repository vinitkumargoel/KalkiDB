//! The content of files in a restore. The data says which files there are (their cards), but not what is in them: that is in volumes
//! (storage/blobs), which a backup keeps beside the data. So the data is made first, and then the volumes are fetched that its cards
//! may need. All that a card names is read once before the restore is said to be good.
//!
//! In an archive a volume is in pieces, volumes/<id>/<from>-<to>, and a full backup has a file `volumes`, which lists those that were
//! there when it was made. That is not all there is to fetch:
//! - What came after the full backup is in volumes begun later, or was added to one that is listed.
//! - Volumes are each member's own. Where another member went on with the backup, its volumes may have been begun before the listed ones.
//!   They are fetched only when something is missing without them.
use crate::backups::archive::Archive;
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt, FileExt, OpenOptionsExt};
use crate::storage::blobs::{Blobs, DIR, Id, volume_file, volumes_in};
use crate::storage::store::Db;
use crate::types::bson::*;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

/// The list of volumes among the files of a full backup.
pub(super) const LIST: &str = "volumes";
/// Pieces fetched at once: many are small, and each may have a long way.
const HANDS: usize = 8;
/// Clocks differ, so a volume that seems to be begun a little after the moment may be needed.
const LATE: i64 = 3_600_000;
/// So many names stand in a message.
const NAMES: usize = 20;
/// The collections whose documents name content, in the field c.
const CARDS: &str = "kalkidb_files.objects";
const PARTS: &str = "kalkidb_files.parts";
const VERSIONS: &str = "kalkidb_files.versions";

/// What the list says: volumes, and how many bytes of each are needed at least.
pub(super) type Listed = BTreeMap<u64, u64>;

fn number(s: &str) -> Option<u64> {
    u64::from_str_radix(s, 16).ok().filter(|_| s.len() == 16)
}
pub(super) fn read_list(d: &[u8]) -> io::Result<Listed> {
    let wrong = || io::Error::new(ErrorKind::InvalidData, "its list of volumes is damaged");
    let list = get(d, b"volumes").filter(|_| validate(d).is_ok()).ok_or_else(wrong)?;
    list.items().map(|v| Some((number(opt_str(v.v, "id")?)?, opt_int(v.v, "bytes", 0) as u64))).collect::<Option<Listed>>().ok_or_else(wrong)
}
/// A part of a volume in the archive.
struct Range {
    vol: u64,
    from: u64,
    to: u64,
    name: String,
}
impl Range {
    fn read(name: String) -> Option<Range> {
        let (vol, range) = name.strip_prefix("volumes/")?.split_once('/')?;
        let (from, to) = range.split_once('-')?;
        Some(Range { vol: number(vol)?, from: number(from)?, to: number(to).filter(|to| number(from).is_some_and(|f| f < *to))?, name })
    }
}

/// Fetches volumes from an archive until the data has what it needs.
pub(super) struct Fetcher<'a> {
    archive: &'a Archive,
    stage: &'a Path,
    listed: Listed,
    /// What there is and has not been fetched yet, by volume.
    there: BTreeMap<u64, Vec<Range>>,
    /// Where the backup ends of each volume that was fetched.
    ends: HashMap<u64, u64>,
    /// What could not be fetched as it should be.
    bad: Vec<String>,
}
impl<'a> Fetcher<'a> {
    pub(super) fn new(archive: &'a Archive, stage: &'a Path, listed: Listed) -> io::Result<Fetcher<'a>> {
        let mut there: BTreeMap<u64, Vec<Range>> = BTreeMap::new();
        for r in archive.vault.place.list("volumes/")?.into_iter().filter_map(|i| Range::read(i.name)) {
            there.entry(r.vol).or_default().push(r);
        }
        Ok(Fetcher { archive, stage, listed, there, ends: HashMap::new(), bad: vec![] })
    }
    /// Fetches what the cards of the data need. `until`: the moment it is of, in milliseconds. `late`: content of the newest files may not
    /// have been saved yet, which is no reason to stop if nothing else is wrong. Gives what there is to say about it, and whether files were
    /// restored without content for that reason.
    pub(super) fn run(mut self, db: &Db, until: i64, even: bool, late: bool) -> Res<(Vec<String>, bool)> {
        let mut needed = needed(db)?;
        if needed.is_empty() {
            return Ok((vec![], false));
        }
        let newest = self.listed.keys().max().copied().unwrap_or(0);
        for id in self.listed.keys().filter(|id| !self.there.contains_key(id)) {
            self.bad.push(format!("volume {id:016x} is missing from the backup"));
        }
        // the upper bits of an id are the time at which the volume was begun
        let begun = |id: u64| (id >> 20) as i64;
        let likely = |f: &Self, id: u64| f.listed.contains_key(&id) || id > newest && begun(id) <= until.saturating_add(LATE);
        let first = self.there.keys().copied().filter(|id| likely(&self, *id)).collect();
        self.fetch(first, true)?;
        let mut hurt = check(self.stage, &needed)?;
        // those of another member, and then those begun later, into which something may have been moved
        for older in [true, false] {
            let more: Vec<u64> = self.there.keys().copied().filter(|id| !older || *id < newest).collect();
            if hurt.is_empty() || more.is_empty() {
                continue;
            }
            eprintln!("restore: parts of {} files are not in the volumes where they should be: looking in {} others", hurt.len(), more.len());
            if self.fetch(more, false)? {
                needed.retain(|n| hurt.contains(&n.0));
                hurt = check(self.stage, &needed)?;
            }
        }
        let late = late && self.bad.is_empty() && is_absent(self.stage, &self.ends, &hurt, &needed)?;
        let mut notes: Vec<String> = verdict(db, &hurt, &self.bad, even, late)?.into_iter().collect();
        if hurt.is_empty() && !self.bad.is_empty() {
            notes.push(format!("WARNING: the backup is damaged, but no file that was restored needs what is lost: {}", self.bad.join("; ")));
        }
        Ok((notes, late && !hurt.is_empty()))
    }
    /// Fetches these volumes. False: there is no room for them, which is only an error if they `must` be had.
    fn fetch(&mut self, ids: Vec<u64>, must: bool) -> Res<bool> {
        let all: Vec<Vec<Range>> = ids.iter().filter_map(|id| self.there.remove(id).map(|r| self.in_order(r))).collect();
        let bytes: u64 = all.iter().flatten().map(|r| r.to - r.from).sum();
        if let Some((_, _, free)) = sys::disk(self.stage).filter(|d| d.2 < bytes) {
            let m = format!("the files in the backup need {} MB, and {} has room for {} MB", bytes >> 20, self.stage.display(), free >> 20);
            if must {
                return err(INTERNAL_ERROR, m);
            }
            self.bad.push(m);
            return Ok(false);
        }
        let dir = self.stage.join(DIR);
        if !dir.exists() && !all.is_empty() {
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        // of each volume, how many pieces are still to come: who brings the last one puts it on the disk
        let open: HashMap<u64, AtomicUsize> = all.iter().filter_map(|v| Some((v.first()?.vol, AtomicUsize::new(v.len())))).collect();
        let jobs: Vec<Range> = all.into_iter().flatten().collect();
        let bad = Mutex::new(vec![]);
        each(&jobs, |r| {
            let file = File::options().write(true).create(true).truncate(false).mode(0o600).open(volume_file(self.stage, r.vol))?;
            match self.bring(r, &file) {
                Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound) => bad.lock().unwrap().push(e.to_string()),
                x => x?,
            }
            if open[&r.vol].fetch_sub(1, AcqRel) == 1 { file.sync_all() } else { Ok(()) }
        })?;
        self.bad.append(&mut bad.into_inner().unwrap());
        if !jobs.is_empty() {
            sys::sync_dir(&dir)?;
        }
        Ok(true)
    }
    /// The pieces of a volume that make it up. What is missing between them stays a hole in the file, and what is behind it can be found.
    fn in_order(&mut self, mut v: Vec<Range>) -> Vec<Range> {
        v.sort_by_key(|r| (r.from, Reverse(r.to)));
        let (vol, mut at) = (v[0].vol, 0);
        // (two members or two attempts may have sent the same bytes)
        v.retain(|r| {
            if r.from > at {
                self.bad.push(format!("bytes {at} to {} of volume {vol:016x} are missing from the backup", r.from));
            }
            let new = r.to > at;
            at = at.max(r.to);
            new
        });
        self.ends.insert(vol, at);
        if let Some(n) = self.listed.get(&vol).filter(|n| **n > at) {
            self.bad.push(format!("volume {vol:016x} ends at byte {at} in the backup, and should have {n}"));
        }
        v
    }
    /// Puts a piece in its place. Of a damaged one it keeps what comes before the damage.
    fn bring(&self, r: &Range, to: &File) -> io::Result<()> {
        let mut from = self.archive.vault.get(&r.name)?;
        let (mut b, mut at) = (vec![0; 1 << 20], r.from);
        loop {
            let n = from.read(&mut b)?;
            if n == 0 && at == r.to {
                return Ok(());
            }
            if n == 0 || at + n as u64 > r.to {
                return Err(io::Error::new(ErrorKind::InvalidData, format!("{} in the backup is not as long as its name says", r.name)));
            }
            to.write_all_at(&b[..n], at)?;
            at += n as u64;
        }
    }
}
/// Does something with each of these, with several threads. Gives the first error.
fn each<T: Sync>(all: &[T], f: impl Fn(&T) -> io::Result<()> + Sync) -> io::Result<()> {
    let (next, stop, bad) = (AtomicUsize::new(0), AtomicBool::new(false), Mutex::new(Ok(())));
    std::thread::scope(|s| {
        for _ in 0..HANDS.min(all.len()) {
            s.spawn(|| {
                while !stop.load(Relaxed)
                    && let Some(x) = all.get(next.fetch_add(1, Relaxed))
                {
                    if let Err(e) = f(x) {
                        stop.store(true, Relaxed);
                        *bad.lock().unwrap() = Err(e);
                    }
                }
            });
        }
    });
    bad.into_inner().unwrap()
}

/// Goes through the documents that name content.
fn cards(db: &Db, mut f: impl FnMut(&str, &[u8]) -> Res<()>) -> Res<()> {
    for ns in [CARDS, PARTS, VERSIONS] {
        let Some(c) = db.coll(ns)? else { continue };
        let d = c.look()?;
        for doc in d.ids.all().filter_map(|r| d.doc(&db.log, r)) {
            f(ns, doc)?;
        }
    }
    Ok(())
}
/// The blobs that a document names, and how long they are.
fn named(d: &[u8]) -> Res<Vec<(Id, u64)>> {
    let one = |p: El| Some((get(p.v, b"i").filter(|i| i.t == OID)?.v.try_into().ok()?, opt_int(p.v, "n", -1).try_into().ok()?));
    let all = get(d, b"c").map_or(Some(vec![]), |c| c.items().map(one).collect());
    all.map_or_else(|| err(INTERNAL_ERROR, format!("what is known of the file {} can't be read", title(CARDS, d))), Ok)
}
/// All that the data needs, in the order in which it was stored.
fn needed(db: &Db) -> Res<Vec<(Id, u64)>> {
    let mut v = vec![];
    cards(db, |_, d| {
        v.extend(named(d)?);
        Ok(())
    })?;
    v.sort_unstable();
    v.dedup();
    Ok(v)
}
/// What a person calls it.
fn title(ns: &str, d: &[u8]) -> String {
    match ns {
        PARTS => format!("part {} of an upload that has not ended", opt_int(d, "n", 0)),
        _ => {
            // (each on a line of its own, and an old version may be hurt while the file itself is whole)
            let version = opt_str(d, "v").filter(|_| ns == VERSIONS).map_or(String::new(), |v| format!(" (version {})", if v.is_empty() { "null" } else { v }));
            format!("{}/{}{version}", opt_str(d, "b").unwrap_or(""), opt_str(d, "k").unwrap_or(""))
        }
    }
}
/// Reads all that is needed. Gives what is missing or damaged.
fn check(data: &Path, needed: &[(Id, u64)]) -> Res<HashSet<Id>> {
    let blobs = Blobs::open(data)?;
    let hurt = Mutex::new(HashSet::new());
    each(needed, |(id, len)| {
        let good = match blobs.read(id, 0, *len).filter(|_| blobs.len(id) == Some(*len)) {
            None => false,
            Some(mut r) => match io::copy(&mut r, &mut io::sink()) {
                Err(e) if e.kind() == ErrorKind::InvalidData => false,
                r => r.map(|_| true)?,
            },
        };
        if !good {
            hurt.lock().unwrap().insert(*id);
        }
        Ok(())
    })?;
    Ok(hurt.into_inner().unwrap())
}
/// Are these not here, or only the beginning of them, as of what was on its way? Else some are damaged. `ends`: where the backup ends of each volume. Opening the newest
/// one makes it longer if that is in the middle of a piece, as after a crash, and then the piece seems to be there.
fn is_absent(data: &Path, ends: &HashMap<u64, u64>, hurt: &HashSet<Id>, needed: &[(Id, u64)]) -> Res<bool> {
    if hurt.is_empty() {
        return Ok(true);
    }
    let blobs = Blobs::open(data)?;
    Ok(needed.iter().filter(|n| hurt.contains(&n.0)).all(|(id, len)| blobs.len(id).is_none_or(|have| have < *len) || blobs.is_cut_off(id, ends)))
}
/// Says which files are hurt, as an error or, if the restore is to go on `even` so, as a note. `late`: they had not been saved yet.
/// None: all is well.
fn verdict(db: &Db, hurt: &HashSet<Id>, why: &[String], even: bool, late: bool) -> Res<Option<String>> {
    if hurt.is_empty() {
        return Ok(None);
    }
    let mut files = vec![];
    cards(db, |ns, d| {
        if named(d)?.iter().any(|b| hurt.contains(&b.0)) {
            files.push(title(ns, d));
        }
        Ok(())
    })?;
    files.sort();
    let n = files.len();
    let what = if late { "had not been saved yet when the backup ended" } else { "is missing or damaged" };
    let mut m = format!("the content of {n} {} {what}", if n == 1 { "file" } else { "files" });
    if !why.is_empty() {
        m += &format!(" ({}{})", why[..why.len().min(3)].join("; "), if why.len() > 3 { "; ..." } else { "" });
    }
    if !even && !late {
        files.truncate(NAMES);
    }
    m += &format!(":\n  {}", files.join("\n  "));
    if even || late {
        return Ok(Some(format!("WARNING: {m}\nThey are still listed, but can't be read: delete them or store them again. All others are whole.")));
    }
    if n > NAMES {
        m += &format!("\n  and {} more", n - NAMES);
    }
    err(INTERNAL_ERROR, format!("{m}\nWith --evenDamaged everything else is restored"))
}

/// Gives a new data directory the volumes of others, for a restore from copies. Of a volume that several have it takes the longest: what
/// is there only grows.
pub(super) fn gather(from: &[&Path], stage: &Path, bring: impl Fn(&Path, &Path) -> io::Result<()>) -> Res<()> {
    let mut best: BTreeMap<u64, (u64, std::path::PathBuf)> = BTreeMap::new();
    for dir in from {
        for (id, path) in volumes_in(dir)? {
            let n = path.metadata()?.len();
            if best.get(&id).is_none_or(|b| b.0 < n) {
                best.insert(id, (n, path));
            }
        }
    }
    if best.is_empty() {
        return Ok(());
    }
    let dir = stage.join(DIR);
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    for (_, path) in best.values() {
        bring(path, &dir).or_else(|e| crate::backups::restore::failed_at(path, e))?;
    }
    Ok(sys::sync_dir(&dir)?)
}
/// Sees whether a data directory has the content of all its files.
pub(super) fn verify(db: &Arc<Db>, stage: &Path, even: bool) -> Res<Option<String>> {
    verdict(db, &check(stage, &needed(db)?)?, &[], even, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_pieces() {
        let read = |s: &str| Range::read(s.into()).map(|r| (r.vol, r.from, r.to));
        assert_eq!(read("volumes/000000000000000a/0000000000000000-0000000000000040"), Some((10, 0, 64)));
        for s in ["volumes/a/0-40", "volumes/000000000000000a/0000000000000040-0000000000000040", "volumes/000000000000000a", "files/ab/abc", "volumes/000000000000000a/0000000000000000"] {
            assert!(read(s).is_none(), "{s} is taken");
        }
    }
    #[test]
    fn a_list_of_volumes() {
        let list = |id: &str| doc(|o| o.raw(ARRAY, b"volumes", &V::array([V::own(DOC, doc(|o| (o.str("id", id), o.i64("bytes", 7)).0))]).b));
        assert_eq!(read_list(&list("000000000000000a")).unwrap(), Listed::from([(10, 7)]));
        // never taken for one that needs nothing
        assert!(read_list(&list("../../etc/passwd")).is_err() && read_list(EMPTY).is_err() && read_list(b"x").is_err());
    }
}
