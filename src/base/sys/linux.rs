//! Linux.
use super::unix::{Sock, c_path, check, page_size};
use std::ffi::{CStr, c_void};
use std::fs::File;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

/// What the system maps and reads at a time.
pub const PAGE: usize = 4096;
/// Can data files be compressed?
pub const COMPRESSES: bool = true;
/// Is a block of a file written where it was before? (Not on btrfs, see on_btrfs().)
pub const IN_PLACE: bool = true;
/// Usage counts the most memory in units of so many parts of a kilobyte.
pub(super) const MAXRSS: i64 = 1;
pub(super) const KEEPIDLE: i32 = libc::TCP_KEEPIDLE;
/// The setting for how long what was sent may go unconfirmed, and how many of its units make a second.
pub(super) const UNCONFIRMED: (i32, i32) = (libc::TCP_USER_TIMEOUT, 1000);

// ---- many sockets at once ----

/// What to wait for, and what has happened. IN and OUT come again for as long as they are true.
pub const IN: i32 = libc::EPOLLIN;
pub const OUT: i32 = libc::EPOLLOUT;
/// The other side sends no more. Said only where it was asked for.
pub const ENDS: i32 = libc::EPOLLRDHUP;
/// The connection is broken. Said without being asked for.
pub const BROKEN: i32 = libc::EPOLLHUP | libc::EPOLLERR;

