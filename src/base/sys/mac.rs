//! macOS, from 14.4 on: before that there is no public way to sleep on a word of memory, which the locks need.
//!
//! What a flush has to do here: fsync(2) only hands the data to the disk, which may keep it in a memory of its own and lose it with
//! the power. F_FULLFSYNC has the disk write that down, too. File::sync_all() and File::sync_data() of the standard library use it, and
//! nothing else flushes anywhere in this program. Where a file system doesn't know it, the flush fails, and no write is confirmed.
use super::unix::{Sock, check, page_size};
use std::ffi::{CStr, c_void};
use std::fs::File;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicU32;
use std::time::Duration;

/// What the system maps and reads at a time.
pub const PAGE: usize = if cfg!(target_arch = "aarch64") { 16384 } else { 4096 };
/// Can data files be compressed? The unpacked blocks would need another way to come and go here.
pub const COMPRESSES: bool = false;
/// Is a block of a file written where it was before? APFS writes everything to a new place.
pub const IN_PLACE: bool = false;
/// Usage counts the most memory in units of so many parts of a kilobyte.
pub(super) const MAXRSS: i64 = 1024;
pub(super) const KEEPIDLE: i32 = libc::TCP_KEEPALIVE;
/// The setting for how long what was sent may go unconfirmed (TCP_RXT_CONNDROPTIME, which libc doesn't name), and how many of its units make a
/// second.
pub(super) const UNCONFIRMED: (i32, i32) = (0x80, 1);

unsafe extern "C" {
    fn mach_vm_read_overwrite(task: libc::mach_port_t, at: u64, n: u64, to: u64, got: *mut u64) -> i32;
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
}

// ---- many sockets at once ----

/// What to wait for, and what has happened. IN and OUT come again for as long as they are true.
pub const IN: i32 = 1;
pub const OUT: i32 = 2;
/// The other side sends no more. Said only where it was asked for.
pub const ENDS: i32 = 4;
/// The connection is broken. Said without being asked for.
pub const BROKEN: i32 = 8;

