# General helpers defined in a10 files
- txn::hex src/txn.rs:733 - bytes to lower hex (duplicate of hash::hex)
- txn::user / user_of src/txn.rs:397,400 - session-key user digest
- txn::reach src/txn.rs:747 - bring the log to a cluster time
- txn::retriable / overloaded / transient src/txn.rs:783-794 - error code classes
- txn::braced src/txn.rs:571 - API parameters as errors show them
- session::check_uuid / check_id src/session.rs:118,143 - validate UUID BinData and lsid
- session::writes / reads src/session.rs:33,293 - command classes for write/read concern
- follow::number src/follow.rs:411 - FNV-1a of a string (32 bit)
- follow::Token src/follow.rs:459 - resume token encode/decode
- gate::pass/wait src/gate.rs:66,71 - fsync lock check; its lock-pass-wait loop is repeated in store.rs:295,329,1292
- news::look src/news.rs:32 - cap a wait deadline

# Private re-implementations of generic jobs seen
- src/txn.rs:733 hex; also src/store.rs:2026,2109, src/js_types.rs:537, src/cluster.rs:211, src/out.rs:144
- src/session.rs:10 `wrong` ("BSON field ... is the wrong type"): ~90 copies of that message, with local `wrong` helpers in check.rs, shape.rs, users.rs, rights.rs, window_parse.rs, options.rs (pub), and inline in apply.rs:38,45, follow.rs:622, backup.rs:22
- session.rs:14,17 `stray` / `missing` - unknown-field 40415 and missing-field 40414 errors, also inline in apply.rs, follow.rs
- private dir creation DirBuilder.mode(0o700): src/backup.rs:55, src/restore.rs:150,204, src/store.rs
