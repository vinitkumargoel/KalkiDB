//! createBackup: a copy of the whole database in a new directory, while reads and writes go on.
//!
//! The log is only ever added to, and any beginning of it is a state the database was in. So a backup needs hard links to the
//! full segments, a copy of the newest one and the catalog of that moment. It is what a power cut at that moment would have
//! left, and opens like any other data directory. Links take no space until the server cleans a segment that a backup has.
//! The saved indexes come along, so that the first start on the backup need not build them. See indexes().
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::types::bson::*;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// MongoDB's code for a backup that cannot be made.
pub(super) const CANNOT: i32 = 268;

pub fn create(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let to = match get(cx.body, b"backupDir") {
        None if let Some(s) = cx.srv.saving.get() => {
            s.make_now();
            o.str("backupTo", "a full backup has been asked for: serverStatus().kalkidb.backup tells when it is done");
            return Ok(());
        }
        None => return err(IDL_FAILED_TO_PARSE, "BSON field 'createBackup.backupDir' is missing but a required field"),
        Some(e) if e.t != STR => return err(TYPE, format!("BSON field 'createBackup.backupDir' is the wrong type '{}', expected type 'string'", type_name(e.t))),
        Some(e) => target(&cx.srv.db.dir, Path::new(e.as_str().unwrap_or("")))?,
    };
    let (bytes, copied) = cx.srv.db.backup(&to)?;
    crate::base::report::say('I', "COMMAND", &format!("backup: {bytes} bytes in {}, {copied} of them copied", to.display()));
    o.str("backupDir", &to.to_string_lossy());
    o.i64("bytes", bytes as i64);
    o.i64("copiedBytes", copied as i64);
    Ok(())
}
/// The directory to make, once it is clear that nothing is in its place.
pub(super) fn target(data: &Path, to: &Path) -> Res<PathBuf> {
    let (Some(parent), Some(name), true) = (to.parent(), to.file_name(), to.is_absolute()) else {
        return bad("backupDir must be an absolute path to a new directory");
    };
    let parent = parent.canonicalize().or_else(|e| err(CANNOT, format!("cannot make a backup in {}: {e}", parent.display())))?;
    if data.canonicalize()? == parent && !name.as_encoded_bytes().starts_with(b"backup") {
        return bad("the name of a backup directly inside the data directory must begin with \"backup\", to tell it from the server's own files");
    }
    let to = parent.join(name);
    match std::fs::read_dir(&to).map(|mut d| d.next().is_none()) {
        Ok(true) => Ok(to), // someone has made it for us
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(to),
        Ok(false) => err(CANNOT, format!("{} is not empty", to.display())),
        Err(e) => err(CANNOT, format!("cannot make a backup at {}: {e}", to.display())),
    }
}