#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Event(libc::epoll_event);
impl Event {
    pub const NONE: Event = Event(libc::epoll_event { events: 0, u64: 0 });
    /// The number that the socket was given.
    #[inline]
    pub fn token(&self) -> u64 {
        self.0.u64
    }
    #[inline]
    pub fn bits(&self) -> i32 {
        self.0.events as i32
    }
}
/// Waits for many sockets at once, and for a bell that other threads ring.
pub struct Events {
    ep: OwnedFd,
    bell: OwnedFd,
}
static ONE: u64 = 1;
impl Events {
    /// `bell`: the number that an event has when it was rung.
    pub fn new(bell: u64) -> io::Result<Events> {
        // SAFETY: plain system calls; the new descriptors are owned here.
        let (bell_fd, ep) = unsafe {
            let bell = libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK);
            check(bell)?;
            let bell = OwnedFd::from_raw_fd(bell);
            let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
            check(ep)?;
            (bell, OwnedFd::from_raw_fd(ep))
        };
        let e = Events { ep, bell: bell_fd };
        e.ctl(libc::EPOLL_CTL_ADD, e.bell.as_raw_fd(), IN, bell)?;
        Ok(e)
    }
    fn ctl(&self, op: i32, fd: Sock, events: i32, token: u64) -> io::Result<()> {
        let mut e = libc::epoll_event { events: events as u32, u64: token };
        // SAFETY: e outlives the call.
        check(unsafe { libc::epoll_ctl(self.ep.as_raw_fd(), op, fd, &mut e) })
    }
    pub fn add(&self, s: Sock, events: i32, token: u64) -> io::Result<()> {
        self.ctl(libc::EPOLL_CTL_ADD, s, events, token)
    }
    pub fn change(&self, s: Sock, events: i32, token: u64) -> io::Result<()> {
        self.ctl(libc::EPOLL_CTL_MOD, s, events, token)
    }
    pub fn remove(&self, s: Sock) {
        _ = self.ctl(libc::EPOLL_CTL_DEL, s, 0, 0);
    }
    /// A socket at which several of these wait for new connections. Not all of them need to wake for each.
    pub fn listen(&self, l: &TcpListener, token: u64) -> io::Result<()> {
        self.ctl(libc::EPOLL_CTL_ADD, l.as_raw_fd(), IN | libc::EPOLLEXCLUSIVE, token)
    }
    /// Tells of the next thing that comes in here, or its end, and then no more until it is asked again.
    pub fn once(&self, s: Sock, token: u64) {
        // a connection used before is known already
        let what = IN | ENDS | libc::EPOLLONESHOT;
        if self.ctl(libc::EPOLL_CTL_MOD, s, what, token).is_err() {
            _ = self.ctl(libc::EPOLL_CTL_ADD, s, what, token);
        }
    }
    /// `most`: milliseconds, or -1 for as long as it takes.
    #[inline]
    pub fn wait<'a>(&self, evs: &'a mut [Event], most: i32) -> io::Result<&'a [Event]> {
        // SAFETY: the kernel fills at most evs.len() entries. An Event is one of its records.
        let n = unsafe { libc::epoll_wait(self.ep.as_raw_fd(), evs.as_mut_ptr().cast(), evs.len() as i32, most) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(&evs[..n as usize]) }
    }
    /// The same for a time shorter than a millisecond, if the kernel can do that.
    pub fn glance<'a>(&self, evs: &'a mut [Event], most: Duration) -> io::Result<&'a [Event]> {
        let t = libc::timespec { tv_sec: 0, tv_nsec: most.subsec_nanos() as _ };
        // SAFETY: the kernel fills at most evs.len() entries, and t outlives the call. No signal mask is given.
        let n = unsafe { libc::syscall(libc::SYS_epoll_pwait2, self.ep.as_raw_fd(), evs.as_mut_ptr(), evs.len(), &raw const t, std::ptr::null::<u8>(), 8usize) };
        if n < 0 { self.wait(evs, 1) } else { Ok(&evs[..n as usize]) }
    }
    /// Wakes who waits here, now or the next time.
    #[inline]
    pub fn ring(&self) {
        // SAFETY: writes 8 bytes to our own eventfd.
        unsafe { libc::write(self.bell.as_raw_fd(), (&raw const ONE).cast(), 8) };
    }
    /// The bell has been heard, and is silent until it is rung again.
    #[inline]
    pub fn hear(&self) {
        let mut n = 0u64;
        // SAFETY: reads 8 bytes from our own eventfd.
        unsafe { libc::read(self.bell.as_raw_fd(), (&raw mut n).cast(), 8) };
    }
    /// The first of these for which something has happened. Takes nothing away from who waits there.
    pub fn first_ready<'a>(all: impl Iterator<Item = &'a Events>) -> Option<usize> {
        let mut fds: Vec<_> = all.map(|e| libc::pollfd { fd: e.ep.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: a plain system call that does not wait, on descriptors that live as long as the loops.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 0) };
        fds.iter().position(|f| f.revents != 0)
    }
}
/// Has the other side closed? Looks without taking any input, and without waiting. Only the end of the stream counts.
pub fn ended(sock: &TcpStream) -> bool {
    let mut p = libc::pollfd { fd: sock.as_raw_fd(), events: libc::POLLRDHUP, revents: 0 };
    // SAFETY: one entry, which lives through the call
    unsafe { libc::poll(&mut p, 1, 0) > 0 }
}

// ---- threads ----

/// Sleeps until `word` is no longer `seen`, or a wake-up, or the time is over. It may also end for no reason.
#[inline]
pub fn sleep_on(word: &AtomicU32, seen: u32, most: Option<Duration>) {
    let t = most.map(|d| libc::timespec { tv_sec: d.as_secs() as _, tv_nsec: d.subsec_nanos() as _ });
    // SAFETY: word and t outlive the call.
    unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG, seen, t.as_ref().map_or(std::ptr::null(), |t| t as *const _)) };
}
/// Wakes `n` of those that sleep on the word.
#[inline]
pub fn wake_on(word: &AtomicU32, n: i32) {
    // SAFETY: a plain call on a word of our own.
    unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG, n) };
}
/// Lets the threads of others go before the calling one, and those it starts: 0 is as usual, 19 the most patient.
pub fn patient(nice: i32) {
    // SAFETY: a plain call. 0 is this thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
}
/// Short waits of the calling thread end on time, instead of 50 microseconds late.
pub fn punctual() {
    // SAFETY: a plain call.
    unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1) };
}

// ---- files ----

