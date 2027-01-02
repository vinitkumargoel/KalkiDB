//! `--backupTo`: the server keeps a copy of its data in another place, up to date within seconds, and any moment of the last days
//! can be brought back from it (from_archive.rs). This is the form it has there. changes.rs and full.rs write it.
//!
//! What is there (vault.rs says how each object is written):
//!   archive                    what this place is, readable without the key
//!   key                        shows whether a key is the right one
//!   files/<ab>/<name>          data files, named by what is in them, so one that has not changed since the last backup is there once
//!   volumes/...                content of stored files. volumes.rs says how, and what else it keeps under lines/
//!   blobs/...                  which blobs the volumes hold, for a member that takes over (volumes/index.rs)
//!   lines/<line>/about         one history of a database. A server goes on with the line that holds its own past, or begins another
//!   lines/<line>/writer        which member writes to it, up to when everything is there, and if some content of stored files is not there
//!                              yet: the change up to which it is
//!   lines/<line>/full/<when>-<optime>.<term>     a full backup: the names of its files
//!   lines/<line>/leaps/<optime>.<term>-<before>-<after>      the clock was set back: what it said before this change, and with it
//!   lines/<line>/shards/<optime>.<term>        of config servers: which shards the cluster has from then on
//!   lines/<line>/changes/<day>/<from>-<to>       all records of the log between two optimes, in whole groups
//!
//! Only what a majority has and what is on this disk goes there, so nothing in it is ever undone. That also makes it all the same
//! which member writes, and does no harm when two do for a while: they write the same.
//! A full backup counts only once the changes have passed its end, for the same reason.
use crate::backups::cluster::KNOWN;
use crate::backups::files::belongs;
use crate::backups::moment::second_of;
use crate::backups::vault::{self, Key, Vault};
use crate::base::clock::now_ms;
use crate::replication::member::get_stamp;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

/// The newest form of an archive that this program knows.
const FORMAT: i64 = 1;
/// What some systems put at the top of each disk.
const LOST: &str = "lost+found";
/// The fields of a line for `Line::back`: the moments, and, if one of them isn't the first try, the number of each.
pub(super) const BACK: &str = "back";
pub(super) const TRIES: &str = "tries";
/// The field of a list of shards for `Archive::right_until`.
pub(super) const UNTIL: &str = "until";
/// The field for it in the document of the writer.
pub(super) const WHOLE: &str = "filesUpTo";

