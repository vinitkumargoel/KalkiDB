//! What commands ask of the part of the server that saves its data in another place (`--backupTo`). That part sets this at the start.
pub trait Saving: Send + Sync {
    /// How it goes, for serverStatus.
    fn shown(&self) -> Vec<u8>;
    /// Has a full backup made as soon as possible.
    fn make_now(&self);
}