/// How many names a file has. Nothing else is asked for: once somebody has seen a file's times, Linux since 6.13 gives the next write
/// a new one to the nanosecond, and then each flush has to put the inode on disk besides the data, which takes twice as long.
pub fn names(f: &File) -> io::Result<u64> {
    // SAFETY: a plain C struct filled in by the call, which gets an empty name for the file itself.
    unsafe {
        let mut s: libc::statx = std::mem::zeroed();
        // (not by its name, which the C library has since glibc 2.28 only)
        if libc::syscall(libc::SYS_statx, f.as_raw_fd(), c"".as_ptr(), libc::AT_EMPTY_PATH, libc::STATX_NLINK, &raw mut s) == 0 && s.stx_mask & libc::STATX_NLINK != 0 {
            return Ok(s.stx_nlink as u64);
        }
    }
    // a kernel or a sandbox that doesn't know the call
    f.metadata().map(|m| m.nlink())
}
/// Makes a file longer, from..to, and has the disk keep the room for it. Where it can't keep any the file only gets longer.
pub fn reserve_room(f: &File, from: u64, to: u64) -> io::Result<()> {
    // SAFETY: plain system call on our file.
    match check(unsafe { libc::fallocate(f.as_raw_fd(), 0, from as i64, (to - from) as i64) }) {
        Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP) => f.set_len(to),
        r => r,
    }
}
/// Gives the room of a part of a file back. It reads as zeros then.
pub fn punch(f: &File, from: u64, n: u64) {
    // SAFETY: a plain call on our own file.
    unsafe { libc::fallocate(f.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, from as i64, n as i64) };
}
/// A file that is only in memory.
pub fn memory_file(name: &CStr) -> io::Result<File> {
    // SAFETY: a plain system call; the new descriptor is owned here.
    unsafe {
        let fd = libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC);
        check(fd)?;
        Ok(File::from_raw_fd(fd))
    }
}
/// The ends of a new pipe: for reading and for writing.
pub fn pipe() -> io::Result<[OwnedFd; 2]> {
    let mut p = [0; 2];
    // SAFETY: a plain system call; the new descriptors are owned here.
    unsafe {
        check(libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC))?;
        Ok(p.map(|f| OwnedFd::from_raw_fd(f)))
    }
}
/// A file without a name, which is gone when it is closed. Not every file system has them.
pub fn nameless(dir: &Path) -> io::Result<File> {
    File::options().read(true).write(true).mode(0o600).custom_flags(libc::O_TMPFILE).open(dir)
}
/// Lets go of what of a part of a file the system keeps in memory. A length of 0 is all from there on.
pub fn drop_cache(f: &File, from: u64, n: u64) {
    // SAFETY: advice only.
    unsafe { libc::posix_fadvise(f.as_raw_fd(), from as i64, n as i64, libc::POSIX_FADV_DONTNEED) };
}
/// How long the disk takes for 4 KB of a file, past the system's cache. `at` is a multiple of 4096.
pub fn time_to_read(path: &Path, at: u64) -> io::Result<std::time::Duration> {
    #[repr(align(4096))]
    struct Aligned([u8; 4096]);
    let f = File::options().read(true).custom_flags(libc::O_DIRECT).open(path)?;
    let (mut b, start) = (Box::new(Aligned([0; 4096])), std::time::Instant::now());
    std::os::unix::fs::FileExt::read_exact_at(&f, &mut b.0, at)?;
    Ok(start.elapsed())
}
/// Has the disk begin to read a part of a file, up to 1 MB, into the system's cache.
pub fn read_soon(f: &File, from: u64, n: u64) {
    // SAFETY: advice only.
    unsafe { libc::posix_fadvise(f.as_raw_fd(), from as i64, n as i64, libc::POSIX_FADV_WILLNEED) };
}
/// Has the disk begin to write a part of a file, without waiting for it. Only a flush makes sure that it is there, and tells if it failed.
pub fn begin_writing(f: &File, from: u64, n: u64) {
    // SAFETY: a plain call on our own file.
    unsafe { libc::sync_file_range(f.as_raw_fd(), from as i64, n as i64, libc::SYNC_FILE_RANGE_WRITE) };
}
/// Is this directory on btrfs?
pub fn on_btrfs(dir: &Path) -> bool {
    let Ok(p) = c_path(dir) else { return false };
    // SAFETY: a plain C struct filled in by the call.
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        libc::statfs(p.as_ptr(), &mut s) == 0 && s.f_type as u64 & 0xFFFF_FFFF == 0x9123_683E
    }
}
/// Has btrfs count what was written: until then it gives space for free that is not.
pub fn settle_space(dir: &Path) {
    const COMMIT: u32 = 0x94 << 8 | 8;
    if let Ok(d) = File::open(dir) {
        // SAFETY: takes no argument.
        unsafe { libc::ioctl(d.as_raw_fd(), COMMIT as _) };
    }
}
/// A note of 8 bytes that is kept with a file, under a name that begins with "user.".
pub fn noted(f: &File, name: &CStr) -> Option<[u8; 8]> {
    let mut b = [0u8; 8];
    // SAFETY: b has room for as much as is asked for.
    let n = unsafe { libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), b.as_mut_ptr().cast(), b.len()) };
    (n == 8).then_some(b)
}
pub fn note(f: &File, name: &CStr, b: [u8; 8]) -> io::Result<()> {
    // SAFETY: reads b.
    check(unsafe { libc::fsetxattr(f.as_raw_fd(), name.as_ptr(), b.as_ptr().cast(), b.len(), 0) })
}

