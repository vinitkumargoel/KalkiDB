# Wave 0: one commit that all lanes start from

One worker does all of this. Rust helpers are only added; the four re-exports named below are the only existing code that changes. Nobody uses the rest yet. No warning comes of that, as `main.rs` has `#![allow(dead_code)]`. CONNECT.md says why each home was chosen; where it and this file differ, this file holds.

## 1. Rust helpers

### src/bson.rs
Free functions beside `random_bytes` (`doc` and `doc_of` after `impl Write`):
```rust
/// Marks 16 random bytes as a UUID of version 4.
pub fn as_v4(mut b: [u8; 16]) -> [u8; 16]        // b[6] = b[6] & 15 | 64; b[8] = b[8] & 63 | 128
pub fn new_uuid() -> [u8; 16]                     // as_v4(random_bytes())
/// The value of a binary field.
pub fn binary(sub: u8, b: &[u8]) -> Vec<u8>       // i32 length, subtype, bytes. Not for subtype 2, which has a second length
/// The 16 bytes of a UUID as stored. No look at type or subtype.
pub fn uuid_in(e: &El) -> Option<[u8; 16]>        // e.v.get(5..21)?.try_into().ok()
/// Builds one document.
pub fn doc(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8>          // the body of oplog::doc
pub fn doc_of(name: &str, t: u8, v: &[u8]) -> Vec<u8>        // the body of explain::doc_of
```
In `trait Write` and its one `impl` (for `Vec<u8>`): `fn bin(&mut self, key: &str, sub: u8, b: &[u8]);` It writes straight into the buffer, without `concat()`.

### src/err.rs
```rust
/// An error as a value, for where err() does not fit.
pub fn fault(code: i32, msg: impl Into<String>) -> Err       // moved from ops.rs
/// `at` is the whole path, such as "create.capped".
pub fn missing<T>(at: &str) -> Res<T>          // 40414 "BSON field '{at}' is missing but a required field"
pub fn unknown_field<T>(at: &str) -> Res<T>    // 40415 "BSON field '{at}' is an unknown field."
/// The codeName of a reply: codes without a name are called by their number.
pub fn code_text(code: i32) -> std::borrow::Cow<'static, str> // code_name(code), or "Location{code}" when that is empty
pub const NOT_READY: i32 = 13436;
pub const STEPPED_DOWN: i32 = 189;
```

### Re-exports in place of a body (same text of the function, read side by side)
- `src/oplog.rs`: `pub use crate::bson::doc;` for `fn doc`
- `src/txn.rs`: `pub use crate::hash::hex;` for `fn hex`
- `src/explain.rs`: `pub use crate::bson::doc_of;` for `fn doc_of`
- `src/ops.rs`: `pub use crate::err::fault;` for `fn fault`

