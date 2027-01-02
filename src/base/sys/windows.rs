//! Windows, from version 10 1809 or Server 2019 on.
//!
//! Two things differ from Linux so much that the log works in another way ([DIRECT]). A part of a map can't be exchanged under those
//! who read there. And a file that is mapped can't be cut or replaced, so its map has to go first.
use super::PAGE;
use crate::base::lock::Mutex;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, c_void};
use std::fs::File;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle, AsRawSocket};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::Duration;
use wepoll_ffi as wepoll;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinSock as ws;
use windows_sys::Win32::Storage::FileSystem as fs;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::ProcessStatus::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;

/// A socket's handle. The system keeps these below 2^32.
pub type Sock = usize;
/// The log writes into the maps of its files. See log.rs.
pub const DIRECT: bool = true;
/// Can data files be compressed?
pub const COMPRESSES: bool = false;
/// Is a block of a file written where it was before?
pub const IN_PLACE: bool = true;
/// Files grow in steps of this size, because maps begin at multiples of it only.
pub const GRAIN: u64 = 64 << 10;
/// The length to give a file that has so many bytes, with zeros at the end: one that maps well.
pub fn fit(len: u64) -> u64 {
    len.next_multiple_of(PAGE as u64)
}

fn check(r: i32) -> io::Result<()> {
    if r == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

// ---- errors ----

/// The number of the error for a machine that is there, but has no server at that port. (libc has the one of the C library, 107.)
pub const REFUSED: i32 = ws::WSAECONNREFUSED;
fn is(e: &io::Error, codes: &[u32]) -> bool {
    e.raw_os_error().is_some_and(|c| codes.contains(&(c as u32)))
}
pub fn disk_full() -> io::Error {
    io::Error::from_raw_os_error(ERROR_DISK_FULL as i32)
}
pub fn is_disk_full(e: &io::Error) -> bool {
    is(e, &[ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL])
}
pub fn no_space(e: &io::Error) -> bool {
    is_disk_full(e) || is(e, &[ERROR_DISK_QUOTA_EXCEEDED])
}
pub fn too_large() -> io::Error {
    io::Error::from_raw_os_error(ERROR_FILE_TOO_LARGE as i32)
}
pub fn no_more_files(e: &io::Error) -> bool {
    is(e, &[ERROR_TOO_MANY_OPEN_FILES, ERROR_NO_SYSTEM_RESOURCES])
}
pub fn no_more_threads(e: &io::Error) -> bool {
    is(e, &[ERROR_NOT_ENOUGH_MEMORY, ERROR_MAX_THRDS_REACHED])
}
pub fn other_disk(e: &io::Error) -> bool {
    is(e, &[ERROR_NOT_SAME_DEVICE])
}

// ---- files ----

/// Reading and writing at a place, as on Unix. This moves the place where reading goes on that names none: a file is used in
/// one way or the other.
pub trait FileExt {
    fn read_at(&self, b: &mut [u8], at: u64) -> io::Result<usize>;
    fn write_at(&self, b: &[u8], at: u64) -> io::Result<usize>;
    fn read_exact_at(&self, mut b: &mut [u8], mut at: u64) -> io::Result<()> {
        while !b.is_empty() {
            match self.read_at(b, at)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => (b, at) = (&mut b[n..], at + n as u64),
            }
        }
        Ok(())
    }
    fn write_all_at(&self, mut b: &[u8], mut at: u64) -> io::Result<()> {
        while !b.is_empty() {
            match self.write_at(b, at)? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => (b, at) = (&b[n..], at + n as u64),
            }
        }
        Ok(())
    }
}
impl FileExt for File {
    fn read_at(&self, b: &mut [u8], at: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(self, b, at)
    }
    fn write_at(&self, b: &[u8], at: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_write(self, b, at)
    }
}
/// A new file or directory gets the rights that its directory hands down. There is no mode to give it.
pub trait OpenOptionsExt {
    fn mode(&mut self, _: u32) -> &mut Self {
        self
    }
}
impl OpenOptionsExt for std::fs::OpenOptions {}
pub trait DirBuilderExt {
    fn mode(&mut self, _: u32) -> &mut Self {
        self
    }
}
impl DirBuilderExt for std::fs::DirBuilder {}

