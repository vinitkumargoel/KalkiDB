//! Small files that are replaced as a whole: the catalog and others like it.
use crate::base::fail;
use crate::types::bson::*;
use std::io;
use std::path::Path;

/// Replaces a file in one step: after a crash it holds either what it did or all of this. After an error it is unchanged.
/// When nobody can say which of the two the disk has, the database has failed, as when the log can't be flushed: going on with
/// the old one in memory would lose what is written from then on, if the disk has the new one.
pub fn write_whole(file: &Path, parts: &[&[u8]]) -> io::Result<()> {
    let tmp = file.with_extension("new");
    let mut f = crate::base::sys::private_to_write(&tmp)?;
    for p in parts {
        io::Write::write_all(&mut f, p)?;
    }
    f.sync_all()?;
    drop(f);
    let dir = crate::base::sys::dir_to_sync(file.parent().unwrap())?;
    fail::check()?;
    std::fs::rename(&tmp, file)?;
    if let Err(e) = crate::base::sys::settled(file).and_then(|_| dir.sync_all()) {
        fail::leave(format_args!("flushing {} to disk failed after it was replaced: {e}", file.display()));
        return Err(fail::error().into());
    }
    Ok(())
}
/// Replaces a file by a document with its checksum before it.
pub fn write_doc(file: &Path, d: &[u8]) -> io::Result<()> {
    write_whole(file, &[&hash_bytes(7, d).to_le_bytes(), d])
}
/// The document of such a file, unless it is damaged.
pub fn sealed(b: &[u8]) -> Option<&[u8]> {
    (b.len() >= 13 && hash_bytes(7, &b[8..]) == rd64(b) && validate(&b[8..]).is_ok()).then(|| &b[8..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_documents() {
        let dir = std::env::temp_dir().join(format!("kalki-sealed-{}-{}", std::process::id(), u64::from_le_bytes(random_bytes())));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("doc");
        let d = doc(|o| o.i64("ts", 7));
        write_doc(&file, &d).unwrap();
        let b = std::fs::read(&file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(sealed(&b), Some(&d[..]));
        // as store() and import() make their file
        let mut by_hand = vec![0; 8];
        by_hand.extend_from_slice(&d);
        let sum = hash_bytes(7, &by_hand[8..]);
        by_hand[..8].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(b, by_hand);
        for i in 0..b.len() * 8 {
            let mut x = b.clone();
            x[i / 8] ^= 1 << (i % 8);
            assert_eq!(sealed(&x), None, "bit {i}");
        }
        assert_eq!([sealed(&b[..12]), sealed(&[])], [None, None]);
    }
}
