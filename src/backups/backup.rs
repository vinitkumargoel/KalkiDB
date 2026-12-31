//! createBackup: a copy of the whole database in a new directory, while reads and writes go on (snapshot.rs). On a server with
//! --backupTo it can also have a full backup made there.
use crate::backups::snapshot::{self, CANNOT};
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::types::bson::*;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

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
    let snapshot::Size { bytes, copied } = snapshot::take_all(&cx.srv.db, &to)?;
    // (a server that is started with it is told so)
    crate::backups::restore::mark(&to)?;
    crate::base::report::say('I', "COMMAND", &format!("backup: {bytes} bytes in {}, {copied} of them copied", to.display()));
    o.str("backupDir", &to.to_string_lossy());
    o.i64("bytes", bytes as i64);
    o.i64("copiedBytes", copied as i64);
    Ok(())
}
/// The directory to make, once it is clear that nothing is in its place.
fn target(data: &Path, to: &Path) -> Res<PathBuf> {
    // a name alone, which begins with "backup", is a directory inside the data directory: the dashboard need not know where that is
    let inside = to.components().eq(to.file_name().map(std::path::Component::Normal)) && to.as_os_str().as_encoded_bytes().starts_with(b"backup");
    let full = if inside { data.canonicalize()?.join(to) } else { to.to_path_buf() };
    let to = full.as_path();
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