/// An event as the kernel has it, until wait() puts the token and the bits into it.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Event(libc::kevent);
// SAFETY: the pointer in it is a number of ours.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}
impl Event {
    pub const NONE: Event = Event(libc::kevent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: null_mut() });
    /// The number that the socket was given.
    #[inline]
    pub fn token(&self) -> u64 {
        self.0.udata as u64
    }
    #[inline]
    pub fn bits(&self) -> i32 {
        self.0.fflags as i32
    }
}
/// Waits for many sockets at once, and for a bell that other threads ring.
///
/// The kernel's queue has one entry for reading from a socket and one for writing. While nobody wants to read, the first one stays
/// there to tell of the end: it wants more bytes than there can be, and comes once for each change, of which wait() leaves out those
/// that are not the end.
pub struct Events {
    queue: OwnedFd,
    bell: u64,
}
/// In an entry beside the number of the socket: what was asked for.
const READS: u64 = 1;
const TELLS: u64 = 2;
fn entry(s: usize, filter: i16, flags: u16, fflags: u32, data: isize, udata: u64) -> libc::kevent {
    libc::kevent { ident: s, filter, flags, fflags, data, udata: udata as *mut c_void }
}
/// What an entry says, in our bits. 0: nothing that anyone asked for.
fn meaning(e: &libc::kevent) -> i32 {
    let (asked, end, broken) = (e.udata as u64, e.flags & libc::EV_EOF != 0, e.fflags != 0);
    if e.filter == libc::EVFILT_WRITE {
        // the way to the other side is closed only when the connection is broken, or by ourselves
        return if end { OUT | BROKEN } else { OUT };
    }
    let mut bits = if asked & READS != 0 { IN } else { 0 };
    if end {
        bits |= if asked & TELLS != 0 { ENDS } else { 0 } | if broken { BROKEN } else { 0 };
    }
    bits
}
/// Gives the events tokens and bits, one for each socket, and leaves out what says nothing. Returns how many are left.
fn sort_out(evs: &mut [Event], bell: u64) -> usize {
    let (mut n, mut writes) = (0, false);
    for i in 0..evs.len() {
        let e = evs[i].0;
        let (token, bits) = if e.filter == libc::EVFILT_USER { (bell, IN) } else { (e.udata as u64 >> 2, meaning(&e)) };
        if bits == 0 {
            continue;
        }
        // Both entries of a socket may have something to say. As two events, the second could meet a socket that the first has closed.
        // (which only happens to those that have one for writing, and they are few)
        writes |= e.filter == libc::EVFILT_WRITE;
        if writes && e.filter != libc::EVFILT_USER
            && let Some(other) = evs[..n].iter_mut().find(|o| o.token() == token)
        {
            other.0.fflags |= bits as u32;
            continue;
        }
        evs[n].0 = entry(e.ident, e.filter, 0, bits as u32, 0, token);
        n += 1;
    }
    n
}
impl Events {
    /// `bell`: the number that an event has when it was rung.
    pub fn new(bell: u64) -> io::Result<Events> {
        // SAFETY: plain system calls; the new descriptor is owned here.
        let queue = unsafe {
            let q = libc::kqueue();
            check(q)?;
            let q = OwnedFd::from_raw_fd(q);
            check(libc::fcntl(q.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC))?;
            q
        };
        let e = Events { queue, bell };
        e.tell(&mut [entry(0, libc::EVFILT_USER, libc::EV_ADD, 0, 0, 0)])?;
        Ok(e)
    }
    /// Changes entries, in this order. It is no error to take one away that is not there.
    fn tell(&self, all: &mut [libc::kevent]) -> io::Result<()> {
        all.iter_mut().for_each(|e| e.flags |= libc::EV_RECEIPT);
        let (p, n) = (all.as_mut_ptr(), all.len() as i32);
        // SAFETY: the kernel reads all entries, and writes no more than as many answers over them.
        let n = unsafe { libc::kevent(self.queue.as_raw_fd(), p, n, p, n, null()) };
        check(n)?;
        // (deleted entries are looked up by their filter alone, so the answers of others tell what matters)
        let bad = all[..n as usize].iter().find(|e| e.flags & libc::EV_ERROR != 0 && !matches!(e.data as i32, 0 | libc::ENOENT | libc::EINPROGRESS));
        bad.map_or(Ok(()), |e| Err(io::Error::from_raw_os_error(e.data as i32)))
    }
    pub fn add(&self, s: Sock, events: i32, token: u64) -> io::Result<()> {
        self.change(s, events, token)
    }
    pub fn change(&self, s: Sock, events: i32, token: u64) -> io::Result<()> {
        let (s, token) = (s as usize, token << 2);
        let read = if events & IN != 0 {
            entry(s, libc::EVFILT_READ, libc::EV_ADD, 0, 0, token | READS | if events & ENDS != 0 { TELLS } else { 0 })
        } else {
            entry(s, libc::EVFILT_READ, libc::EV_ADD | libc::EV_CLEAR, libc::NOTE_LOWAT, i32::MAX as isize, token | if events & ENDS != 0 { TELLS } else { 0 })
        };
        let write = if events & OUT != 0 { libc::EV_ADD } else { libc::EV_DELETE };
        // an entry keeps the kind that it was made with, so a new one takes its place. It says at once what is true by then
        self.tell(&mut [entry(s, libc::EVFILT_READ, libc::EV_DELETE, 0, 0, 0), read, entry(s, libc::EVFILT_WRITE, write, 0, 0, token)])
    }
    pub fn remove(&self, s: Sock) {
        _ = self.tell(&mut [entry(s as usize, libc::EVFILT_READ, libc::EV_DELETE, 0, 0, 0), entry(s as usize, libc::EVFILT_WRITE, libc::EV_DELETE, 0, 0, 0)]);
    }
    /// A socket at which several of these wait for new connections. All wake for each, and all but one find nothing.
    pub fn listen(&self, l: &TcpListener, token: u64) -> io::Result<()> {
        self.tell(&mut [entry(l.as_raw_fd() as usize, libc::EVFILT_READ, libc::EV_ADD, 0, 0, token << 2 | READS)])
    }
    /// Tells of the next thing that comes in here, or its end, and then no more until it is asked again.
    pub fn once(&self, s: Sock, token: u64) {
        _ = self.tell(&mut [entry(s as usize, libc::EVFILT_READ, libc::EV_ADD | libc::EV_ONESHOT, 0, 0, token << 2 | READS | TELLS)]);
    }
    /// `most`: milliseconds, or -1 for as long as it takes. May come back earlier with nothing.
    #[inline]
    pub fn wait<'a>(&self, evs: &'a mut [Event], most: i32) -> io::Result<&'a [Event]> {
        self.wait_for(evs, (most >= 0).then(|| Duration::from_millis(most as u64)))
    }
    /// The same for a time shorter than a millisecond.
    pub fn glance<'a>(&self, evs: &'a mut [Event], most: Duration) -> io::Result<&'a [Event]> {
        self.wait_for(evs, Some(most))
    }
    fn wait_for<'a>(&self, evs: &'a mut [Event], most: Option<Duration>) -> io::Result<&'a [Event]> {
        let t = most.map(|d| libc::timespec { tv_sec: d.as_secs() as _, tv_nsec: d.subsec_nanos() as _ });
        // SAFETY: the kernel fills at most evs.len() entries, and t outlives the call. An Event is one of its records.
        let n = unsafe { libc::kevent(self.queue.as_raw_fd(), null(), 0, evs.as_mut_ptr().cast(), evs.len() as i32, t.as_ref().map_or(null(), |t| t as *const _)) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let n = sort_out(&mut evs[..n as usize], self.bell);
        Ok(&evs[..n])
    }
    /// Wakes who waits here, now or the next time.
    #[inline]
    pub fn ring(&self) {
        let e = entry(0, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER, 0, 0);
        // SAFETY: reads one entry.
        unsafe { libc::kevent(self.queue.as_raw_fd(), &e, 1, null_mut(), 0, null()) };
    }
    /// The bell has been heard, and is silent until it is rung again. Call it before looking for what it was rung for: one that rings
    /// between the two steps here is not heard, but has left its message before.
    pub fn hear(&self) {
        _ = self.tell(&mut [entry(0, libc::EVFILT_USER, libc::EV_DELETE, 0, 0, 0), entry(0, libc::EVFILT_USER, libc::EV_ADD, 0, 0, 0)]);
    }
    /// The first of these for which something has happened. Takes nothing away from who waits there.
    pub fn first_ready<'a>(all: impl Iterator<Item = &'a Events>) -> Option<usize> {
        let mut fds: Vec<_> = all.map(|e| libc::pollfd { fd: e.queue.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: a plain system call that does not wait, on descriptors that live as long as the loops.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 0) };
        fds.iter().position(|f| f.revents != 0)
    }
}
/// Has the other side closed? Looks without taking any input, and without waiting. Only the end of the stream counts.
pub fn ended(sock: &TcpStream) -> bool {
    let Ok(q) = Events::new(0) else { return false };
    let mut e = [entry(sock.as_raw_fd() as usize, libc::EVFILT_READ, libc::EV_ADD, 0, 0, 0)];
    let now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: reads one entry and fills in at most one.
    let n = unsafe { libc::kevent(q.queue.as_raw_fd(), e.as_ptr(), 1, e.as_mut_ptr(), 1, &now) };
    n == 1 && e[0].flags & libc::EV_EOF != 0
}