pub fn private(p: &Path) -> io::Result<File> {
    File::options().read(true).write(true).create(true).truncate(true).open(p)
}
pub fn private_to_write(p: &Path) -> io::Result<File> {
    File::options().write(true).create(true).truncate(true).open(p)
}
/// Makes a file unless there is one of that name. What is written goes to its end.
pub fn private_to_add(p: &Path) -> io::Result<File> {
    File::options().append(true).create_new(true).open(p)
}
/// The same for one that may be there.
pub fn private_to_append(p: &Path) -> io::Result<File> {
    File::options().append(true).create(true).open(p)
}
pub fn private_kept(p: &Path) -> io::Result<File> {
    File::options().write(true).create(true).truncate(false).open(p)
}
pub(super) fn make_dirs(p: &Path) -> io::Result<()> {
    std::fs::create_dir_all(p)
}
pub fn new_private_dir(p: &Path) -> io::Result<()> {
    std::fs::create_dir(p)
}
/// May only the owner read this? The rights here are lists that say much more than that, so nobody is turned away.
pub fn is_private(_: &std::fs::Metadata) -> bool {
    true
}
/// May nobody write to it?
pub fn is_read_only(m: &std::fs::Metadata) -> bool {
    m.permissions().readonly()
}
pub fn no_file() -> io::Result<File> {
    File::open("NUL")
}
/// NTFS writes down what happens to names in its journal, and a flush of the directory has that reach the disk. Other file systems
/// may refuse: there the flush of the file itself, see [replace], is all there is.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    dir_to_sync(dir)?.sync_all()
}
pub struct Dir(Option<File>);
impl Dir {
    pub fn sync_all(&self) -> io::Result<()> {
        self.0.as_ref().map_or(Ok(()), |d| can(d.sync_all()).map(|_| ()))
    }
}
/// The same in two steps, for who has to know beforehand that it can be opened.
pub fn dir_to_sync(dir: &Path) -> io::Result<Dir> {
    can(File::options().write(true).custom_flags(fs::FILE_FLAG_BACKUP_SEMANTICS).open(dir)).map(Dir)
}
/// None: this file system can't do that with a directory.
fn can<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Err(e) if is(&e, &[ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_INVALID_HANDLE]) => Ok(None),
        r => r.map(Some),
    }
}
const GONE: &str = "removed-";
/// Takes a file away. Its name is free at once, also when somebody else has the file open or mapped, such as a server on a backup that
/// shares it. The old name could stay until they are done then, and a new file there would be written over what they read. So the file gets another
/// name first.
pub fn remove(p: &Path) -> io::Result<()> {
    static N: AtomicU32 = AtomicU32::new(0);
    let aside = p.with_file_name(format!("{GONE}{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
    std::fs::rename(p, &aside)?;
    std::fs::remove_file(&aside).inspect_err(|_| _ = std::fs::rename(&aside, p))
}
/// What a crash in [remove] has left.
pub fn remove_rest(dir: &Path) {
    let Ok(all) = std::fs::read_dir(dir) else { return };
    all.flatten().filter(|f| f.file_name().to_string_lossy().starts_with(GONE)).for_each(|f| _ = std::fs::remove_file(f.path()));
}
/// Gives a file, which has been flushed, the name of another one in its place. When this returns, the new name is on disk, too.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)?;
    settled(to)
}
/// Has it reach the disk that a file has its name. The flush of a file takes the journal along up to here.
pub fn settled(file: &Path) -> io::Result<()> {
    File::options().write(true).open(file)?.sync_all()
}
pub fn disk(dir: &Path) -> Option<(u64, u64, u64)> {
    let (p, mut own, mut all, mut free) = (wide(dir), 0, 0, 0);
    // SAFETY: fills in three numbers; the name ends in a zero.
    (unsafe { fs::GetDiskFreeSpaceExW(p.as_ptr(), &mut own, &mut all, &mut free) } != 0).then_some((all, free, own))
}
fn info(f: &File) -> io::Result<fs::BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: a plain C struct filled in by the call.
    unsafe {
        let mut i = std::mem::zeroed();
        check(fs::GetFileInformationByHandle(f.as_raw_handle(), &mut i)).map(|_| i)
    }
}
/// Do two directories lie on one disk?
pub fn same_disk(a: &Path, b: &Path) -> bool {
    let volume = |p: &Path| info(&File::options().read(true).custom_flags(fs::FILE_FLAG_BACKUP_SEMANTICS).open(p)?).map(|i| i.dwVolumeSerialNumber);
    matches!((volume(a), volume(b)), (Ok(a), Ok(b)) if a == b)
}
/// Which file this is, and when it was last written to.
pub fn identity(f: &File) -> io::Result<[u64; 4]> {
    let (i, two) = (info(f)?, |high: u32, low: u32| (high as u64) << 32 | low as u64);
    Ok([i.dwVolumeSerialNumber as u64, two(i.nFileIndexHigh, i.nFileIndexLow), two(i.ftLastWriteTime.dwHighDateTime, i.ftLastWriteTime.dwLowDateTime), 0])
}
/// How many names a file has.
pub fn names(f: &File) -> io::Result<u64> {
    info(f).map(|i| i.nNumberOfLinks as u64)
}
/// Makes a file longer. NTFS keeps the room for it then, unless the file is compressed or sparse, which ours are not by themselves.
pub fn reserve_room(f: &File, _: u64, to: u64) -> io::Result<()> {
    f.set_len(to)
}
pub fn punch(_: &File, _: u64, _: u64) {}
/// Only asked for on Linux so far.
pub fn time_to_read(_: &Path, _at: u64) -> io::Result<std::time::Duration> {
    Err(io::ErrorKind::Unsupported.into())
}
/// A file that is gone when it is closed. It is told so when it is made, which holds even if this process is killed.
pub fn nameless(dir: &Path) -> io::Result<File> {
    static N: AtomicU32 = AtomicU32::new(0);
    let path = dir.join(format!("sort-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
    File::options().read(true).write(true).create(true).truncate(true).custom_flags(fs::FILE_FLAG_DELETE_ON_CLOSE).attributes(fs::FILE_ATTRIBUTE_TEMPORARY).open(path)
}
pub fn drop_cache(_: &File, _: u64, _: u64) {}
pub fn read_soon(_: &File, _: u64, _: u64) {}
pub fn begin_writing(_: &File, _: u64, _: u64) {}
pub fn on_btrfs(_: &Path) -> bool {
    false
}
pub fn settle_space(_: &Path) {}
pub fn noted(_: &File, _: &CStr) -> Option<[u8; 8]> {
    None
}
pub fn note(_: &File, _: &CStr, _: [u8; 8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

// ---- memory and maps ----
//
// A reservation consists of placeholders. What is laid somewhere takes the place of one that has exactly its size, so they are cut and
// joined as needed. Who takes a map away has to know where it begins, which is why all of them are written down here.

struct View {
    len: usize,
    /// Memory, and not a file.
    memory: bool,
    writes: bool,
    /// Whether it has been taken away. Held while it is being flushed, so that it stays that long.
    gone: Mutex<bool>,
}
/// All reservations, and what is in them.
struct Space {
    views: BTreeMap<usize, Arc<View>>,
    /// The placeholders: where each begins, and its size. No two are next to each other in one reservation.
    free: BTreeMap<usize, usize>,
    /// Where the reservations begin.
    starts: BTreeSet<usize>,
}
static SPACE: Mutex<Space> = Mutex::new(Space { views: BTreeMap::new(), free: BTreeMap::new(), starts: BTreeSet::new() });
impl Space {
    /// Makes a placeholder of exactly this size, and takes it off the list: something is about to be laid there.
    fn cut(&mut self, at: usize, n: usize) -> io::Result<()> {
        let old = self.free.range(..=at).next_back().map(|(a, len)| (*a, *len)).filter(|(a, len)| at + n <= a + len);
        let Some((a, len)) = old else { return Err(io::Error::other("this part of the address space is in use")) };
        if (a, len) != (at, n) {
            // SAFETY: nothing is there.
            check(unsafe { VirtualFree(at as *mut _, n, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) })?;
        }
        self.free.remove(&a);
        if a < at {
            self.free.insert(a, at - a);
        }
        if at + n < a + len {
            self.free.insert(at + n, a + len - at - n);
        }
        Ok(())
    }
    /// Notes a placeholder, and joins it with those beside it.
    fn give(&mut self, at: usize, n: usize) {
        let (mut from, mut to) = (at, at + n);
        if let Some((&a, &len)) = self.free.range(..at).next_back()
            && a + len == at
            && !self.starts.contains(&at)
        {
            from = a;
        }
        if let Some(&len) = self.free.get(&to)
            && !self.starts.contains(&to)
        {
            to += len;
        }
        // SAFETY: nothing is there.
        if (from, to) == (at, at + n) || unsafe { VirtualFree(from as *mut _, to - from, MEM_RELEASE | JOIN) } != 0 {
            if to > at + n {
                self.free.remove(&(at + n));
            }
            self.free.insert(from, to - from);
        } else {
            self.free.insert(at, n);
        }
    }
}

fn me() -> HANDLE {
    // SAFETY: a constant, in fact.
    unsafe { GetCurrentProcess() }
}
const JOIN: u32 = 1; // MEM_COALESCE_PLACEHOLDERS, which the bindings lack

pub fn reserve(n: usize) -> io::Result<*mut u8> {
    // SAFETY: new address space, where the system finds room.
    let p = unsafe { VirtualAlloc2(me(), null(), n, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, null_mut(), 0) };
    if p.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut s = SPACE.lock().unwrap();
    s.starts.insert(p as usize);
    s.free.insert(p as usize, n);
    Ok(p.cast())
}
/// Puts plain reserved address space back in the place of what is there. Whole maps only.
/// # Safety
/// The range is a part of a reservation, and nobody reads it any more.
pub unsafe fn clear(at: *mut u8, n: usize) -> io::Result<()> {
    let mut s = SPACE.lock().unwrap();
    let old: Vec<(usize, Arc<View>)> = s.views.range(at as usize..at as usize + n).map(|(a, v)| (*a, v.clone())).collect();
    for (a, v) in old {
        let mut gone = v.gone.lock().unwrap();
        // SAFETY: it begins there, as it was laid there by one of the functions below. The caller sees to the rest.
        unsafe {
            check(match v.memory {
                true => VirtualFree(a as *mut _, v.len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER),
                false => UnmapViewOfFile2(me(), MEMORY_MAPPED_VIEW_ADDRESS { Value: a as *mut _ }, MEM_PRESERVE_PLACEHOLDER),
            })?;
        }
        *gone = true;
        s.views.remove(&a);
        s.give(a, v.len);
    }
    Ok(())
}
/// `n`: up to the end of the file, unless whole pages.
unsafe fn map(at: *mut u8, n: usize, file: &File, from: u64, writes: bool) -> io::Result<()> {
    // 0 stands for all there is, and is the only size that a map may have which does not end with a page
    let (n, size) = (n.next_multiple_of(PAGE), if n % PAGE == 0 { n } else { 0 });
    let how = if writes { PAGE_READWRITE } else { PAGE_READONLY };
    let mut space = SPACE.lock().unwrap();
    // SAFETY: free address space of our own. The view keeps what it needs of the section, whose handle is closed here.
    unsafe {
        let s = CreateFileMappingW(file.as_raw_handle(), null(), how, 0, 0, null());
        if s.is_null() {
            return Err(io::Error::last_os_error());
        }
        let r = space.cut(at as usize, n).and_then(|_| {
            let v = MapViewOfFile3(s, me(), at.cast(), from, size, MEM_REPLACE_PLACEHOLDER, how, null_mut(), 0);
            if v.Value.is_null() {
                let e = io::Error::last_os_error();
                space.give(at as usize, n);
                return Err(e);
            }
            Ok(())
        });
        CloseHandle(s);
        r?;
    }
    space.views.insert(at as usize, Arc::new(View { len: n, memory: false, writes, gone: Mutex::new(false) }));
    Ok(())
}
/// Shows a part of a file in the place of what was there, up to the end of the file. For a moment nothing is there.
/// # Safety
/// Nobody reads there meanwhile.
pub unsafe fn map_file(at: *mut u8, n: usize, file: &File, from: u64) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    unsafe {
        clear(at, n)?;
        let there = (file.metadata()?.len().saturating_sub(from) as usize).min(n);
        if there == 0 {
            return Ok(());
        }
        if map(at, there, file, from, false).is_ok() {
            return Ok(());
        }
        // It may be that the end of the file is not where a page ends, as in files that come from Linux, and that this system can't put
        // such a map into a place of its own. Then it is read into memory. If the file is what is wrong, this fails as well.
        let size = there.next_multiple_of(PAGE);
        lay_memory(at, size)?;
        file.read_exact_at(std::slice::from_raw_parts_mut(at, there), from)
    }
}
/// Shows a part of a file, which is that long, in free address space. What is written there is in the file.
/// # Safety
/// The range is a part of a reservation, and nothing is there.
pub unsafe fn map_to_write(at: *mut u8, n: usize, file: &File, from: u64) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    unsafe { map(at, n, file, from, true) }
}
/// Hands what was written into the maps in this range to the disk. It is only certain to be there once the file has been flushed, too.
pub fn flush_map(at: *const u8, n: usize) -> io::Result<()> {
    let all: Vec<_> = SPACE.lock().unwrap().views.range(at as usize..at as usize + n).filter(|v| v.1.writes).map(|(a, v)| (*a, v.clone())).collect();
    for (a, v) in all {
        let gone = v.gone.lock().unwrap();
        if !*gone {
            // SAFETY: the map is there, and stays while the lock is held.
            check(unsafe { FlushViewOfFile(a as *const _, v.len) })?;
        }
    }
    Ok(())
}
/// # Safety
/// It came from [reserve] with this size, and nobody uses it any more.
pub unsafe fn unmap(at: *mut u8, n: usize) {
    // SAFETY: the caller sees to it.
    unsafe {
        _ = clear(at, n);
        let mut s = SPACE.lock().unwrap();
        // (joined into one again, or this fails and the address space stays taken)
        VirtualFree(at.cast(), 0, MEM_RELEASE);
        s.free.retain(|a, _| !(at as usize..at as usize + n).contains(a));
        s.starts.remove(&(at as usize));
    }
}
/// # Safety
/// Nobody reads there yet.
pub unsafe fn lay_memory(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    unsafe {
        clear(at, n)?;
        let mut s = SPACE.lock().unwrap();
        s.cut(at as usize, n)?;
        if VirtualAlloc2(me(), at.cast(), n, MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null_mut(), 0).is_null() {
            let e = io::Error::last_os_error();
            s.give(at as usize, n);
            return Err(e);
        }
        s.views.insert(at as usize, Arc::new(View { len: n, memory: true, writes: false, gone: Mutex::new(false) }));
    }
    Ok(())
}
#[derive(Clone, Copy)]
pub enum Read {
    Usual,
    Random,
    InOrder,
    Soon,
}
pub fn advise(at: *mut u8, n: usize, how: Read) {
    if let Read::Soon = how {
        read_in(at as usize, n);
    }
}
/// What is in memory can only be told of the pages that this process has used lately, and not of those that it would get without
/// waiting. So nothing is said, and nobody takes a detour.
pub fn resident(_: usize, _: &mut [u8]) -> bool {
    false
}
pub fn can_wait() -> bool {
    false
}
pub fn read_in(at: usize, n: usize) {
    let part = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: at as *mut _, NumberOfBytes: n };
    // SAFETY: advice only. It fails where nothing is mapped.
    unsafe { PrefetchVirtualMemory(me(), 1, &part, 0) };
}
pub fn cool(at: *mut u8, n: usize) {
    // SAFETY: as there.
    unsafe { let_go(at, n) };
}
/// Takes a part of a map out of the memory of this process.
/// # Safety
/// None is needed here: the pages come back when they are read, whatever was written to them.
pub unsafe fn let_go(at: *mut u8, n: usize) {
    // SAFETY: pages that were never locked are only taken off the list of those in use.
    unsafe { VirtualUnlock(at.cast(), n) };
}
fn status() -> MEMORYSTATUSEX {
    // SAFETY: a plain query into a record that says how long it is.
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        m
    }
}
fn system() -> SYSTEM_INFO {
    // SAFETY: a plain query.
    unsafe {
        let mut s = std::mem::zeroed();
        GetSystemInfo(&mut s);
        s
    }
}
pub fn memory() -> u64 {
    status().ullTotalPhys
}
pub fn pages() -> i64 {
    (memory() / page_size()) as i64
}
pub fn page_size() -> u64 {
    system().dwPageSize as u64
}
pub fn set_up_memory() {}
pub fn trim_memory() {
    // SAFETY: plain calls.
    unsafe { HeapCompact(GetProcessHeap(), 0) };
}
/// Memory that others can't have while this process does: what it would need room for in the page file.
pub fn own_memory() -> u64 {
    used().PrivateUsage as u64
}
/// Room below a limit on this process's data. None: there is no such limit here.
pub fn data_room() -> Option<u64> {
    None
}
/// What the system can still promise, where it counts that. None: it doesn't.
pub fn commit_room() -> Option<u64> {
    None
}
pub fn free_memory() -> Option<u64> {
    Some(status().ullAvailPhys)
}
pub fn mappings() -> usize {
    usize::MAX
}

