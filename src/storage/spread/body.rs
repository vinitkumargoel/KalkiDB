//! The bytes of a volume, wherever they are.
use super::part::Spread;
use crate::base::sys::{self, FileExt};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// Offers what a volume needs of a file, and does with one what it always did.
#[derive(Clone)]
pub(in crate::storage) enum Body {
    One(Arc<File>),
    Many(Arc<Spread>),
}
impl From<File> for Body {
    fn from(f: File) -> Body {
        Body::One(Arc::new(f))
    }
}
impl Body {
    pub(in crate::storage) fn spread(&self) -> Option<&Arc<Spread>> {
        if let Body::Many(s) = self { Some(s) } else { None }
    }
    pub(in crate::storage) fn len(&self) -> io::Result<u64> {
        match self {
            Body::One(f) => Ok(f.metadata()?.len()),
            Body::Many(s) => Ok(s.len()),
        }
    }
    pub(in crate::storage) fn read_at(&self, b: &mut [u8], off: u64) -> io::Result<usize> {
        match self {
            Body::One(f) => f.read_at(b, off),
            Body::Many(s) => s.read_at(b, off),
        }
    }
    pub(in crate::storage) fn read_exact_at(&self, mut b: &mut [u8], mut off: u64) -> io::Result<()> {
        let s = match self {
            Body::One(f) => return f.read_exact_at(b, off),
            Body::Many(s) => s,
        };
        while !b.is_empty() {
            let n = s.read_at(b, off)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            (b, off) = (&mut b[n..], off + n as u64);
        }
        Ok(())
    }
    /// Only ever at the end, if it is on several drives.
    pub(in crate::storage) fn write_all_at(&self, b: &[u8], off: u64) -> io::Result<()> {
        match self {
            Body::One(f) => f.write_all_at(b, off),
            Body::Many(s) => s.append(b, off),
        }
    }
    pub(in crate::storage) fn set_len(&self, n: u64) -> io::Result<()> {
        match self {
            Body::One(f) => f.set_len(n),
            Body::Many(s) => s.cut(n),
        }
    }
    pub(in crate::storage) fn sync_data(&self) -> io::Result<()> {
        match self {
            Body::One(f) => f.sync_data(),
            Body::Many(s) => s.sync(),
        }
    }
    pub(in crate::storage) fn sync_all(&self) -> io::Result<()> {
        match self {
            Body::One(f) => f.sync_all(),
            Body::Many(s) => s.sync(),
        }
    }
    /// It is whole and has its list, and nothing comes behind that any more.
    pub(in crate::storage) fn seal(&self) -> io::Result<()> {
        match self {
            Body::One(_) => Ok(()),
            Body::Many(s) => s.seal(),
        }
    }
    /// Where the write ends that brought this byte, if it is on several drives.
    pub(in crate::storage) fn write_end(&self, off: u64) -> Option<u64> {
        self.spread().and_then(|s| s.write_end(off))
    }
    /// May new records be added to it? (Not if a backup has the same file, or if a drive may know more than is seen here.)
    pub(in crate::storage) fn goes_on(&self) -> io::Result<bool> {
        match self {
            Body::One(f) => Ok(sys::names(f)? == 1),
            Body::Many(s) => Ok(s.goes_on()),
        }
    }
    /// May its list be written?
    pub(in crate::storage) fn may_end(&self) -> io::Result<bool> {
        match self {
            Body::One(f) => Ok(sys::names(f)? == 1),
            Body::Many(s) => Ok(!s.doubt()),
        }
    }
    /// Can its first bytes be written once more in their place?
    pub(in crate::storage) fn can_mend_front(&self) -> io::Result<bool> {
        match self {
            Body::One(f) => Ok(sys::names(f)? == 1),
            Body::Many(_) => Ok(false),
        }
    }
    pub(in crate::storage) fn drop_cache(&self, from: u64, n: u64) {
        match self {
            Body::One(f) => sys::drop_cache(f, from, n),
            Body::Many(s) => s.forget(),
        }
    }
    /// The file, if it is one that nobody else has here.
    pub(in crate::storage) fn alone(self) -> Option<File> {
        if let Body::One(f) = self { Arc::try_unwrap(f).ok() } else { None }
    }
    /// Takes it away. Whoever reads it now may go on.
    pub(in crate::storage) fn remove(&self, path: &Path) -> io::Result<()> {
        match self {
            Body::One(_) => sys::remove(path),
            Body::Many(s) => {
                s.doom();
                Ok(())
            }
        }
    }
}
