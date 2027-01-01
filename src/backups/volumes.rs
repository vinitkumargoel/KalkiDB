//! Stored files in an archive: the volumes of the blob store (storage/blobs), each byte of them once. volumes/send.rs brings them there.
//!
//!   volumes/<id>/<from>-<to>        the bytes from..to of a volume. Its ranges follow one another without a gap, from 0
//!   lines/<line>/volumes/<n>-<optime>.<term>-<chance>
//!                                   the volumes that one member had, or has begun, in a stretch of time in which it wrote the line.
//!                                   `n` counts the stretches, the optime is that of the last change saved before it
//!
//! A full backup has a file `volumes`, which lists those it needs, and how many bytes of each.
//!
//! Volumes are a member's own: another one has the same blobs in others. A member that goes on with a line where another one has left off
//! looks which blobs are there (volumes/index.rs). It names the volumes that hold them as if they were its own, and sends the rest, in
//! volumes that are made for the backup. Some that it names may be older than those that the last full backup lists. That is why the
//! stretches are written down, and why a new one begins when an older volume is named after a full backup.
//!
//! needed() says what belongs to a full backup and the changes after it. That is more than the cards of one moment name.
use crate::backups::archive::{Archive, Full, Piece, object_of, read_place, show_place, wrong};
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::sync::Arc;

mod index;
mod send;
pub(super) use index::wrong_list;
pub(super) use send::{Sender, mend, who};

/// All volumes lie under this.
const ALL: &str = "volumes/";
/// The file of a full backup that lists its volumes.
const LIST: &str = "volumes";

/// Bytes of a volume, in one object.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Range {
    pub(super) name: String,
    pub(super) from: u64,
    pub(super) to: u64,
}
impl Range {
    fn name(under: &str, id: u64, from: u64, to: u64) -> String {
        format!("{under}{id:016x}/{from:016x}-{to:016x}")
    }
    fn read(under: &str, name: String) -> Option<(u64, Range)> {
        let hex = |s: &str| u64::from_str_radix(s, 16).ok().filter(|_| s.len() == 16);
        let (id, range) = name.strip_prefix(under)?.split_once('/')?;
        let (from, to) = range.split_once('-')?;
        let (id, from, to) = (hex(id)?, hex(from)?, hex(to)?);
        (from < to).then_some((id, Range { name, from, to }))
    }
}
/// A volume as an archive has it.
#[derive(Debug)]
pub(super) struct Saved {
    /// In order.
    pub(super) ranges: Vec<Range>,
}
impl Saved {
    /// How many bytes are there without a gap.
    pub(super) fn end(&self) -> u64 {
        self.ranges.iter().fold(0, |at, r| if r.from == at { r.to } else { at })
    }
    /// Does each range begin where the one before it ends?
    pub(super) fn whole(&self) -> bool {
        self.ranges.last().is_some_and(|r| r.to == self.end()) && self.ranges.windows(2).all(|w| w[0].to == w[1].from)
    }
}
/// The bytes of a volume, out of its ranges.
pub(super) struct Joined<'a> {
    archive: &'a Archive,
    ranges: std::vec::IntoIter<Range>,
    at: Box<dyn Read + 'a>,
    /// How many bytes the range that is being read has still to give.
    left: u64,
}
impl<'a> Joined<'a> {
    pub(super) fn new(archive: &'a Archive, s: &Saved) -> Joined<'a> {
        Joined { archive, ranges: s.ranges.clone().into_iter(), at: Box::new(io::empty()), left: 0 }
    }
}
impl Read for Joined<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.at.read(b)?;
            if n as u64 > self.left || n == 0 && self.left > 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "a part of it is not as long as its name says"));
            }
            self.left -= n as u64;
            if n > 0 {
                return Ok(n);
            }
            let Some(r) = self.ranges.next() else { return Ok(0) };
            (self.at, self.left) = (Box::new(self.archive.vault.get(&r.name)?), r.to - r.from);
        }
    }
}
/// All volumes in an archive, and what there is of each.
pub(super) fn all(a: &Archive) -> io::Result<BTreeMap<u64, Vec<Range>>> {
    ranges(a, ALL)
}
/// The lists of blobs that go with them.
pub(super) fn lists(a: &Archive) -> io::Result<BTreeMap<u64, Vec<Range>>> {
    index::lists(a)
}
/// How many bytes of each volume are there without a gap.
pub(super) fn ends(a: &Archive) -> io::Result<BTreeMap<u64, u64>> {
    Ok(all(a)?.into_iter().map(|(id, ranges)| (id, Saved { ranges }.end())).collect())
}
fn ranges(a: &Archive, under: &str) -> io::Result<BTreeMap<u64, Vec<Range>>> {
    let mut v: BTreeMap<u64, Vec<Range>> = BTreeMap::new();
    for (id, r) in a.vault.place.list(under)?.into_iter().filter_map(|i| Range::read(under, i.name)) {
        v.entry(id).or_default().push(r);
    }
    v.values_mut().for_each(|r| r.sort_by_key(|r| (r.from, r.to)));
    Ok(v)
}