/// Lets this process have as many files open as it may, and returns how many.
pub fn raise_files() -> u64 {
    // SAFETY: plain settings, with a record of ours.
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) != 0 {
            return 1024;
        }
        r.rlim_cur = r.rlim_max;
        libc::setrlimit(libc::RLIMIT_NOFILE, &r);
        r.rlim_max
    }
}

// ---- memory and maps ----

/// Lays new memory over a part of a reservation. All of it is there at once, so that using it for the first time costs nothing.
/// # Safety
/// Nobody reads there yet.
pub unsafe fn lay_memory(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    let r = unsafe { libc::mmap(at.cast(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED | libc::MAP_POPULATE, -1, 0) };
    if r == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(()) }
}
/// Lays a part of a file that is only in memory over a part of a reservation, for reading and writing, with all pages at once.
/// # Safety
/// Nobody reads there yet.
pub unsafe fn map_to_write_now(at: *mut u8, n: usize, f: &File, from: u64) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    let r = unsafe { libc::mmap(at.cast(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | libc::MAP_FIXED | libc::MAP_POPULATE, f.as_raw_fd(), from as i64) };
    if r == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(()) }
}
/// Shows a part of a file at a place where one is shown already, and it may be written to: a page that is becomes our own copy, and the file stays as it is.
/// # Safety
/// Whoever reads there meanwhile must find the same bytes in the file.
pub unsafe fn map_own(at: *mut u8, n: usize, file: &File, from: u64) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    super::unix::mapped(unsafe { libc::mmap(at.cast(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_FIXED | libc::MAP_NORESERVE, file.as_raw_fd(), from as i64) }).map(|_| ())
}
/// [map_own], with something written into it before it is laid over `at`, all in one step: `write` gets where it is until then.
/// # Safety
/// Whoever reads there meanwhile must find the same bytes in the file with what `write` puts over it.
pub unsafe fn map_own_with(at: *mut u8, n: usize, file: &File, from: u64, write: impl FnOnce(*mut u8)) -> io::Result<()> {
    // SAFETY: a new mapping where the system finds room, which then moves. The caller sees to the rest.
    unsafe {
        let new = libc::mmap(std::ptr::null_mut(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_NORESERVE, file.as_raw_fd(), from as i64);
        if new == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        write(new.cast());
        if libc::mremap(new, n, n, libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED, at.cast::<libc::c_void>()) == libc::MAP_FAILED {
            let e = io::Error::last_os_error();
            libc::munmap(new, n);
            return Err(e);
        }
    }
    Ok(())
}
/// Pages of [map_own] show the file again, without what was written to them.
/// # Safety
/// Nobody needs that any more.
pub unsafe fn disown(at: *mut u8, n: usize) {
    // SAFETY: the caller sees to it.
    unsafe { libc::madvise(at.cast(), n, libc::MADV_DONTNEED) };
}
/// Address space for a stack of which nothing can be used yet.
#[cfg(feature = "embed")]
pub fn reserve_stack(n: usize) -> io::Result<*mut u8> {
    // SAFETY: a new mapping, where the system finds room.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), n, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_STACK, -1, 0) };
    if p == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(p.cast()) }
}
/// Can the kernel wait for what is read from the disk? Linux before 5.14 can't.
pub fn can_wait() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: with no length it only says whether it knows this advice.
    *CAN.get_or_init(|| unsafe { libc::madvise(std::ptr::null_mut(), 0, libc::MADV_POPULATE_READ) } == 0)
}
/// Has a part of a map read from the disk and waits for it, if [can_wait]. Ends where nothing is mapped or the file does.
pub fn read_in(at: usize, n: usize) {
    // SAFETY: changes nothing that can be seen.
    unsafe { libc::madvise(at as *mut c_void, n, libc::MADV_POPULATE_READ) };
}
/// Others need the memory of this part of a map more.
pub fn cool(at: *mut u8, n: usize) {
    // SAFETY: advice only.
    unsafe { libc::madvise(at.cast(), n, libc::MADV_COLD) };
}
/// Takes a part of a file's map out of the memory of this process. It comes back when it is read.
/// # Safety
/// The map is of a file that nobody writes to through it.
pub unsafe fn let_go(at: *mut u8, n: usize) {
    // SAFETY: the caller sees to it.
    unsafe { libc::madvise(at.cast(), n, libc::MADV_DONTNEED) };
}
/// How the server on Alpine wants its memory handled. It has to be known before the first memory is handed out, and so before main(). Without this, a
/// server had four times as much memory after big queries.
#[cfg(all(target_env = "musl", not(feature = "embed")))]
#[used]
#[unsafe(link_section = ".init_array")]
static BEFORE_MAIN: extern "C" fn() = {
    extern "C" fn set() {
        use libmimalloc_sys::{mi_option_arena_eager_commit, mi_option_purge_delay};
        // take memory only when it is needed, and give what is no longer used back after so many milliseconds
        for (option, value) in [(mi_option_arena_eager_commit, 0), (mi_option_purge_delay, 50)] {
            // SAFETY: a plain setting.
            unsafe { libmimalloc_sys::mi_option_set(option, value) };
        }
    }
    set
};
/// How a server wants its memory handled.
pub fn set_up_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: plain settings.
    unsafe {
        // Few arenas, as idle memory in each adds up. But threads that share one wait for each other each time they ask for memory, and
        // where a report does so for each document, two at once were slower than one. So there are more than threads that work.
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get() as i32);
        libc::mallopt(libc::M_ARENA_MAX, cores.saturating_mul(2).max(8));
        // each time one grows, every thread that needs a new page waits
        libc::mallopt(libc::M_TOP_PAD, 1 << 20);
        // Where the process has a low limit on its data, memory that the allocator keeps counts, and no arena but the first ever gives that back
        // in the sense of the limit. What is large comes from the system each time, and returns as soon as it is free.
        if data_room().is_some_and(|n| n < 2 << 30) {
            libc::mallopt(libc::M_ARENA_MAX, 1);
            libc::mallopt(libc::M_MMAP_THRESHOLD, 256 << 10);
        }
    }
}
/// Gives memory that is no longer used back to the system.
pub fn trim_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: a plain call.
    unsafe {
        libc::malloc_trim(0)
    };
    #[cfg(all(target_env = "musl", not(feature = "embed")))]
    // SAFETY: a plain call.
    unsafe {
        libmimalloc_sys::mi_collect(true)
    };
}
/// Memory of its own that this process has, in bytes: without the pages of files, which the system takes back when it needs them.
pub fn own_memory() -> u64 {
    let pages = std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| {
        let mut v = s.split(' ').skip(1).map_while(|x| x.parse::<u64>().ok());
        Some(v.next()?.saturating_sub(v.next()?))
    });
    pages.unwrap_or(0) * page_size()
}
/// How much more this process may take before it reaches its limit on data (RLIMIT_DATA), by the kernel's count: that has stacks and
/// reserved memory in full, however little of them is in use. None: there is no such limit.
pub fn data_room() -> Option<u64> {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: a plain query.
    if unsafe { libc::getrlimit(libc::RLIMIT_DATA, &mut r) } != 0 || r.rlim_cur == libc::RLIM_INFINITY {
        return None;
    }
    let pages: u64 = std::fs::read_to_string("/proc/self/statm").ok()?.split(' ').nth(5)?.parse().ok()?;
    #[allow(clippy::unnecessary_cast)] // not everywhere of 64 bits
    Some((r.rlim_cur as u64).saturating_sub(pages * page_size()))
}
/// What the system can still promise to anybody, where it promises no more than it has (vm.overcommit_memory=2). Stacks count there in full, too.
pub fn commit_room() -> Option<u64> {
    if std::fs::read_to_string("/proc/sys/vm/overcommit_memory").ok()?.trim() != "2" {
        return None;
    }
    let of = |what| proc_kb("/proc/meminfo", what).max(0) as u64;
    Some(of("CommitLimit:").saturating_sub(of("Committed_AS:")) << 10)
}
/// Memory that the system can hand out now, in bytes. None: it doesn't say.
pub fn free_memory() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = s.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.split_whitespace().next()?.parse::<u64>().ok())?;
    Some(kb << 10)
}
/// Reads from a file what is in memory already. False: some of it is not.
pub fn read_now(f: &File, b: &mut [u8], at: u64) -> bool {
    let v = libc::iovec { iov_base: b.as_mut_ptr().cast(), iov_len: b.len() };
    const NOWAIT: i32 = 8;
    // SAFETY: b has room for as much as is asked for. (not every C library has a function for it; the 0 is for systems of 32 bits)
    unsafe { libc::syscall(libc::SYS_preadv2, f.as_raw_fd(), &v, 1usize, at, 0usize, NOWAIT) == b.len() as i64 }
}
/// Marks in the page tables make parts of a map unreadable without splitting it (Linux 6.15 for a file in memory). mprotect() makes a
/// mapping of its own for each part, and holds up all threads of the process each time, those that merely touch a new page too.
const GUARD: i32 = 102;
const UNGUARD: i32 = 103;
/// Does the kernel know the marks, for a map of this file?
pub fn can_mark(f: &File) -> bool {
    // SAFETY: a map of our own that nobody else knows of.
    unsafe {
        let p = libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ, libc::MAP_SHARED, f.as_raw_fd(), 0);
        if p == libc::MAP_FAILED {
            return false;
        }
        let can = libc::madvise(p, 4096, GUARD) == 0 && libc::madvise(p, 4096, UNGUARD) == 0;
        libc::munmap(p, 4096);
        can
    }
}
/// Makes a part of a map that can be read unreadable, if [can_mark], or takes the marks away.
/// # Safety
/// As in [show].
pub unsafe fn set_mark(at: *mut u8, n: usize, on: bool) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    check(unsafe { libc::madvise(at.cast(), n, if on { GUARD } else { UNGUARD }) })
}
/// So many mappings a process may have.
pub fn mappings() -> usize {
    std::fs::read_to_string("/proc/sys/vm/max_map_count").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(65530)
}