// What compressed segments need. Without the signal of Linux they need a design of their own, so for now they are refused.
pub fn memory_file(_: &CStr) -> io::Result<File> {
    Err(io::Error::other("compressed data files can't be opened on Windows yet"))
}
/// Memory from [memory_file] is not to be had here, so this is not either.
/// # Safety
/// It does nothing.
pub unsafe fn map_to_write_now(_: *mut u8, _: usize, _: &File, _: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
pub fn pipe() -> io::Result<[File; 2]> {
    Err(io::ErrorKind::Unsupported.into())
}
pub unsafe fn map_hidden(_: *mut u8, _: usize, _: &File, _: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
pub unsafe fn show(_: *mut u8, _: usize) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
pub unsafe fn hide(_: *mut u8, _: usize) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
pub fn read_now(_: &File, _: &mut [u8], _: u64) -> bool {
    false
}
pub fn can_mark(_: &File) -> bool {
    false
}
pub unsafe fn set_mark(_: *mut u8, _: usize, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

// ---- the process and the machine ----

fn used() -> PROCESS_MEMORY_COUNTERS_EX {
    // SAFETY: a plain query into a record that says how long it is.
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        m.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        K32GetProcessMemoryInfo(me(), (&raw mut m).cast(), m.cb);
        m
    }
}
pub struct Usage {
    pub user: i64,
    pub system: i64,
    pub most: i64,
    pub read: i64,
    pub written: i64,
    pub found: i64,
    pub waited: i64,
    pub gave: i64,
    pub lost: i64,
}
/// The system counts all faults together and no switches of threads.
pub fn usage() -> Usage {
    // SAFETY: plain queries.
    let (user, system, io) = unsafe {
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let [a, b, c, d] = &mut t;
        GetProcessTimes(me(), a, b, c, d);
        let mut io: IO_COUNTERS = std::mem::zeroed();
        GetProcessIoCounters(me(), &mut io);
        let us = |t: &FILETIME| ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) / 10;
        (us(&t[3]), us(&t[2]), io)
    };
    let m = used();
    Usage { user, system, most: m.PeakWorkingSetSize as i64 >> 10, read: io.ReadTransferCount as i64 / 512, written: io.WriteTransferCount as i64 / 512, found: m.PageFaultCount as i64, waited: 0, gave: 0, lost: 0 }
}
/// There is no limit but memory. The server allows no more connections than this can be divided for.
pub fn most_files() -> u64 {
    1 << 20
}
pub fn cores() -> i64 {
    // SAFETY: a plain query.
    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) as i64 }
}
/// How often this thread had to make room for another: the system doesn't tell.
pub fn pushed() -> i64 {
    0
}
pub fn quiet<T>(f: impl FnOnce() -> T) -> T {
    f()
}
pub fn resident_kb() -> i64 {
    used().WorkingSetSize as i64 >> 10
}
pub fn own_kb() -> i64 {
    used().PrivateUsage as i64 >> 10
}
pub fn file_kb() -> i64 {
    (resident_kb() - own_kb()).max(0)
}
pub fn address_kb() -> i64 {
    let m = status();
    (m.ullTotalVirtual - m.ullAvailVirtual) as i64 >> 10
}
pub fn threads() -> i64 {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    // SAFETY: a list of our own, closed here, read into a record that says how long it is.
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if s == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut p: PROCESSENTRY32W = std::mem::zeroed();
        p.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(s, &mut p);
        while more != 0 && p.th32ProcessID != std::process::id() {
            more = Process32NextW(s, &mut p);
        }
        CloseHandle(s);
        if more == 0 { 0 } else { p.cntThreads as i64 }
    }
}
pub fn machine_kb() -> i64 {
    memory() as i64 >> 10
}
pub fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or("localhost".into())
}
pub fn program() -> PathBuf {
    std::env::current_exe().unwrap_or("kalkidb.exe".into())
}
/// What a server says with its exit code when it wants to be started over.
const OVER: i32 = 0x4B44_4F56;
const KEPT: &str = "KALKIDB_KEPT";
/// Starts this program over with the same arguments: ends this process, and [keep] starts the next one.
pub fn again(_: PathBuf, _: std::ffi::OsString, _: std::env::ArgsOs) -> io::Error {
    if std::env::var_os(KEPT).is_none() {
        return io::Error::other("nothing is there to start it again");
    }
    std::process::exit(OVER)
}
/// No process can take the place of another one here. A new one beside the old would find the directory, the port and the data files taken, and if
/// the old one just ended, whoever started it would take that for the end of the server. So a server that may have to start over
/// runs in a second process, and the first one does nothing but wait for it and hand on how it ends. If the first one is killed, the second goes too.
/// Returns in the second.
pub fn keep() {
    use windows_sys::Win32::System::{Console::*, JobObjects::*};
    unsafe extern "system" fn met(what: u32) -> i32 {
        if what != CTRL_C_EVENT && what != CTRL_BREAK_EVENT {
            std::thread::sleep(Duration::from_secs(60)); // the server has been told too, and needs its time
        }
        1
    }
    if std::env::var_os(KEPT).is_some() {
        return;
    }
    let bad = |e: io::Error| -> ! {
        eprintln!("kalkidb: can't start the process of the server: {e}");
        std::process::exit(1)
    };
    // SAFETY: plain calls. The job is never closed, so it ends with this process, and whatever is in it does then.
    let job = unsafe {
        let job = CreateJobObjectW(null(), null());
        let mut l: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        l.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if job.is_null() || SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const l).cast(), size_of_val(&l) as u32) == 0 {
            bad(io::Error::last_os_error());
        }
        SetConsoleCtrlHandler(Some(met), 1);
        job
    };
    loop {
        let mut c = std::process::Command::new(program()).args(std::env::args_os().skip(1)).env(KEPT, "1").spawn().unwrap_or_else(|e| bad(e));
        // SAFETY: both handles are open.
        if unsafe { AssignProcessToJobObject(job, c.as_raw_handle()) } == 0 {
            let e = io::Error::last_os_error();
            _ = c.kill();
            bad(e);
        }
        match c.wait() {
            Ok(s) if s.code() == Some(OVER) => {}
            Ok(s) => std::process::exit(s.code().unwrap_or(1)),
            Err(e) => bad(e),
        }
    }
}
pub struct Host {
    pub kind: &'static str,
    pub name: String,
    pub version: String,
    pub about: String,
    pub kernel: String,
    pub libc: String,
    pub cpu: String,
    pub mhz: String,
    pub features: String,
    pub sockets: i64,
    pub cores: i64,
    pub nodes: usize,
    pub rseq: bool,
}
pub fn host() -> Host {
    // SAFETY: plain queries. The one for the version is the only one that doesn't take us for an old program.
    let (v, node) = unsafe {
        let mut v: OSVERSIONINFOW = std::mem::zeroed();
        v.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
        windows_sys::Wdk::System::SystemServices::RtlGetVersion(&mut v);
        let mut node = 0;
        GetNumaHighestNodeNumber(&mut node);
        (v, node)
    };
    let version = format!("{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber);
    Host {
        kind: "Windows",
        name: "Microsoft Windows".into(),
        about: format!("Microsoft Windows {version}"),
        kernel: version.clone(),
        version,
        libc: String::new(),
        cpu: std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default(),
        mhz: String::new(),
        features: String::new(),
        sockets: 1,
        cores: cores(),
        nodes: node as usize + 1,
        rseq: false,
    }
}

// ---- stopping ----

static STOPS: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
/// Calls f when someone wants the server to stop: with Ctrl+C or Ctrl+Break, by closing its window, or because the machine shuts down.
pub fn on_stop(f: fn()) {
    use windows_sys::Win32::System::Console::*;
    unsafe extern "system" fn met(what: u32) -> i32 {
        STOPS.get().inspect(|f| f());
        if what != CTRL_C_EVENT && what != CTRL_BREAK_EVENT {
            // the process ends as soon as this returns, or after some seconds: until then the server can do its last flush
            std::thread::sleep(Duration::from_secs(60));
        }
        1
    }
    _ = STOPS.set(f);
    // SAFETY: the handler runs in a thread of its own, so it may do anything.
    unsafe { SetConsoleCtrlHandler(Some(met), 1) };
}

static PAGES: std::sync::OnceLock<fn(usize)> = std::sync::OnceLock::new();
/// Calls f with the address when a part of a mapped file can't be read. Nobody can go on without it: the process ends after that.
pub fn on_bad_page(f: fn(usize)) {
    use windows_sys::Win32::System::Diagnostics::Debug::*;
    unsafe extern "system" fn met(p: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system hands over a valid record.
        let r = unsafe { &*(*p).ExceptionRecord };
        if r.ExceptionCode == EXCEPTION_IN_PAGE_ERROR && r.NumberParameters > 1 {
            PAGES.get().inspect(|f| f(r.ExceptionInformation[1]));
        }
        EXCEPTION_CONTINUE_SEARCH
    }
    _ = PAGES.set(f);
    // SAFETY: the thread was at a read of the map, so it holds nothing that the handler needs.
    unsafe { AddVectoredExceptionHandler(1, Some(met)) };
}

// ---- crashing ----

/// A file as the system knows it, for when nothing else can be relied on.
pub fn raw(f: &File) -> isize {
    f.as_raw_handle() as isize
}
pub fn write_raw(to: isize, b: &[u8]) {
    let mut n = 0;
    // SAFETY: a plain system call.
    unsafe { fs::WriteFile(to as HANDLE, b.as_ptr(), b.len() as u32, &mut n, null_mut()) };
}
/// Milliseconds since 1970
pub fn wall_ms() -> i64 {
    std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as i64)
}
/// How far the program is from where it was built to be, so that what is left of an address is the place that its symbols have.
pub fn program_base() -> usize {
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> usize;
    }
    // SAFETY: asks for the program itself.
    unsafe { GetModuleHandleW(null()) }.wrapping_sub(0x1_4000_0000)
}
static CRASHES: std::sync::OnceLock<fn(u32, usize, usize)> = std::sync::OnceLock::new();
/// Calls f with the code, the address and the place in the program when an exception is about to end the process.
pub fn on_crash(f: fn(u32, usize, usize)) {
    use windows_sys::Win32::System::Diagnostics::Debug::*;
    unsafe extern "system" fn met(p: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system hands over a valid record.
        let r = unsafe { &*(*p).ExceptionRecord };
        let addr = if r.NumberParameters > 1 { r.ExceptionInformation[1] } else { 0 };
        CRASHES.get().inspect(|f| f(r.ExceptionCode as u32, addr, r.ExceptionAddress as usize));
        EXCEPTION_CONTINUE_SEARCH
    }
    _ = CRASHES.set(f);
    // SAFETY: the process is lost when this runs, and it takes no lock.
    unsafe { SetUnhandledExceptionFilter(Some(met)) };
}
/// The places in the program that led here. Says how many there are.
pub fn places(to: &mut [usize]) -> usize {
    unsafe extern "system" {
        fn RtlCaptureStackBackTrace(skip: u32, n: u32, to: *mut usize, hash: *mut u32) -> u16;
    }
    // SAFETY: there is room for n.
    unsafe { RtlCaptureStackBackTrace(0, to.len() as u32, to.as_mut_ptr(), null_mut()) as usize }
}

