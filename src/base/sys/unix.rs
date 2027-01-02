//! What Linux and macOS have in common.
use std::ffi::CString;
use std::fs::{DirBuilder, File};
use std::io;
use std::net::TcpStream;
use std::os::fd::AsRawFd;
pub use std::os::fd::RawFd as Sock;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
pub use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

pub(super) fn check(r: i32) -> io::Result<()> {
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

// ---- errors ----

/// The error that a full disk gives.
pub fn disk_full() -> io::Error {
    io::Error::from_raw_os_error(libc::ENOSPC)
}
pub fn is_disk_full(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENOSPC)
}
/// The disk is full, or what this user may have of it.
pub fn no_space(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT))
}
/// The number of the error for a machine that is there, but has no server at that port.
pub const REFUSED: i32 = libc::ECONNREFUSED;
pub fn too_large() -> io::Error {
    io::Error::from_raw_os_error(libc::EFBIG)
}
/// Neither this process nor the system can open more files.
pub fn no_more_files(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
}
pub fn no_more_threads(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EAGAIN)
}
pub fn other_disk(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EXDEV)
}

// ---- files ----

/// Whether the log writes into the maps of its files instead of handing its writes to them. See log.rs.
pub const DIRECT: bool = false;
/// Files grow by multiples of this.
pub const GRAIN: u64 = 4096;
/// The length to give a file that has so many bytes.
pub fn fit(len: u64) -> u64 {
    len
}
/// Never called, as [DIRECT] is false.
pub unsafe fn map_to_write(_: *mut u8, _: usize, _: &File, _: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
pub fn flush_map(_: *const u8, _: usize) -> io::Result<()> {
    Ok(())
}
/// Takes a file away. Its name is free at once.
pub fn remove(p: &Path) -> io::Result<()> {
    std::fs::remove_file(p)
}
/// What a crash in [remove] has left. Nothing here.
pub fn remove_rest(_: &Path) {}
/// Gives a file, which has been flushed, the name of another one in its place. [sync_dir] has that reach the disk.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}
/// Has it reach the disk that a file has its name, where the flush of the directory may not do that.
pub fn settled(_: &Path) -> io::Result<()> {
    Ok(())
}
/// Do two directories lie on one disk?
pub fn same_disk(a: &Path, b: &Path) -> bool {
    matches!((a.metadata(), b.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev())
}
/// Which file this is, and when it was last written to.
pub fn identity(f: &File) -> io::Result<[u64; 4]> {
    let m = f.metadata()?;
    Ok([m.dev(), m.ino(), m.mtime() as u64, m.mtime_nsec() as u64])
}
/// May only the owner read this?
pub fn is_private(m: &std::fs::Metadata) -> bool {
    m.mode() & 0o077 == 0
}
/// May its owner not write to it?
pub fn is_read_only(m: &std::fs::Metadata) -> bool {
    m.mode() & 0o200 == 0
}
/// Runs a program in the place of this one. Returns only if that fails.
pub fn again(program: std::path::PathBuf, name: std::ffi::OsString, args: std::env::ArgsOs) -> io::Error {
    use std::os::unix::ffi::OsStringExt;
    let text = |s: std::ffi::OsString| std::ffi::CString::new(s.into_vec()).map_err(io::Error::from);
    let (program, args) = match (text(program.into()), std::iter::once(name).chain(args).map(text).collect::<io::Result<Vec<_>>>()) {
        (Ok(p), Ok(a)) => (p, a),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let all: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
    // (the exec() of the standard library has closed connections end the process again first, and others may still write to one)
    // SAFETY: both are strings that end with a 0, and so does the list end.
    unsafe { libc::execv(program.as_ptr(), all.as_ptr()) };
    io::Error::last_os_error()
}

/// Creates or empties a file only this user can read.
pub fn private(p: &Path) -> io::Result<File> {
    File::options().read(true).write(true).create(true).truncate(true).mode(0o600).open(p)
}
/// The same for one that is only written.
pub fn private_to_write(p: &Path) -> io::Result<File> {
    File::options().write(true).create(true).truncate(true).mode(0o600).open(p)
}
/// Makes a file only this user can read, unless there is one of that name. What is written goes to its end.
pub fn private_to_add(p: &Path) -> io::Result<File> {
    File::options().append(true).create_new(true).mode(0o600).open(p)
}
/// The same for one that may be there.
pub fn private_to_append(p: &Path) -> io::Result<File> {
    File::options().append(true).create(true).mode(0o600).open(p)
}
/// Opens a file, which is made if it isn't there, and sees to it that only this user can read it. What it holds stays.
pub fn private_kept(p: &Path) -> io::Result<File> {
    let f = File::options().write(true).create(true).truncate(false).mode(0o600).open(p)?;
    // one of an older version may be open to everyone. (it can be somebody else's, where the whole directory is)
    if f.metadata()?.mode() & 0o077 != 0 {
        _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(f)
}
/// Makes a directory only this user can look into, and those above it.
pub(super) fn make_dirs(p: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(p)
}
/// Makes a directory only this user can look into. It must not be there yet.
pub fn new_private_dir(p: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(p)
}
/// A file for where there has to be one and none is meant.
pub fn no_file() -> io::Result<File> {
    File::open("/dev/null")
}
/// Has what happened to the names in a directory reach the disk.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    dir_to_sync(dir)?.sync_all()
}
/// The same in two steps, for who has to know beforehand that it can be opened.
pub fn dir_to_sync(dir: &Path) -> io::Result<File> {
    File::open(dir)
}
pub(super) fn c_path(p: &Path) -> io::Result<CString> {
    Ok(CString::new(p.as_os_str().as_bytes())?)
}
/// Of the disk that a directory is on: bytes in all, those that are free, and those that this user may have.
pub fn disk(dir: &Path) -> Option<(u64, u64, u64)> {
    let p = c_path(dir).ok()?;
    // SAFETY: a plain C struct filled in by the call.
    let s = unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(p.as_ptr(), &mut s) != 0 {
            return None;
        }
        s
    };
    let b = s.f_frsize as u64;
    Some((s.f_blocks as u64 * b, s.f_bfree as u64 * b, s.f_bavail as u64 * b))
}

// ---- memory and maps ----

pub(super) fn mapped(p: *mut libc::c_void) -> io::Result<*mut u8> {
    if p == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(p.cast()) }
}
/// Address space that nothing can be read from yet. It takes no memory.
pub fn reserve(n: usize) -> io::Result<*mut u8> {
    // SAFETY: a new mapping, where the system finds room.
    mapped(unsafe { libc::mmap(std::ptr::null_mut(), n, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0) })
}
/// Puts plain reserved address space back in the place of what is there.
/// # Safety
/// The range is a part of a reservation, and nobody reads it any more.
pub unsafe fn clear(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    mapped(unsafe { libc::mmap(at.cast(), n, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED, -1, 0) }).map(|_| ())
}
/// Lays a part of a file over a part of a reservation, in one step, for reading. It may go beyond the end of the file.
/// # Safety
/// Whoever reads there meanwhile must find the same bytes in the file.
pub unsafe fn map_file(at: *mut u8, n: usize, file: &File, from: u64) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    mapped(unsafe { libc::mmap(at.cast(), n, libc::PROT_READ, libc::MAP_SHARED | libc::MAP_FIXED | libc::MAP_NORESERVE, file.as_raw_fd(), from as i64) }).map(|_| ())
}
/// The same for a file whose parts are only shown later, with [show]. Until then nothing can be read there.
/// # Safety
/// As in [map_file]: whoever reads there meanwhile has to be ready for the signal.
pub unsafe fn map_hidden(at: *mut u8, n: usize, file: &File, from: u64) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    mapped(unsafe { libc::mmap(at.cast(), n, libc::PROT_NONE, libc::MAP_SHARED | libc::MAP_FIXED | libc::MAP_NORESERVE, file.as_raw_fd(), from as i64) }).map(|_| ())
}
/// Lets a part of a map be read, or not.
/// # Safety
/// It is one of [map_hidden].
pub unsafe fn show(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    check(unsafe { libc::mprotect(at.cast(), n, libc::PROT_READ) })
}
/// # Safety
/// As in [show].
pub unsafe fn hide(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    check(unsafe { libc::mprotect(at.cast(), n, libc::PROT_NONE) })
}
/// Lets a part of what reserve_stack() gave be used.
/// # Safety
/// It is a part of that.
#[cfg(feature = "embed")]
pub unsafe fn use_stack(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    check(unsafe { libc::mprotect(at.cast(), n, libc::PROT_READ | libc::PROT_WRITE) })
}
/// Where the stack of this thread ends, and its size.
pub fn stack() -> (usize, usize) {
    let (mut at, mut size) = (std::ptr::null_mut(), 0);
    // SAFETY: asks about the thread that runs this, and frees what was made for the answer.
    #[cfg(target_os = "linux")]
    unsafe {
        let mut a = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut a) == 0 {
            libc::pthread_attr_getstack(&a, &mut at, &mut size);
            libc::pthread_attr_destroy(&mut a);
        }
    }
    // SAFETY: asks about the thread that runs this.
    #[cfg(target_os = "macos")]
    unsafe {
        size = libc::pthread_get_stacksize_np(libc::pthread_self());
        at = libc::pthread_get_stackaddr_np(libc::pthread_self()).wrapping_byte_sub(size);
    }
    (at as usize, size)
}
/// Gives address space back.
/// # Safety
/// It came from [reserve], and nobody uses it any more.
pub unsafe fn unmap(at: *mut u8, n: usize) {
    // SAFETY: the caller sees to it.
    unsafe { libc::munmap(at.cast(), n) };
}
/// How a part of a map will be read.
#[derive(Clone, Copy)]
pub enum Read {
    Usual,
    /// One page here and one there: nothing is to be read ahead.
    Random,
    InOrder,
    /// It will be needed soon. The system begins to read, and nobody waits for it.
    Soon,
}
/// Tells the system so.
pub fn advise(at: *mut u8, n: usize, how: Read) {
    let how = match how {
        Read::Usual => libc::MADV_NORMAL,
        Read::Random => libc::MADV_RANDOM,
        Read::InOrder => libc::MADV_SEQUENTIAL,
        Read::Soon => libc::MADV_WILLNEED,
    };
    // SAFETY: advice only.
    unsafe { libc::madvise(at.cast(), n, how) };
}
/// Which of these pages are in memory: `v` gets a byte for each, of which the lowest bit says so. False: there is no telling.
pub fn resident(at: usize, v: &mut [u8]) -> bool {
    // SAFETY: v has a byte for each page.
    unsafe { libc::mincore(at as *mut _, v.len() * super::PAGE, v.as_mut_ptr().cast()) == 0 }
}
/// The memory of this machine, or what this process may have of it if that is less.
pub fn memory() -> u64 {
    // SAFETY: plain queries.
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        let most = if libc::getrlimit(libc::RLIMIT_DATA, &mut r) == 0 { r.rlim_cur as u64 } else { u64::MAX };
        most.min(libc::sysconf(libc::_SC_PHYS_PAGES) as u64 * page_size())
    }
}
/// Its pages of memory in all.
pub fn pages() -> i64 {
    // SAFETY: a plain query.
    unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) as i64 }
}
pub fn page_size() -> u64 {
    // SAFETY: a plain query.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 }
}

