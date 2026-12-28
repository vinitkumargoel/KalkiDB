# a12-server helpers (general purpose, check other areas for copies)
- state::one / keep / rows, src/state.rs:402/408/393 - read, store or delete a system-collection document by string _id; all documents of a pipeline
- server::say, src/server.rs:204 - log line (severity, part, message); server::tell:192 is behind eprintln!
- server::proc_kb, src/server.rs:296 - number after a key in a /proc file
- server::names / place / hot / admin_only, src/server.rs:61 - command table lookups
- server::no_set, src/server.rs:150 - "needs a replica set" wording for server or application
- recent::clock, src/recent.rs:149 - cheap coarse monotonic microseconds
- recent::binary, src/recent.rs:56 - BinData bytes (length, subtype 0, data)
- pack::{bytes,value,num,float,Unpack}, src/pack.rs - private on-disk encoding
- params::int / on, src/params.rs:130 - read a server parameter
- status::note(Event, n), Stats::add, src/status.rs:185 - counters
- embed::renew, src/embed.rs:159 - remake a Mutex in a forked process
- failpoint::each, src/failpoint.rs:256 - tolerant walk of a document sequence (cmd::Docs::Seq, src/cmd.rs:469, is the strict one)

# private re-implementations of generic jobs
- oplog::doc (src/oplog.rs:386) is the general "build one BSON document" helper (71 uses); schema.rs:907 has its own `doc`; many places open-code begin()/end() (server, state, seen, info, params, status)
- state::without_values / whole (src/state.rs:190/204) - value-free and full text of a filter
- getrusage: status.rs:256, recent.rs:25, log.rs:198
- "{:05}.seg" file names and off / SEG, off % SEG: fail.rs:64, main.rs:250, log.rs:1116, store.rs:1974, store/repair.rs:243
- internal-database test: exec.rs:1220 `ours(ns)` and ~17 inline copies
- rlimit NOFILE query: main.rs:429, server.rs:376