/// Reads a number as names have it: the optime and the term.
pub(super) fn read_place(s: &str) -> Option<Stamp> {
    let (ts, term) = s.split_once('.')?;
    Some(Stamp { ts: u64::from_str_radix(ts, 16).ok().filter(|_| ts.len() == 16)?, term: term.parse().ok()?, wall: 0, flags: 0 })
}
pub(super) fn show_place(s: &Stamp) -> String {
    format!("{:016x}.{}", s.ts, s.term)
}
/// A full backup, as its name tells it.
#[derive(Clone)]
pub(super) struct Full {
    pub(super) name: String,
    /// When it was begun.
    pub(super) wall: i64,
    /// It holds nothing newer than this. 0 without a log of changes.
    pub(super) end: Stamp,
}
impl Full {
    pub(super) fn name(line: &str, wall: i64, end: &Stamp) -> String {
        format!("lines/{line}/full/{wall:013}-{}", show_place(end))
    }
    pub(super) fn read(name: String) -> Option<Full> {
        let (wall, end) = name.rsplit('/').next()?.split_once('-')?;
        Some(Full { wall: wall.parse().ok()?, end: read_place(end)?, name })
    }
}
/// An object with changes: those after `from`, up to and with `to`.
#[derive(Clone)]
pub(super) struct Part {
    pub(super) name: String,
    pub(super) bytes: u64,
    pub(super) from: Stamp,
    pub(super) to: Stamp,
}
impl Part {
    pub(super) fn name(line: &str, from: &Stamp, to: &Stamp) -> String {
        let day = crate::types::date_format::iso(second_of(to), "").unwrap_or_default();
        format!("lines/{line}/changes/{}/{}-{}", &day[..10], show_place(from), show_place(to))
    }
    fn read(name: String, bytes: u64) -> Option<Part> {
        let (from, to) = name.rsplit('/').next()?.split_once('-')?;
        Some(Part { from: read_place(from)?, to: read_place(to)?, name, bytes })
    }
}
/// The clock that dates the changes was set back. Those before it may be dated later than those after it, so that a time alone does not say
/// which are meant.
pub(super) struct Leap {
    pub(super) name: String,
    /// The first change after that.
    pub(super) at: Stamp,
    /// What the clock said for the one before, in milliseconds, and for this one.
    pub(super) before: i64,
    pub(super) after: i64,
}
impl Leap {
    pub(super) fn name(line: &str, at: &Stamp, before: i64, after: i64) -> String {
        format!("lines/{line}/leaps/{}-{before:013}-{after:013}", show_place(at))
    }
    fn read(name: String) -> Option<Leap> {
        let mut p = name.rsplit('/').next()?.split('-');
        Some(Leap { at: read_place(p.next()?)?, before: p.next()?.parse().ok()?, after: p.next()?.parse().ok()?, name })
    }
    /// Were there changes of this time before it, and others after it?
    pub(super) fn has(&self, ms: i64) -> bool {
        self.after < ms && ms <= self.before
    }
}
/// A moment that data was brought back to, as an optime, and how many times that had been done with this set, this time included: whoever is not
/// content with what came after it does it again.
#[derive(Clone, Copy, PartialEq)]
pub struct Back {
    pub(super) to: u64,
    pub(super) again: u32,
}
/// One history of a database.
pub(super) struct Line {
    pub(super) id: String,
    /// The replica set it is of. Empty: of a server without one.
    pub(super) set: Vec<u8>,
    pub(super) name: String,
    pub(super) began: i64,
    /// Lines are numbered as they begin, whatever the clocks say. 0: of an older version, which didn't.
    pub(super) number: u64,
    /// The moments that its data and what that was restored from had been brought back to. None: an older version didn't say.
    pub(super) back: Option<Vec<Back>>,
    /// The last change from before it. 0: an older version didn't say.
    pub(super) first: u64,
    /// What it is in a sharded cluster: "shard" or "config". Empty: it is not in one.
    pub(super) part: String,
}
/// A file of a full backup.
pub(super) struct Piece {
    pub(super) file: String,
    pub(super) name: String,
    pub(super) bytes: u64,
    /// What the file looked like when it was read: if it still does, it need not be read again.
    pub(super) look: u64,
}
impl Piece {
    /// Is the name one that this program gives (vault/seal.rs)? The list may be made up.
    pub(super) fn is_named(&self) -> bool {
        self.name.len() >= 3 && self.name.bytes().all(|c| c.is_ascii_alphanumeric())
    }
    fn read(d: &[u8]) -> Piece {
        let (text, number) = (|k| opt_str(d, k).unwrap_or("").to_string(), |k| opt_int(d, k, 0) as u64);
        Piece { file: text("file"), name: text("name"), bytes: number("bytes"), look: number("look") }
    }
    /// The list in the description of a full backup.
    pub(super) fn write(o: &mut Vec<u8>, pieces: &[Piece]) {
        let l = o.begin_el(ARRAY, b"files");
        for (i, p) in pieces.iter().enumerate() {
            let x = o.begin_el(DOC, i.to_string().as_bytes());
            o.str("file", &p.file);
            o.str("name", &p.name);
            o.i64("bytes", p.bytes as i64);
            o.i64("look", p.look as i64);
            o.end(x);
        }
        o.end(l);
    }
}
/// Says which member writes to a line.
pub(super) fn writer_of(line: &str) -> String {
    format!("lines/{line}/writer")
}
/// Says which cluster a line is of.
pub(super) fn cluster_of(line: &str) -> String {
    format!("lines/{line}/cluster")
}
/// What `Archive::whole` gives, out of that document.
pub(super) fn whole_of(d: &[u8]) -> Option<Stamp> {
    get(d, WHOLE.as_bytes()).map(|_| get_stamp(d, WHOLE))
}
pub(super) fn object_of(piece: &str) -> String {
    // (a list that was made up can hold any name)
    format!("files/{}/{piece}", piece.get(..2).unwrap_or("-"))
}
pub(super) fn wrong(m: impl Into<String>) -> io::Error {
    io::Error::other(m.into())
}