/// Saves the list of the volumes that a full backup needs, as one of its files. `by`: who made it, as in the stretches.
pub(super) fn save_list(a: &Archive, by: &str, list: &BTreeMap<u64, u64>) -> io::Result<Piece> {
    let one = |(id, bytes): (&u64, &u64)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("id", &format!("{id:016x}"));
                o.i64("bytes", *bytes as i64);
            }),
        )
    };
    let d = doc(|o| {
        o.raw(ARRAY, b"volumes", &V::array(list.iter().map(one)).b);
        o.str("by", by);
    });
    let name = a.vault.name_of(&mut &d[..])?;
    a.vault.put_doc(&object_of(&name), &d)?;
    Ok(Piece { file: LIST.into(), name, bytes: d.len() as u64, look: 0 })
}
/// Who made a full backup (nothing, if that was an older version), and its list.
fn read_list(a: &Archive, full: &Full) -> io::Result<(String, BTreeMap<u64, u64>)> {
    let Some(p) = a.pieces(&full.name)?.into_iter().find(|p| p.file == LIST) else { return Ok(Default::default()) };
    let d = a.vault.get_doc(&object_of(&p.name))?;
    let one = |e: El| Some((read_id(opt_str(e.v, "id")?)?, opt_int(e.v, "bytes", 0) as u64));
    Ok((opt_str(&d, "by").unwrap_or("").into(), get(&d, b"volumes").iter().flat_map(|l| l.items()).filter_map(one).collect()))
}
fn read_id(s: &str) -> Option<u64> {
    u64::from_str_radix(s, 16).ok().filter(|_| s.len() == 16)
}

