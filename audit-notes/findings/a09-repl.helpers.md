# a09-repl helpers
- oplog::doc(f) src/oplog.rs:386: build one BSON document (copy in schema.rs:907)
- oplog::uuid(o,key,u) src/oplog.rs:393: write a BinData subtype 4 field
- oplog::notice/noop src/oplog.rs:465,468: documents for no-op log records
- oplog::find(log,ts,f) src/oplog.rs:493: find the record with an optime
- config::host_port src/config.rs:75: parse "host[:port]" / "[v6]:port" (default 27017)
- config::{number,flag,text,object} src/config.rs:48-73: typed BSON field checks with MongoDB's IDL messages (private; likely duplicated in command parsing)
- peer::Peer src/peer.rs:17: client connection (OP_MSG framing, TLS, auth, deadlines)
- member::put_stamp/get_stamp src/member.rs:61,68: log Stamp to/from BSON
- member::random_ms src/member.rs:73: random duration (also rd32(&random_bytes::<4>()) at repl.rs:945)
- member::order src/member.rs:58: (term, ts) ordering of stamps
- pull::put_recs/recs_of src/pull.rs:48,52: checksummed BinData blob
- repl::after src/repl.rs:1145: client-chosen seconds to Instant with a cap
Private re-implementations seen
- repl(cx) thrice: repl.rs:815, member.rs:578, pull.rs:69
- subtype-0 BinData writing: pull.rs:49,596 (also prepare.rs, txn.rs, upkeep.rs, auth.rs)
- hex: config.rs:392 uses txn::hex; a second pub hex exists at hash.rs:91
- seconds-from-optime: repl.rs:209 `seconds(ts)`; same expression at txn.rs:330
