//! The list at the end of a full volume: what a start would else have to gather from record to record.
//!
//! Behind the last record come blocks of up to 8192 entries, each block with a u64 checksum behind it. An entry has 24 bytes: 12 bytes id
//! of the blob, u32 offset of the record, u32 length of the content, and u32 number of the piece, whose highest bit says that it is the
//! last one. In a volume that may have compressed pieces it has 28 bytes, with the length of the piece itself at the end, and the list has
//! another magic. The file ends with 48 bytes: magic, u64 offset of the list, u32 entries, u32 how many of them are the last piece of their
//! blob, 16 bytes unused, and a u64 checksum. All checksums go over the id that the volume was begun with too.
//!
//! A volume without a list, or with a damaged one, is as good as any other: it only takes longer to open.
use super::volume::{HEADER, PLAIN, Volume, front};
use super::walk::Found;
use super::{Blobs, Id, Spot};
use crate::base::report::say;
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

const MAGIC: &[u8; 8] = b"KALKILST";
const MAGIC_PACKED: &[u8; 8] = b"KALKILS2";
const TAIL: usize = 48;
/// Of an entry, without and with the length of the piece itself.
const ENTRY: usize = 24;
const ENTRY_PACKED: usize = 28;
/// Entries in a block.
const BLOCK: usize = 8192;
const LAST: u32 = 1 << 31;

