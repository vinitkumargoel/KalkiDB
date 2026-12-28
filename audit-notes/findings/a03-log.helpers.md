# a03-log helpers
General-purpose, others may duplicate:
- log::padded / log::rec_size (src/log.rs:574): round up to 8; size of a record
- log::prefetch (src/log.rs:611): CPU prefetch hint
- log::private (src/log.rs:621): create/truncate a 0600 file (store::write_whole re-does the mode by hand, src/store.rs:800)
- log::copy_start (src/log.rs:679): copy the first len bytes of a file
- log::check (src/log.rs:682): libc return code to io::Result
- log::millis (src/log.rs:203): monotonic ms since start
- log::in_memory / log::ask / log::fetch (src/log.rs:232-294): page residency and read-ahead
- shrink::on_btrfs, shrink::settle_space (src/log/shrink.rs:35,48); shrink::c_path (:43) Path to CString
- mvcc::only_id (src/mvcc.rs:570): {_id: ..} from an element
- mvcc::id_key_of / unique_key (src/mvcc.rs:130,133): claim names for unique keys
- btree::common (src/btree.rs:24): length of shared prefix
Private re-implementations seen:
- getrusage: log.rs:194 (also recent.rs:25, status.rs:257)
- statvfs: log.rs:1565 (also store.rs:1372)
- hash multiplier K: log.rs:584 (also bson.rs:874)
- "open dir and sync_all": log.rs:726,762,1031,1083,1111,1805 (also backup.rs, restore.rs, store::write_whole)
- temp dirs in tests: log.rs:2181,2206,2223,2265,2307,2387,2431 each build temp_dir().join(format!("kalkidb-..-{pid}"))
