//! What the data directory knows of its drives, and what each drive says of itself.
//!
//! The data directory has it in a file that looks like a volume of a format from the future: so an older version refuses the directory, and
//! doesn't take all files for lost. Behind 64 bytes of header come a u64 checksum and a document.
//!
//! Each start gives itself a number by chance, which is written first here and then on the drives. The numbers since all drives were there last stay known here.
//! So a drive with a number that this directory doesn't know was used since with another copy of the directory: then this one is an old state, and would
//! delete what it doesn't know of.
use crate::base::sys;
use crate::types::bson::*;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// The most drives there are for one server.
pub const MOST: usize = 16;
const MAGIC: &[u8; 8] = b"KALKIVOL";
const FORMAT: u8 = 100;
const HEADER: usize = 64;
/// A second copy of it.
const COPY: &str = "drives.copy";
/// The file on each drive that says which it is.
pub(super) const CARD: &str = "kalkidb.drive";

/// A drive, as the data directory knows it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct One {
    pub(super) id: u64,
    pub(super) place: String,
    /// Nothing has been written to it yet, not even its card.
    pub(super) fresh: bool,
    /// It gets no new parts, and goes once it has none.
    pub(super) leaves: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Conf {
    pub(super) set: u64,
    /// The numbers of the starts since all drives were there, the last one is this one.
    pub(super) runs: Vec<u64>,
    /// So many drives may fail.
    pub(super) spare: usize,
    /// New files go to the drives.
    pub(super) on: bool,
    pub(super) drives: Vec<One>,
}
/// Where it stands, in the directory of the volumes.
pub(super) fn file(dir: &Path) -> PathBuf {
    dir.join("0000000000000000.vol")
}
pub(super) fn random() -> u64 {
    u64::from_le_bytes(random_bytes()) >> 1 | 1
}
/// So many starts are remembered while a drive is away. One that has been away for longer has to be trusted by hand.
const RUNS: usize = 5000;
impl Conf {
    pub(super) fn run(&self) -> u64 {
        self.runs.last().copied().unwrap_or(0)
    }
    pub(super) fn new_run(&mut self) {
        self.runs.push(random());
        let over = self.runs.len().saturating_sub(RUNS);
        self.runs.drain(..over);
    }
    /// The drives that new volumes go to.
    pub(super) fn used(&self) -> impl Iterator<Item = &One> {
        self.drives.iter().filter(|d| !d.leaves && self.on)
    }
    /// None: there are no drives. If the file is damaged, its copy tells.
    pub(super) fn load(dir: &Path) -> io::Result<Option<Conf>> {
        Conf::read(file(dir)).or_else(|e| match Conf::read(dir.join(COPY)) {
            Ok(Some(c)) => Ok(Some(c)),
            _ => Err(e),
        })
    }
    fn read(path: PathBuf) -> io::Result<Option<Conf>> {
        let b = match std::fs::read(&path) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(None),
            r => r?,
        };
        let wrong = |why: &str| Err(io::Error::other(format!("{}: {why}", path.display())));
        if b.len() < HEADER + 13 || b[..8] != *MAGIC || hash_bytes(2, &b[..56]) != rd64(&b[56..]) || hash_bytes(7, &b[HEADER + 8..]) != rd64(&b[HEADER..]) || validate(&b[HEADER + 8..]).is_err() {
            return wrong("the list of the drives with stored files is damaged. Take this file from a copy of the data directory");
        }
        if b[8] != FORMAT {
            return wrong("it was written by a newer version of KalkiDB. Nothing was changed. Open it with the newer version");
        }
        let d = &b[HEADER + 8..];
        let one = |e: El| One { id: opt_int(e.v, "id", 0) as u64, place: opt_str(e.v, "place").unwrap_or("").into(), fresh: opt_bool(e.v, "fresh", false), leaves: opt_bool(e.v, "leaves", false) };
        let drives = get(d, b"drives").iter().flat_map(|l| l.items()).map(one).collect();
        Ok(Some(Conf {
            set: opt_int(d, "set", 0) as u64,
            runs: get(d, b"runs").iter().flat_map(|l| l.items()).filter_map(|e| e.as_i64()).map(|n| n as u64).collect(),
            spare: opt_int(d, "spare", 0) as usize,
            on: opt_bool(d, "on", false),
            drives,
        }))
    }
    /// Is on disk when this returns.
    pub(super) fn store(&self, dir: &Path) -> io::Result<()> {
        let d = doc(|o| {
            o.i64("set", self.set as i64);
            o.raw(ARRAY, b"runs", &V::array(self.runs.iter().map(|n| V::i64(*n as i64))).b);
            o.i64("spare", self.spare as i64);
            o.bool("on", self.on);
            let one = |d: &One| {
                doc(|o| {
                    o.i64("id", d.id as i64);
                    o.str("place", &d.place);
                    [("fresh", d.fresh), ("leaves", d.leaves)].iter().filter(|x| x.1).for_each(|x| o.bool(x.0, true));
                })
            };
            o.raw(ARRAY, b"drives", &V::array(self.drives.iter().map(|x| V::own(DOC, one(x)))).b);
        });
        let mut h = [0; HEADER];
        h[..8].copy_from_slice(MAGIC);
        h[8] = FORMAT;
        let sum = hash_bytes(2, &h[..56]);
        h[56..].copy_from_slice(&sum.to_le_bytes());
        if !dir.exists() {
            sys::private_dirs(dir)?;
            sys::sync_dir(dir.parent().unwrap())?;
        }
        for to in [file(dir), dir.join(COPY)] {
            let new = dir.join("drives.new");
            let mut f = sys::private_to_write(&new)?;
            io::Write::write_all(&mut f, &[&h[..], &hash_bytes(7, &d).to_le_bytes(), &d].concat())?;
            f.sync_all()?;
            drop(f);
            sys::replace(&new, &to)?;
            sys::settled(&to)?;
            sys::sync_dir(dir)?;
        }
        Ok(())
    }
    pub(super) fn remove(dir: &Path) -> io::Result<()> {
        sys::remove(&file(dir))?;
        _ = sys::remove(&dir.join(COPY));
        sys::sync_dir(dir)
    }
}
/// What a drive says of itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Card {
    pub(super) set: u64,
    pub(super) id: u64,
    pub(super) run: u64,
}
impl Card {
    pub(super) fn write(&self) -> Vec<u8> {
        let d = doc(|o| [("set", self.set), ("id", self.id), ("run", self.run)].iter().for_each(|(k, n)| o.i64(k, *n as i64)));
        [&hash_bytes(7, &d).to_le_bytes()[..], &d].concat()
    }
    pub(super) fn read(b: &[u8]) -> Option<Card> {
        let d = crate::storage::store::sealed(b)?;
        let n = |k| opt_int(d, k, 0) as u64;
        Some(Card { set: n("set"), id: n("id"), run: n("run") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comes_back() {
        let dir = std::env::temp_dir().join(format!("kalki-drives-{:x}", random()));
        assert_eq!(Conf::load(&dir).unwrap(), None);
        let one = |id, fresh, leaves| One { id, place: format!("/mnt/{id}"), fresh, leaves };
        let c = Conf { set: random(), runs: vec![7, random()], spare: 1, on: true, drives: vec![one(1, true, false), one(2, false, true), one(3, false, false)] };
        c.store(&dir).unwrap();
        assert_eq!(Conf::load(&dir).unwrap().as_ref(), Some(&c));
        assert_eq!(c.used().map(|d| d.id).collect::<Vec<_>>(), [1, 3]);
        let mut b = std::fs::read(file(&dir)).unwrap();
        *b.last_mut().unwrap() ^= 1;
        std::fs::write(file(&dir), &b).unwrap();
        assert_eq!(Conf::load(&dir).unwrap().as_ref(), Some(&c));
        std::fs::write(dir.join(COPY), &b).unwrap();
        assert!(Conf::load(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        let card = Card { set: c.set, id: 5, run: 9 };
        assert_eq!(Card::read(&card.write()), Some(card));
    }
}
