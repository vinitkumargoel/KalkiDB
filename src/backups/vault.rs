//! Where backups are kept away from the database (archive.rs), and the form they have there: objects with a name and some bytes,
//! each written once and as a whole.
//!
//! An object is a header and then chunks of up to 1 MB. Header: 8 bytes magic, u8 1 if encrypted, 32 random bytes. Chunk: u32 size of
//! what follows | 1 << 31 if it is compressed with zstd | 1 << 30 if it is the last one; the bytes; and 16 bytes that prove them.
//!
//! With a key that proof and the encryption are AES-256-GCM. Each object has a key of its own, made with HKDF out of the secret and
//! the random bytes, so the number of a chunk can be its nonce. The object's name and the first word of the chunk are proven too: an
//! object can't be cut short, or take the place of another one. Without a key the proof is a part of a SHA-256 over the same.
//! It finds damage, but nobody who means harm.
use crate::base::sys::{self, DirBuilderExt, OpenOptionsExt};
use aws_lc_rs::{aead, digest, hkdf, hmac};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

mod s3;

const MAGIC: &[u8; 8] = b"KALKIBK1";
const HEAD: usize = 8 + 1 + 32;
const CHUNK: usize = 1 << 20;
const PACKED: u32 = 1 << 31;
const LAST: u32 = 1 << 30;
const TAG: usize = 16;
/// As compress.rs has it: the fastest that still finds most.
const LEVEL: i32 = 1;

/// One object, as a list shows it.
pub struct Item {
    pub name: String,
    pub bytes: u64,
    /// When it was written, in milliseconds, by the clock of the place.
    pub at: i64,
}
/// A place that keeps objects. Their names have slashes in them, like paths.
pub trait Place: Send + Sync {
    /// Writes an object. It appears as a whole or not at all, and takes the place of one with the same name.
    fn put(&self, name: &str, from: &mut dyn Read) -> io::Result<()>;
    fn get(&self, name: &str) -> io::Result<Box<dyn Read>>;
    /// All objects whose names begin with this, which ends with a slash, in the order of their names.
    fn list(&self, under: &str) -> io::Result<Vec<Item>>;
    /// What comes between `under` and the next slash.
    fn groups(&self, under: &str) -> io::Result<Vec<String>>;
    /// It need not be there.
    fn delete(&self, name: &str) -> io::Result<()>;
}
/// The place that an option names.
pub fn open(at: &str) -> io::Result<Box<dyn Place>> {
    if let Some(b) = at.strip_prefix("s3://") {
        return Ok(Box::new(s3::Bucket::open(b).map_err(io::Error::other)?));
    }
    if at.contains("://") {
        return Err(io::Error::other(format!("{at}: only directories and s3:// can be used")));
    }
    let root = PathBuf::from(at);
    if !root.is_absolute() {
        return Err(io::Error::other(format!("{at} is not an absolute path")));
    }
    // a disk that is not mounted must not be taken for an empty one, so it is not made here
    match root.metadata() {
        Ok(m) if m.is_dir() => Ok(Box::new(Folder { root })),
        Ok(_) => Err(io::Error::other(format!("{at} is not a directory"))),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(io::Error::other(format!("{at} does not exist: make the directory, or see whether its disk is mounted"))),
        Err(e) => Err(io::Error::new(e.kind(), format!("{at}: {e}"))),
    }
}