// ---- searching memory ----

#[inline]
pub fn find_byte(p: &[u8], b: u8) -> Option<usize> {
    unsafe extern "C" {
        fn memchr(p: *const c_void, c: i32, n: usize) -> *const c_void;
    }
    // SAFETY: the pointer and length describe p.
    let r = unsafe { memchr(p.as_ptr().cast(), b as i32, p.len()) };
    (!r.is_null()).then(|| r as usize - p.as_ptr() as usize)
}
#[inline]
pub fn find_bytes(p: &[u8], s: &[u8]) -> Option<usize> {
    let Some((&first, rest)) = s.split_first() else { return Some(0) };
    let mut at = 0;
    while at + s.len() <= p.len() {
        at += find_byte(&p[at..p.len() - rest.len()], first)?;
        if p[at + 1..].starts_with(rest) {
            return Some(at);
        }
        at += 1;
    }
    None
}

// ---- sockets ----

pub fn sock(s: &impl AsRawSocket) -> Sock {
    s.as_raw_socket() as usize
}
/// There is no such limit here.
pub fn scarce(_: &impl AsRawSocket, _: u64) -> bool {
    false
}
#[inline]
pub fn read_spare(sock: &TcpStream, v: &mut Vec<u8>, want: usize) -> io::Result<usize> {
    v.reserve(want);
    // SAFETY: the spare capacity holds want bytes and only the bytes read are marked initialised.
    unsafe {
        let n = ws::recv(self::sock(sock), v.as_mut_ptr().add(v.len()), want.min(1 << 30) as i32, 0);
        if n < 0 {
            return Err(io::Error::from_raw_os_error(ws::WSAGetLastError()));
        }
        v.set_len(v.len() + n as usize);
        Ok(n as usize)
    }
}
fn look(sock: &TcpStream, events: i16) -> i16 {
    let mut p = ws::WSAPOLLFD { fd: self::sock(sock), events, revents: 0 };
    // SAFETY: one entry, which lives through the call.
    unsafe { ws::WSAPoll(&mut p, 1, 0) };
    p.revents
}
pub fn takes_more(sock: &TcpStream) -> bool {
    look(sock, ws::POLLWRNORM) != 0
}
/// Has the other side closed? Looks without taking any input, and without waiting. Only the end of the stream counts.
pub fn ended(sock: &TcpStream) -> bool {
    look(sock, ws::POLLRDNORM) & (ws::POLLHUP | ws::POLLERR) != 0
}
pub fn wait_for(socks: impl Iterator<Item = Option<Sock>>, most: i32) -> Vec<bool> {
    let all: Vec<Option<Sock>> = socks.collect();
    let mut fds: Vec<_> = all.iter().flatten().map(|s| ws::WSAPOLLFD { fd: *s, events: ws::POLLRDNORM, revents: 0 }).collect();
    if fds.is_empty() {
        std::thread::sleep(Duration::from_millis(most.max(0) as u64)); // the call would refuse
        return vec![false; all.len()];
    }
    // SAFETY: `fds` lives through the call, which is told its length.
    unsafe { ws::WSAPoll(fds.as_mut_ptr(), fds.len() as u32, most) };
    let mut got = fds.iter().map(|f| f.revents != 0);
    all.iter().map(|s| s.is_some() && got.next().unwrap()).collect()
}
/// Two ends of a line that goes by [wait_for]: one thread writes a byte to wake another. Only sockets can be waited for together.
pub type Ear = TcpStream;
pub type Horn = TcpStream;
pub fn horn() -> io::Result<(Ear, Horn)> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let horn = TcpStream::connect(l.local_addr()?)?;
    loop {
        let (ear, who) = l.accept()?;
        // another program may have been faster
        if who == horn.local_addr()? {
            horn.set_nodelay(true)?;
            return Ok((ear, horn));
        }
    }
}
pub fn unread(sock: Sock) -> bool {
    let mut n = 0u32;
    // SAFETY: n outlives the call. The callers see to it that the handle is still that of the connection.
    unsafe { ws::ioctlsocket(sock, ws::FIONREAD, &mut n) == 0 && n > 0 }
}
pub fn shut(sock: Sock) {
    // SAFETY: a plain call. The callers see to it that the handle is still that of the connection.
    unsafe { ws::shutdown(sock, ws::SD_BOTH) };
}
pub fn keep_alive(sock: &TcpStream) {
    let set = |level: i32, name: i32, v: i32| {
        // SAFETY: v outlives the call. Failing is harmless: these only help to notice clients that vanished.
        unsafe { ws::setsockopt(self::sock(sock), level, name, (&raw const v).cast(), 4) };
    };
    set(ws::SOL_SOCKET, ws::SO_KEEPALIVE, 1);
    set(ws::IPPROTO_TCP, ws::TCP_KEEPIDLE, 120);
    set(ws::IPPROTO_TCP, ws::TCP_KEEPINTVL, 15);
    set(ws::IPPROTO_TCP, ws::TCP_KEEPCNT, 5);
}
/// Has the system end a connection when the other side has confirmed nothing for so long, though there was something to confirm.
pub fn give_up_after(sock: &TcpStream, silent: Duration) {
    /// How many seconds what was sent may go unconfirmed.
    const TCP_MAXRT: i32 = 5;
    let set = |level: i32, name: i32, v: i32| {
        // SAFETY: v outlives the call. Failing is harmless: then it takes longer until the same is noticed.
        unsafe { ws::setsockopt(self::sock(sock), level, name, (&raw const v).cast(), 4) };
    };
    let ask = (silent.as_secs() as i32 / 3).max(1);
    set(ws::SOL_SOCKET, ws::SO_KEEPALIVE, 1);
    set(ws::IPPROTO_TCP, ws::TCP_KEEPIDLE, ask);
    set(ws::IPPROTO_TCP, ws::TCP_KEEPINTVL, (ask / 2).max(1));
    set(ws::IPPROTO_TCP, ws::TCP_KEEPCNT, 4);
    set(ws::IPPROTO_TCP, TCP_MAXRT, silent.as_secs() as i32);
}
/// The length of a queue is fixed once the socket listens.
pub fn lengthen_queue(_: &TcpListener) {}