// ---- figures about the process and the machine ----

/// A number, in most cases of kilobytes, from a file with lines such as "MemTotal: 1 kB".
fn proc_kb(file: &str, key: &str) -> i64 {
    let t = std::fs::read_to_string(file).unwrap_or_default();
    t.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}
/// Kilobytes of this process: in memory, of those its own, those of files, and its address space.
pub fn resident_kb() -> i64 {
    proc_kb("/proc/self/status", "VmRSS:")
}
/// Where the program begins in memory, which differs from start to start. 0: not known.
pub fn program_base() -> usize {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let name = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    maps.lines().find(|l| l.ends_with(&name)).and_then(|l| usize::from_str_radix(l.split('-').next()?, 16).ok()).unwrap_or(0)
}
pub fn own_kb() -> i64 {
    proc_kb("/proc/self/status", "RssAnon:")
}
pub fn file_kb() -> i64 {
    proc_kb("/proc/self/status", "RssFile:")
}
pub fn address_kb() -> i64 {
    proc_kb("/proc/self/status", "VmSize:")
}
pub fn threads() -> i64 {
    proc_kb("/proc/self/status", "Threads:")
}
/// Kilobytes of the machine.
pub fn machine_kb() -> i64 {
    proc_kb("/proc/meminfo", "MemTotal:")
}
pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map_or("localhost".into(), |s| s.trim().into())
}
/// The program that this process runs, also when its file has been replaced.
pub fn program() -> std::path::PathBuf {
    std::env::current_exe().ok().filter(|p| p.exists()).unwrap_or("/proc/self/exe".into())
}
/// What hostInfo says of the machine.
pub struct Host {
    /// The kind of system, its name and version.
    pub kind: &'static str,
    pub name: String,
    pub version: String,
    /// The kernel, in full and only its version.
    pub about: String,
    pub kernel: String,
    pub libc: String,
    pub cpu: String,
    pub mhz: String,
    pub features: String,
    pub sockets: i64,
    pub cores: i64,
    /// Parts of the memory that are nearer to some processors than to others.
    pub nodes: usize,
    pub rseq: bool,
}
pub fn host() -> Host {
    let read = |f: &str| std::fs::read_to_string(f).unwrap_or_default().trim().to_string();
    let cpus = read("/proc/cpuinfo");
    let of = |k: &str| cpus.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim() == k).map_or("", |x| x.1.trim()).to_string();
    let different = |k: &str| {
        let mut v: Vec<&str> = cpus.lines().filter_map(|l| l.split_once(':')).filter(|(n, _)| n.trim() == k).map(|x| x.1).collect();
        v.sort_unstable();
        v.dedup();
        v.len().max(1) as i64
    };
    let sockets = different("physical id");
    let release = read("/etc/os-release");
    let about = |k: &str| release.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim_matches('"').to_string());
    // SAFETY: both are fixed texts, or absent. The C library keeps the number for as long as the program runs.
    #[cfg(target_env = "gnu")]
    let (libc, rseq) = unsafe {
        let rseq = libc::dlsym(libc::RTLD_DEFAULT, c"__rseq_size".as_ptr()) as *const u32;
        (CStr::from_ptr(libc::gnu_get_libc_version()).to_string_lossy().into_owned(), !rseq.is_null() && *rseq > 0)
    };
    #[cfg(not(target_env = "gnu"))]
    let (libc, rseq) = ("musl".to_string(), false);
    Host {
        kind: "Linux",
        name: about("NAME=").unwrap_or("Linux".into()),
        version: about("VERSION_ID=").unwrap_or(read("/proc/sys/kernel/osrelease")),
        about: read("/proc/version"),
        kernel: read("/proc/sys/kernel/osrelease"),
        libc,
        cpu: of("model name"),
        mhz: of("cpu MHz"),
        features: of("flags"),
        sockets,
        cores: sockets * of("cpu cores").parse().unwrap_or(super::cores() / sockets),
        nodes: std::fs::read_dir("/sys/devices/system/node").map_or(1, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().strip_prefix("node").is_some_and(|n| n.parse::<u32>().is_ok())).count().max(1)),
        rseq,
    }
}