// ---- the process ----

/// A file as the system knows it, for the handlers of signals.
pub fn raw(f: &File) -> isize {
    f.as_raw_fd() as isize
}
pub fn write_raw(to: isize, b: &[u8]) {
    // SAFETY: a plain system call, which a handler may make.
    unsafe { libc::write(to as i32, b.as_ptr().cast(), b.len()) };
}
/// Milliseconds since 1970. A handler may ask for it.
pub fn wall_ms() -> i64 {
    // SAFETY: fills in t.
    unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut t);
        t.tv_sec as i64 * 1000 + t.tv_nsec as i64 / 1_000_000
    }
}

/// What this process has used of the machine so far. Times in microseconds.
pub struct Usage {
    pub user: i64,
    pub system: i64,
    /// The most memory it had, in kilobytes.
    pub most: i64,
    /// Blocks read from disks and written to them.
    pub read: i64,
    pub written: i64,
    /// Pages it found in memory, and those it had to wait for.
    pub found: i64,
    pub waited: i64,
    /// How often a thread gave up its processor, and how often it was taken away.
    pub gave: i64,
    pub lost: i64,
}
pub fn usage() -> Usage {
    // SAFETY: a plain query into a zeroed record.
    let r = unsafe {
        let mut r: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut r);
        r
    };
    let us = |t: libc::timeval| t.tv_sec as i64 * 1_000_000 + t.tv_usec as i64;
    Usage { user: us(r.ru_utime), system: us(r.ru_stime), most: r.ru_maxrss / super::MAXRSS, read: r.ru_inblock, written: r.ru_oublock, found: r.ru_minflt, waited: r.ru_majflt, gave: r.ru_nvcsw, lost: r.ru_nivcsw }
}
/// How many files this process may have open.
pub fn most_files() -> u64 {
    // SAFETY: a plain query into a zeroed record.
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut r);
        r.rlim_cur
    }
}
/// After a crash the system writes no copy of the memory to the disk: that has data and keys. Whoever looks for a fault can allow it again with
/// `prlimit`, as only what is in force now is set, not the most that may be.
pub fn no_dumps() {
    // SAFETY: plain settings, with a record of ours.
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_CORE, &mut r) == 0 {
            r.rlim_cur = 0;
            libc::setrlimit(libc::RLIMIT_CORE, &r);
        }
    }
}
pub fn cores() -> i64 {
    // SAFETY: a plain query.
    unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) as i64 }
}
/// How often this thread had to make room for another. Always 0 where the system doesn't tell for a single thread.
pub fn pushed() -> i64 {
    #[cfg(not(target_os = "linux"))]
    return 0;
    // SAFETY: a plain call that fills in what it is given.
    #[cfg(target_os = "linux")]
    unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_THREAD, &mut u);
        u.ru_nivcsw as i64
    }
}
/// Threads that `f` starts leave the signals to others, as an application this runs in expects. Not those that a thread brings
/// upon itself: the one for a file that can't be read ends the process where it is blocked, whatever handles it.
pub fn quiet<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: plain calls with sets of our own; the caller's set is put back.
    unsafe {
        let (mut most, mut was): (libc::sigset_t, libc::sigset_t) = (std::mem::zeroed(), std::mem::zeroed());
        libc::sigfillset(&mut most);
        for s in [libc::SIGBUS, libc::SIGSEGV, libc::SIGILL, libc::SIGFPE] {
            libc::sigdelset(&mut most, s);
        }
        libc::pthread_sigmask(libc::SIG_SETMASK, &most, &mut was);
        let r = f();
        libc::pthread_sigmask(libc::SIG_SETMASK, &was, std::ptr::null_mut());
        r
    }
}

