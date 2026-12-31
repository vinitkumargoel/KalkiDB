//! What commands ask of the part of the server that saves its data in another place (`--backupTo`). That part sets this at the start.
pub trait Saving: Send + Sync {
    /// How it goes, for serverStatus.
    fn shown(&self) -> Vec<u8>;
    /// Has a full backup made as soon as possible.
    fn make_now(&self);
    /// What --backupTo names, and the file of the key if there is one.
    fn place(&self) -> (String, Option<String>);
    /// The stretches of time of which any moment can be restored, in milliseconds.
    fn moments(&self) -> std::io::Result<Vec<(i64, i64)>>;
}