/// A stretch of time in which one member wrote a line.
struct Stretch {
    name: String,
    n: u64,
    began: Stamp,
}
impl Stretch {
    fn under(line: &str) -> String {
        format!("lines/{line}/volumes/")
    }
    fn name(line: &str, n: u64, began: &Stamp) -> String {
        format!("{}{n:08}-{}-{}", Stretch::under(line), show_place(began), crate::base::hash::hex(&random_bytes::<4>()))
    }
    fn read(name: String) -> Option<Stretch> {
        let mut p = name.rsplit('/').next()?.split('-');
        Some(Stretch { n: p.next()?.parse().ok()?, began: read_place(p.next()?)?, name })
    }
    /// Those of a line, in order.
    fn all(a: &Archive, line: &str) -> io::Result<Vec<Stretch>> {
        Ok(a.vault.place.list(&Stretch::under(line))?.into_iter().filter_map(|i| Stretch::read(i.name)).collect())
    }
    /// Who wrote, and the volumes.
    fn get(&self, a: &Archive) -> io::Result<(String, BTreeSet<u64>)> {
        let d = a.vault.get_doc(&self.name)?;
        let ids = get(&d, b"volumes").iter().flat_map(|l| l.items()).filter_map(|e| read_id(e.as_str()?)).collect();
        Ok((opt_str(&d, "by").unwrap_or("").into(), ids))
    }
    fn put(&self, a: &Archive, by: &str, ids: &BTreeSet<u64>) -> io::Result<()> {
        let d = doc(|o| {
            o.str("by", by);
            o.raw(ARRAY, b"volumes", &V::array(ids.iter().map(|id| V::str(&format!("{id:016x}")))).b);
        });
        a.vault.put_doc(&self.name, &d)
    }
}
/// Of the stretches of a line, those that had not ended when the changes were at `end`.
fn after(all: &[Stretch], end: u64) -> impl Iterator<Item = &Stretch> {
    all.iter().filter(move |s| all.iter().find(|x| x.n > s.n).is_none_or(|next| next.began.ts > end))
}
/// The volumes that a full backup needs, or the changes after it, with the bytes that must be there.
fn wanted(a: &Archive, stretches: &[Stretch], full: &Full) -> io::Result<BTreeMap<u64, u64>> {
    let (maker, mut v) = read_list(a, full)?;
    let highest = v.keys().next_back().copied();
    for s in after(stretches, full.end.ts) {
        let (by, ids) = s.get(a)?;
        // the member that made the full backup has begun these after it. Another one, or the same in a later stretch, has come with all it had
        let new = s.began.ts >= full.end.ts && full.end.ts > 0 || !maker.is_empty() && by != maker;
        ids.into_iter().filter(|id| new || Some(*id) > highest).for_each(|id| _ = v.entry(id).or_insert(0));
    }
    Ok(v)
}
/// The volumes that a restore may need that begins with this full backup, whichever moment after it is wanted. There may be more of one
/// than the full backup lists, which belongs to later changes. An error of the kind InvalidData: some of it is missing.
pub(super) fn needed(a: &Archive, line: &str, full: &Full) -> io::Result<Vec<(u64, Saved)>> {
    // (first what is asked for, then what there is: what is begun meanwhile belongs to changes that nobody has asked for)
    let wanted = wanted(a, &Stretch::all(a, line)?, full)?;
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    let mut there = all(a)?;
    let mut v = vec![];
    for (id, bytes) in wanted {
        let s = Saved { ranges: there.remove(&id).unwrap_or_default() };
        // (one that nothing has been sent of yet has been written down all the same)
        if bytes == 0 && s.ranges.is_empty() {
            continue;
        }
        if !s.whole() || s.end() < bytes {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("a part of the stored files is missing in the backup: of volume {id:016x} there are {} bytes without a gap", s.end())));
        }
        v.push((id, s));
    }
    Ok(v)
}
/// Deletes the volumes that no full backup needs, nor the changes after one. The full backups that are too old are gone already.
///
/// Not while this member looks which blobs are there (`Keeper::reusing`): it is about to name some of the volumes. Another member that has
/// taken over may be about to do so as well. It looks later whether they are still there, and here all is looked at twice.
pub(super) fn trim(a: &Archive) -> io::Result<()> {
    // Before anything else: a volume is written down before its first byte comes. So one that is here, and is needed, is written down.
    let (there, lists) = (all(a)?, lists(a)?);
    if there.is_empty() && lists.is_empty() {
        return Ok(());
    }
    let mut keep = used(a)?.0;
    let (again, over) = used(a)?;
    keep.extend(again);
    // the lists first: none may tell of what is not there
    for r in [&lists, &there].into_iter().flat_map(|all| all.iter().filter(|(id, _)| !keep.contains(id)).flat_map(|(_, r)| r.iter().rev())) {
        // the last range first: what is left when this is cut short has no gap
        a.vault.place.delete(&r.name)?;
    }
    over.iter().try_for_each(|n| a.vault.place.delete(n))
}
/// The volumes that are needed, and the stretches that are not.
fn used(a: &Archive) -> io::Result<(BTreeSet<u64>, Vec<String>)> {
    let (mut keep, mut over) = (BTreeSet::new(), vec![]);
    for l in a.vault.place.groups("lines/")? {
        let fulls = a.fulls(&l)?;
        let stretches = Stretch::all(a, &l)?;
        for f in &fulls {
            keep.extend(wanted(a, &stretches, f)?.into_keys());
        }
        let Some(first) = fulls.first() else {
            // one that has just begun
            for s in &stretches {
                keep.extend(s.get(a)?.1);
            }
            continue;
        };
        let used: BTreeSet<&str> = after(&stretches, first.end.ts).map(|s| &s.name[..]).collect();
        over.extend(stretches.iter().filter(|s| !used.contains(&s.name[..])).map(|s| s.name.clone()));
    }
    Ok((keep, over))
}

#[cfg(test)]
mod tests;