// ---- searching memory ----

/// Where the byte is in p.
#[inline]
pub fn find_byte(p: &[u8], b: u8) -> Option<usize> {
    // SAFETY: the pointer and length describe p.
    let r = unsafe { libc::memchr(p.as_ptr().cast(), b as i32, p.len()) };
    (!r.is_null()).then(|| r as usize - p.as_ptr() as usize)
}
/// Where s begins in p.
#[inline]
pub fn find_bytes(p: &[u8], s: &[u8]) -> Option<usize> {
    // SAFETY: the pointers and lengths describe p and s.
    let r = unsafe { libc::memmem(p.as_ptr().cast(), p.len(), s.as_ptr().cast(), s.len()) };
    (!r.is_null()).then(|| r as usize - p.as_ptr() as usize)
}

// ---- sockets ----

pub fn sock(s: &impl AsRawFd) -> Sock {
    s.as_raw_fd()
}
/// Are so many tenths of the handles in use that this process may have? `new` is one that was just opened: the system gives the lowest that is
/// free. The last ones are for the data files, and those before them for clients of the database port.
pub fn scarce(new: &impl AsRawFd, tenths: u64) -> bool {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    new.as_raw_fd() as u64 >= *MOST.get_or_init(most_files) / 10 * tenths
}
/// One read(2) of up to want bytes appended to a vector's spare capacity.
#[inline]
pub fn read_spare(sock: &TcpStream, v: &mut Vec<u8>, want: usize) -> io::Result<usize> {
    v.reserve(want);
    // SAFETY: the spare capacity holds want bytes and only the bytes read are marked initialised.
    unsafe {
        let n = libc::read(sock.as_raw_fd(), v.as_mut_ptr().add(v.len()).cast(), want);
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        v.set_len(v.len() + n as usize);
        Ok(n as usize)
    }
}
/// Will the socket say at once that it takes more?
pub fn takes_more(sock: &TcpStream) -> bool {
    let mut p = libc::pollfd { fd: sock.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
    // SAFETY: a plain call on a descriptor that is open, and p outlives it.
    unsafe { libc::poll(&mut p, 1, 0) > 0 }
}
/// Waits up to `most` milliseconds until one of these has something to read, or its other side is gone, and says which.
/// `None` is passed over.
pub fn wait_for(socks: impl Iterator<Item = Option<Sock>>, most: i32) -> Vec<bool> {
    let mut fds: Vec<libc::pollfd> = socks.map(|s| libc::pollfd { fd: s.unwrap_or(-1), events: libc::POLLIN, revents: 0 }).collect();
    // SAFETY: `fds` lives through the call, which is told its length. A negative descriptor is passed over.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, most) };
    fds.iter().map(|f| f.revents != 0).collect()
}
/// Two ends of a line that goes by [wait_for]: one thread writes a byte to wake another.
pub type Ear = io::PipeReader;
pub type Horn = io::PipeWriter;
pub fn horn() -> io::Result<(Ear, Horn)> {
    io::pipe()
}
/// Has something come that nobody has read yet?
pub fn unread(sock: Sock) -> bool {
    let mut b = 0u8;
    // SAFETY: b has room for the one byte. The callers see to it that the descriptor is still that of the connection.
    unsafe { libc::recv(sock, (&raw mut b).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) == 1 }
}
/// Ends a connection that another thread may be using.
pub fn shut(sock: Sock) {
    // SAFETY: a plain call. The callers see to it that the descriptor is still that of the connection.
    unsafe { libc::shutdown(sock, libc::SHUT_RDWR) };
}
/// Has the system find out by itself, after about three minutes, that the other side has vanished.
pub fn keep_alive(sock: &TcpStream) {
    let set = |level: i32, name: i32, v: i32| {
        // SAFETY: v outlives the call. Failing is harmless: these only help to notice clients that vanished.
        unsafe { libc::setsockopt(sock.as_raw_fd(), level, name, (&raw const v).cast(), 4) };
    };
    set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
    set(libc::IPPROTO_TCP, super::KEEPIDLE, 120);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 15);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 5);
}
/// Has the system end a connection when the other side has confirmed nothing for so long, though there was something to confirm: what was
/// sent, or the question whether it is still there. A way that is cut without a word shows so, while one who only takes long to answer may.
pub fn give_up_after(sock: &TcpStream, silent: Duration) {
    let set = |level: i32, name: i32, v: i32| {
        // SAFETY: v outlives the call. Failing is harmless: then it takes longer until the same is noticed.
        unsafe { libc::setsockopt(sock.as_raw_fd(), level, name, (&raw const v).cast(), 4) };
    };
    let ask = (silent.as_secs() as i32 / 3).max(1);
    set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
    set(libc::IPPROTO_TCP, super::KEEPIDLE, ask);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, (ask / 2).max(1));
    set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 4);
    let (name, unit) = super::UNCONFIRMED;
    set(libc::IPPROTO_TCP, name, silent.as_secs() as i32 * unit);
}
/// A longer queue for a socket that listens than the standard library asks for.
pub fn lengthen_queue(l: &std::net::TcpListener) {
    // SAFETY: listening again only changes the length of the queue.
    unsafe { libc::listen(l.as_raw_fd(), 4096) };
}
/// How long this thread has had a processor.
pub fn worked() -> Duration {
    // SAFETY: a plain call that fills in our own variable.
    let t = unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t);
        t
    };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
