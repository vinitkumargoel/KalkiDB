//! A directory as the place for backups.
use super::{Item, Place};
use crate::base::sys::{self, DirBuilderExt, OpenOptionsExt};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

/// A directory, on another disk or another machine.
pub(super) struct Folder {
    pub(super) root: PathBuf,
}
impl Folder {
    /// Is the folder there? What begins an archive lies at its top, and doesn't ask.
    fn there_for(&self, name: &str) -> io::Result<()> {
        if name.contains('/') { self.there() } else { Ok(()) }
    }
    /// Where an object goes, and where it is until all of it is written. The folders for it are made.
    fn places(&self, name: &str) -> io::Result<(PathBuf, PathBuf)> {
        let to = self.root.join(name);
        self.there_for(name)?;
        let (dir, last) = (to.parent().unwrap(), to.file_name().unwrap().to_string_lossy());
        if !dir.is_dir() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            let mut d = dir;
            while d != self.root {
                d = d.parent().unwrap();
                sys::sync_dir(d)?;
            }
        }
        let part = dir.join(format!(".{last}.{}.part", crate::base::hash::hex(&crate::types::bson::random_bytes::<6>())));
        Ok((to, part))
    }
    /// A disk that goes away leaves an empty directory behind, which must not be written to: only what holds an archive is one.
    fn there(&self) -> io::Result<()> {
        match self.root.join("archive").metadata() {
            Ok(_) => Ok(()),
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            Err(_) if self.root.is_dir() => Err(io::Error::other(format!("what was in {} is gone: see whether its disk is mounted", self.root.display()))),
            Err(_) => Err(io::Error::other(format!("{} does not exist: see whether its disk is mounted", self.root.display()))),
        }
    }
    /// Deletes files that were never finished.
    fn sweep_dir(dir: &Path, older: i64) -> io::Result<()> {
        for f in std::fs::read_dir(dir)? {
            let f = f?;
            let m = match f.metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                r => r?,
            };
            if m.is_dir() {
                Folder::sweep_dir(&f.path(), older)?;
            } else if f.file_name().to_str().is_some_and(|n| n.starts_with('.') && n.ends_with(".part")) && m.modified()?.elapsed().is_ok_and(|t| t.as_millis() as i64 > older) {
                _ = std::fs::remove_file(f.path());
            }
        }
        Ok(())
    }
    fn walk(&self, dir: &Path, name: &str, out: &mut Vec<Item>) -> io::Result<()> {
        let files = match std::fs::read_dir(dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            r => r?,
        };
        for f in files {
            let f = f?;
            let Ok(n) = f.file_name().into_string() else { continue };
            let m = match f.metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => continue, // deleted just now
                r => r?,
            };
            let name = format!("{name}{n}");
            if m.is_dir() {
                self.walk(&f.path(), &format!("{name}/"), out)?;
            } else if !n.starts_with('.') {
                let at = m.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
                out.push(Item { name, bytes: m.len(), at });
            }
        }
        Ok(())
    }
}
impl Place for Folder {
    fn put(&self, name: &str, from: &mut dyn Read) -> io::Result<()> {
        let there = || self.there_for(name);
        let (to, part) = self.places(name)?;
        let r = (|| {
            let mut f = File::options().write(true).create_new(true).mode(0o600).open(&part)?;
            io::copy(from, &mut f)?;
            f.sync_all()?;
            there()?;
            sys::replace(&part, &to)?;
            sys::sync_dir(to.parent().unwrap())
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        r
    }
    fn put_new(&self, name: &str, b: &[u8]) -> io::Result<bool> {
        let (to, part) = self.places(name)?;
        let write = |at: &Path| {
            let mut f = File::options().write(true).create_new(true).mode(0o600).open(at)?;
            io::Write::write_all(&mut f, b)?;
            f.sync_all()
        };
        // (not every disk has links. Written to its own name it could stay half of itself after a crash, so it gets that name when it is whole. Of two
        // at the same moment the last one has it, as the callers expect of such places)
        let moved = || if to.exists() { Err(ErrorKind::AlreadyExists.into()) } else { sys::replace(&part, &to) };
        let r = write(&part).and_then(|_| match std::fs::hard_link(&part, &to) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => moved(),
            r => r,
        });
        _ = std::fs::remove_file(&part);
        match r {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
            r => r.and_then(|_| sys::sync_dir(to.parent().unwrap())).map(|_| true),
        }
    }
    fn get(&self, name: &str) -> io::Result<Box<dyn Read>> {
        // (whoever opens an archive asks for this one to see whether there is one)
        if name != "archive" {
            self.there()?;
        }
        Ok(Box::new(File::open(self.root.join(name))?))
    }
    fn list(&self, under: &str) -> io::Result<Vec<Item>> {
        self.there()?;
        let mut v = vec![];
        self.walk(&self.root.join(under), under, &mut v)?;
        v.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }
    fn groups(&self, under: &str) -> io::Result<Vec<String>> {
        if !under.is_empty() {
            self.there()?;
        }
        let dirs = match std::fs::read_dir(self.root.join(under)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
            r => r?,
        };
        let mut v = vec![];
        for d in dirs {
            let d = d?;
            if d.file_type()?.is_dir() {
                v.extend(d.file_name().into_string().ok());
            }
        }
        v.sort_unstable();
        Ok(v)
    }
    fn sweep(&self, older: i64) -> io::Result<()> {
        self.there()?;
        Folder::sweep_dir(&self.root, older)
    }
    fn delete(&self, name: &str) -> io::Result<()> {
        let path = self.root.join(name);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            r => r,
        }?;
        // days without changes left: only an empty directory lets this happen
        path.parent().filter(|d| **d != self.root).iter().for_each(|d| _ = std::fs::remove_dir(d));
        Ok(())
    }
}