/// Does the key open something of what the archive holds?
fn opens_any(vault: &Vault) -> io::Result<bool> {
    Ok(vault.place.groups("lines/")?.iter().any(|id| vault.get_doc(&format!("lines/{id}/about")).is_ok()))
}
/// An archive that is there.
pub(super) struct Archive {
    pub(super) vault: Vault,
    pub(super) id: String,
}
impl Archive {
    /// Opens an archive. None: the place is empty.
    pub(super) fn open(at: &str, key: Option<Key>) -> io::Result<Option<Archive>> {
        let vault = Vault { place: vault::open(at)?, key };
        let mut b = vec![];
        match vault.place.get("archive") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let there = vault.place.groups("")?;
                if there.iter().any(|g| g == "lines") {
                    return Err(wrong(format!("the file \"archive\" is missing in {at}, and without it the rest can't be used. It was deleted there, or not everything was copied")));
                }
                if there.iter().any(|g| g != LOST) {
                    return Err(wrong(format!("{at} holds other files and no backup. Give a place of its own")));
                }
                return Ok(None);
            }
            r => r?.read_to_end(&mut b)?,
        };
        let d = crate::storage::store::sealed(&b).ok_or_else(|| wrong(format!("the file \"archive\" in {at} is damaged")))?;
        if opt_int(d, "format", 0) > FORMAT {
            return Err(wrong(format!("the backup in {at} was made by a newer version of KalkiDB")));
        }
        match (opt_bool(d, "encrypted", false), vault.key.is_some()) {
            (true, false) => return Err(wrong(format!("the backup in {at} is encrypted: --backupKey names the file with its secret"))),
            (false, true) => return Err(wrong(format!("the backup in {at} is not encrypted. To encrypt, begin in another place"))),
            (true, true) => match vault.get_doc("key") {
                Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) => {
                    // it is only there for this question, and others can answer it too
                    if !opens_any(&vault)? {
                        let what = if e.kind() == io::ErrorKind::NotFound { ", and the file \"key\" in it is missing" } else { ", or the file \"key\" in it is damaged" };
                        return Err(wrong(format!("the secret in --backupKey is not the one that the backup in {at} was made with{what}")));
                    }
                    eprintln!("the file \"key\" in {at} is missing or damaged. The secret is the right one all the same: it opens the rest");
                }
                r => _ = r?,
            },
            _ => {}
        }
        Ok(Some(Archive { id: opt_str(d, "id").unwrap_or("").into(), vault }))
    }
    /// Begins an archive, or opens the one that another member has begun just now: all of them may start with the same option, and only
    /// one may say what this place is. Nothing that is there is written over.
    pub(super) fn begin(at: &str, key: Option<Key>) -> io::Result<Archive> {
        let vault = Vault { place: vault::open(at)?, key };
        let id = crate::base::hash::hex(&crate::types::bson::new_oid());
        let d = doc(|o| {
            o.i64("format", FORMAT);
            o.str("id", &id);
            o.bool("encrypted", vault.key.is_some());
            o.date("made", now_ms());
        });
        if vault.place.put_new("archive", &[&hash_bytes(7, &d).to_le_bytes(), &d[..]].concat())? {
            let about = "This is a backup of a KalkiDB database. Do not change or rename anything in here.\nTo see what it holds:  kalkidb backup list --from <this place>\nTo bring it back:      kalkidb restore --from <this place> --dbpath <new directory>\nIf it is encrypted, both need --backupKey <file with the secret>.\n";
            vault.place.put("README.txt", &mut about.as_bytes())?;
        }
        // where the place can't tell whether it was there already, the last one has it
        std::thread::sleep(crate::backups::writer::SURE);
        Archive::settle(&vault)?;
        Archive::open(at, vault.key)?.ok_or_else(|| wrong(format!("what has just been written to {at} is not there")))
    }
    /// Notes which secret this archive is made with, if that is still open: whoever began it may have been stopped before it did.
    pub(super) fn settle(vault: &Vault) -> io::Result<()> {
        if vault.key.is_none() || !matches!(vault.place.get("key"), Err(e) if e.kind() == io::ErrorKind::NotFound) || vault.place.groups("")?.iter().any(|g| g != LOST) {
            return Ok(());
        }
        let mut b = vec![];
        match vault.place.get("archive") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            r => r?.read_to_end(&mut b)?,
        };
        let Some(d) = crate::storage::store::sealed(&b).filter(|d| opt_bool(d, "encrypted", false)) else { return Ok(()) };
        let id = doc(|o| o.str("id", opt_str(d, "id").unwrap_or("")));
        vault.place.put_new("key", &vault.sealed("key", &id)?)?;
        std::thread::sleep(crate::backups::writer::SURE);
        Ok(())
    }
    /// Its lines, the one that began first in front. One that can't be used is left out, with a word about it.
    pub(super) fn lines(&self) -> io::Result<Vec<Line>> {
        let (v, bad) = self.all_lines()?;
        bad.iter().for_each(|m| eprintln!("WARNING: a part of the backup is left out: {m}"));
        Ok(v)
    }
    /// The same, and what is wrong with those that can't be used.
    pub(super) fn all_lines(&self) -> io::Result<(Vec<Line>, Vec<String>)> {
        let (mut v, mut bad) = (vec![], vec![]);
        for id in self.vault.place.groups("lines/")? {
            let d = match self.vault.get_doc(&format!("lines/{id}/about")) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    // (one that has just begun has nothing else yet)
                    if !self.fulls(&id)?.is_empty() || !self.vault.place.list(&format!("lines/{id}/changes/"))?.is_empty() {
                        bad.push(format!("lines/{id}/about is missing, so that what else is there can't be used"));
                    }
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    bad.push(e.to_string());
                    continue;
                }
                r => r?,
            };
            // (older versions did not say)
            if opt_str(&d, "archive").is_some_and(|a| a != self.id) {
                bad.push(format!("line {id} belongs to another backup"));
                continue;
            }
            v.push(Line {
                set: get(&d, b"set").and_then(|e| e.v.get(5..)).unwrap_or(&[]).to_vec(),
                name: opt_str(&d, "name").unwrap_or("").into(),
                part: opt_str(&d, "part").unwrap_or("").into(),
                number: opt_int(&d, "number", 0) as u64,
                back: get(&d, BACK.as_bytes()).map(|l| {
                    let tries: Vec<u32> = get(&d, TRIES.as_bytes()).iter().flat_map(|t| t.items()).map(|e| e.as_i64().unwrap_or(1) as u32).collect();
                    l.items().enumerate().map(|(i, e)| Back { to: rd64(e.v), again: tries.get(i).copied().unwrap_or(1) }).collect()
                }),
                first: get(&d, b"first").map_or(0, |e| rd64(e.v)),
                began: get(&d, b"began").map(|e| rd64(e.v) as i64).unwrap_or(0),
                id,
            });
        }
        Ok((in_order(v), bad))
    }
    /// Sees to it that the place still is what it was: somebody may have emptied it, or taken away what the rest needs.
    pub(super) fn still(&self, line: &str) -> io::Result<()> {
        let gone = |what: &str| wrong(format!("{what} is gone from the backup: somebody has deleted it, and nothing that was saved can be brought back without it"));
        let mut b = vec![];
        match self.vault.place.get("archive") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(gone("the file \"archive\"")),
            r => r?.read_to_end(&mut b)?,
        };
        if crate::storage::store::sealed(&b).is_none_or(|d| opt_str(d, "id") != Some(&self.id)) {
            return Err(wrong("the file \"archive\" of the backup is another one than before"));
        }
        match self.vault.get_doc(&format!("lines/{line}/about")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(gone(&format!("the file \"lines/{line}/about\""))),
            r => r.map(|_| ()),
        }
    }
    /// The full backups of a line, oldest first: by what they hold. The clock may have been wrong when one was made.
    pub(super) fn fulls(&self, line: &str) -> io::Result<Vec<Full>> {
        let mut v: Vec<Full> = self.vault.place.list(&format!("lines/{line}/full/"))?.into_iter().filter_map(|i| Full::read(i.name)).collect();
        v.sort_by_key(|f| (f.end.ts, f.wall));
        Ok(v)
    }
    /// When config servers noted which shards there are, in order: since when, and the name of the object.
    pub(super) fn shard_lists(&self, line: &str) -> io::Result<Vec<(u64, String)>> {
        let mut v: Vec<(u64, String)> = self.vault.place.list(&format!("lines/{line}/shards/"))?.into_iter().filter_map(|i| Some((read_place(i.name.rsplit('/').next()?)?.ts, i.name))).collect();
        v.sort();
        Ok(v)
    }
    /// Up to when the list before this one was still right. None: an older version didn't say.
    pub(super) fn right_until(&self, list: &str) -> Option<u64> {
        get(&self.vault.get_doc(list).ok()?, UNTIL.as_bytes()).map(|e| rd64(e.v))
    }
    /// The names of the shards' sets in one of these, or in another object that says so.
    pub(super) fn shards_in(&self, name: &str) -> io::Result<BTreeSet<String>> {
        let d = self.vault.get_doc(name)?;
        Ok(get(&d, KNOWN.as_bytes()).iter().flat_map(|l| l.items()).filter_map(|e| e.as_str().map(str::to_string)).collect())
    }
    /// The changes of a line, in order.
    pub(super) fn parts(&self, line: &str) -> io::Result<Vec<Part>> {
        let mut v: Vec<Part> = self.vault.place.list(&format!("lines/{line}/changes/"))?.into_iter().filter_map(|i| Part::read(i.name, i.bytes)).collect();
        v.sort_by_key(|p| (p.from.ts, p.to.ts));
        Ok(v)
    }
    /// When its clock was set back.
    pub(super) fn leaps(&self, line: &str) -> io::Result<Vec<Leap>> {
        Ok(self.vault.place.list(&format!("lines/{line}/leaps/"))?.into_iter().filter_map(|i| Leap::read(i.name)).collect())
    }
    pub(super) fn pieces(&self, full: &str) -> io::Result<Vec<Piece>> {
        let d = self.vault.get_doc(full)?;
        let list = get(&d, b"files");
        Ok(list.iter().flat_map(|l| l.items()).map(|x| Piece::read(x.v)).collect())
    }
    /// The bytes of many objects, one after the other. Some are fetched at once, as each may have a long way.
    pub(super) fn ahead(self: &Arc<Archive>, names: Vec<String>) -> Ahead {
        Ahead { archive: self.clone(), names: names.into_iter(), on: VecDeque::new() }
    }
    /// Fetches a file of a full backup, and sees that it is what was saved.
    pub(super) fn bring(&self, p: &Piece, to: &Path) -> io::Result<()> {
        // names come from a file that someone may have made up
        if !belongs(Path::new(&p.file)) || p.file.contains('/') || !p.is_named() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is no file of a database", p.file)));
        }
        let to = to.join(&p.file);
        self.vault.fetch(&object_of(&p.name), &to)?;
        if self.vault.name_of(&mut File::open(&to)?)? != p.name {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is not what was saved as {}", p.name, p.file)));
        }
        Ok(())
    }
    /// A small file of a full backup, which has to be what was saved.
    pub(super) fn bytes(&self, p: &Piece) -> io::Result<Vec<u8>> {
        let mut b = vec![];
        if p.is_named() {
            self.vault.get(&object_of(&p.name))?.read_to_end(&mut b)?;
        }
        if self.vault.name_of(&mut &b[..])? != p.name {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is not what was saved as {}", p.name, p.file)));
        }
        Ok(b)
    }
    /// The last change that was saved, as its writer says: whatever lies before it has to be here. Ask for it before the list of the changes,
    /// since more of them may come meanwhile. None: nobody has written yet.
    pub(super) fn saved_to(&self, line: &str) -> io::Result<Option<Stamp>> {
        match self.vault.get_doc(&writer_of(line)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            r => r.map(|d| Some(get_stamp(&d, "end"))),
        }
    }
    /// The cluster that this line began in, as the id of its config servers' set. None: it doesn't say.
    pub(super) fn cluster(&self, line: &str) -> Option<Vec<u8>> {
        get(&self.vault.get_doc(&cluster_of(line)).ok()?, b"config").and_then(|e| e.v.get(5..)).map(<[u8]>::to_vec)
    }
    /// By the clock of the server, up to when everything is here, even if nothing has changed for a while.
    pub(super) fn told(&self, line: &str) -> i64 {
        self.vault.get_doc(&writer_of(line)).ok().and_then(|d| get(&d, b"upto").map(|e| rd64(e.v) as i64)).unwrap_or(0)
    }
    /// If the changes are ahead of the stored files: the last change up to which all content is here that they name.
    pub(super) fn whole(&self, line: &str) -> Option<Stamp> {
        whole_of(&self.vault.get_doc(&writer_of(line)).ok()?)
    }
}
/// Lines as they began. Those of an older version, which gave no numbers and may have been started again in between, are placed among the others by
/// their time.
fn in_order(v: Vec<Line>) -> Vec<Line> {
    let (mut all, mut old): (Vec<Line>, Vec<Line>) = v.into_iter().partition(|l| l.number > 0);
    all.sort_by(|a, b| (a.number, a.began, &a.id).cmp(&(b.number, b.began, &b.id)));
    old.sort_by(|a, b| (a.began, &a.id).cmp(&(b.began, &b.id)));
    for l in old {
        let at = all.iter().rposition(|x| x.began <= l.began).map_or(0, |i| i + 1);
        all.insert(at, l);
    }
    all
}
pub(super) struct Ahead {
    archive: Arc<Archive>,
    names: std::vec::IntoIter<String>,
    on: VecDeque<std::thread::JoinHandle<io::Result<Vec<u8>>>>,
}
impl Iterator for Ahead {
    type Item = io::Result<Vec<u8>>;
    fn next(&mut self) -> Option<io::Result<Vec<u8>>> {
        /// Objects that are fetched at once: 8 MB each, about.
        const HANDS: usize = 8;
        while self.on.len() < HANDS
            && let Some(n) = self.names.next()
        {
            let a = self.archive.clone();
            self.on.push_back(std::thread::spawn(move || {
                let mut b = vec![];
                a.vault.get(&n)?.read_to_end(&mut b)?;
                Ok(b)
            }));
        }
        self.on.pop_front().map(|t| t.join().unwrap_or_else(|_| Err(wrong("a thread failed"))))
    }
}
/// Of parts in order, those that lead on from `at` without a gap, and where they end.
pub(super) fn chain(parts: &[Part], mut at: Stamp) -> (Vec<&Part>, Stamp) {
    let mut v = vec![];
    for p in parts {
        if p.to.ts <= at.ts {
            continue;
        }
        if p.from.ts > at.ts {
            break;
        }
        v.push(p);
        at = p.to;
    }
    (v, at)
}
/// A stretch of time in which any moment can be brought back.
pub(super) struct Span {
    /// The end of a full backup.
    pub(super) from: Stamp,
    /// Where the changes after it end.
    pub(super) to: Stamp,
}
/// Those of a line, in order.
/// After the last moment that can be brought back: the change up to which there should be more. `said` is what the writer says.
pub(super) fn cut_off(spans: &[Span], parts: &[Part], said: Option<Stamp>) -> Option<Stamp> {
    let end = spans.last()?.to.ts;
    let last = parts.iter().map(|p| p.to).chain(said).max_by_key(|s| s.ts)?;
    (last.ts > end).then_some(last)
}
pub(super) fn spans(fulls: &[Full], parts: &[Part]) -> Vec<Span> {
    let mut v: Vec<Span> = vec![];
    for f in fulls.iter().filter(|f| f.end.ts > 0) {
        let to = chain(parts, f.end).1;
        match v.last_mut() {
            Some(l) if l.to.ts >= f.end.ts => {
                if to.ts > l.to.ts {
                    l.to = to;
                }
            }
            _ => v.push(Span { from: f.end, to }),
        }
    }
    v
}
