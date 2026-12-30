//! Brings stored files to an archive.
//!
//! What makes it right: a card is written only after its blobs are on disk (doors/files). So first the end of the changes is read that
//! are to be saved, then the volumes are looked at and sent, and then those changes. Whatever their cards name was in the volumes.
//!
//! The server may delete a volume while it is on its way here. It does so only when nothing in it lives: what lived has been written to
//! another volume and is found there from then on. So when one is gone, all volumes are looked at once more, until a look finds each of
//! its volumes there. A blob that a card names and that is in none of these had been let go before that look, and that happens only after
//! its card was replaced or deleted. That change is in the log too, so the newest state lacks nothing. A moment between the two, which is
//! shorter than what the backup was behind, may have a card without its content. That
//! happens only on a full disk: else such a volume stays until it is here (`Blobs::hold`, which changes.rs calls).
//!
//! A secondary may know a card before it has the blob. Then the content is sent as soon as it is here.
//!
//! What of which volume is saved stands in a file beside the data, as a volume may have another name in the archive. That is needed when
//! an older state of the data directory has come back: its newest volume then goes on differently from the one that is saved.
use super::*;
use crate::backups::keeper::Keeper;
use crate::base::clock::now_ms;
use crate::commands::cmd::Server;
use crate::storage::blobs::{FRONT, Info, renamed};
use crate::storage::store::{sealed, write_doc};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{ErrorKind, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most bytes in one object. After a crash at most so many are sent again.
const RANGE: u64 = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 32 << 20 };
/// The file that says what is saved.
const KNOWN: &str = "saved-volumes";
/// So often it is written while much is sent. What it doesn't know yet after a crash is compared with what is in the archive.
const NOTE: Duration = Duration::from_secs(5);

/// How often all volumes are looked at again because one has been deleted meanwhile.
const LOOKS: usize = 20;