// ---- threads ----

/// Sleeps until `word` is no longer `seen`, or a wake-up, or the time is over. It may also end for no reason.
#[inline]
pub fn sleep_on(word: &AtomicU32, seen: u32, most: Option<Duration>) {
    let (p, value) = (word.as_ptr().cast(), seen as u64);
    // SAFETY: word outlives the calls.
    unsafe {
        match most {
            None => libc::os_sync_wait_on_address(p, value, 4, libc::OS_SYNC_WAIT_ON_ADDRESS_NONE),
            Some(Duration::ZERO) => 0, // which the call would take for a mistake
            Some(d) => libc::os_sync_wait_on_address_with_timeout(p, value, 4, libc::OS_SYNC_WAIT_ON_ADDRESS_NONE, libc::OS_CLOCK_MACH_ABSOLUTE_TIME, d.as_nanos().min(u64::MAX as u128) as u64),
        }
    };
}
/// Wakes `n` of those that sleep on the word: one or all.
#[inline]
pub fn wake_on(word: &AtomicU32, n: i32) {
    let p = word.as_ptr().cast();
    // SAFETY: plain calls on a word of our own.
    unsafe { if n == 1 { libc::os_sync_wake_by_address_any(p, 4, libc::OS_SYNC_WAKE_BY_ADDRESS_NONE) } else { libc::os_sync_wake_by_address_all(p, 4, libc::OS_SYNC_WAKE_BY_ADDRESS_NONE) } };
}
/// Lets the threads of others go before the calling one: 0 is as usual, 19 the most patient. (setpriority() would be for all threads here.)
pub fn patient(nice: i32) {
    const DEFAULT: u32 = 0x15;
    const UTILITY: u32 = 0x11;
    // SAFETY: a plain call. The second number goes down to -15.
    unsafe { if nice < 10 { pthread_set_qos_class_self_np(DEFAULT, -nice.max(0)) } else { pthread_set_qos_class_self_np(UTILITY, 0) } };
}
/// Linux ends short waits late unless it is told not to.
pub fn punctual() {}