### Others
```rust
// src/oplog.rs, beside `type SessionPart`
pub fn session_part(key: &[u8; 48], num: i64) -> SessionPart  // key, then num in little endian: a stored format
pub fn part_number(p: &SessionPart) -> i64
// src/work.rs
/// What this process has used of the machine so far.
pub fn rusage() -> libc::rusage                               // zeroed, getrusage(RUSAGE_SELF)
// src/store.rs, beside valid_db and write_whole
/// Databases of the server's own.
#[inline]
pub fn internal_db(name: &str) -> bool                        // exactly admin, config, local
/// Replaces a file by a document with its checksum before it.
pub fn write_doc(file: &Path, d: &[u8]) -> io::Result<()>     // write_whole(file, &[&hash_bytes(7, d).to_le_bytes(), d])
/// The document of such a file, unless it is damaged.
pub fn sealed(b: &[u8]) -> Option<&[u8]>                      // at least 13 bytes, the sum is right, validate(&b[8..]) is Ok
/// Adds a list of documents.
pub fn put_list(o: &mut Vec<u8>, key: &str, entries: impl Iterator<Item = Vec<u8>>)
impl Data {
    /// The index of this name, _id_ too, whether it is finished or not.
    pub fn index(&self, name: &str) -> Option<&Index>         // idx, then by_id
}
// src/query.rs, impl Path
/// Is some part of it a number, which may be a place in an array?
pub fn numbered(&self) -> bool                                // segs.iter().any(|s| seg_index(s).is_some())
/// The same for the parts after the first.
pub fn placed(&self) -> bool                                  // with skip(1)
// src/options.rs, impl Options (of options.rs, not that of embed.rs or tls.rs)
/// Do writes have to look at the options?
pub fn choosy(&self) -> bool                                  // check.is_some() || series.is_some() || images
// src/mesh.rs, beside good() and failure()
/// The documents of a cursor's answer.
pub fn batch(answer: &[u8]) -> impl Iterator<Item = &[u8]>    // of `cursor`: nextBatch, or else firstBatch (as flow.rs has it for firstBatch)
/// The time the running command has left, for the one it sends on.
pub fn put_left(o: &mut Vec<u8>)                              // work::left() -> i64 "maxTimeMS", at least 1
// src/cmd.rs
pub const MAX_WRITES: usize = 100_000;                        // only `pub` is new
impl Session {
    /// Of nobody yet. `local` lets in who has no user while there are none: say it for each kind of connection, never by default.
    pub fn new(who: Arc<Who>, local: bool, met: bool) -> Session // id 0, both ends 127.0.0.1, all else empty, as afar::session() has it
}
// src/embed.rs, beside renew()
/// The same for a lock with readers.
pub fn renew_rw<T>(m: &'static RwLock<T>, new: T)             // try_write() says WouldBlock: write a new one over it, don't drop the old
// src/params.rs
#[cfg(feature = "embed")]
pub fn forked()                                               // renew_rw for SET and LEVELS, with empty maps. child() calls it in lane commands
```
Not in wave 0, as only one lane uses them: `vector_parts` (values), `listing`, `listed_uuid`, `stmt_error` (cluster), `Repl::update`, `repl()` pub (replication), `FCV` (admin), `too_large` (storage), `Unit::millis` (queries).

## 2. Names that meet
126 files have `use crate::bson::*` and `use crate::err::*`. A function of the file's own, or one imported by name, wins over a glob without an error, so all of these stay as they are now and go with their lanes:
- `new_uuid`: cluster.rs (gives 21 bytes, not 16!), store/repair.rs
- `binary`: digest.rs, ejson.rs, recent.rs (takes an iterator, stays)
- `doc`: schema.rs, mapreduce.rs (two arguments), the tests of config.rs and js.rs
- `missing`: users.rs (takes cx), options.rs, session.rs, meta.rs (40218, another error, stays), tools.rs (stays)
- `NOT_READY`: repl.rs. `batch`: flow.rs (mesh is not imported by glob)
- `bin`: free functions in date_ops.rs and js_types.rs, no clash with a method. `placed`, `numbered`: free functions and closures in several files, no clash with methods
A lane that deletes its own `new_uuid`, `binary`, `doc` or `missing` silently gets the shared one: compare the arguments and what it returns first.
Two globs that bring the same name are an error only when they bring different items. None was found (by grep, not compiled). bson.rs and err.rs must not both have a name of this list.

## 3. Rust tests
bson.rs and hash.rs have test modules; err, oplog, store, mesh, options, cmd, params and embed have none in the file, so put small ones there.
- bson: version and variant bits for all-zero and all-one bytes; `bin`, `binary` and the old `[16,0,0,0,4]` + bytes give the same; empty binary; `uuid_in` of 16, 15 and 0 bytes; `doc_of` equals `doc` with `raw`
- hash: `hex` of nothing and of 0x00 0x0f 0xff; `md5` of 0, 55, 56 and 64 bytes against known values
- err: both texts byte for byte; `code_text` of 2, of a code without a name, and of 0 ("OK")
- oplog: `session_part` equals the bytes put together by hand; `part_number` of -1 and i64::MAX
- store: `write_doc` then read and `sealed`; the bytes equal `[0; 8]` + document with the sum patched in as `store()` does; one changed bit, 12 bytes and an empty file give None; `internal_db` of the three, of "Admin", "" and "administrator"; `Data::index` finds an unfinished one and `_id_`
- query: `numbered` and `placed` of "a.b", "0.a", "a.0", "a.0.b", "a.01"
- mesh: `batch` of firstBatch, of nextBatch, of an answer without a cursor
- cmd: `Session::new`: `local` and `met` as given, no users, no rights, `cert` None
- params (feature embed): `renew_rw` on a lock that is free leaves the value, on one that is held for reading gives a new open one

