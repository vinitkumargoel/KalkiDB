//! Deleting files, giving them other names, and folders.
use super::content;
use super::look::anything;
use super::path::{self, Place};
use super::talk::Talk;
use super::wire::{Did, denied, failure, missing};
use crate::base::clock::now_ms;
use crate::base::err::{NO_MATCHING_DOCUMENT, WRITE_CONFLICT};
use crate::base::hash::hex;
use crate::base::report;
use crate::doors::files::room::What;
use crate::doors::files::{Card, Files, Keep, Renamed, Wanted};
use crate::doors::s3;
use crate::doors::s3::allow::{Act, need};
use crate::doors::s3::traffic::Sum;

/// The kind of the empty file that keeps a folder, as the dashboard and S3's console have it.
const FOLDER: &str = "application/x-directory";
/// So often is a file copied anew when somebody replaces it meanwhile.
const TRIES: usize = 5;
/// So many files of a folder are read at a time.
const PAGE: usize = 1000;
/// The folders are remembered from which this session has taken the last file, as long as their names have no more bytes than this.
const EMPTIED: usize = 512 << 10;

/// A place where files are: the bucket, and the key.
type At<'a> = (&'a str, &'a str);

/// What a place takes in memory.
fn bytes_of(p: &Place) -> usize {
    size_of::<Place>() + p.inside().map_or(0, |(b, k)| b.len() + k.len())
}
impl Talk {
    fn log(&self, bucket: &str, what: &str) {
        report::say('I', "STORAGE", &format!("sftp: bucket {bucket} {what} by {}", self.guest.id()));
    }
    /// Something was taken out of this folder, and maybe that was all: see is_folder.
    fn empties(&mut self, was: &Place) {
        let up = was.above();
        if matches!(up, Place::In(..)) && self.emptied.iter().map(bytes_of).sum::<usize>() + bytes_of(&up) < EMPTIED {
            self.emptied.insert(up);
        }
    }
    pub fn make_folder(&mut self, place: &Place) -> Did<()> {
        let now = self.guest.now()?;
        match place {
            Place::Root => failure("This is there already."),
            Place::Bucket(b) => self.traced("make bucket", None, b, "", |me| {
                now.may(Act::CreateBucket, b, "")?;
                me.guest.may_change_here()?;
                if !s3::is_name(b) {
                    return failure("Folders at the top are buckets. The name of one has 3 to 63 small letters, digits, dots and dashes, and begins with a letter or a digit.");
                }
                if !me.guest.files(vec![need(Act::CreateBucket, b, "")]).make_bucket_with(b, false)? {
                    return failure("There is a bucket of this name already.");
                }
                me.log(b, "made");
                Ok(())
            }),
            // (a folder's own file has a slash more)
            Place::In(_, k) if k.len() >= path::MOST => failure("The path of a folder can have 1023 bytes after the name of the bucket."),
            Place::In(b, k) => {
                let key = format!("{k}/");
                self.traced("put", Some(Sum::Writes), b, &key, |me| {
                    now.may(Act::PutObject, b, &key)?;
                    me.guest.may_change_here()?;
                    let mut files = me.guest.files(vec![need(Act::PutObject, b, &key)]);
                    if files.bucket(b)?.is_none() {
                        return missing();
                    }
                    if now.lists(b, &key) && (anything(&mut files, b, &key)? || files.card(b, k)?.is_some()) {
                        return failure("There is a file or a folder of this name already.");
                    }
                    let empty = hex(&crate::base::hash::Md5::new().done());
                    let card = Card { bucket: b.clone(), key: key.clone(), etag: empty, kind: FOLDER.into(), at: now_ms(), ..Card::default() };
                    if files.put_new(&card)? { Ok(()) } else { failure("There is a folder of this name already.") }
                })
            }
        }
    }
    /// Deletes a folder, if it is empty.
    pub fn remove_folder(&mut self, place: &Place) -> Did<()> {
        let now = self.guest.now()?;
        match place {
            Place::Root => denied(),
            Place::Bucket(b) => self.traced("delete bucket", None, b, "", |me| {
                now.may(Act::DeleteBucket, b, "")?;
                me.guest.may_change_here()?;
                let mut files = me.guest.files(vec![need(Act::DeleteBucket, b, "")]);
                if files.bucket(b)?.is_none() {
                    return missing();
                }
                if !files.remove_bucket(b)? {
                    return failure("There are files in this bucket, or old versions of files.");
                }
                me.log(b, "deleted");
                Ok(())
            }),
            Place::In(b, k) => {
                let key = format!("{k}/");
                self.traced("delete", Some(Sum::Deletes), b, &key, |me| {
                    now.may(Act::DeleteObject, b, &key)?;
                    now.may_list(b, &key)?;
                    me.guest.may_change_here()?;
                    let mut files = me.guest.files(vec![need(Act::DeleteObject, b, &key)]);
                    let there = files.list(b, &Wanted { prefix: &key, most: 2, ..Wanted::default() })?.files;
                    if there.iter().any(|c| c.key != key) {
                        return failure("This folder is not empty.");
                    }
                    if there.is_empty() && !me.emptied.contains(place) {
                        return if files.card(b, k)?.is_some() { failure("This is a file, not a folder.") } else { missing() };
                    }
                    if !there.is_empty() {
                        files.remove(b, &key)?;
                    }
                    me.emptied.remove(place);
                    me.empties(place);
                    Ok(())
                })
            }
        }
    }
    pub fn remove(&mut self, place: &Place) -> Did<()> {
        let Place::In(b, k) = place else { return failure("This is a folder.") };
        let now = self.guest.now()?;
        self.store_first(b, k)?;
        self.traced("delete", Some(Sum::Deletes), b, k, |me| {
            now.may(Act::DeleteObject, b, k)?;
            me.guest.may_change_here()?;
            let mut files = me.guest.files(vec![need(Act::DeleteObject, b, k)]);
            if files.remove(b, k)?.is_some() {
                me.empties(place);
                return Ok(());
            }
            match () {
                _ if !now.lists(b, super::look::folder_of(k)) => denied(),
                _ if me.is_folder(&mut files, place)? => failure("This is a folder."),
                _ => missing(),
            }
        })
    }
    /// `over`: a file of the new name goes.
    pub fn rename(&mut self, from: &Place, to: &Place, over: bool) -> Did<()> {
        let (Place::In(b, k), Place::In(tb, tk)) = (from, to) else { return failure("A bucket gets no other name, and no folder becomes one.") };
        if from == to {
            return if self.stat(from).is_ok() { Ok(()) } else { missing() };
        }
        self.store_first(b, k)?;
        let now = self.guest.now()?;
        self.guest.may_change_here()?;
        let seen = now.can(Act::GetObject, b, k);
        let mut files = self.guest.files(vec![]);
        if seen && files.card(b, k)?.is_some() {
            self.traced("rename", Some(Sum::Writes), tb, tk, |me| {
                // (a folder that would be hidden by the file)
                if now.lists(tb, super::look::folder_of(tk)) && anything(&mut files, tb, &format!("{tk}/"))? {
                    return failure("There is a folder of the new name.");
                }
                me.rename_file((b, k), (tb, tk), over)
            })?;
            self.empties(from);
            return Ok(());
        }
        let inside = format!("{k}/");
        if !now.lists(b, &inside) {
            return denied();
        }
        if !self.is_folder(&mut files, from)? {
            return missing();
        }
        self.rename_folder(from, to)
    }
    fn rename_folder(&mut self, from: &Place, to: &Place) -> Did<()> {
        let (Some((b, inside)), Some((tb, new))) = (from.inside(), to.inside()) else { return missing() };
        if b == tb && new.starts_with(&inside) {
            return failure("A folder can't be moved into itself.");
        }
        let now = self.guest.now()?;
        now.may_list(tb, &new)?;
        let mut files = self.guest.files(vec![]);
        if anything(&mut files, tb, &new)? || files.card(tb, new.trim_end_matches('/'))?.is_some() {
            return failure("There is a file or a folder of the new name already.");
        }
        // first it is seen to that all of it may be moved, as nothing brings back the half
        for moves in [false, true] {
            let mut after = String::new();
            loop {
                let page = files.list(b, &Wanted { prefix: &inside, after: &after, most: PAGE, ..Wanted::default() })?;
                for c in &page.files {
                    let key = format!("{new}{}", &c.key[inside.len()..]);
                    if moves {
                        self.stay()?;
                        self.traced("rename", Some(Sum::Writes), tb, &key, |me| me.rename_file((b, &c.key), (tb, &key), false))?;
                    } else if key.len() > path::MOST {
                        return failure("With the new name, a path in this folder would have more than 1024 bytes.");
                    } else {
                        may_move(&now, (b, &c.key), (tb, &key))?;
                    }
                }
                match page.next {
                    Some(n) => after = n,
                    None => break,
                }
            }
        }
        self.empties(from);
        Ok(())
    }
    fn rename_file(&mut self, (b, k): At, (tb, tk): At, over: bool) -> Did<()> {
        may_move(&self.guest.now()?, (b, k), (tb, tk))?;
        let mut files = self.guest.files(vec![need(Act::GetObject, b, k), need(Act::DeleteObject, b, k), need(Act::PutObject, tb, tk)]);
        if files.bucket(tb)?.is_none() {
            return missing();
        }
        let there = || failure("There is a file of the new name already.");
        // a file in a bucket that keeps versions gets no other name, and none changes its bucket: it is copied then
        if b == tb && files.keeps(b)? == Keep::Never {
            return match files.rename(b, k, tk, |_, was| (was.is_some() && !over).then_some(()))? {
                Renamed::Done(_) => Ok(()),
                Renamed::Gone => missing(),
                Renamed::Refused(()) => there(),
            };
        }
        if !over && files.card(tb, tk)?.is_some() {
            return there();
        }
        for _ in 0..TRIES {
            let Some(old) = files.card(b, k)? else { return missing() };
            if !copy(&mut files, &old, (tb, tk), over)? {
                continue;
            }
            return match files.remove_if(b, k, &old.same()) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => failure("The file was copied, but somebody else has changed it meanwhile, so it is still there under the old name too."),
                Err(e) if e.code == WRITE_CONFLICT => failure("The file was copied, but it is still there under the old name too."),
                Err(e) => Err(e.into()),
            };
        }
        failure("The file is changed by somebody else all the time.")
    }
    /// Notes the size and the time that a program wants a file to have. It may say who else can use the file, too: that is for the keys here,
    /// so nothing comes of it.
    pub fn set(&mut self, place: &Place, a: &super::wire::Attrs) -> Did<()> {
        if a.size.is_none() && a.time.is_none() {
            return self.stat(place).map(|_| ());
        }
        let Place::In(b, k) = place else { return self.stat(place).map(|_| ()) };
        if let Some(w) = self.writing(b, k) {
            a.time.iter().for_each(|t| w.set_time(*t));
            return a.size.map_or(Ok(()), |n| w.set_size(n));
        }
        if self.stat(place)?.is_folder() {
            return Ok(());
        }
        if a.size.is_some() {
            let content::Opened::Writes(mut w) = self.open(b, k, super::wire::FOR_WRITE)? else { return denied() };
            w.set_size(a.size.unwrap_or(0))?;
            a.time.iter().for_each(|t| w.set_time(*t));
            return w.close();
        }
        self.guest.now()?.may(Act::PutObject, b, k)?;
        self.guest.may_change_here()?;
        content::set_time(&mut self.guest.files(vec![need(Act::PutObject, b, k)]), b, k, a.time.unwrap_or(0))
    }
}
/// What S3 asks for when a file gets another name.
fn may_move(now: &super::guest::Now, (b, k): At, (tb, tk): At) -> Did<()> {
    now.may(Act::GetObject, b, k)?;
    now.may(Act::DeleteObject, b, k)?;
    now.may(Act::PutObject, tb, tk)
}
/// False: the file was replaced meanwhile.
fn copy(files: &mut Files, old: &Card, (bucket, key): At, over: bool) -> Did<bool> {
    let room = files.coming(bucket, What::File(key), old.size)?;
    let (pieces, md5) = match files.copy_content(old, 0, old.size, |_| {}) {
        Err(e) if e.code == NO_MATCHING_DOCUMENT => return Ok(false),
        r => r?,
    };
    drop(room);
    // (the checksum of an upload in parts is one of those parts)
    let sums = old.sums.iter().filter(|s| !s.1.contains('-')).cloned().collect();
    let new = Card { bucket: bucket.into(), key: key.into(), pieces, etag: hex(&md5), sums, part_sums: vec![], version: String::new(), order: 0, at: now_ms(), far: None, ..old.clone() };
    let done = if over { files.put(&new).map(|()| true) } else { files.put_new(&new) };
    if !matches!(done, Ok(true)) {
        files.let_go_unless_unclear(&new);
    }
    if done? { Ok(true) } else { failure("There is a file of the new name already.") }
}