// ---- files ----

/// How many names a file has.
pub fn names(f: &File) -> io::Result<u64> {
    f.metadata().map(|m| m.nlink())
}
/// Makes a file longer, from..to, and has the disk keep the room for it. Where it can't keep any the file only gets longer.
pub fn reserve_room(f: &File, from: u64, to: u64) -> io::Result<()> {
    let mut s = libc::fstore_t { fst_flags: libc::F_ALLOCATEALL, fst_posmode: libc::F_PEOFPOSMODE, fst_offset: 0, fst_length: (to - from) as i64, fst_bytesalloc: 0 };
    // SAFETY: a plain call on our own file with a record of ours.
    match check(unsafe { libc::fcntl(f.as_raw_fd(), libc::F_PREALLOCATE, &mut s) }) {
        Err(e) if !matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::EINVAL)) => return Err(e),
        _ => {}
    }
    // the room is behind the end of the file so far
    f.set_len(to)
}
/// For compressed data files, see COMPRESSES.
pub fn punch(_: &File, _from: u64, _n: u64) {}
pub fn memory_file(_: &CStr) -> io::Result<File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "this database has compressed data files, which can't be read on macOS yet"))
}
/// The ends of a new pipe: for reading and for writing.
pub fn pipe() -> io::Result<[OwnedFd; 2]> {
    let (from, to) = io::pipe()?;
    Ok([from.into(), to.into()])
}
/// There are no files without a name here.
pub fn nameless(_: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}
/// There is no such advice here: the system makes room by itself.
pub fn drop_cache(_: &File, _from: u64, _n: u64) {}
/// Only asked for on Linux so far.
pub fn time_to_read(_: &Path, _at: u64) -> io::Result<std::time::Duration> {
    Err(io::ErrorKind::Unsupported.into())
}
/// Has the disk begin to read a part of a file into the system's cache.
pub fn read_soon(f: &File, from: u64, n: u64) {
    let r = libc::radvisory { ra_offset: from as i64, ra_count: n.min(i32::MAX as u64) as i32 };
    // SAFETY: advice only, with a record of ours.
    unsafe { libc::fcntl(f.as_raw_fd(), libc::F_RDADVISE, &r) };
}
/// Linux can have the disk begin to write. Here only a flush does that, and it waits.
pub fn begin_writing(_: &File, _from: u64, _n: u64) {}
pub fn on_btrfs(_: &Path) -> bool {
    false
}
pub fn settle_space(_: &Path) {}
/// A note of 8 bytes that is kept with a file.
pub fn noted(f: &File, name: &CStr) -> Option<[u8; 8]> {
    let mut b = [0u8; 8];
    // SAFETY: b has room for as much as is asked for.
    let n = unsafe { libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), b.as_mut_ptr().cast(), b.len(), 0, 0) };
    (n == 8).then_some(b)
}
pub fn note(f: &File, name: &CStr, b: [u8; 8]) -> io::Result<()> {
    // SAFETY: reads b.
    check(unsafe { libc::fsetxattr(f.as_raw_fd(), name.as_ptr(), b.as_ptr().cast(), b.len(), 0, 0) })
}
/// Lets this process have as many files open as it may, and returns how many. macOS starts programs with 256, says that there
/// is no end to it, and takes no more than this.
pub fn raise_files() -> u64 {
    const OPEN_MAX: u64 = 10240;
    let most = number(c"kern.maxfilesperproc").map_or(OPEN_MAX, |n| n as u64);
    // SAFETY: plain settings, with a record of ours.
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) != 0 {
            return 256;
        }
        for n in [most, OPEN_MAX] {
            let want = libc::rlimit { rlim_cur: n.min(r.rlim_max), rlim_max: r.rlim_max };
            if want.rlim_cur > r.rlim_cur && libc::setrlimit(libc::RLIMIT_NOFILE, &want) == 0 {
                return want.rlim_cur;
            }
        }
        r.rlim_cur
    }
}

