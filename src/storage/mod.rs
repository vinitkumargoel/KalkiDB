pub mod admit;
pub mod blobs;
pub mod btree;
pub mod bucket;
pub mod cols;
pub mod earlier;
pub mod gate;
pub mod geokeys;
pub mod ids;
pub mod index;
pub mod lazy;
pub mod log;
pub mod mvcc;
pub mod oplog;
pub mod options;
pub mod people;
pub mod rebuild;
pub mod runs;
pub mod saved;
pub mod search_defs;
pub mod shred;
pub mod sorted;
pub mod spec;
pub mod spread;
pub mod squeeze;
pub mod streams;
pub mod store;
pub mod tight;
pub mod txn;
pub mod vectors;
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    blobs::forked();
    log::forked();
    squeeze::forked();
}
