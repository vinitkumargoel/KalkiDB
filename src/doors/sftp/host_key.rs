//! The key by which programs know this server again. The first start makes it, in the directory of the data, so it stays the same.
//! Whoever has one already, or wants the same for all members of a replica set, puts it there in the form of OpenSSH.
use crate::base::flags::look_at;
use crate::base::sys;
use crate::types::bson::random_bytes;
use russh::keys::PrivateKey;
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use std::io::{self, ErrorKind, Write};
use std::path::Path;

const FILE: &str = "sftp_host_key";

pub fn of(dir: &Path) -> io::Result<PrivateKey> {
    let path = dir.join(FILE);
    let wrong = |why: String| io::Error::other(format!("{}: {why}", path.display()));
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return make(dir, &path),
        r => r.map_err(|e| wrong(e.to_string()))?,
    };
    look_at(&path.to_string_lossy(), "the key of the SFTP server");
    let key = PrivateKey::from_openssh(&text).map_err(|e| wrong(format!("this is no private key in the form of OpenSSH ({e}). Without the file, the server makes a new one")))?;
    if key.is_encrypted() {
        return Err(wrong("this key is locked with a password. Take that away with ssh-keygen -p".into()));
    }
    if key.algorithm() != russh::keys::Algorithm::Ed25519 {
        return Err(wrong("this has to be a key of the kind ed25519: ssh-keygen -t ed25519".into()));
    }
    Ok(key)
}
fn make(dir: &Path, path: &Path) -> io::Result<PrivateKey> {
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&random_bytes::<32>()));
    key.set_comment("kalkidb");
    let text = key.to_openssh(LineEnding::LF).map_err(io::Error::other)?;
    // (half a key would keep the server from starting again)
    let new = dir.join(format!("{FILE}.new"));
    let mut f = sys::private_to_write(&new)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&new, path)?;
    sys::dir_to_sync(dir)?.sync_all()?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn it_stays_the_same() {
        let dir = std::env::temp_dir().join(format!("kalkidb-host-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = of(&dir).unwrap();
        assert_eq!(of(&dir).unwrap().public_key(), first.public_key());
        assert!(sys::is_private(&std::fs::metadata(dir.join(FILE)).unwrap()));
        std::fs::write(dir.join(FILE), "no key").unwrap();
        assert!(of(&dir).unwrap_err().to_string().contains(FILE));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