// ---- memory and maps ----

/// Lays new memory over a part of a reservation.
/// # Safety
/// Nobody reads there yet.
pub unsafe fn lay_memory(at: *mut u8, n: usize) -> io::Result<()> {
    // SAFETY: the caller sees to it.
    let r = unsafe { libc::mmap(at.cast(), n, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED, -1, 0) };
    if r == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(()) }
}
/// Memory from [memory_file] is not to be had here, so this is not either.
/// # Safety
/// It does nothing.
pub unsafe fn map_to_write_now(_: *mut u8, _: usize, _: &File, _: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
/// Address space for a stack of which nothing can be used yet.
#[cfg(feature = "embed")]
pub fn reserve_stack(n: usize) -> io::Result<*mut u8> {
    super::reserve(n)
}
pub fn can_wait() -> bool {
    true
}
/// Has a part of a map read from the disk and waits for it. Ends where nothing is mapped or the file does.
#[allow(deprecated)] // libc would have another crate for the name of this process
pub fn read_in(at: usize, n: usize) {
    const STEP: usize = 64 << 10;
    thread_local!(static ROOM: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0; STEP]));
    ROOM.with_borrow_mut(|b| {
        for i in (0..n).step_by(STEP) {
            let mut got = 0;
            // SAFETY: the kernel reads for us, so that what can't be read is an error here and no signal. b has the room.
            if unsafe { mach_vm_read_overwrite(libc::mach_task_self(), (at + i) as u64, STEP.min(n - i) as u64, b.as_mut_ptr() as u64, &mut got) } != 0 {
                return;
            }
        }
    });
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
/// Others need the memory of this part of a map more. (This advice loses nothing here, other than on Linux.)
pub fn cool(at: *mut u8, n: usize) {
    // SAFETY: advice only.
    unsafe { libc::madvise(at.cast(), n, libc::MADV_DONTNEED) };
}
/// Takes a part of a file's map out of the memory of this process. It comes back when it is read.
/// # Safety
/// The map is of a file that nobody writes to through it.
pub unsafe fn let_go(at: *mut u8, n: usize) {
    cool(at, n);
}
/// Nothing needs to be set here.
pub fn set_up_memory() {}
/// Gives memory that is no longer used back to the system.
pub fn trim_memory() {
    // SAFETY: a plain call for all zones, as much as can be had.
    unsafe { malloc_zone_pressure_relief(null_mut(), 0) };
}
/// Memory of its own that this process has, in bytes: without the pages of files, which the system takes back when it needs them.
pub fn own_memory() -> u64 {
    // SAFETY: fills in a record of this size.
    unsafe {
        let mut r: libc::rusage_info_v4 = std::mem::zeroed();
        if libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut r).cast()) != 0 {
            return 0;
        }
        r.ri_phys_footprint
    }
}
/// Room below a limit on this process's data. None: there is no such limit here.
pub fn data_room() -> Option<u64> {
    None
}
/// What the system can still promise, where it counts that. None: it doesn't.
pub fn commit_room() -> Option<u64> {
    None
}
/// Memory that the system can hand out now, in bytes: what is free, and what files have of it. None: it doesn't say.
#[allow(deprecated)] // libc would have another crate for this one call
pub fn free_memory() -> Option<u64> {
    // Each call of mach_host_self() counts one use more, so it is asked once.
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: fills in a record, whose size it is told.
    unsafe {
        let mut s: libc::vm_statistics64 = std::mem::zeroed();
        let mut n = libc::HOST_VM_INFO64_COUNT;
        let host = *HOST.get_or_init(|| libc::mach_host_self());
        let r = libc::host_statistics64(host, libc::HOST_VM_INFO64, (&raw mut s).cast(), &mut n);
        (r == 0).then(|| (s.free_count as u64 + s.external_page_count as u64 + s.purgeable_count as u64) * page_size())
    }
}
/// So many mappings a process may have. Only compressed data files need to know.
pub fn mappings() -> usize {
    65530
}

