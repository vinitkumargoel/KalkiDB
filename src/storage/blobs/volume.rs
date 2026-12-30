//! One volume: a file that is only ever added to, until it is full.
//!
//! Header, 64 bytes: magic, u8 format, 7 bytes unused, u64 id, u64 milliseconds when it was begun, zeros, and at 56 a u64 checksum of
//! all that. The id is the time in its upper 44 bits and chance in the others, so ids grow, also over several members and restores.
//!
//! Then records, each padded to 8 bytes: 40 bytes of head and the bytes of a piece. Head: u32 mark, u32 length, 12 bytes id of the
//! blob, u32 number of the piece, u8 1 if it is the last one, 3 bytes unused, u64 checksum of the content, and u32 checksum of the head.
//! A program refuses a format it does not know before it changes anything.
use super::Id;
use crate::base::clock::now_ms;
use crate::base::sys::{self, FileExt, private};
use crate::types::bson::{hash_bytes, random_bytes, rd32, rd64};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::*};

/// The most bytes that a volume has. Small in crash tests.
pub const SIZE: u64 = if cfg!(feature = "tiny-segments") { 4 << 20 } else { 256 << 20 };
/// Files are cut into pieces of this size, each with a checksum of its own.
pub const PIECE: usize = if cfg!(feature = "tiny-segments") { 64 << 10 } else { 1 << 20 };
pub(super) const HEADER: u64 = 64;
pub(super) const HEAD: usize = 40;
const MAGIC: &[u8; 8] = b"KALKIVOL";
pub(super) const FORMAT: u8 = 1;
const MARK: u32 = 0x4F4C_424B;

pub(super) struct Volume {
    pub(super) id: u64,
    pub(super) path: PathBuf,
    pub(super) file: File,
    /// Where its records end, and how far they are on disk.
    pub(super) end: AtomicU64,
    pub(super) synced: AtomicU64,
}
/// The head of a record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Head {
    pub(super) id: Id,
    pub(super) n: u32,
    pub(super) last: bool,
    pub(super) len: u32,
    pub(super) sum: u64,
}
impl Head {
    pub(super) fn write(&self) -> [u8; HEAD] {
        let mut h = [0; HEAD];
        h[..4].copy_from_slice(&MARK.to_le_bytes());
        h[4..8].copy_from_slice(&self.len.to_le_bytes());
        h[8..20].copy_from_slice(&self.id);
        h[20..24].copy_from_slice(&self.n.to_le_bytes());
        h[24] = self.last as u8;
        h[28..36].copy_from_slice(&self.sum.to_le_bytes());
        let sum = hash_bytes(3, &h[..36]) as u32;
        h[36..].copy_from_slice(&sum.to_le_bytes());
        h
    }
    /// None: this is no head, or a damaged one.
    pub(super) fn read(h: &[u8; HEAD]) -> Option<Head> {
        let ok = rd32(h) == MARK && hash_bytes(3, &h[..36]) as u32 == rd32(&h[36..]) && rd32(&h[4..]) as usize <= PIECE_MOST;
        ok.then(|| Head { id: h[8..20].try_into().unwrap(), n: rd32(&h[20..]), last: h[24] == 1, len: rd32(&h[4..]), sum: rd64(&h[28..]) })
    }
    /// Bytes of the whole record.
    pub(super) fn size(&self) -> u64 {
        record_size(self.len as usize)
    }
}
/// No record has more: files that a build with other sizes wrote can be read too.
const PIECE_MOST: usize = 1 << 20;
pub(super) fn record_size(len: usize) -> u64 {
    (HEAD + len).next_multiple_of(8) as u64
}
pub(super) fn sum(content: &[u8]) -> u64 {
    hash_bytes(4, content)
}
pub(super) fn name(id: u64) -> String {
    format!("{id:016x}.vol")
}
/// The id that a file name says, if it is one of ours.
pub(super) fn id_of(p: &Path) -> Option<u64> {
    let n = p.file_name()?.to_str()?.strip_suffix(".vol")?;
    u64::from_str_radix(n, 16).ok().filter(|_| n.len() == 16)
}
impl Volume {
    /// Begins a new one, whose name is on disk when this returns. `after`: the newest there is.
    pub(super) fn create(dir: &Path, after: u64) -> io::Result<Volume> {
        let now = now_ms() as u64;
        let id = (now << 20 | (u32::from_le_bytes(random_bytes::<4>()) >> 12) as u64).max(after + 1);
        let path = dir.join(name(id));
        let mut h = [0; HEADER as usize];
        h[..8].copy_from_slice(MAGIC);
        h[8] = FORMAT;
        h[16..24].copy_from_slice(&id.to_le_bytes());
        h[24..32].copy_from_slice(&now.to_le_bytes());
        let sum = hash_bytes(2, &h[..56]);
        h[56..].copy_from_slice(&sum.to_le_bytes());
        let file = private(&path)?;
        file.write_all_at(&h, 0)?;
        file.sync_all()?;
        sys::sync_dir(dir)?;
        Ok(Volume { id, path, file, end: AtomicU64::new(HEADER), synced: AtomicU64::new(HEADER) })
    }
    /// Opens one that is there. None: a crash left it before it had a header.
    pub(super) fn open(path: &Path) -> io::Result<Option<Volume>> {
        let file = File::options().read(true).write(true).open(path)?;
        let len = file.metadata()?.len();
        let mut h = [0; HEADER as usize];
        if len < HEADER {
            return Ok(None);
        }
        file.read_exact_at(&mut h, 0)?;
        if h.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        let wrong = |m: &str| Err(io::Error::other(format!("{}: {m}", path.display())));
        if h[..8] == *MAGIC && h[8] > FORMAT {
            return wrong("it was written by a newer version of KalkiDB. Nothing was changed. Open it with the newer version");
        }
        if h[..8] != *MAGIC || hash_bytes(2, &h[..56]) != rd64(&h[56..]) || Some(rd64(&h[16..])) != id_of(path) {
            return wrong("this is no volume of files, or its beginning is damaged");
        }
        Ok(Some(Volume { id: rd64(&h[16..]), path: path.into(), file, end: AtomicU64::new(HEADER), synced: AtomicU64::new(HEADER) }))
    }
    pub(super) fn end(&self) -> u64 {
        self.end.load(Acquire)
    }
    pub(super) fn synced(&self) -> u64 {
        self.synced.load(Acquire)
    }
    /// The head of the record at `off`. None: there is no intact one.
    pub(super) fn head(&self, off: u64) -> io::Result<Option<Head>> {
        let mut h = [0; HEAD];
        match self.file.read_exact_at(&mut h, off) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            r => r.map(|()| Head::read(&h)),
        }
    }
    /// The content of the record at `off`, which has been compared with its checksum. An error of the kind InvalidData: it is damaged.
    pub(super) fn piece(&self, off: u64, id: &Id) -> io::Result<Vec<u8>> {
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, format!("{} is damaged at byte {off}", self.path.display()));
        let h = self.head(off)?.filter(|h| h.id == *id).ok_or_else(damaged)?;
        let mut b = vec![0; h.len as usize];
        match self.file.read_exact_at(&mut b, off + HEAD as u64) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(damaged()),
            r => r?,
        }
        if sum(&b) == h.sum { Ok(b) } else { Err(damaged()) }
    }
}
