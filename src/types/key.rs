//! How long the keys of indexes and sorts may be. `encode` in `bson.rs` makes them.
use crate::base::err::*;
use crate::types::bson::hash_bytes;

/// Longest key stored whole; longer ones end in a hash of the rest, which keeps equality but not order.
pub const MAX_KEY: usize = 1024;
/// What is left of a longer one before that hash. The ends of ranges are cut here too, so a key as long as this may lie in one that is not
/// meant for it, even if it is whole.
pub const KEPT: usize = MAX_KEY - 16;

/// Refuses the keys of one index for one document once they are too many to hold.
pub fn too_large(size: usize, name: &str) -> Res<()> {
    if size > 100 << 20 {
        return err(EXCEEDED_MEMORY_LIMIT, format!("the keys of index '{name}' for one document take more than 100 MB"));
    }
    Ok(())
}
/// Cuts a long key, keeping it unique with a hash of all of it.
pub fn cut_key(k: &mut Vec<u8>) {
    let (a, b) = (hash_bytes(1, k), hash_bytes(2, k));
    k.truncate(KEPT);
    k.extend_from_slice(&a.to_be_bytes());
    k.extend_from_slice(&b.to_be_bytes());
}