## 4. tests/bugs/lab.py
One module in place of `repro/_c1.py`, `_c6.py`, `_cluster.py` and `c2_common.py`. Only the standard library and pymongo. Start from `_c6.py`. Programs begin with `from lab import *`, so it also hands on `os, sys, time, threading, uuid, bson, pymongo, Binary, Int64`.
```python
PROGRAM                        # sys.argv[1] as an absolute path
def port()                     # bound to port 0 by the system, never the same one twice in a process. No fixed ports: programs run side by side
class Lost(Exception)
class Wire:                    # raw OP_MSG: send(cmd), recv(), run(cmd, db="admin"), ok(cmd, db="admin"), close(); s is the socket
    def __init__(self, port, timeout=20)
def msg(n, db, cmd)            # the bytes of one message, to send several in one go (a11-1)
class Server:                  # always with --dashboard off unless `more` has --dashboard
    def __init__(self, *more, program=PROGRAM, port=None, dir=None, start=True)
    # .port .dir .p (Popen); .c a pymongo client made when first asked for (directConnection, retryWrites=False, timeouts)
    # start() -> bool, stop() SIGTERM and wait, kill(), run(cmd, db), ok(cmd, db), log(), panicked()
def replset(n, *more)          # n Servers with --replSet; the first one is primary
def initiate(servers, name="rs0", **more)
def primary(s)
class Cluster:                 # with Cluster(shards=2, routers=1) as c: c.r, c.routers, c.shards, c.config (clients), c.log(name), .servers
def until(f, secs=30)          # -> bool
def attempt(f, *a, **k)        # the answer, or the error as text
def lsid()
def script(c, body, args=())   # what a $function gives, or "ERROR ..."
def expect(cases)              # (what, function, wanted) on a server of its own, then verdict
def setup(text)                # could not test: exit 2
def verdict(bug, text)         # exit 1 when bug, else 0
def skip(text)                 # this build cannot show it: exit 3
```
- All servers are killed by their own pid and their folders removed at the end, also after an exception; an uncaught exception exits 2, never 1 (as `_c6.py` does), in threads too (`threading.excepthook`).
- A server that is dead at the end though nobody ended it, or a log with "panicked", makes `verdict(False, ...)` exit 1, unless the program passes `dead_ok=True`.
- Folders under `tempfile.mkdtemp()`, not /tmp/c1.
- What the old modules call otherwise: `server(port, ...)` and c2's `Server(prog, port, repl=True, more=..)` become `Server(..)` and `replset(1, ..)[0]`; c2 starts with `--threads 4`, which its programs then pass themselves.

## 5. tests/bugs/run.py
`python3 tests/bugs/run.py <program> [-j N] [name ...]`: runs each `*.py` of the folder except lab.py and run.py, N at a time (default 2), each for at most 300 seconds in a process group of its own that is killed afterwards. One line per program: name, `ok`, `BUG`, `could not test`, `skipped` or `too slow`, and the seconds; for all but ok and skipped the last 30 lines of its output. Ends with the counts. Exit 0 only when every program is ok or skipped and at least one is ok; a name that matches nothing is an error. With an empty folder it says so and exits 1.
It is meant for the debug build with `--features tiny-segments` (a02-1 needs it; a07-8, a08-3, a19-2, a19-3 and a22-2 need overflow checks, which a debug build has).
For wave 0 itself put in one program that is right today, `tests/bugs/lab_works.py`: a server, a set of two, a cluster with two shards, one command on each, `verdict(False, ..)`. It stays as the test of lab.py. Try by hand that a wrong verdict gives 1, an exception 2, and that nothing is left running.

## 6. tests/harness/threads.py
Used by lanes tests-programs (t-top2-1, -2, -3, t-top3-3) and tests-suites, so it has to be there first.
```python
"""Makes errors in a test's threads count. A thread that dies only prints; the program would still say fine."""
FAILED = []                    # texts
def watch()                    # sets threading.excepthook: prints as before and adds to FAILED
def failed()                   # -> list, for a program that has its own end
def finish(bad=0)              # sys.exit(1) if bad or FAILED, after naming them; else returns
```

## 7. Checks before the push
`cargo check --all-targets`, `cargo check -p kalkidb-library`, `cargo check --all-targets --features tiny-segments`, `cargo test --workspace`, clippy with no more errors than before (3), no new warning, and `tests/bugs/run.py` with lab_works.py. The diff of src/ may take away only the four bodies of section 1 and the private `MAX_WRITES`.
