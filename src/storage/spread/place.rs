//! Where parts lie: a directory of this machine, or whatever else can do what these two traits ask for. Everything here may take long or never
//! return, so only drive.rs calls it, from threads of its own.
use crate::base::sys::{self, FileExt};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// How large the disk of a place is.
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub all: u64,
    pub free: u64,
    /// Two places with the same one here are on one disk.
    pub disk: String,
}
/// A directory for parts, and a file that says which drive it is.
pub trait Place: Send + Sync {
    /// Takes it for this server alone, for as long as this lives. False: another one has it.
    fn take(&self) -> io::Result<bool>;
    /// Is it still taken? It may have been lost where the place is on another machine, and with it all that was open there.
    fn mine(&self) -> io::Result<bool> {
        Ok(true)
    }
    /// A small file. None: there is none.
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>>;
    /// Replaces a small file in one step, which is on disk then.
    fn write(&self, name: &str, b: &[u8]) -> io::Result<()>;
    fn list(&self) -> io::Result<Vec<String>>;
    /// None: there is none.
    fn open(&self, name: &str) -> io::Result<Option<Arc<dyn Shard>>>;
    /// Makes an empty file, also in the place of another one.
    fn create(&self, name: &str) -> io::Result<Arc<dyn Shard>>;
    /// Gives a file another name, and takes the one away that has it. On disk after `sync`.
    fn rename(&self, from: &str, to: &str) -> io::Result<()>;
    /// It need not be there.
    fn remove(&self, name: &str) -> io::Result<()>;
    /// Has all names reach the disk.
    fn sync(&self) -> io::Result<()>;
    fn room(&self) -> io::Result<Room>;
}
/// A file with a part.
pub trait Shard: Send + Sync {
    /// As many bytes as there are, up to so many.
    fn read(&self, off: u64, n: usize) -> io::Result<Vec<u8>>;
    fn write(&self, off: u64, b: &[u8]) -> io::Result<()>;
    fn len(&self) -> io::Result<u64>;
    fn cut(&self, len: u64) -> io::Result<()>;
    fn sync(&self) -> io::Result<()>;
    /// The system need not keep what is in memory of it.
    fn forget(&self) {}
}
/// Makes a place of what the settings call it.
pub trait Places: Send + Sync {
    fn at(&self, name: &str) -> Arc<dyn Place>;
}
/// Makes places of other machines, for names that begin with one. There is one for the process, as what reaches other machines lies above this and
/// is there before any data directory is opened.
pub static AFAR: OnceLock<fn(&str) -> Option<Arc<dyn Place>>> = OnceLock::new();
/// Directories of this machine, and of others.
pub struct Local;
impl Places for Local {
    fn at(&self, name: &str) -> Arc<dyn Place> {
        if let Some(p) = AFAR.get().and_then(|f| f(name)) {
            return p;
        }
        Arc::new(Dir { dir: name.into(), taken: Mutex::new(None) })
    }
}
pub struct Dir {
    dir: PathBuf,
    /// The open file whose lock keeps others away. When another disk is mounted here, or none any more, it is not the one under this name.
    taken: Mutex<Option<File>>,
}
const LOCK: &str = "kalkidb.lock";
impl Dir {
    /// Is this still the directory that was taken? Else what is written would go to another disk, such as the one below the mount point.
    fn same(&self) -> io::Result<()> {
        let gone = || io::Error::new(ErrorKind::NotFound, "the drive that was here is not mounted any more");
        let taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        let Some(f) = &*taken else { return Ok(()) };
        let now = File::open(self.dir.join(LOCK)).map_err(|e| if e.kind() == ErrorKind::NotFound { gone() } else { e })?;
        if sys::identity(&now)?[..2] == sys::identity(f)?[..2] { Ok(()) } else { Err(gone()) }
    }
}
fn found<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        r => r.map(Some),
    }
}
impl Place for Dir {
    fn take(&self) -> io::Result<bool> {
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        if !self.dir.metadata()?.is_dir() {
            return Err(io::Error::other("this is no directory"));
        }
        // (the same process lets go of what it had, or it would find itself in the way)
        *taken = None;
        let f = File::options().read(true).write(true).create(true).truncate(false).open(self.dir.join(LOCK))?;
        let free = match f.try_lock() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => false,
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        };
        *taken = free.then_some(f);
        Ok(free)
    }
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.dir.metadata()?;
        found(std::fs::read(self.dir.join(name)))
    }
    fn write(&self, name: &str, b: &[u8]) -> io::Result<()> {
        self.same()?;
        let (to, new) = (self.dir.join(name), self.dir.join(format!("{name}.new")));
        let mut f = sys::private_to_write(&new)?;
        io::Write::write_all(&mut f, b)?;
        f.sync_all()?;
        drop(f);
        sys::replace(&new, &to)?;
        sys::settled(&to)?;
        sys::sync_dir(&self.dir)
    }
    fn list(&self) -> io::Result<Vec<String>> {
        std::fs::read_dir(&self.dir)?.map(|f| Ok(f?.file_name().to_string_lossy().into_owned())).collect()
    }
    fn open(&self, name: &str) -> io::Result<Option<Arc<dyn Shard>>> {
        let f = found(File::options().read(true).write(true).open(self.dir.join(name)))?;
        Ok(f.map(|f| Arc::new(f) as Arc<dyn Shard>))
    }
    fn create(&self, name: &str) -> io::Result<Arc<dyn Shard>> {
        self.same()?;
        Ok(Arc::new(sys::private(&self.dir.join(name))?))
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.same()?;
        sys::replace(&self.dir.join(from), &self.dir.join(to))
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        found(sys::remove(&self.dir.join(name))).map(|_| ())
    }
    fn sync(&self) -> io::Result<()> {
        sys::sync_dir(&self.dir)
    }
    fn room(&self) -> io::Result<Room> {
        let (all, _, free) = sys::disk(&self.dir).ok_or_else(io::Error::last_os_error)?;
        Ok(Room { all, free, disk: disk_of(&self.dir)? })
    }
}
#[cfg(unix)]
fn disk_of(dir: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    Ok(dir.metadata()?.dev().to_string())
}
/// (`C:`, as far as a path says it)
#[cfg(not(unix))]
fn disk_of(dir: &Path) -> io::Result<String> {
    Ok(dir.canonicalize()?.components().next().map_or(String::new(), |c| c.as_os_str().to_string_lossy().into_owned()))
}
impl Shard for File {
    fn read(&self, off: u64, n: usize) -> io::Result<Vec<u8>> {
        let (mut b, mut at) = (vec![0; n], 0);
        while at < n {
            match self.read_at(&mut b[at..], off + at as u64) {
                Ok(0) => break,
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        b.truncate(at);
        Ok(b)
    }
    fn write(&self, off: u64, b: &[u8]) -> io::Result<()> {
        self.write_all_at(b, off)
    }
    fn len(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }
    fn cut(&self, len: u64) -> io::Result<()> {
        self.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.sync_all()
    }
    fn forget(&self) {
        sys::drop_cache(self, 0, 0);
    }
}