/// How much of a volume is saved, and under which id.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sent {
    name: u64,
    end: u64,
}
pub(in crate::backups) struct Sender {
    archive: Arc<Archive>,
    line: String,
    /// Where the changes were when this one began.
    began: Stamp,
    file: PathBuf,
    /// What this data directory calls itself.
    by: String,
    /// By the ids that they have here.
    volumes: BTreeMap<u64, Sent>,
    /// Ids that the archive had when this one looked.
    taken: HashSet<u64>,
    /// The stretch that this member writes, and the volumes that it names.
    stretch: Option<(Stretch, BTreeSet<u64>)>,
    /// The number of the next one.
    next: u64,
    noted: Instant,
}
impl Sender {
    /// Looks at what is saved. `done`: up to where the changes are.
    pub(in crate::backups) fn open(k: &Keeper, srv: &Server, archive: &Arc<Archive>, line: &str, done: Stamp) -> io::Result<Sender> {
        let file = srv.db.dir.join(KNOWN);
        let (by, known) = read_known(&file, &archive.id)?;
        let there = all(archive)?;
        let mut stretches = Stretch::all(archive, line)?;
        let next = stretches.last().map_or(1, |s| s.n + 1);
        let stretch = match stretches.pop() {
            Some(s) => Some((s.get(archive)?, s)).filter(|((who, _), _)| *who == by).map(|((_, ids), s)| (s, ids)),
            None => None,
        };
        let taken = there.keys().copied().collect();
        let mut s = Sender { archive: archive.clone(), line: line.into(), began: done, file, by, volumes: BTreeMap::new(), taken, stretch, next, noted: Instant::now() };
        k.saved(|v| v.retain(|id, bytes| there.get(id).is_some_and(|r| Saved { ranges: r.clone() }.end() >= *bytes)));
        for v in srv.db.blobs.volumes()? {
            if let Some(x) = s.look(&v, known.get(&v.id), &there)? {
                s.volumes.insert(v.id, x);
            }
        }
        Ok(s)
    }
    /// What the archive has of a volume. None: nothing that can be gone on with.
    fn look(&self, v: &Info, known: Option<&Sent>, there: &BTreeMap<u64, Vec<Range>>) -> io::Result<Option<Sent>> {
        let name = known.map_or(v.id, |s| s.name);
        let Some(ranges) = there.get(&name) else { return Ok(known.filter(|s| s.end == 0).copied()) };
        let saved = Saved { ranges: ranges.clone() };
        let found = Sent { name, end: saved.end() };
        // One that this directory has not sent (it was restored, or its notes are lost) is only used as it is: whoever has sent it may add
        // to it.
        let fits = saved.whole() && if known.is_some() { found.end <= v.bytes } else { found.end == v.bytes && v.full };
        if !fits {
            return Ok(None);
        }
        // A crash before it was noted, or another past than ours? Blobs have ids of their own, so then the last bytes differ.
        let same = known == Some(&found) || self.is_same(v, name, ranges.last().unwrap())?;
        Ok(same.then_some(found))
    }
    fn is_same(&self, v: &Info, name: u64, r: &Range) -> io::Result<bool> {
        let Some(mut ours) = part(v, name, r.from, r.to)? else { return Ok(false) };
        let mut theirs = self.archive.vault.get(&r.name)?;
        let (mut a, mut b) = (vec![], vec![]);
        loop {
            (a.clear(), b.clear());
            ours.by_ref().take(1 << 20).read_to_end(&mut a)?;
            match theirs.by_ref().take(1 << 20).read_to_end(&mut b) {
                // told of by verify. It is sent again
                Err(e) if e.kind() == ErrorKind::InvalidData => return Ok(false),
                r => r?,
            };
            if a != b || a.is_empty() {
                return Ok(a == b);
            }
        }
    }
    /// Sends all that is new in the volumes. When this returns, all blobs that were whole when it was called are in the archive, but for
    /// those that nobody needs any more.
    pub(in crate::backups) fn send(&mut self, k: &Keeper, srv: &Server) -> io::Result<()> {
        let mut looks = 0;
        loop {
            let there = srv.db.blobs.volumes()?;
            self.name(&there)?;
            let mut gone = false;
            for v in &there {
                if !self.send_one(k, v)? {
                    // the server deletes the file and forgets the volume, one after the other. This is neither
                    if looks >= LOOKS {
                        return Err(wrong(format!("{} is not there any more, though the server needs it", v.path.display())));
                    }
                    gone = true;
                }
            }
            self.volumes.retain(|id, _| there.iter().any(|v| v.id == *id));
            if !gone {
                break;
            }
            looks += 1;
            k.nap(Duration::from_millis(100));
        }
        self.note(false)?;
        // A full backup in the making may have cards from when a volume was still there.
        let making = k.status().making > 0;
        k.saved(|all| {
            if !making {
                all.clear();
            }
            all.extend(self.volumes.values().map(|s| (s.name, s.end)));
        });
        Ok(())
    }
    /// How many bytes of each volume are saved, by the ids that they have here.
    pub(in crate::backups) fn sent(&self) -> HashMap<u64, u64> {
        self.volumes.iter().map(|(id, s)| (*id, s.end)).collect()
    }
    /// Gives new volumes the ids that they have in the archive, and writes them down there before anything of them comes.
    fn name(&mut self, there: &[Info]) -> io::Result<()> {
        let mut top = self.volumes.values().map(|s| s.name).max().unwrap_or(0);
        let mut new = false;
        for v in there {
            if self.volumes.contains_key(&v.id) {
                continue;
            }
            // Always the highest that this member has: needed() relies on that. Its own, if that will do.
            let mut name = v.id;
            if name <= top || self.taken.contains(&name) {
                name = ((now_ms() as u64) << 20 | rd32(&random_bytes::<4>()) as u64 >> 12).max(top + 1);
            }
            top = name;
            self.volumes.insert(v.id, Sent { name, end: 0 });
            new = true;
        }
        if new {
            self.note(true)?;
        }
        let ids: BTreeSet<u64> = self.volumes.values().map(|s| s.name).collect();
        if ids.is_empty() || self.stretch.as_ref().is_some_and(|(_, has)| ids.is_subset(has)) {
            return Ok(());
        }
        let (s, mut has) = self.stretch.take().unwrap_or_else(|| {
            let name = Stretch::name(&self.line, self.next, &self.began);
            (Stretch { name, n: self.next, began: self.began }, BTreeSet::new())
        });
        has.extend(ids);
        s.put(&self.archive, &self.by, &has)?;
        self.stretch = Some((s, has));
        Ok(())
    }
    /// False: it is not there any more.
    fn send_one(&mut self, k: &Keeper, v: &Info) -> io::Result<bool> {
        let Sent { name, mut end } = self.volumes[&v.id];
        while end < v.bytes {
            let to = v.bytes.min(end + RANGE);
            let Some(from) = part(v, name, end, to)? else { return Ok(false) };
            self.archive.vault.put(&Range::name(name, end, to), &mut Watched { from, left: to - end, keeper: k })?;
            k.note(|s| (s.sent, s.files) = (s.sent + to - end, s.files + to - end));
            end = to;
            self.volumes.insert(v.id, Sent { name, end });
            if self.noted.elapsed() > NOTE {
                self.note(true)?;
            }
        }
        Ok(true)
    }
    /// Writes down what is saved, if that is new.
    fn note(&mut self, always: bool) -> io::Result<()> {
        let d = doc(|o| {
            o.str("archive", &self.archive.id);
            o.str("by", &self.by);
            let one = |(id, s): (&u64, &Sent)| {
                V::own(
                    DOC,
                    doc(|o| {
                        o.i64("id", *id as i64);
                        o.i64("as", s.name as i64);
                        o.i64("end", s.end as i64);
                    }),
                )
            };
            o.raw(ARRAY, b"volumes", &V::array(self.volumes.iter().map(one)).b);
        });
        self.noted = Instant::now();
        let has = std::fs::read(&self.file).ok();
        if self.volumes.is_empty() && has.is_none() || !always && has.as_deref().and_then(sealed) == Some(&d[..]) {
            return Ok(());
        }
        write_doc(&self.file, &d)
    }
}
/// What this directory calls itself in this archive, and what it has saved there.
fn read_known(file: &std::path::Path, archive: &str) -> io::Result<(String, BTreeMap<u64, Sent>)> {
    let b = match std::fs::read(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => vec![],
        r => r?,
    };
    let known = sealed(&b).filter(|d| opt_str(d, "archive") == Some(archive));
    let Some(d) = known else { return Ok((crate::base::hash::hex(&new_oid()), BTreeMap::new())) };
    let one = |e: El| (opt_int(e.v, "id", 0) as u64, Sent { name: opt_int(e.v, "as", 0) as u64, end: opt_int(e.v, "end", 0) as u64 });
    Ok((opt_str(d, "by").unwrap_or("").into(), get(d, b"volumes").iter().flat_map(|l| l.items()).map(one).collect()))
}
/// The bytes from..to of a volume, as the archive has them under this name. None: it is not there any more. (Once it is open it can be
/// read to its end, even if it is deleted.)
fn part(v: &Info, name: u64, from: u64, to: u64) -> io::Result<Option<Box<dyn Read>>> {
    let mut f = match File::open(&v.path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        r => r?,
    };
    if from > 0 || name == v.id {
        f.seek(SeekFrom::Start(from))?;
        return Ok(Some(Box::new(f.take(to - from))));
    }
    let mut front = [0; FRONT];
    f.read_exact(&mut front)?;
    Ok(Some(Box::new(io::Cursor::new(renamed(&front, name)).chain(f).take(to))))
}
/// What is being sent. It ends with an error if the server can't wait any longer, or if there is less than there should be.
struct Watched<'a> {
    from: Box<dyn Read>,
    left: u64,
    keeper: &'a Keeper,
}
impl Read for Watched<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.keeper.is_late() {
            return Err(wrong("the server stops"));
        }
        let n = self.from.read(b)?;
        self.left -= n as u64;
        if n == 0 && self.left > 0 && !b.is_empty() {
            return Err(wrong("a volume of stored files is shorter than it was"));
        }
        Ok(n)
    }
}