// ---- many sockets at once ----

pub const IN: i32 = wepoll::EPOLLIN as i32;
pub const OUT: i32 = wepoll::EPOLLOUT as i32;
pub const ENDS: i32 = wepoll::EPOLLRDHUP as i32;
pub const BROKEN: i32 = (wepoll::EPOLLHUP | wepoll::EPOLLERR) as i32;

#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Event(wepoll::epoll_event);
impl Event {
    pub const NONE: Event = Event(wepoll::epoll_event { events: 0, data: wepoll::epoll_data { u64_: 0 } });
    #[inline]
    pub fn token(&self) -> u64 {
        // SAFETY: nothing else is ever put there.
        unsafe { self.0.data.u64_ }
    }
    #[inline]
    pub fn bits(&self) -> i32 {
        self.0.events as i32
    }
}
/// Readiness as Linux tells it, made of a completion port by the library wepoll.
pub struct Events {
    port: HANDLE,
    token: u64,
    rung: AtomicBool,
}
// SAFETY: the library allows calls from any thread.
unsafe impl Send for Events {}
unsafe impl Sync for Events {}
impl Drop for Events {
    fn drop(&mut self) {
        // SAFETY: ours, and nobody waits there any more.
        unsafe { wepoll::epoll_close(self.port) };
    }
}
impl Events {
    pub fn new(bell: u64) -> io::Result<Events> {
        // the library asks the system for sockets, which has to be told first that this program uses any. The standard library does that
        // with the first socket, but there may be none yet
        // SAFETY: plain calls.
        let port = unsafe {
            let mut d = std::mem::zeroed();
            ws::WSAStartup(0x202, &mut d);
            wepoll::epoll_create1(0)
        };
        if port.is_null() { Err(io::Error::last_os_error()) } else { Ok(Events { port, token: bell, rung: AtomicBool::new(false) }) }
    }
    fn ctl(&self, op: u32, s: Sock, events: i32, token: u64) -> io::Result<()> {
        let mut e = wepoll::epoll_event { events: events as u32, data: wepoll::epoll_data { u64_: token } };
        // SAFETY: e outlives the call.
        if unsafe { wepoll::epoll_ctl(self.port, op as i32, s as _, &mut e) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }
    pub fn add(&self, s: Sock, events: i32, token: u64) -> io::Result<()> {
        self.ctl(wepoll::EPOLL_CTL_ADD, s, events, token)
    }
    pub fn change(&self, s: Sock, events: i32, token: u64) -> io::Result<()> {
        self.ctl(wepoll::EPOLL_CTL_MOD, s, events, token)
    }
    pub fn remove(&self, s: Sock) {
        _ = self.ctl(wepoll::EPOLL_CTL_DEL, s, 0, 0);
    }
    pub fn listen(&self, l: &TcpListener, token: u64) -> io::Result<()> {
        self.add(sock(l), IN, token)
    }
    pub fn once(&self, s: Sock, token: u64) {
        let what = IN | ENDS | wepoll::EPOLLONESHOT as i32;
        if self.change(s, what, token).is_err() {
            _ = self.add(s, what, token);
        }
    }
    pub fn wait<'a>(&self, evs: &'a mut [Event], most: i32) -> io::Result<&'a [Event]> {
        let last = evs.len() - 1; // room for the bell
        let most = if self.rung.load(SeqCst) { 0 } else { most };
        // SAFETY: the library fills at most so many entries. An Event is one of its records.
        let n = unsafe { wepoll::epoll_wait(self.port, evs.as_mut_ptr().cast(), last as i32, most) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut n = n as usize;
        if self.rung.load(SeqCst) {
            evs[n] = Event(wepoll::epoll_event { events: IN as u32, data: wepoll::epoll_data { u64_: self.token } });
            n += 1;
        }
        Ok(&evs[..n])
    }
    /// The system has no shorter wait than a millisecond.
    pub fn glance<'a>(&self, evs: &'a mut [Event], _: Duration) -> io::Result<&'a [Event]> {
        self.wait(evs, 1)
    }
    pub fn ring(&self) {
        if !self.rung.swap(true, SeqCst) {
            // SAFETY: an empty message, which the library takes for a reason to return.
            unsafe { windows_sys::Win32::System::IO::PostQueuedCompletionStatus(self.port, 0, 0, null()) };
        }
    }
    pub fn hear(&self) {
        self.rung.store(false, SeqCst);
    }
    /// A port can't be asked without taking away what is there.
    pub fn first_ready<'a>(_: impl Iterator<Item = &'a Events>) -> Option<usize> {
        None
    }
}