/// A directory, on another disk or another machine.
pub struct Folder {
    root: PathBuf,
}
impl Folder {
    /// A disk that goes away leaves an empty directory behind, which must not be written to: only what holds an archive is one.
    fn there(&self) -> io::Result<()> {
        match self.root.join("archive").metadata() {
            Ok(_) => Ok(()),
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            Err(_) if self.root.is_dir() => Err(io::Error::other(format!("what was in {} is gone: see whether its disk is mounted", self.root.display()))),
            Err(_) => Err(io::Error::other(format!("{} does not exist: see whether its disk is mounted", self.root.display()))),
        }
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
        let to = self.root.join(name);
        // (what begins an archive lies at its top)
        let there = || if name.contains('/') { self.there() } else { Ok(()) };
        there()?;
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
        let r = (|| {
            let mut f = File::options().write(true).create_new(true).mode(0o600).open(&part)?;
            io::copy(from, &mut f)?;
            f.sync_all()?;
            there()?;
            sys::replace(&part, &to)?;
            sys::sync_dir(dir)
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        r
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

/// The secret that backups are encrypted with.
#[derive(Clone)]
pub struct Key {
    objects: hkdf::Prk,
    names: hmac::Key,
}
impl Key {
    /// Shorter ones can be guessed.
    const LEAST: usize = 32;
    pub fn new(secret: &[u8]) -> Key {
        let objects = hkdf::Salt::new(hkdf::HKDF_SHA256, b"kalkidb backup 1").extract(secret);
        let names = objects.expand(&[b"names"], hmac::HMAC_SHA256).expect("a length that fits").into();
        Key { objects, names }
    }
    pub fn read(file: &str) -> Result<Key, String> {
        let b = std::fs::read(file).map_err(|e| format!("--backupKey {file}: {e}"))?;
        let b = b.trim_ascii();
        if b.len() < Key::LEAST {
            return Err(format!("--backupKey {file}: the secret must have at least {} characters. Make one with: openssl rand -base64 48", Key::LEAST));
        }
        Ok(Key::new(b))
    }
    fn of(&self, salt: &[u8]) -> aead::LessSafeKey {
        let info = [&b"object"[..], salt];
        let k = self.objects.expand(&info, &aead::AES_256_GCM).expect("a length that fits");
        aead::LessSafeKey::new(k.into())
    }
}
/// The name of a file by what is in it, so that the same bytes are kept once. With a key it tells nobody else what that is.
pub fn name_of(key: Option<&Key>, from: &mut dyn Read) -> io::Result<String> {
    let mut b = vec![0; CHUNK];
    let mut sum = digest::Context::new(&digest::SHA256);
    loop {
        match from.read(&mut b)? {
            0 => break,
            n => sum.update(&b[..n]),
        }
    }
    let d = sum.finish();
    Ok(match key {
        Some(k) => crate::base::hash::hex(hmac::sign(&k.names, d.as_ref()).as_ref()),
        None => crate::base::hash::hex(d.as_ref()),
    })
}

/// What seals the chunks of one object, or opens them.
struct Proof {
    key: Option<aead::LessSafeKey>,
    name: String,
    n: u64,
}
impl Proof {
    fn new(key: Option<&Key>, name: &str, salt: &[u8]) -> Proof {
        Proof { key: key.map(|k| k.of(salt)), name: name.into(), n: 0 }
    }
    fn next(&mut self, word: u32) -> (aead::Nonce, Vec<u8>) {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.n.to_le_bytes());
        let about = [&self.n.to_le_bytes(), &word.to_le_bytes()[..], self.name.as_bytes()].concat();
        self.n += 1;
        (aead::Nonce::assume_unique_for_key(nonce), about)
    }
    fn plain(about: &[u8], b: &[u8]) -> [u8; TAG] {
        let mut c = digest::Context::new(&digest::SHA256);
        c.update(about);
        c.update(b);
        c.finish().as_ref()[..TAG].try_into().unwrap()
    }
    fn seal(&mut self, word: u32, b: &mut [u8]) -> [u8; TAG] {
        let (nonce, about) = self.next(word);
        match &self.key {
            Some(k) => k.seal_in_place_separate_tag(nonce, aead::Aad::from(about), b).expect("a chunk is small").as_ref().try_into().unwrap(),
            None => Proof::plain(&about, b),
        }
    }
    /// `b` ends with the tag. Returns whether it is what was sealed.
    fn open(&mut self, word: u32, b: &mut Vec<u8>) -> bool {
        let (nonce, about) = self.next(word);
        let n = b.len() - TAG;
        let good = match &self.key {
            Some(k) => k.open_in_place(nonce, aead::Aad::from(about), b).is_ok(),
            None => Proof::plain(&about, &b[..n]) == b[n..],
        };
        b.truncate(n);
        good
    }
}
fn read_full(from: &mut dyn Read, b: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < b.len() {
        match from.read(&mut b[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}
/// Gives the bytes of an object while it reads what goes into it.
pub struct Sealed<'a> {
    from: &'a mut dyn Read,
    proof: Proof,
    /// The next chunk's bytes, read ahead to know which one is the last.
    ahead: Vec<u8>,
    out: Vec<u8>,
    at: usize,
    done: bool,
}
impl<'a> Sealed<'a> {
    pub fn new(key: Option<&Key>, name: &str, from: &'a mut dyn Read) -> io::Result<Sealed<'a>> {
        let salt = crate::types::bson::random_bytes::<32>();
        let out = [&MAGIC[..], &[key.is_some() as u8], &salt].concat();
        let mut s = Sealed { from, proof: Proof::new(key, name, &salt), ahead: vec![], out, at: 0, done: false };
        s.ahead = s.chunk()?;
        Ok(s)
    }
    fn chunk(&mut self) -> io::Result<Vec<u8>> {
        let mut b = vec![0; CHUNK];
        let n = read_full(self.from, &mut b)?;
        b.truncate(n);
        Ok(b)
    }
}
impl Read for Sealed<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.at == self.out.len() && !self.done {
            let next = if self.ahead.len() == CHUNK { self.chunk()? } else { vec![] };
            let raw = std::mem::replace(&mut self.ahead, next);
            self.done = self.ahead.is_empty();
            let mut small = Vec::with_capacity(zstd_safe::compress_bound(raw.len()));
            zstd_safe::compress(&mut small, &raw, LEVEL).map_err(|_| io::Error::other("zstd failed"))?;
            let (mut body, mut word) = if small.len() < raw.len() - raw.len() / 32 { (small, PACKED) } else { (raw, 0) };
            word |= body.len() as u32 | if self.done { LAST } else { 0 };
            let tag = self.proof.seal(word, &mut body);
            (self.out, self.at) = ([&word.to_le_bytes(), &body[..], &tag].concat(), 0);
        }
        let n = b.len().min(self.out.len() - self.at);
        b[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
/// Gives back what went into an object. An error of the kind InvalidData says that it is not what was written.
pub struct Opened {
    from: Box<dyn Read>,
    proof: Proof,
    out: Vec<u8>,
    at: usize,
    done: bool,
}
fn damaged(name: &str, what: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, format!("{name} in the backup {what}"))
}
impl Opened {
    pub fn new(key: Option<&Key>, name: &str, mut from: Box<dyn Read>) -> io::Result<Opened> {
        let mut h = [0; HEAD];
        if read_full(&mut from, &mut h)? < HEAD || h[..8] != MAGIC[..] {
            return Err(damaged(name, "is damaged"));
        }
        if h[8] != key.is_some() as u8 {
            return Err(damaged(name, if key.is_some() { "is not encrypted, though the others are" } else { "is encrypted: --backupKey names the file with the secret" }));
        }
        Ok(Opened { from, proof: Proof::new(key, name, &h[9..]), out: vec![], at: 0, done: false })
    }
}
impl Read for Opened {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.at == self.out.len() && !self.done {
            let name = self.proof.name.clone();
            let bad = || damaged(&name, "is damaged, or the secret in --backupKey is another one");
            let mut w = [0; 4];
            if read_full(&mut self.from, &mut w)? < 4 {
                return Err(bad());
            }
            let word = u32::from_le_bytes(w);
            let n = (word & (LAST - 1)) as usize;
            if n > CHUNK {
                return Err(bad());
            }
            let mut body = vec![0; n + TAG];
            if read_full(&mut self.from, &mut body)? < n + TAG || !self.proof.open(word, &mut body) {
                return Err(bad());
            }
            self.done = word & LAST != 0;
            if word & PACKED != 0 {
                let mut out = Vec::with_capacity(CHUNK);
                zstd_safe::decompress(&mut out, &body).map_err(|_| bad())?;
                body = out;
            }
            (self.out, self.at) = (body, 0);
        }
        let n = b.len().min(self.out.len() - self.at);
        b[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// A place and the key for what is in it.
pub struct Vault {
    pub place: Box<dyn Place>,
    pub key: Option<Key>,
}
impl Vault {
    pub fn put(&self, name: &str, from: &mut dyn Read) -> io::Result<()> {
        self.place.put(name, &mut Sealed::new(self.key.as_ref(), name, from)?)
    }
    pub fn get(&self, name: &str) -> io::Result<Opened> {
        Opened::new(self.key.as_ref(), name, self.place.get(name)?)
    }
    pub fn put_doc(&self, name: &str, d: &[u8]) -> io::Result<()> {
        self.put(name, &mut &d[..])
    }
    pub fn get_doc(&self, name: &str) -> io::Result<Vec<u8>> {
        let mut v = vec![];
        self.get(name)?.read_to_end(&mut v)?;
        if crate::types::bson::validate(&v).is_err() {
            return Err(damaged(name, "is damaged"));
        }
        Ok(v)
    }
    pub fn name_of(&self, from: &mut dyn Read) -> io::Result<String> {
        name_of(self.key.as_ref(), from)
    }
    /// Writes an object into a new file, which is on disk when this returns.
    pub fn fetch(&self, name: &str, to: &Path) -> io::Result<u64> {
        let mut f = File::options().write(true).create_new(true).mode(0o600).open(to)?;
        let n = io::copy(&mut self.get(name)?, &mut f)?;
        f.flush()?;
        f.sync_all()?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seal(key: Option<&Key>, name: &str, mut b: &[u8]) -> Vec<u8> {
        let mut v = vec![];
        Sealed::new(key, name, &mut b).unwrap().read_to_end(&mut v).unwrap();
        v
    }
    fn open(key: Option<&Key>, name: &str, b: &[u8]) -> io::Result<Vec<u8>> {
        let mut v = vec![];
        Opened::new(key, name, Box::new(io::Cursor::new(b.to_vec())))?.read_to_end(&mut v)?;
        Ok(v)
    }
    fn samples() -> Vec<Vec<u8>> {
        let noise = |n: usize| (0..n).map(|i| (crate::types::bson::hash_bytes(i as u64, b"x") >> 20) as u8).collect::<Vec<u8>>();
        vec![vec![], b"short".to_vec(), vec![7; CHUNK], noise(CHUNK), noise(CHUNK + 1), [vec![0; 3 * CHUNK], noise(5000)].concat()]
    }
    #[test]
    fn objects_come_back() {
        let key = Key::new(b"a secret of more than thirty-two letters");
        for k in [None, Some(&key)] {
            for s in samples() {
                assert!(open(k, "a/b", &seal(k, "a/b", &s)).unwrap() == s);
            }
        }
    }
    #[test]
    fn any_damage_is_noticed() {
        let (key, other) = (Key::new(b"a secret of more than thirty-two letters"), Key::new(b"another secret of more than 32 letters"));
        for k in [None, Some(&key)] {
            let whole = seal(k, "a/b", &samples()[4]);
            for at in (0..HEAD).chain([HEAD, HEAD + 3, HEAD + 5000, HEAD + 4 + CHUNK, whole.len() - 1]) {
                let mut b = whole.clone();
                b[at] ^= 1;
                // the random bytes mean nothing without a key
                assert!(open(k, "a/b", &b).is_err() || k.is_none() && (9..HEAD).contains(&at), "a changed byte {at} goes unseen");
            }
            for n in [0, 5, HEAD, HEAD + 4 + CHUNK + TAG, whole.len() - 1] {
                assert!(open(k, "a/b", &whole[..n]).is_err(), "cut to {n}");
            }
            assert!(open(k, "a/c", &whole).is_err(), "another name");
        }
        let b = seal(Some(&key), "a", b"text that can be found");
        assert!(open(Some(&other), "a", &b).is_err() && open(None, "a", &b).is_err());
        assert!(open(Some(&key), "a", &seal(None, "a", b"x")).is_err(), "what is not encrypted passes for ours");
        assert!(!b.windows(4).any(|w| w == b"text"));
    }
}
