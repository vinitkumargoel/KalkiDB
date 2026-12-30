//! Which blobs an archive has. Whoever takes over the saving from another member has the same blobs in volumes of its own, and must not
//! send again what is there.
//!
//!   blobs/<volume>/<from>-<to>      the records of a volume of the archive (volumes/<volume>) that begin at `from` or later and end at
//!                                   `to` or before: 20 bytes each, blob's id, u32 length, u32 number whose highest bit says that it is the last
//!
//! Such a list is written after the bytes it tells of, and counts only if the volume is there up to `to` without a gap. What no list tells
//! of is sent again: that is so in archives of older versions, until the member that has sent it writes the lists. A restore doesn't read
//! any of this, so older versions restore a new archive as well as an old one.
use super::*;
use crate::storage::blobs::{Id, Piece};
use std::collections::HashMap;

/// All lists lie under this.
const LISTS: &str = "blobs/";
const LAST: u32 = 1 << 31;
/// So many lists of a volume are made one, so that nobody has to fetch thousands.
pub(super) const MANY: usize = 16;

fn number(p: &Piece) -> u32 {
    p.n | if p.last { LAST } else { 0 }
}
fn is_lost(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound)
}
/// The lists of all volumes.
pub(super) fn lists(a: &Archive) -> io::Result<BTreeMap<u64, Vec<Range>>> {
    ranges(a, LISTS)
}
fn put(a: &Archive, vol: u64, (from, to): (u64, u64), b: &[u8]) -> io::Result<Range> {
    let name = Range::name(LISTS, vol, from, to);
    a.vault.put_doc(&name, &doc(|o| o.bin("pieces", 0, b)))?;
    Ok(Range { name, from, to })
}
/// Writes down records that are in a volume of the archive now, in order, and none when there are none.
pub(super) fn save(a: &Archive, vol: u64, all: &[Piece]) -> io::Result<Option<Range>> {
    let (Some(first), Some(last)) = (all.first(), all.last()) else { return Ok(None) };
    let mut b = Vec::with_capacity(all.len() * 20);
    for p in all {
        b.extend_from_slice(&p.id);
        b.extend_from_slice(&p.len.to_le_bytes());
        b.extend_from_slice(&number(p).to_le_bytes());
    }
    put(a, vol, (first.at, last.end()), &b).map(Some)
}
fn read(d: &[u8]) -> &[u8] {
    get(d, b"pieces").filter(|e| e.t == BIN).and_then(|e| e.v.get(5..)).unwrap_or(&[])
}
/// The blob, the number and the length of each record in a list.
fn entries(b: &[u8]) -> impl Iterator<Item = (Id, u32, u32)> {
    b.chunks_exact(20).map(|e| (e[..12].try_into().unwrap(), rd32(&e[16..]), rd32(&e[12..])))
}
/// Makes one list of all those of a volume. One that is damaged or gone is left out: what it told of is sent again if need be.
pub(super) fn join(a: &Archive, vol: u64, lists: &mut Vec<Range>) -> io::Result<()> {
    let mut b = vec![];
    for r in lists.iter() {
        match a.vault.get_doc(&r.name) {
            Err(e) if is_lost(&e) => {}
            d => b.extend_from_slice(read(&d?)),
        }
    }
    let (from, to) = (lists.iter().map(|r| r.from).min().unwrap_or(0), lists.iter().map(|r| r.to).max().unwrap_or(0));
    let one = put(a, vol, (from, to), &b)?;
    lists.iter().filter(|r| r.name != one.name).try_for_each(|r| a.vault.place.delete(&r.name))?;
    *lists = vec![one];
    Ok(())
}

/// The records that an archive has, and in which of its volumes.
#[derive(Default)]
pub(super) struct Index(HashMap<(Id, u32), (u32, u64)>);
impl Index {
    pub(super) fn load(a: &Arc<Archive>, there: &BTreeMap<u64, Saved>, lists: &BTreeMap<u64, Vec<Range>>) -> io::Result<Index> {
        let good = |vol: &u64, r: &Range| there.get(vol).is_some_and(|s| s.end() >= r.to);
        let all: Vec<(u64, String)> = lists.iter().flat_map(|(vol, l)| l.iter().filter(|r| good(vol, r)).map(|r| (*vol, r.name.clone()))).collect();
        let mut x = Index::default();
        for ((vol, _), b) in all.iter().zip(a.ahead(all.iter().map(|l| l.1.clone()).collect())) {
            match b {
                Err(e) if is_lost(&e) => {}
                b => {
                    let b = b?;
                    if validate(&b).is_ok() {
                        x.0.extend(entries(read(&b)).map(|(id, n, len)| ((id, n), (len, *vol))));
                    }
                }
            }
        }
        Ok(x)
    }
    /// The volume of the archive that has this record.
    pub(super) fn find(&self, p: &Piece) -> Option<u64> {
        self.0.get(&(p.id, number(p))).filter(|x| x.0 == p.len).map(|x| x.1)
    }
    pub(super) fn add(&mut self, vol: u64, all: &[Piece]) {
        self.0.extend(all.iter().map(|p| ((p.id, number(p)), (p.len, vol))));
    }
}
/// Does a volume have all that its lists tell of? Gives the first list that says too much, or can't be read.
pub(in crate::backups) fn wrong_list(a: &Archive, lists: &[Range], end: u64, has: &[Piece]) -> io::Result<Option<String>> {
    let has: std::collections::HashSet<(Id, u32, u32)> = has.iter().map(|p| (p.id, number(p), p.len)).collect();
    for r in lists.iter().filter(|r| r.to <= end) {
        let d = match a.vault.get_doc(&r.name) {
            // (joined with others meanwhile)
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(Some(e.to_string())),
            d => d?,
        };
        if entries(read(&d)).any(|e| !has.contains(&e)) {
            return Ok(Some(format!("{} tells of files that are not in it", r.name)));
        }
    }
    Ok(None)
}