// ---- time and chance ----

/// Microseconds of a clock that costs next to nothing to read and moves every few milliseconds only.
#[inline]
pub fn coarse_clock() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills in t.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_COARSE, &mut t) };
    t.tv_sec as i64 * 1_000_000 + t.tv_nsec as i64 / 1000
}
/// How far that clock moves at a time.
pub fn coarse_step() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills in t.
    unsafe { libc::clock_getres(libc::CLOCK_MONOTONIC_COARSE, &mut t) };
    t.tv_nsec as i64 / 1000
}
/// Fills b with bytes that nobody can guess, from the kernel. False: there are none. At most 256 at a time.
pub fn random(b: &mut [u8]) -> bool {
    // SAFETY: fills b.
    unsafe { libc::getrandom(b.as_mut_ptr().cast(), b.len(), 0) == b.len() as isize }
}
/// Where the C library keeps the number of the last error of this thread, for signal handlers that must not change it.
pub fn errno() -> *mut i32 {
    // SAFETY: a plain query.
    unsafe { libc::__errno_location() }
}

/// Takes the space of a large file that was deleted back a little at a time. Else it all goes the moment the file is closed, and flushes of
/// other files wait for that: on ext4 for 20 to 70 ms with 256 MB. Only if nobody else has it, under another name or open.
pub fn let_go_slowly(f: File) {
    const STEP: u64 = 16 << 20;
    // SAFETY: plain calls on an open file. The system refuses such a lease if the file is open anywhere else. It is given back at once: to
    // hold one means signals. As the file has no name any more, nobody can open it meanwhile.
    let ours = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) == 0 && libc::fcntl(f.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) == 0 };
    let Some(mut left) = f.metadata().ok().filter(|m| ours && m.nlink() == 0).map(|m| m.len()) else { return };
    while left > STEP {
        left = (left - 1) / STEP * STEP;
        if f.set_len(left).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
/// Ends every connection there is, whoever holds it. A thread that waits for a dead disk can't close its own, and their clients
/// would wait as long as it does instead of going to another member. Those who connect again get in, unless `doors` are to be shut too.
pub fn cut_all(doors: bool) {
    for f in std::fs::read_dir("/proc/self/fd").into_iter().flatten().flatten() {
        let Some(fd) = f.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        // SAFETY: neither call touches our memory beyond `a`. On anything but a socket they fail, and a connection that another
        // thread closes meanwhile was to end anyway.
        unsafe {
            let mut a: libc::sockaddr_storage = std::mem::zeroed();
            let mut n = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            let of = if doors { libc::getsockname } else { libc::getpeername };
            if of(fd, (&raw mut a).cast(), &mut n) == 0 && matches!(a.ss_family as i32, libc::AF_INET | libc::AF_INET6) {
                libc::shutdown(fd, libc::SHUT_RDWR);
            }
        }
    }
}
/// Ends the process without another look at anything.
pub fn end_now() -> ! {
    // SAFETY: it does not return.
    unsafe { libc::_exit(1) }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_others_have_stays_whole() {
        const LEN: u64 = 40 << 20;
        let p = |n: &str| std::env::temp_dir().join(format!("kalkidb-slowly-{n}-{}", std::process::id()));
        let new = |n: &str| {
            let f = File::options().read(true).write(true).create(true).truncate(true).open(p(n)).unwrap();
            f.set_len(LEN).unwrap();
            f
        };
        // with its name, with another one, and open elsewhere
        let (a, b, c) = (new("a"), new("b"), new("c"));
        std::fs::hard_link(p("b"), p("b2")).unwrap();
        let c2 = File::open(p("c")).unwrap();
        ["b", "c"].iter().for_each(|n| std::fs::remove_file(p(n)).unwrap());
        [a, b, c].into_iter().for_each(let_go_slowly);
        let len = |n: &str| std::fs::metadata(p(n)).unwrap().len();
        assert_eq!((len("a"), len("b2"), c2.metadata().unwrap().len()), (LEN, LEN, LEN));
        // (this one shares the file with what is let go, so it sees what becomes of it)
        let d = new("d");
        std::fs::remove_file(p("d")).unwrap();
        let d2 = d.try_clone().unwrap();
        let_go_slowly(d);
        assert!(d2.metadata().unwrap().len() <= 16 << 20);
        ["a", "b2"].iter().for_each(|n| std::fs::remove_file(p(n)).unwrap());
    }
}
