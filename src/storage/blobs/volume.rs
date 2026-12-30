//! One volume: a file that is only ever added to, until it is full.
//!
//! Header, 64 bytes: magic, u8 format, 7 bytes unused, u64 id, u64 milliseconds when it was begun, u64 id it was begun with
//! (0: the same; a backup may have to give a volume another one), zeros, and at 56 a u64 checksum of
//! all that. The id is the time in its upper 44 bits and chance in the others, so ids grow, also over several members and restores.
//!
//! Then records, each padded to 8 bytes: 40 bytes of head and the bytes of a piece. Head: u32 mark, u32 length, 12 bytes id of the
//! blob, u32 number of the piece, u8 1 if it is the last one, 3 bytes unused, u64 checksum of the content, and u32 checksum of the head,
//! of the id that the volume was begun with and of the record's offset. So a head counts in its own place alone: a file that is stored may well contain a
//! volume, and whoever looks for the next record behind a damaged one must not find those.
//!
//! At the end of a full volume stands a list of its records (footer.rs).
//! A program refuses a format it does not know before it changes anything.
use super::Id;
use super::walk::Found;
use crate::base::clock::now_ms;
use crate::base::report::say;
use crate::base::sys::{self, FileExt, private};
use crate::types::bson::{hash_bytes, random_bytes, rd32, rd64};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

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
    /// The id it was begun with, which its checksums cover.
    pub(super) born: u64,
    pub(super) path: PathBuf,
    pub(super) file: File,
    /// Where its records end, and how far they are on disk.
    pub(super) end: AtomicU64,
    pub(super) synced: AtomicU64,
    /// Where the list of its records begins, behind them. 0: it has none.
    pub(super) list: AtomicU64,
    /// Records that a start has found not to be whole, as a crash leaves them. The list leaves them out.
    pub(super) torn: Vec<u32>,
    /// So often the disk could not read a part of it while its records were gone through: what is there was not found then.
    pub(super) unread: AtomicU64,
    /// That happened when it was opened. It may hold more than is known, so nothing is written to it, and it is not deleted.
    pub(super) doubt: bool,
    /// There are places in it where nothing can be made out, or pieces of blobs that are not whole here. A crash leaves such things, but so does
    /// damage, and then a file may need them. Until somebody who knows the cards has said that no file lacks anything (`all_there`), it is
    /// not deleted, not written anew and gets no list.
    pub(super) unsure: AtomicBool,
    /// Its first bytes are damaged. What they said is known all the same.
    pub(super) headless: AtomicBool,
    /// A flush has failed. The lock is held during each.
    pub(super) failed: Mutex<bool>,
}
/// The checksum of a head at this place.
fn head_sum(h: &[u8], born: u64, off: u64) -> u32 {
    hash_bytes(hash_bytes(3, &[born.to_le_bytes(), off.to_le_bytes()].concat()), &h[..36]) as u32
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
    pub(super) fn write(&self, born: u64, off: u64) -> [u8; HEAD] {
        let mut h = [0; HEAD];
        h[..4].copy_from_slice(&MARK.to_le_bytes());
        h[4..8].copy_from_slice(&self.len.to_le_bytes());
        h[8..20].copy_from_slice(&self.id);
        h[20..24].copy_from_slice(&self.n.to_le_bytes());
        h[24] = self.last as u8;
        h[28..36].copy_from_slice(&self.sum.to_le_bytes());
        let sum = head_sum(&h, born, off);
        h[36..].copy_from_slice(&sum.to_le_bytes());
        h
    }
    /// None: this is no head, or a damaged one.
    pub(super) fn read(h: &[u8; HEAD], born: u64, off: u64) -> Option<Head> {
        let ok = rd32(h) == MARK && rd32(&h[4..]) as usize <= PIECE_MOST && head_sum(h, born, off) == rd32(&h[36..]);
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
/// Refuses what a newer version has written.
pub(super) fn readable(path: &Path, header: &[u8]) -> io::Result<()> {
    if header.starts_with(MAGIC) && header[8] > FORMAT {
        let m = "it was written by a newer version of KalkiDB. Nothing was changed. Open it with the newer version";
        return Err(io::Error::other(format!("{}: {m}", path.display())));
    }
    Ok(())
}
/// The id that a volume with this header was begun with.
pub(super) fn born_of(header: &[u8]) -> u64 {
    match rd64(&header[32..]) {
        0 => rd64(&header[16..]),
        born => born,
    }
}
/// The id that a file name says, if it is one of ours.
pub(super) fn id_of(p: &Path) -> Option<u64> {
    let n = p.file_name()?.to_str()?.strip_suffix(".vol")?;
    u64::from_str_radix(n, 16).ok().filter(|_| n.len() == 16)
}
/// The header of a new volume.
pub(super) fn front(id: u64) -> [u8; HEADER as usize] {
    let mut h = [0; HEADER as usize];
    h[..8].copy_from_slice(MAGIC);
    h[8] = FORMAT;
    h[16..24].copy_from_slice(&id.to_le_bytes());
    h[24..32].copy_from_slice(&(now_ms() as u64).to_le_bytes());
    let sum = hash_bytes(2, &h[..56]);
    h[56..].copy_from_slice(&sum.to_le_bytes());
    h
}
impl Volume {
    pub(super) fn of(id: u64, born: u64, path: PathBuf, file: File) -> Volume {
        Volume { id, born, path, file, end: AtomicU64::new(HEADER), synced: AtomicU64::new(HEADER), list: AtomicU64::new(0), torn: vec![], unread: AtomicU64::new(0), doubt: false, unsure: AtomicBool::new(false), headless: AtomicBool::new(false), failed: Mutex::new(false) }
    }
    /// Puts it on disk. Not after this has failed once: the system tells of what it could not write a single time, so another flush would
    /// say that all is well.
    pub(super) fn sync(&self) -> io::Result<()> {
        let mut failed = self.failed.lock().unwrap();
        if *failed {
            return Err(super::clean::unsafe_volume());
        }
        let r = self.file.sync_data();
        *failed = r.is_err();
        r
    }
    /// Begins a new one, whose name is on disk when this returns. `after`: the newest there is.
    pub(super) fn create(dir: &Path, after: u64) -> io::Result<Volume> {
        let now = now_ms() as u64;
        Volume::create_as(dir, (now << 20 | (u32::from_le_bytes(random_bytes::<4>()) >> 12) as u64).max(after + 1))
    }
    /// The same with an id that it had elsewhere.
    pub(super) fn create_as(dir: &Path, id: u64) -> io::Result<Volume> {
        let (path, h) = (dir.join(name(id)), front(id));
        let file = private(&path)?;
        file.write_all_at(&h, 0)?;
        file.sync_all()?;
        sys::sync_dir(dir)?;
        Ok(Volume::of(id, id, path, file))
    }
    /// Opens one that is there. None: a crash left it before it had a header, or nothing in it can be read. Such a file stays where it is.
    /// (One bad place must not keep the server, with the database and all other files, from starting.)
    pub(super) fn open(path: &Path) -> io::Result<Option<Volume>> {
        let file = File::options().read(true).write(true).open(path)?;
        let len = file.metadata()?.len();
        let mut h = [0; HEADER as usize];
        // (the header is on disk before the first record comes, so one with records had one)
        if len < HEADER || len == HEADER && file.read_exact_at(&mut h, 0).is_ok() && h.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        // (what the disk can't read is as good as zeros)
        if file.read_exact_at(&mut h, 0).is_err() {
            h.fill(0);
        }
        readable(path, &h)?;
        let id = id_of(path).unwrap_or(0);
        let mut v = Volume::of(id, born_of(&h), path.into(), file);
        if h[..8] == *MAGIC && hash_bytes(2, &h[..56]) == rd64(&h[56..]) && rd64(&h[16..]) == id {
            return Ok(Some(v));
        }
        if !v.find_born(&h, len) {
            say('E', "STORAGE", &format!("{}: this is no volume of files, or all of it is damaged. It is left as it is. Files that were in it can't be read: take them from a backup", path.display()));
            return Ok(None);
        }
        say('W', "STORAGE", &format!("{}: its beginning is damaged, but what is in it can be read", path.display()));
        v.headless.store(true, Relaxed);
        Ok(Some(v))
    }
    /// Finds out with which id it was begun, whatever its header is like: the checksums of the records tell. False: there is no record that
    /// fits.
    pub(super) fn find_born(&mut self, header: &[u8], len: u64) -> bool {
        let mut all = vec![born_of(header), rd64(&header[16..]), self.id];
        all.dedup();
        all.into_iter().any(|born| {
            self.born = born;
            self.has_records(len)
        })
    }
    /// Is there a head in it whose checksum is right?
    fn has_records(&self, len: u64) -> bool {
        let mut any = false;
        self.walk(HEADER, len, false, &mut |f| {
            any = !matches!(f, Found::Hole(..));
            !any
        });
        any
    }
    /// The last record of a file that ends at `to`, if that is before the record does. It is behind `from`.
    pub(super) fn cut_short(&self, from: u64, to: u64) -> Option<(u64, Head)> {
        let first = from.max(to.saturating_sub(record_size(PIECE_MOST)).next_multiple_of(8));
        // (all others that are whole have been found, so any head there is one of a longer record)
        (first..to).step_by(8).find_map(|off| Some((off, self.head(off).ok()??)))
    }
    /// Is there anything but zeros between these places? (Yes, if the disk can't read it.)
    pub(super) fn has_bytes(&self, mut from: u64, to: u64) -> bool {
        let mut b = vec![0; 64 << 10];
        while from < to {
            let n = (to - from).min(b.len() as u64) as usize;
            if self.file.read_exact_at(&mut b[..n], from).is_err() || b[..n].iter().any(|&x| x != 0) {
                return true;
            }
            from += n as u64;
        }
        false
    }
    /// Nothing will be added to it any more.
    pub(super) fn full(&self) -> bool {
        self.list.load(Acquire) != 0
    }
    /// Where its last record ends that is on disk.
    pub(super) fn records_end(&self) -> u64 {
        match self.list.load(Acquire) {
            0 => self.synced(),
            at => at,
        }
    }
    /// Behind its last record, or its list.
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
            r => r.map(|()| Head::read(&h, self.born, off)),
        }
    }
    /// The content of the record at `off`, which has been compared with its checksum. An error of the kind InvalidData: it is damaged.
    pub(super) fn piece(&self, off: u64, id: &Id) -> io::Result<Vec<u8>> {
        let mut b = vec![];
        let n = self.piece_into(off, id, &mut b)?;
        b.truncate(n);
        Ok(b)
    }
    /// The same into a buffer, which may be longer, and grows if it has to. Returns how long the content is.
    pub(super) fn piece_into(&self, off: u64, id: &Id, b: &mut Vec<u8>) -> io::Result<usize> {
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, format!("{} is damaged at byte {off}", self.path.display()));
        let h = self.head(off)?.filter(|h| h.id == *id).ok_or_else(damaged)?;
        let n = h.len as usize;
        if b.len() < n {
            b.resize(n, 0);
        }
        match self.file.read_exact_at(&mut b[..n], off + HEAD as u64) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(damaged()),
            r => r?,
        }
        if sum(&b[..n]) == h.sum { Ok(n) } else { Err(damaged()) }
    }
}