/// What the end of a file says of its list.
pub(super) struct List {
    pub(super) at: u64,
    count: u32,
    /// Bytes of an entry.
    entry: usize,
    /// So many blobs end in this volume.
    pub(super) blobs: u32,
}
/// A piece as the list has it.
pub(super) struct Entry {
    pub(super) id: Id,
    pub(super) n: u32,
    pub(super) last: bool,
    pub(super) spot: Spot,
}
/// Bytes of the list of so many records.
fn size(count: u64, entry: usize) -> u64 {
    count * entry as u64 + count.div_ceil(BLOCK as u64) * 8 + TAIL as u64
}
impl Volume {
    fn list_sum(&self, b: &[u8]) -> u64 {
        hash_bytes(self.born ^ 5, b)
    }
    /// Ends a volume that is full: puts it on disk and writes its list. Nobody may add to it meanwhile, or later.
    pub(super) fn close(&self) -> io::Result<()> {
        // First the records alone. A crash must not leave a list that tells of records which never got to the disk.
        self.sync()?;
        let at = self.end();
        self.synced.store(at, Release);
        // (a start believes a list, and would not know that there is more to look at)
        if self.unsure.load(Acquire) {
            return Ok(());
        }
        match self.write_list(at) {
            Ok(Some(end)) => {
                self.file.sync_all()?;
                self.list.store(at, Release);
                self.end.store(end, Release);
                self.synced.store(end, Release);
                // (without that a start only takes longer)
                if let Err(e) = self.file.seal() {
                    eprintln!("{}: the index of its parts could not be written: {e}", self.path.display());
                }
            }
            Ok(None) => {}
            // (a full disk, for one)
            Err(e) => {
                eprintln!("{}: the list of its records could not be written, so the next start takes longer: {e}", self.path.display());
                _ = self.file.set_len(at);
            }
        }
        Ok(())
    }
    /// Writes the list behind the records. Returns where it ends. None: offsets don't go so far.
    fn write_list(&self, at: u64) -> io::Result<Option<u64>> {
        let (mut pos, mut count, mut blobs) = (at, 0u32, 0u32);
        let (magic, entry) = if self.format > PLAIN { (MAGIC_PACKED, ENTRY_PACKED) } else { (MAGIC, ENTRY) };
        let mut block = Vec::with_capacity(BLOCK * entry + 8);
        let (mut done, unread) = (Ok(()), self.unread.load(Relaxed));
        let mut put = |block: &mut Vec<u8>| {
            let sum = self.list_sum(block);
            block.extend_from_slice(&sum.to_le_bytes());
            let r = if pos + block.len() as u64 + TAIL as u64 > u32::MAX as u64 { Err(io::ErrorKind::FileTooLarge.into()) } else { self.file.write_all_at(block, pos) };
            pos += block.len() as u64;
            block.clear();
            r
        };
        self.walk(HEADER, at, false, &mut |f| {
            let Found::Good(off, h) = f else { return true };
            if self.torn.binary_search(&(off as u32)).is_ok() {
                return true;
            }
            block.extend_from_slice(&h.id);
            for x in [off as u32, h.len, h.n | if h.last { LAST } else { 0 }] {
                block.extend_from_slice(&x.to_le_bytes());
            }
            if entry == ENTRY_PACKED {
                block.extend_from_slice(&h.content().to_le_bytes());
            }
            count += 1;
            blobs += h.last as u32;
            if block.len() == BLOCK * entry {
                done = put(&mut block);
            }
            done.is_ok()
        });
        // A start believes the list, so what is missing in it is lost.
        if self.unread.load(Relaxed) != unread {
            return Err(io::Error::other("a part of the volume could not be read"));
        }
        if done.is_ok() && !block.is_empty() {
            done = put(&mut block);
        }
        match done {
            Err(e) if e.kind() == io::ErrorKind::FileTooLarge => {
                self.file.set_len(at)?;
                return Ok(None);
            }
            r => r?,
        }
        let mut t = [0; TAIL];
        t[..8].copy_from_slice(magic);
        t[8..16].copy_from_slice(&at.to_le_bytes());
        t[16..20].copy_from_slice(&count.to_le_bytes());
        t[20..24].copy_from_slice(&blobs.to_le_bytes());
        let sum = self.list_sum(&t[..40]);
        t[40..].copy_from_slice(&sum.to_le_bytes());
        self.file.write_all_at(&t, pos)?;
        Ok(Some(pos + TAIL as u64))
    }
    /// Looks for a list at the end of a file of `len` bytes. None: there is none, or its end is damaged.
    pub(super) fn find_list(&self, len: u64) -> Option<List> {
        let mut t = [0; TAIL];
        self.file.read_exact_at(&mut t, len.checked_sub(TAIL as u64)?).ok()?;
        let entry = if t[..8] == *MAGIC_PACKED { ENTRY_PACKED } else { ENTRY };
        let l = List { at: rd64(&t[8..]), count: rd32(&t[16..]), blobs: rd32(&t[20..]), entry };
        let ok = (t[..8] == *MAGIC || entry == ENTRY_PACKED) && self.list_sum(&t[..40]) == rd64(&t[40..]) && l.at >= HEADER && l.at.checked_add(size(l.count.into(), entry)) == Some(len);
        ok.then_some(l)
    }
    /// Reads the list. False: it is damaged somewhere. What `each` has got until then is right all the same.
    pub(super) fn read_list(&self, l: &List, mut each: impl FnMut(Entry)) -> bool {
        let (mut left, mut pos) = (l.count as usize * l.entry, l.at);
        let mut b = vec![];
        while left > 0 {
            let n = left.min(BLOCK * l.entry);
            b.resize(n + 8, 0);
            if self.file.read_exact_at(&mut b, pos).is_err() || self.list_sum(&b[..n]) != rd64(&b[n..]) {
                return false;
            }
            for e in b[..n].chunks_exact(l.entry) {
                let stored = rd32(&e[16..]);
                let len = if l.entry == ENTRY_PACKED { rd32(&e[24..]) } else { stored };
                let n = rd32(&e[20..]);
                each(Entry { id: e[..12].try_into().unwrap(), n: n & !LAST, last: n & LAST != 0, spot: Spot { vol: self.id, off: rd32(&e[12..]), len, stored } });
            }
            left -= n;
            pos += n as u64 + 8;
        }
        true
    }
}
impl Blobs {
    /// Writes damaged headers anew, now that it is known what was in them: else the next start has to search for that again, and a backup of
    /// this volume could not be read.
    pub fn mend_headers(&self) -> io::Result<()> {
        let all: Vec<Arc<Volume>> = self.known(|k| k.volumes.values().filter(|v| v.headless.load(Relaxed)).cloned().collect());
        for v in all {
            // (see write_list_of)
            if v.file.can_mend_front()? {
                let was = front(v.born, v.format);
                v.file.write_all_at(&if v.born == v.id { was } else { super::renamed(&was, v.id) }, 0)?;
                v.file.sync_data()?;
                v.headless.store(false, Relaxed);
                say('I', "STORAGE", &format!("{}: its beginning is whole again", v.path.display()));
            }
        }
        Ok(())
    }
    /// Writes the lists of all volumes that should have one and don't, as after a restore: a backup leaves them out.
    pub fn write_lists(&self) -> io::Result<()> {
        let all: Vec<Arc<Volume>> = self.known(|k| k.volumes.values().cloned().collect());
        all.iter().try_for_each(|v| self.write_list_of(v))
    }
    /// The same for one volume, if it is not the newest: that one may still be added to.
    pub(super) fn write_list_of(&self, v: &Volume) -> io::Result<()> {
        if v.file.spread().is_some() && !v.full() && v.synced() < v.end() && v.file.may_end()? && v.file.sync_all().is_ok() {
            v.synced.store(v.end(), Release);
        }
        // a backup in this file system has the same file under a second name, and must stay as it is
        // (and one that could not be flushed to its end can't be trusted to be on disk)
        if v.full() || v.unsure.load(Acquire) || v.synced() < v.end() || !v.file.may_end()? {
            return Ok(());
        }
        // (nobody may choose it for writing meanwhile)
        let _tail = self.tail.lock().unwrap();
        let newer = self.known(|k| k.volumes.keys().any(|&id| id > v.id));
        if newer { v.close() } else { Ok(()) }
    }
}