// ---- figures about the process and the machine ----

fn task() -> libc::proc_taskinfo {
    // SAFETY: fills in a record, whose size it is told. Zero is a value of all its numbers.
    unsafe {
        let mut t: libc::proc_taskinfo = std::mem::zeroed();
        libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, (&raw mut t).cast(), size_of::<libc::proc_taskinfo>() as i32);
        t
    }
}
/// Kilobytes of this process: in memory, of those its own, those of files, and its address space.
pub fn resident_kb() -> i64 {
    (task().pti_resident_size >> 10) as i64
}
/// How far the program is from where it was built to be, so that what is left of an address is the place that its symbols have.
pub fn program_base() -> usize {
    unsafe extern "C" {
        fn _dyld_get_image_vmaddr_slide(image: u32) -> isize;
    }
    // SAFETY: asks about the first image, which is the program.
    unsafe { _dyld_get_image_vmaddr_slide(0) as usize }
}
pub fn own_kb() -> i64 {
    (own_memory() >> 10) as i64
}
pub fn file_kb() -> i64 {
    (resident_kb() - own_kb()).max(0)
}
pub fn address_kb() -> i64 {
    (task().pti_virtual_size >> 10) as i64
}
pub fn threads() -> i64 {
    task().pti_threadnum as i64
}
/// Kilobytes of the machine.
pub fn machine_kb() -> i64 {
    number(c"hw.memsize").unwrap_or(0) >> 10
}
/// A setting or a fact that the kernel gives as bytes.
fn fact(name: &CStr) -> Option<Vec<u8>> {
    let mut n = 0;
    // SAFETY: asked without room, it says how much it takes. Then b has that much.
    unsafe {
        if libc::sysctlbyname(name.as_ptr(), null_mut(), &mut n, null_mut(), 0) != 0 {
            return None;
        }
        let mut b = vec![0u8; n];
        if libc::sysctlbyname(name.as_ptr(), b.as_mut_ptr().cast(), &mut n, null_mut(), 0) != 0 {
            return None;
        }
        b.truncate(n);
        Some(b)
    }
}
fn number(name: &CStr) -> Option<i64> {
    let b = fact(name)?;
    match b.len() {
        4 => Some(i32::from_ne_bytes(b.try_into().ok()?) as i64),
        8 => Some(i64::from_ne_bytes(b.try_into().ok()?)),
        _ => None,
    }
}
fn text(name: &CStr) -> String {
    let b = fact(name).unwrap_or_default();
    String::from_utf8_lossy(b.split(|b| *b == 0).next().unwrap_or(&[])).trim().to_string()
}
pub fn host_name() -> String {
    Some(text(c"kern.hostname")).filter(|h| !h.is_empty()).unwrap_or("localhost".into())
}
/// The program that this process runs.
pub fn program() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| std::env::args_os().next().unwrap_or_default().into())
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
    Host {
        kind: "Darwin",
        name: "Mac OS X".into(), // as MongoDB calls it
        version: text(c"kern.osproductversion"),
        about: text(c"kern.version"),
        kernel: text(c"kern.osrelease"),
        libc: String::new(),
        cpu: text(c"machdep.cpu.brand_string"),
        mhz: number(c"hw.cpufrequency").map_or(String::new(), |n| (n / 1_000_000).to_string()),
        features: text(c"machdep.cpu.features"),
        sockets: number(c"hw.packages").unwrap_or(1),
        cores: number(c"hw.physicalcpu").unwrap_or(super::cores()),
        nodes: 1,
        rseq: false,
    }
}