// ---- threads ----

#[inline]
pub fn sleep_on(word: &AtomicU32, seen: u32, most: Option<Duration>) {
    let ms = most.map_or(INFINITE, |d| d.as_micros().div_ceil(1000).min(INFINITE as u128 - 1) as u32);
    // SAFETY: word and seen outlive the call.
    unsafe { WaitOnAddress(word.as_ptr().cast(), (&raw const seen).cast(), 4, ms) };
}
#[inline]
pub fn wake_on(word: &AtomicU32, n: i32) {
    // SAFETY: plain calls on a word of our own.
    unsafe {
        match n {
            1 => WakeByAddressSingle(word.as_ptr().cast()),
            _ => WakeByAddressAll(word.as_ptr().cast()),
        }
    }
}
pub fn patient(nice: i32) {
    let p = match nice {
        0 => THREAD_PRIORITY_NORMAL,
        1..=10 => THREAD_PRIORITY_BELOW_NORMAL,
        _ => THREAD_PRIORITY_LOWEST,
    };
    // SAFETY: a plain call about this thread.
    unsafe { SetThreadPriority(GetCurrentThread(), p) };
}
/// Has waits end within a millisecond or two, instead of 16. It holds for the whole process.
pub fn punctual() {
    // SAFETY: a plain call.
    unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
}

