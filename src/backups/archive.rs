//! `--backupTo`: the server keeps a copy of its data in another place, up to date within seconds, and any moment of the last days
//! can be brought back from it (restore.rs).
//!
//! What is there (vault.rs says how each object is written):
//!   archive                    what this place is, readable without the key
//!   key                        shows whether a key is the right one
//!   files/<ab>/<name>          data files, named by what is in them, so one that has not changed since the last backup is there once
//!   lines/<line>/about         one history of a database. A server goes on with the line that holds its own past, or begins another
//!   lines/<line>/writer        which member writes to it, and up to when everything is there
//!   lines/<line>/full/<when>-<optime>.<term>     a full backup: the names of its files
//!   lines/<line>/changes/<day>/<from>-<to>       all records of the log between two optimes, in whole groups
//!
//! Only what a majority has and what is on this disk goes there, so nothing in it is ever undone. That also makes it all the same
//! which member writes, and does no harm when two do for a while: they write the same.
//! A full backup counts only once the changes have passed its end, for the same reason.
use crate::backups::files::part_of_it;
use crate::backups::vault::{self, Key, Vault};
use crate::base::clock::now_ms;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

/// The newest form of an archive that this program knows.
pub(super) const FORMAT: i64 = 1;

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
pub struct Full {
    pub name: String,
    /// When it was begun.
    pub wall: i64,
    /// It holds nothing newer than this. 0 without a log of changes.
    pub end: Stamp,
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
pub struct Part {
    pub name: String,
    pub bytes: u64,
    pub from: Stamp,
    pub to: Stamp,
}
impl Part {
    pub(super) fn name(line: &str, from: &Stamp, to: &Stamp) -> String {
        let day = crate::types::date_format::iso((to.ts >> 32) as i64 * 1000, "").unwrap_or_default();
        format!("lines/{line}/changes/{}/{}-{}", &day[..10], show_place(from), show_place(to))
    }
    pub(super) fn read(name: String, bytes: u64) -> Option<Part> {
        let (from, to) = name.rsplit('/').next()?.split_once('-')?;
        Some(Part { from: read_place(from)?, to: read_place(to)?, name, bytes })
    }
}
/// One history of a database.
pub struct Line {
    pub id: String,
    /// The replica set it is of. Empty: of a server without one.
    pub set: Vec<u8>,
    pub name: String,
    pub began: i64,
    /// What it is in a sharded cluster: "shard" or "config". Empty: it is not in one.
    pub part: String,
}
/// A file of a full backup.
pub struct Piece {
    pub file: String,
    pub name: String,
    pub bytes: u64,
    /// What the file looked like when it was read: if it still does, it need not be read again.
    pub look: u64,
}
pub(super) fn object_of(piece: &str) -> String {
    format!("files/{}/{piece}", &piece[..2])
}
pub(super) fn wrong(m: impl Into<String>) -> io::Error {
    io::Error::other(m.into())
}

/// An archive that is there.
pub struct Archive {
    pub vault: Vault,
    pub id: String,
}
impl Archive {
    /// Opens an archive. None: the place is empty.
    pub fn open(at: &str, key: Option<Key>) -> io::Result<Option<Archive>> {
        let vault = Vault { place: vault::open(at)?, key };
        let mut b = vec![];
        match vault.place.get("archive") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if vault.place.groups("")?.iter().any(|g| g != "lost+found") {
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
            (true, true) => {
                _ = vault.get_doc("key").map_err(|e| if e.kind() == io::ErrorKind::InvalidData { wrong(format!("the secret in --backupKey is not the one that the backup in {at} was made with")) } else { e })?
            }
            _ => {}
        }
        Ok(Some(Archive { id: opt_str(d, "id").unwrap_or("").into(), vault }))
    }
    pub(super) fn begin(at: &str, key: Option<Key>) -> io::Result<Archive> {
        let vault = Vault { place: vault::open(at)?, key };
        let id = crate::base::hash::hex(&crate::types::bson::new_oid());
        let about = "This is a backup of a KalkiDB database. Do not change or rename anything in here.\nTo see what it holds:  kalkidb backup list --from <this place>\nTo bring it back:      kalkidb restore --from <this place> --dbpath <new directory>\nIf it is encrypted, both need --backupKey <file with the secret>.\n";
        vault.place.put("README.txt", &mut about.as_bytes())?;
        if vault.key.is_some() {
            vault.put_doc("key", &doc(|o| o.str("id", &id)))?;
        }
        let d = doc(|o| {
            o.i64("format", FORMAT);
            o.str("id", &id);
            o.bool("encrypted", vault.key.is_some());
            o.date("made", now_ms());
        });
        vault.place.put("archive", &mut &[&hash_bytes(7, &d).to_le_bytes(), &d[..]].concat()[..])?;
        Ok(Archive { vault, id })
    }
    /// Its lines, the one that began first in front.
    pub fn lines(&self) -> io::Result<Vec<Line>> {
        let mut v = vec![];
        for id in self.vault.place.groups("lines/")? {
            let d = match self.vault.get_doc(&format!("lines/{id}/about")) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                r => r?,
            };
            v.push(Line {
                set: get(&d, b"set").and_then(|e| e.v.get(5..)).unwrap_or(&[]).to_vec(),
                name: opt_str(&d, "name").unwrap_or("").into(),
                part: opt_str(&d, "part").unwrap_or("").into(),
                began: get(&d, b"began").map(|e| rd64(e.v) as i64).unwrap_or(0),
                id,
            });
        }
        v.sort_by(|a, b| (a.began, &a.id).cmp(&(b.began, &b.id)));
        Ok(v)
    }
    /// The full backups of a line, oldest first.
    pub fn fulls(&self, line: &str) -> io::Result<Vec<Full>> {
        Ok(self.vault.place.list(&format!("lines/{line}/full/"))?.into_iter().filter_map(|i| Full::read(i.name)).collect())
    }
    /// The changes of a line, in order.
    pub fn parts(&self, line: &str) -> io::Result<Vec<Part>> {
        let mut v: Vec<Part> = self.vault.place.list(&format!("lines/{line}/changes/"))?.into_iter().filter_map(|i| Part::read(i.name, i.bytes)).collect();
        v.sort_by_key(|p| (p.from.ts, p.to.ts));
        Ok(v)
    }
    pub fn pieces(&self, full: &str) -> io::Result<Vec<Piece>> {
        let d = self.vault.get_doc(full)?;
        let list = get(&d, b"files");
        Ok(list
            .iter()
            .flat_map(|l| l.items())
            .map(|x| Piece { file: opt_str(x.v, "file").unwrap_or("").into(), name: opt_str(x.v, "name").unwrap_or("").into(), bytes: opt_int(x.v, "bytes", 0) as u64, look: opt_int(x.v, "look", 0) as u64 })
            .collect())
    }
    /// The bytes of many objects, one after the other. Some are fetched at once, as each may have a long way.
    pub fn ahead(self: &Arc<Archive>, names: Vec<String>) -> Ahead {
        Ahead { archive: self.clone(), names: names.into_iter(), on: VecDeque::new() }
    }
    /// Fetches a file of a full backup, and sees that it is what was saved.
    pub fn bring(&self, p: &Piece, to: &Path) -> io::Result<()> {
        // names come from a file that someone may have made up
        if !part_of_it(Path::new(&p.file)) || p.file.contains('/') || p.name.len() < 3 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is no file of a database", p.file)));
        }
        let to = to.join(&p.file);
        self.vault.fetch(&object_of(&p.name), &to)?;
        if self.vault.name_of(&mut File::open(&to)?)? != p.name {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is not what was saved as {}", p.name, p.file)));
        }
        Ok(())
    }
    /// By the clock of the server, up to when everything is here, even if nothing has changed for a while.
    pub fn told(&self, line: &str) -> i64 {
        self.vault.get_doc(&format!("lines/{line}/writer")).ok().and_then(|d| get(&d, b"upto").map(|e| rd64(e.v) as i64)).unwrap_or(0)
    }
}
pub struct Ahead {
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
pub fn chain(parts: &[Part], mut at: Stamp) -> (Vec<&Part>, Stamp) {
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