// ---- time and chance ----

/// Microseconds of a clock that costs next to nothing to read. (The one that is made for that here can stand still for long.)
#[inline]
pub fn coarse_clock() -> i64 {
    // SAFETY: a plain query.
    (unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) } / 1000) as i64
}
/// How far that clock moves at a time.
pub fn coarse_step() -> i64 {
    1
}
/// Fills b with bytes that nobody can guess, from the kernel. False: there are none. At most 256 at a time.
pub fn random(b: &mut [u8]) -> bool {
    // SAFETY: fills b.
    unsafe { libc::getentropy(b.as_mut_ptr().cast(), b.len()) == 0 }
}
/// Where the C library keeps the number of the last error of this thread, for signal handlers that must not change it.
pub fn errno() -> *mut i32 {
    // SAFETY: a plain query.
    unsafe { libc::__error() }
}
/// Ends every connection there is, whoever holds it. A thread that waits for a dead disk can't close its own, and their clients
/// would wait as long as it does instead of going to another member. Those who connect again get in, unless `doors` are to be shut too.
pub fn cut_all(doors: bool) {
    let nothing = super::no_file().ok();
    for f in std::fs::read_dir("/dev/fd").into_iter().flatten().flatten() {
        let Some(fd) = f.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        // SAFETY: the calls touch no memory of ours beyond `a` and `listens`. On anything but a socket they fail, and a connection that
        // another thread closes meanwhile was to end anyway. Sockets that listen are never closed.
        unsafe {
            let mut a: libc::sockaddr_storage = std::mem::zeroed();
            let mut n = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            if libc::getsockname(fd, (&raw mut a).cast(), &mut n) != 0 || !matches!(a.ss_family as i32, libc::AF_INET | libc::AF_INET6) {
                continue;
            }
            let (mut listens, mut n) = (0i32, 4);
            if libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ACCEPTCONN, (&raw mut listens).cast(), &mut n) == 0 && listens != 0 {
                // shutdown() refuses these here. So something else takes the place of the socket, which closes it and keeps the number
                if doors && let Some(f) = &nothing {
                    libc::dup2(f.as_raw_fd(), fd);
                }
            } else {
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
    use std::io::{Read, Write};

    /// The next events of one socket, put together, or 0 after a tenth of a second.
    fn next(e: &Events) -> i32 {
        let mut evs = [Event::NONE; 8];
        let end = std::time::Instant::now() + Duration::from_millis(100);
        while std::time::Instant::now() < end {
            let r = e.wait(&mut evs, 10).unwrap();
            if !r.is_empty() {
                assert!(r.len() == 1 && r[0].token() == 7, "{} events", r.len());
                return r[0].bits();
            }
        }
        0
    }
    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }
    #[test]
    fn events_are_those_of_linux() {
        let e = Events::new(7).unwrap();
        let (mut a, mut b) = pair();
        let s = b.as_raw_fd();
        e.add(s, IN, 7).unwrap();
        assert_eq!(next(&e), 0);
        a.write_all(b"x").unwrap();
        assert_eq!((next(&e), next(&e)), (IN, IN)); // for as long as it is true
        e.change(s, OUT, 7).unwrap();
        assert_eq!((next(&e), next(&e)), (OUT, OUT));
        e.change(s, ENDS, 7).unwrap();
        a.write_all(b"y").unwrap();
        assert_eq!(next(&e), 0); // nobody asked for what comes in
        assert!(!ended(&b));
        a.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(next(&e), ENDS);
        assert!(ended(&b));
        e.change(s, 0, 7).unwrap();
        assert_eq!(next(&e), 0);
        e.change(s, IN, 7).unwrap();
        assert_eq!(next(&e), IN);
        assert_eq!(b.read(&mut [0; 8]).unwrap(), 2);
        assert_eq!(next(&e), IN); // the end is something to read
        e.remove(s);
        assert_eq!(next(&e), 0);
    }
    #[test]
    fn a_bell_rings_until_it_is_heard() {
        let e = Events::new(7).unwrap();
        assert_eq!(next(&e), 0);
        e.ring();
        e.ring();
        assert_eq!((next(&e), next(&e)), (IN, IN));
        e.hear();
        assert_eq!(next(&e), 0);
        std::thread::scope(|s| {
            s.spawn(|| e.ring());
            assert_eq!(next(&e), IN);
        });
    }
    #[test]
    fn who_sleeps_on_a_word_wakes() {
        let w = AtomicU32::new(1);
        sleep_on(&w, 0, None); // it is another
        sleep_on(&w, 1, Some(Duration::ZERO));
        sleep_on(&w, 1, Some(Duration::from_millis(5)));
        std::thread::scope(|s| {
            s.spawn(|| {
                while w.load(std::sync::atomic::Ordering::SeqCst) == 1 {
                    sleep_on(&w, 1, None);
                }
            });
            std::thread::sleep(Duration::from_millis(20));
            w.store(2, std::sync::atomic::Ordering::SeqCst);
            wake_on(&w, i32::MAX);
        });
    }
    /// The log needs this: a map that is longer than its file shows what is added later, and takes the place of memory in one step.
    #[test]
    fn a_map_shows_what_is_written_to_its_file() {
        use std::os::unix::fs::FileExt;
        let n = 4 * PAGE;
        let p = std::env::temp_dir().join(format!("kalkidb-map-{}", std::process::id()));
        let f = crate::base::sys::private(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        let at = crate::base::sys::reserve(n).unwrap();
        // SAFETY: our own reservation, read only where the file is.
        unsafe {
            crate::base::sys::map_file(at, n, &f, 0).unwrap();
            reserve_room(&f, 0, PAGE as u64).unwrap();
            f.write_all_at(b"one", 0).unwrap();
            assert_eq!(std::slice::from_raw_parts(at, 3), b"one");
            lay_memory(at.add(PAGE), PAGE).unwrap();
            at.add(PAGE).copy_from(b"two".as_ptr(), 3);
            reserve_room(&f, PAGE as u64, n as u64).unwrap();
            f.write_all_at(b"two", PAGE as u64).unwrap();
            crate::base::sys::map_file(at.add(PAGE), PAGE, &f, PAGE as u64).unwrap();
            assert_eq!(std::slice::from_raw_parts(at.add(PAGE), 3), b"two");
            read_in(at as usize, n);
            assert!(crate::base::sys::resident(at as usize, &mut [0; 2]));
            crate::base::sys::unmap(at, n);
        }
        f.sync_data().unwrap();
        crate::base::sys::sync_dir(&std::env::temp_dir()).unwrap();
    }
    #[test]
    fn the_machine_tells_about_itself() {
        assert!(own_memory() > 1 << 20 && free_memory().unwrap() > 1 << 20 && machine_kb() > 1 << 20);
        assert!(threads() > 0 && resident_kb() > 0 && raise_files() >= 256);
        assert!(!host().version.is_empty() && !host_name().is_empty());
    }
}