// ---- time and chance ----

#[inline]
/// How long this thread has had a processor. Windows counts it in steps of 16 milliseconds.
pub fn worked() -> Duration {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut made, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: fills in four numbers.
    unsafe { GetThreadTimes(GetCurrentThread(), &mut made, &mut ended, &mut kernel, &mut user) };
    let parts = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    Duration::from_nanos((parts(kernel) + parts(user)) * 100)
}
pub fn coarse_clock() -> i64 {
    // SAFETY: a plain query.
    unsafe { GetTickCount64() as i64 * 1000 }
}
pub fn coarse_step() -> i64 {
    15_625
}
pub fn random(b: &mut [u8]) -> bool {
    use windows_sys::Win32::Security::Cryptography::*;
    // SAFETY: fills b.
    unsafe { BCryptGenRandom(null_mut(), b.as_mut_ptr(), b.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) == 0 }
}
/// Would end every connection. Windows has no list of them to go by, so here clients wait until their own time is up, or this process ends.
pub fn cut_all(_doors: bool) {}
/// Ends the process without another look at anything.
pub fn end_now() -> ! {
    std::process::abort()
}

/// Where the stack of this thread ends, and its size.
pub fn stack() -> (usize, usize) {
    let (mut low, mut high) = (0, 0);
    // SAFETY: asks about the thread that runs this.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    (low, high - low)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_bytes() {
        assert_eq!(find_bytes(b"aab", b"ab"), Some(1));
        assert_eq!(find_bytes(b"aaa", b"ab"), None);
        assert_eq!(find_bytes(b"a", b"ab"), None);
        assert_eq!(find_bytes(b"xyz", b"z"), Some(2));
        assert_eq!(find_bytes(b"xyz", b""), Some(0));
    }
    /// A file whose end is not that of a page, as Linux leaves them, in places that had parts of other sizes before.
    #[test]
    fn maps_odd_files() {
        const N: usize = 1 << 20;
        let dir = std::env::temp_dir().join(format!("kalkidb-odd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = reserve(4 * N).unwrap();
        for (i, len) in [70_000, 4096, 100, N, 200_001, 65_536].into_iter().enumerate() {
            let f = private(&dir.join(format!("{i}"))).unwrap();
            f.write_all_at(&vec![i as u8 + 1; len], 0).unwrap();
            // SAFETY: this reservation is only used here.
            unsafe {
                let at = base.add(i % 3 * N);
                map_file(at, N, &f, 0).unwrap();
                assert!(std::slice::from_raw_parts(at, len).iter().all(|&b| b == i as u8 + 1));
                assert!(len % PAGE == 0 || *at.add(len) == 0);
            }
        }
        // SAFETY: as above.
        unsafe {
            clear(base, 4 * N).unwrap();
            assert_eq!(SPACE.lock().unwrap().free.get(&(base as usize)), Some(&(4 * N)));
            unmap(base, 4 * N);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// Maps come and go in parts of all sizes, and what is written there is in the file.
    #[test]
    fn maps() {
        const N: usize = 1 << 20;
        let dir = std::env::temp_dir().join(format!("kalkidb-maps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("one");
        let base = reserve(4 * N).unwrap();
        // SAFETY: this reservation is only used here.
        unsafe {
            let at = base.add(N);
            for round in 0..3u8 {
                let f = private(&path).unwrap();
                for i in 0..4 {
                    let (from, n) = (i * N / 4, N / 4);
                    f.set_len((from + n) as u64).unwrap();
                    map_to_write(at.add(from), n, &f, from as u64).unwrap();
                    *at.add(from + n - 1) = round + i as u8;
                }
                flush_map(at, N).unwrap();
                f.sync_all().unwrap();
                assert!(f.set_len(10).is_err());
                map_file(at, N, &f, 0).unwrap();
                assert!((0..4).all(|i| *at.add((i + 1) * N / 4 - 1) == round + i as u8));
                clear(at, N).unwrap();
                f.set_len(10).unwrap();
                lay_memory(at, N).unwrap();
                *at = 1;
                clear(at, N).unwrap();
            }
            unmap(base, 4 * N);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
