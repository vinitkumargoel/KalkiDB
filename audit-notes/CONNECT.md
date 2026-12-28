# CONNECT: the same job done in several places

Commit 062e1b4. Source: all.json (399 findings), all helpers.md, then grep over `src/` and `tests/`. The copies listed under a "do" were opened. Line numbers are of that commit.
"Lines" is net lines saved, estimated by eye. "PRs" are the open pull requests (from /tmp/map/prfiles) that touch a file the change edits; `cmd(111,127,130,135)` = src/cmd.rs is in those four.
Nothing was compiled. No verdict here was tested.

Files with no open PR: err, hash, oplog, mesh, convert_bin, cluster, moving, flow, follow, prepare, pull, repl, users, auth, digest, js_types, convert_ops, seen, schema, mapreduce, explain, geonear, acc_parse, vector, compress, string, date_ops, many, state, news, session (all `.rs`).

## Verdicts at a glance

| # | Job | Home | Sites | Lines | Verdict |
|---|---|---|---|---|---|
| 1 | Random v4 UUID | bson.rs | 10 | 20 | do |
| 2 | BinData framing and UUID decode | bson.rs | 25 + 7 helper functions + 5 decodes | 30 | do |
| 3 | hex, MD5, xxh64 | hash.rs | 2 + 1 + 1 bodies, 8 inline | 75 | do |
| 4 | base64 | convert_bin.rs | encoder 1, decoder 1 | 8 | do encoder, don't decoder |
| 5 | UUID as dashed text | options.rs (exists) | 5 | 8 | do |
| 6 | Build one BSON document | bson.rs | 4 copies | 30 | do (not the 150 open-coded ones) |
| 7 | getrusage | work.rs | 3 | 8 | do |
| 8 | Wall-clock ms | exec.rs (exists) | 3 | 3 | do |
| 9 | "Is this an internal database" | store.rs | 18 | 2 | do |
| 10 | Cursor reply batch, listCollections of one name | mesh.rs | 24 + 3 | 30 | do |
| 11 | writeErrors element to Err | shard.rs | 3 | 6 | do |
| 12 | Forward the rest of maxTimeMS | mesh.rs | 4 | 8 | do |
| 13 | Session literal | cmd.rs | 4 | 65 | do |
| 14 | SessionPart | oplog.rs | 5 | 9 | do |
| 15 | Change `Kept`, write, install | repl.rs | 7 (+ resize) | 14 | do |
| 16 | `repl(cx)` | repl.rs | 3 | 6 | do |
| 17 | Checksummed document file | store.rs | 4 writers, 2 readers | 8 | do, last |
| 18 | BinData vector header | convert_bin.rs | 2 | 12 | do |
| 19 | Decimal128 decoding | dec.rs (exists) | 2 | 8 | do, with bug a18-1 |
| 20 | Small constants and exact twins | existing owners | 11 | 25 | do |
| 21 | View depth limit | - | 4 | 0 | don't |
| 22 | Err constructor | - | 41 | 0 | don't sweep |
| 23 | IDL error texts (40414, 14, 40415) | - | ~180 | 0 | don't |
| 24 | Other duplicates, listed below | - | - | - | don't |
| 25 | Path has a number, find index by name | query.rs, store.rs | 9 + 8 | 0 | don't now (PR traffic) |
| T1 | Test server start and wait | tests/harness/servers.py | 11 | 35 | do |
| T2 | SCRAM sign-in client | tests/harness/wire.py | 3 | 25 | do |
| T3 | OP_MSG clients in tests | wire.py (exists) | 3 | 30 | do three, keep the rest |
| T4 | Case builders | tests/harness/cases/_make.py | 13 files | 60 | do |
| T5 | check() / until() | - | 15 | - | don't |

---

## 1. Random version-4 UUID: DO
Merges: a02-5, a07-10, UUID half of a06-8.
Copies (10):
- plain `random_bytes::<16>()` then the two bits: store.rs:1418-1423, store/repair.rs:89-93, users.rs:216-221, cluster.rs:204-209 (returns the framed value, 21 bytes), admin.rs:98-101, out.rs:141-143, router.rs:1939-1940, js_types.rs:665-667
- bits set on other bytes: admin.rs:333-335 (a base number XOR the connection's id, so the same connection always shows the same UUID), convert_ops.rs:218-228 (a thread's pool of random bytes, for one UUID per document)

Differences: none in the bits. `15 | 64`, `0x0F | 0x40` and `& 63 | 128` are the same operations. The last two must keep their own source of bytes.
Not a copy: admin.rs:1491 `id(&random_bytes())` is a made-up build id without version bits. Leave it.
Home: bson.rs, beside `random_bytes` (bson.rs:918).
```rust
/// Marks 16 random bytes as a UUID of version 4.
pub fn as_v4(b: [u8; 16]) -> [u8; 16]
pub fn new_uuid() -> [u8; 16]      // as_v4(random_bytes())
```
Sites: 8 call `new_uuid`, 2 call `as_v4`. Lines: ~20. Risk: very low; the hot path keeps its pool. `cluster::new_uuid` and `repair::new_uuid` must be deleted, else they shadow the glob import; cluster's callers want `binary(4, &new_uuid())` (see 2).
PRs: bson(135), store(111,125,129,131,132), store/repair(125), admin(131,132,135), out(131), router(124).

## 2. BinData framing and reading a UUID back: DO
Merges: a02-6, a06-8 (rest), a09-11, a13-13, a10-10.
Existing helpers for the same thing: store::uuid (store.rs:506), oplog::uuid (oplog.rs:393), admin::uuid (admin.rs:846), auth::payload (auth.rs:301), digest::binary (digest.rs:59), ejson::binary (ejson.rs:366), js_types::bin (js_types.rs:642, makes a JS value; only its framing would use the helper).
Inline as a field:
- subtype 4: follow.rs:128, router.rs:1943, seen.rs:117, store.rs:346, admin.rs:103, 336, 890, cmd.rs:1793, txn.rs:333; as a value cluster.rs:208
- subtype 0, 32 bytes (user digest): follow.rs:129, txn.rs:334, admin.rs:891, cmd.rs:2694; as a value seen.rs:113
- subtype 0, 56 bytes (SessionPart): prepare.rs:103, moving.rs:551
- subtype 0, any length: prepare.rs:230, 260, txn.rs:182, pull.rs:49, 596, upkeep.rs:376

Differences: none in the bytes. recent.rs:56 takes an iterator of bytes: leave it, it would need a copy.
Not copies: mesh.rs:83 and cmd.rs:1276 write 20 zero bytes inside the whole empty `$clusterTime` signature. Two places; leave.
Home: bson.rs.
```rust
// in trait Write
fn bin(&mut self, key: &str, sub: u8, b: &[u8]);
/// The value of a binary field.
pub fn binary(sub: u8, b: &[u8]) -> Vec<u8>
/// The 16 bytes of a UUID as stored. No look at type or subtype.
pub fn uuid_in(e: &El) -> Option<[u8; 16]>   // e.v.get(5..21)?.try_into().ok()
```
`bin` writes straight into the buffer, so it drops one allocation at every site that uses `concat()` today. No hot path gets slower. The change-stream and log writers (follow, pull, prepare) are the ones that gain.
Then delete admin::uuid, auth::payload, digest::binary, ejson::binary. Turn store::uuid (3 callers: store.rs:416, upkeep.rs:317, 571) into `binary(4, ..)`. Keep oplog::uuid as a name but let it call `o.bin(key, 4, u)`.
`uuid_in` sites: store.rs:357, 455 (keeps its own `t == BIN` filter), 664, 2026, follow.rs:994. Do NOT use it where the length is checked strictly (21 exactly): apply.rs:182, shard.rs:532, seen.rs:85, cmd.rs:876, 1785. `uuid_in` accepts a longer value.
Name clash check: `session::uuid_of`, `convert_bin::read_uuid` exist and mean something else, hence `uuid_in`.
No separate helper for the lsid document {id, uid} (a10-10): only follow.rs:126, txn.rs:332 and admin.rs:889 build it from a 48-byte key, under two field names. With `bin` it is two short lines.
Sites: 25 inline + 7 helper functions + 5 decodes. Lines: ~30. Risk: low. Keys change from `b"id"` to `"id"`.
PRs: bson(135), cmd(111,127,130,135), store(111,125,129,131,132), txn(125), admin(131,132,135), router(124), upkeep(131), ejson(135).

## 3. hex, MD5, xxHash64: DO
Merges: a05-8, a10-9, a13-11, a21-8, a22-3, hex half of a07-10, hex half of a19-6.
- hex, same body: hash.rs:91 (home), txn.rs:733, js_types.rs:537, cluster.rs:210 `name_of`. Inline lower case: store.rs:2026, 2109, show.rs:120. (out.rs:144, show.rs:216: see 5.)
- MD5: hash.rs:86 (home), js_types.rs:714-745. Both are standard MD5. js pads a copy of the whole input and works out the sine table for each round, so hash::md5 is also less work.
- xxHash64 with seed 0: hash.rs:95 (home, has test vectors), compress.rs:1438-1466. Same constants, rounds and final mix; read side by side. Used once, compress.rs:1222, and only for frames that carry a checksum.

Callers of txn::hex to redirect: across.rs x3, afar.rs, cluster.rs x3, cmd.rs x2, config.rs, shard.rs, prepare.rs:19 (import, 6 uses), txn.rs:709.
Not copies:
- upper case: digest.rs:68, show.rs:221, acc.rs:716, tls.rs:601. digest.rs:68 may use convert_bin::put_hex; leave the error texts.
- js_types::unhex (js_types.rs:540) refuses an odd length. convert_bin::unhex ignores the odd character. Keep both.
- the JS parser's hex escapes and json_text.rs:273 read, they do not write.

Signatures: unchanged, `hash::hex(&[u8]) -> String`, `hash::md5(&[u8]) -> [u8; 16]`, `hash::xxh64(&[u8]) -> u64`.
Lines: ~75. Risk: very low. Pin before deleting: hex_md5("") and hex_md5 of 55, 56, 64 bytes; one zstd frame with a checksum.
PRs: txn(125), store(...), cmd(...), afar(130), shard(111). compress, js_types, cluster, config, prepare, across: none.

## 4. base64: DO the encoder, DON'T the decoder
Merges: a13-12.
- Encoder: auth.rs:14-23 and convert_bin.rs:261-274 (`url = false`) give the same text. Let `auth::base64(p) -> String` call `put_base64(p, false, &mut o)`. Its 14 callers stay as they are.
- Decoder: auth.rs:24-37 strips any number of `=`, takes an unfinished last group and ignores left-over bits. convert_bin.rs:275-305 refuses all of that. auth's reads stored credentials (auth.rs:246) and SCRAM messages of other clients (126, 135, 307, 376). A stricter decoder could lock somebody out for no gain.

Lines: ~8. `B64` in auth.rs stays because the decoder uses it. PRs: none.

## 5. UUID as text with dashes: DO
Merges: a06-9, UUID half of a19-6.
Copies: options.rs:577 `shown_uuid` (home, over convert_bin::put_uuid), admin.rs:1488-1491, out.rs:144-145, show.rs:216-217, js_types.rs:529-530, txn.rs:709-710.
Differences: none in the text. show, js_types and txn have a slice, so they need `try_into()`; the length was checked just before in all three.
Signature: `options::shown_uuid(&[u8; 16]) -> String`, unchanged.
Sites: 5. Lines: ~8. Risk: very low. PRs: admin(131,132,135), out(131), txn(125).

## 6. Build one BSON document: DO for the exact copies
Merges: a09-12, a15-4, a22-4, a03-8.
- closure form, same body: oplog.rs:386 `doc` (about 300 uses in 38 files), schema.rs:907
- one field: explain.rs:41 `doc_of(name, t, v)`, mapreduce.rs:200 `doc(name, &El)`, users.rs:995-998 (inside a closure)
- `{_id: ..}`: mvcc.rs:570 `only_id(&El)`, exec.rs:1152 `only_id(doc)`. The second gives an empty document when there is no _id; keep that case.

Home: bson.rs, after `impl Write`.
```rust
pub fn doc(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8>
pub fn doc_of(name: &str, t: u8, v: &[u8]) -> Vec<u8>
```
`oplog.rs` keeps `pub use crate::bson::doc;`, so the 17 files with `use crate::oplog::doc` need no edit. The same item through two imports is not ambiguous.
DON'T convert the 150-odd places that open-code `begin()` .. `end()`. They are correct, many write into a buffer that exists already, and the gain is taste.
Also here, a08-6: router.rs:693, 1974 and 2291 use `begun()` + push(0) + copy the length. Use `out.begin()` / `out.end(at)` and delete `begun` (router.rs:2007). 6 lines, same bytes.
Lines: ~30. Risk: very low. PRs: bson(135), exec(111,122,123,126,128,131,134), router(124). Others none.

## 7. getrusage: DO
Merges: a03-14, a12-12.
Copies: log.rs:194-201 (major faults), recent.rs:23-28 (CPU as f64 microseconds), status.rs:256-261 (whole record). Same call, three `unsafe` blocks; each caller takes other fields.
Home: work.rs, which already asks the system about the machine (`machine`, `free`).
```rust
/// What this process has used of the machine so far.
pub fn rusage() -> libc::rusage
```
Sites: 3. Lines: ~8, and two `unsafe` blocks go. Risk: none seen. PRs: work(111,134), log(111), recent(135), status(111).

## 8. Wall-clock milliseconds: DO
Merges: a04-5, a18-7.
Home: exec.rs:2656 `now_ms() -> i64`. Named in 20 files, so do not move it.
Copies: convert_ops.rs:41 (same), js_types.rs:58 (`as f64`; same value, whole ms), update.rs:689 (seconds as u32: `(now_ms() / 1000) as u32`).
Not copies: expr::now (the command's fixed time), js_prim.rs:488 (nanoseconds as a seed), log::millis and recent::clock (monotonic).
Sites: 3. Risk: none seen. PRs: update(127). exec is not edited.

## 9. "Is this an internal database": DO
Merges: a12-11, a15-7.
Copies (18), all exactly admin, config, local:
- on a database name: state.rs:695, 729; seen.rs:560; status.rs:317; out.rs:70; store.rs:308, 312; news.rs:247; options.rs:368, 586; cluster.rs:732, 1774; mapreduce.rs:182, 383; follow.rs:716, 839
- on a namespace, first part: exec.rs:1220 `ours(ns)`, state.rs:1040

Not a copy: admin.rs:578 lists the three to report their sizes. Tests of only one or two of the names mean something else.
Home: store.rs, beside `valid_db` (store.rs:814).
```rust
/// Databases of the server's own.
pub fn internal_db(name: &str) -> bool
```
Not `internal`: check.rs:19 and info.rs:103 have that name.
Namespace callers write `ns.split('.').next().is_some_and(internal_db)`.
Lines: ~2; the gain is one place for the rule. Speed: store.rs:308 and 312 run per insert; the function is small enough to inline, mark it `#[inline]`.
Risk: very low. PRs: exec(7 PRs, one line), store, options(131), out(131), status(111). Others none.

## 10. Batch of a cursor reply; listCollections for one name: DO
Merges: a07-12, a08-8.
Reply batches, all `cursor.firstBatch`, some `nextBatch` before it:
- documents of firstBatch: cluster.rs:936, 1330, 1802, 1981, 2201; analyze.rs:25; moving.rs:671; flow.rs:155, 413 (`batch`, private); afar.rs:95; balance.rs:89; router.rs:2523
- only the first document: cluster.rs:921, 1097, 1168; afar.rs:89; moving.rs:636; router.rs:548, 2094
- nextBatch, else firstBatch: flow.rs:83, router.rs:370, moving.rs:271, 313, 469

Leave: router.rs:2380 (needs the array itself), follow/cmd (they write batches).
Differences: whether nextBatch is looked at. A reply never has both, so one function covers all.
Home: mesh.rs, beside `good` and `failure`, which also read replies.
```rust
/// The documents of a cursor's answer.
pub fn batch(answer: &[u8]) -> impl Iterator<Item = &[u8]>
```
The loops that copy a batch (router.rs:370, moving.rs:469) stay loops over the same iterator: no added copy.

Same query, three times: cluster.rs:908 `listed` (SHORT), moving.rs:625 `have` (LONG), router.rs:538 `rule_at` (PATIENCE). They differ only in the time allowed and in how the Set is found. afar.rs:84 goes through the router or this server, not a Set: keep it.
```rust
// mesh.rs
/// What a server's listCollections says of one collection.
pub fn listing(at: &Set, ns: &str, most: Duration) -> Res<Option<Vec<u8>>>
```
moving.rs's closure gets db and collection apart, so it passes `&format!("{db}.{coll}")`.
The UUID out of such an entry (cluster.rs:1154, 1582, 1735, 1816; moving.rs:639): one `pub fn listed_uuid(d: &[u8]) -> Vec<u8>` in cluster.rs. cluster.rs:2167 compares with None and stays.
Sites: 24 + 3 + 5. Lines: ~30. Risk: low. PRs: router(124), afar(130). cluster, moving, flow, analyze, balance, mesh: none.

## 11. writeErrors element to Err: DO
Merges: a08-5.
Same three lines: router.rs:1755-1757, 2122-2124, afar.rs:180-182 (drop index, code, errmsg from the extra fields; default code 8; default text "").
Differ, keep: shard.rs:939 `no_write_error` drops the extra fields and says "a write failed"; mesh.rs:154 `failure` reads a whole reply and drops other fields; peer.rs:93.
Home: shard.rs, beside `no_write_error`.
```rust
/// An element of writeErrors as an error, with all it says.
pub fn stmt_error(e: &El) -> Err
```
Not `write_error`: cmd.rs:525 has it for the other direction. Sites: 3. Lines: ~6. Risk: none seen. PRs: shard(111), router(124), afar(130).

## 12. Forward the rest of maxTimeMS: DO
Merges: a08-7.
Copies: router.rs:591-595, 1326-1328, 1570-1572, across.rs:289-291. Same (milliseconds, at least 1).
Not a copy: cmd.rs:1246 (0 when there is no limit).
Home: mesh.rs, not work.rs as the finding says: work.rs does not know BSON today.
```rust
/// The time the running command has left, for the one it sends on.
pub fn put_left(o: &mut Vec<u8>)
```
Sites: 4. Lines: ~8. Risk: none seen. PRs: router(124).

## 13. The Session literal: DO
Merges: a11-6.
Copies: net.rs:1584-1605, web.rs:610-632, afar.rs:197-219, embed.rs:574.
Differ in: id, who, client, server, local (web false, net by address, others true), met (net false, others true), users and ids (web), gone (net shares its flag).
Same everywhere: cert None, privs, roles None, ver 0, acts false, scram None, apis 0, packs, exhaust false, next None, last default.
Home: cmd.rs, `impl Session`.
```rust
impl Session {
    /// Of nobody yet, on this machine, that has said hello. Callers set what differs.
    pub fn new(who: Arc<Who>) -> Session
}
```
Use `Session { id, client, server, local, met: false, gone: gone.clone(), ..Session::new(who) }`, so what differs stays visible.
Sites: 4. Lines: ~65. Risk: low, but `local` and `met` decide rights: net must keep `met: false` and its own `local`, web must keep `local: false`. Compare field by field in review. PRs: cmd(111,127,130,135), net(130), web(130,133,135), afar(130), embed(111,130,134).
Same idea, one file only: the Cx literal in cmd.rs (a01-4). Belongs to the cmd lane.

## 14. SessionPart: DO
Merges: a05-7.
Copies: prepare.rs:371, 457, 697, txn.rs:206, 636, all key + number in little endian. Readers: prepare.rs:89 `number` (private), txn.rs:143, 219, follow.rs:131. Not txn.rs:189: that is a 72-byte record of its own.
Home: oplog.rs, beside `type SessionPart` (oplog.rs:43).
```rust
pub fn session_part(key: &[u8; 48], num: i64) -> SessionPart
pub fn part_number(p: &SessionPart) -> i64
```
Sites: 5 + 4. Lines: ~9. Risk: very low, stored format unchanged. PRs: txn(125).

## 15. Change a copy of Kept, write it, install it: DO
Merges: a09-9.
Plain copies (7): pull.rs:489, 546, 556, 617, 716; member.rs:374 (says so and gives up when the write fails), member.rs:638.
Keep by hand: repl.rs:510 `adopt` (reads the old configuration between write and install), repl.rs:579 `reign` (does the rest inside the same result).
Wrong way round: repl.rs:1334-1336 `resize_oplog` changes memory first, then writes. When the write fails, memory and disk differ. With the helper that is fixed; list it as a small behaviour change.
Home: repl.rs.
```rust
/// Changes what is kept: on disk first, then in memory.
pub fn update(&self, st: &mut State, f: impl FnOnce(&mut Kept)) -> Res<()>
```
Then `Repl::save` (repl.rs:296) goes. Lines: ~14. Risk: low; the order disk-then-memory must hold inside. PRs: member(130). repl, pull: none.

## 16. repl(cx): DO
Merges: a09-10. Copies: repl.rs:815, member.rs:578, pull.rs:69, same. Make repl.rs's `pub`, import it in the other two. Lines: 6. Risk: none. PRs: member(130).

## 17. Checksummed document file (catalog, replset): DO, in the last wave
Merges: a02-4.
Writers: store.rs:1205 `import`, 1231 `store`, store/repair.rs:333, repl.rs:130. Readers: store.rs:617, repl.rs:92. All: 8 bytes `hash_bytes(7, doc)`, then the document; a reader wants at least 13 bytes, the sum and a valid document.
Differences: store() validates before it writes and links the old file in between, so it needs the sealing apart from the writing. The "damaged" texts differ: keep them at the callers. The field lists differ on purpose (repair and export leave out nextLocal and ts).
Home: store.rs, beside `write_whole` (store.rs:798).
```rust
/// Replaces a file by a document with its checksum before it.
pub fn write_doc(file: &Path, d: &[u8]) -> io::Result<()>   // write_whole(file, &[&hash_bytes(7, d).to_le_bytes(), d])
/// The document of such a file, unless it is damaged.
pub fn sealed(b: &[u8]) -> Option<&[u8]>
```
The `list` closure (store.rs:1195, 1237, repair.rs:336) may become `put_list(o, key, entries)` in the same edit.
Sites: 6. Lines: ~8. Risk: medium, it is the catalog's format on disk. Pin first: a file written by the old code reads in the new one and the bytes are equal. PRs: store(125 with 186 changed lines, 132 with 139), store/repair(125). Skip it if those two are to merge soon.

## 18. BinData vector header: DO
Merges: a16-2.
Copies: vector.rs:74-90 and convert_bin.rs:166-187. Same codes, texts and order of checks (10506601, 10506600, 10506606, then 10506602 for FLOAT32).
Differ, keep at the callers: an empty payload (vector `Nothing`, convert an empty list), and byte order (convert may read big endian).
Home: convert_bin.rs, which names the kinds.
```rust
/// Kind, unused bits and numbers of a vector; None when there is nothing in it.
pub fn vector_parts(b: &[u8]) -> Res<Option<(u8, usize, &[u8])>>
```
Make BITS, INT8 and FLOAT32 `pub`. Sites: 2. Lines: ~12. Speed: the same checks once per value, nothing is copied. Risk: low. PRs: none.

## 19. Decoding Decimal128: DO, together with a18-1
Merges: a18-1, a18-2, a19-1.
Copies: dec.rs:228 `Dec::read` (home), show.rs:89 `dec_string`, schema.rs:494 inside `multiple`.
Differences: for the second form, read forgets to take off the bias (a18-1, a bug), show takes it off, schema uses exponent 0. For a coefficient above 34 digits, read says 0, show and schema use it as it is.
Order: fix a18-1 first, then let both others match on `Dec::read(v)`. Canonical values print as before. Non-canonical ones change: a behaviour change to list in the PR.
Also a18-4: DIGITS, BIAS, EMIN, EMAX in dec.rs become `pub(crate)`; dec_math, arith, convert, show and schema use them.
Sites: 2. Lines: ~8. PRs: none.

## 20. Exact twins with an owner that exists: DO
| Finding | Change | Files |
|---|---|---|
| a17-3 | update.rs:13 MAX_DOC becomes store::MAX_DOC | update(127) |
| a06-3 | admin.rs:184 uses cmd::MAX_WRITES (make it pub) | admin(131,132,135), cmd |
| a11-9 | web.rs:51 and embed.rs:24 use net::STACK, as crew.rs does. js.rs:614 is a test, leave. expire::STACK is 4 MiB on purpose | web(130,133,135), embed(111,130,134) |
| a10-11 | txn::retryable is `status::WRITES.contains(&name)`: the same six names | txn(125) |
| a15-5 | geonear::constant uses acc_parse::fixed | none |
| a17-4 | many.rs:79-87 becomes `acc::many(&n)?` | none |
| a19-4 | string::int is arrays::small | none |
| a19-5 | date_ops::text calls ops::end_text(0, ..) | none |
| a01-12 | cmd.rs:1641 becomes `self.await_others()`; same time and error | cmd |
| a12-10 | `admin::FCV = "9.0"` for users.rs:785, params.rs:253, server.rs:440, 446 | admin |
| a03-12 | log.rs:596 uses log.rs's own K. Do not import bson's K: two formats on disk would hang on one constant | log(111) |

11 rows, ~25 lines, each verifiable by eye.

## 21. View depth limit: DON'T
Merges: a14-7.
Four sites, four rules: agg.rs:1572 refuses at depth >= 20; cmd.rs:2978 the same with another text around it; router.rs:1285 at > 20, counting answers of shards; admin.rs:1200 (create and collMod) by path length > 22 - above, with a third text ("View depth limit exceeded"). A shared constant would suggest that they count the same thing. agg::NESTED is also 20, for something else (error 232). Whether create and read should agree is a question for the owner and MongoDB, not a clean-up.

## 22. A constructor for Err: DON'T sweep
Merges: a13-10, the TIMEOUT part of a01-12, a11-11.
41 literals with `extra: vec![]` in 20 files outside err.rs and ops.rs, 14 of them in cmd.rs. ops.rs:298 `fault(code, msg) -> Err` is already the helper and has about 40 uses.
Worth doing: move `fault` to err.rs and leave `pub use crate::err::fault;` in ops.rs, so that new code finds it. Converting the literals saves no line and touches 20 files, several of them in open PRs.
The texts "operation exceeded time limit" (6 lines) and "waiting for replication timed out" (web.rs:672, net.rs:824, cmd.rs:1092) have not drifted.
users.rs:871 writes code 2 for BAD_VALUE: harmless.

## 23. IDL error texts: DON'T
Merges: a13-9.
Counted: 50 lines with "is missing but a required field", 40 with "is an unknown field", about 90 with "is the wrong type". Private helpers: check.rs:9, 15; shape.rs:66, 144; users.rs:54, 63; rights.rs:396, 401; session.rs:10, 14, 17; options.rs:37, 50, 52; window_parse.rs:93; collation.rs:369; auth.rs:419; server.rs:90; acc_parse.rs:215.
Why not:
- They differ in what they take: one type or a list ("type 'x'" against "types '[x, y]'"), a command and field or a whole path, a type byte or an element.
- Some use other codes on purpose: config.rs (all through `no`), info.rs:392 (9), graph.rs:73 (12109312), cmd.rs:2059 (4662500).
- It is one line against one line in over 30 files, cmd, admin and options among them, which have open PRs.
- No divergence was found that a client could see.

`check::absent` is public already; new code can use it.

## 24. Other repeated jobs: DON'T
| Finding | Why not |
|---|---|
| a03-13 statvfs | Two sites (log.rs:1571, store.rs:1375) that take other fields and fail differently (false; (0, 0)) |
| a05-10 "path below path" | Seven sites (spec:147, options:297, project:95, plan:542, text:331, merge:225, optimize:374): an empty base, equality and direction differ, one line each |
| a08-9, a09-17 bare 246, 13436, 189 | Names help a little; sites are spread over 9 files. The router's and across's LONG are the same 24 h but private to each |
| a11-10 opcode 2013 | 9 uses in 4 files; a protocol constant that cannot change |
| a11-13 listening | The localhost test differs (`== "localhost"`, `starts_with("localhost:")`), and so do the queue length and the error text |
| a16-4 C's %g | geo::short and check::shown differ for more than six digits. Making them one changes error texts: owner |
| a15-8 time units | date::Unit::fixed has no length for day and week on purpose; window_parse needs one. Two users |
| a20-7, stage::constant and acc_parse::constant | They disagree on `$$` variables and on `$map`/`$let`: a behaviour change, needs MongoDB's answer |
| a06-7 capped limits | Three commands with three texts |
| a12-9, a15-9, a22-5, a22-6 | Two or three sites, one line each |
| a02-11, a03-7, a03-9, a03-10, a03-11, a04-7 to -11, a05-2, a05-11, a07-11, a07-13, a08-6, a09-13 to -16, a10-12, a11-8, a11-12, a14-5, a14-6, a14-8, a15-3, a15-6, a16-5, a16-9, a17-5, a17-6, a17-9, a17-10, a18-5, a18-6, a20-9, a21-9 to -11, a22-7, a01-4, a01-11, a01-13 | Inside one file or one area (a08-6 is taken in 6). Not a matter of connecting areas: judge them with their lane |
| lock().unwrap_or_else(into_inner), `mesh.as_ref().unwrap()` (43), "{:05}.seg", open-directory-and-sync, temp directories and random numbers in Rust tests, sleep loops | One-liners or tests. A helper would hide more than it saves |

## 25. Path::numbered, Data::index: DON'T now
Merges: a05-9, a04-6.
- `segs.iter().any(seg_index)`: index.rs:275, exec.rs:1816, plan.rs:696, 923, 1527. With `skip(1)`: exec.rs:1298, 1306, optimize.rs:371, meta.rs:226. distinct.rs:28 differs (also leading zeros and long numbers; only more careful).
- `d.idx.iter().chain(d.by_id..).find(name)`: exec.rs:361, 401, 684, 1205, 1794, 1845, 1880, explain.rs:523. Three add conditions of their own.

They are true copies and the helpers would be right (`Path::numbered(&self) -> bool`, `Path::placed(&self) -> bool` in query.rs; `Data::index(&self, name: &str) -> Option<&Index>` in store.rs). But they save no lines and sit in the files with the most open PRs: exec (7), plan (128), index (131, 132), optimize (122, 123), store (5). Take them up once those have merged. a04-2 (a bug) does not need them.

---

# Tests

## T1. Start a server and wait for it: DO
Merges: t-top1-10 (start part), t-top2-11, t-top3-6, t-sets3-10, t-sets3-9 (see below).
Home: tests/harness/servers.py, beside `free_port` and `Process`. `Process` itself does not fit: it picks its own port, makes `home/data` and restarts.
```python
def launch(binary, port, data, *flags, log=None, wait=60, **popen):
    """Starts a server and gives its process once it listens. Ends the program with the log's last lines if it does not."""
```
`log` defaults to `data + ".log"`; `popen` passes env and preexec_fn on.

Fits, no open PR (11): attack.py:21, audit.py:23, expire.py:15, fuzz.py:11, limits.py:22, lookup.py:17, spill.py:11, state.py:11, streams.py:18, tls.py:28, waits.py:11. Of these attack.py and audit.py go on silently today when the server never listens.
Could follow: parallel.py:14, textbest.py:10, indexes/churn.py:43, indexes/holes.py:74. They ping through pymongo with a long timeout, which works.
Leave, open PR: builds.py (132), catalog.py (125), crash.py (129), saved.py (129).
Leave, a server that does not start is part of the test: disk.py:17, faults.py:18, shrink.py:14, sweep.py:28, repair.py:13. Also upgrade.py:25 (keys, two versions), swarm.py:31 (restarts under load), shares.py:15 (unshare), chaos/cluster.py:160 (pause, disks, networks), image.py (Docker).
Free ports: state.py:10, tls.py:29, 128, lookup.py:18, churn.py:40, holes.py:72 use `servers.free_port`. chaos/cluster.py:26 never gives a port twice: keep.
Replica sets: streams.py:21, 25 repeat `servers.command` and `servers.initiate`. These want objects with `.port` and `.name`; a `types.SimpleNamespace` per port does. The one-member "replSetInitiate, wait for primary" in expire, limits, state and audit is two lines each: leave.
t-sets3-9 (mongotests/run.py:49 against `Process`): don't. It wipes its directory at each start and waits through its own shell.
Every program stays runnable alone; five top-level or indexes programs would newly need `sys.path` set to `harness`, as streams.py and upgrade.py do.
Sites: 11, plus 6 free ports. Lines: ~35. Risk: low for the product, medium for the tests: a wrong flag makes a test weaker. Keep each program's flags word for word; `--dashboard off` is there in some and not in others. PRs: none on the 11.

## T2. SCRAM sign-in for test clients: DO
Merges: t-sets4-4.
Copies: harness/wire.py:45 `Wire.sign_in`, security/grid.py:64. hostile.py:586-592 and security/tls.py:138-145 make a `Wire` with `object.__new__` and replace its `run` to borrow the method.
Differences: grid does not escape `=` and `,` in names, always sends conversationId 1 and raises RuntimeError with the port.
Home: harness/wire.py.
```python
def sign_in(run, user, password, db="admin"):
    """Signs in with SCRAM-SHA-256 through `run`, which sends a command and gives the reply. Raises Refused."""
```
`Wire.sign_in` closes on refusal as now. grid.Conn becomes a small class over `Wire`, or keeps its `ask` and calls `sign_in`.
Leave: attack.py:135 and cases/sec_signin.py:72. They do steps wrong on purpose.
Sites: 3. Lines: ~25. Risk: low. PRs: none (135 adds agents.py and agent_writes.py beside them, which may have a client of their own; look after it merges).

## T3. OP_MSG clients: DO three, keep the rest
Merges: t-harness5-1, t-harness3-5.
Do: cases/sec_signin.py:33 (use `wire.Wire(x.port, timeout=20)`; lines 118 and 164 catch ConnectionError and must catch `Lost`), cases/features.py:249 `wire` (`read` stays, `compressed` at 621 needs it), security/grid.py:42 (with T2).
Keep: attack.py:49, audit.py:85, 248, fuzz.py:13, limits.py:58, security/hostile.py:39, security/tls.py:51, tests/tls.py:67, migration.py:196, apps/shadow.py. They need the bytes themselves: other opcodes, flags, pipelines, broken or compressed messages, TLS.
Watch: `Wire` retries a refused connection for ten seconds. A case that expects a refused connection must not go through it. Lines: ~30.

## T4. Builders of cases: DO
Merges: t-harness2-2, t-harness5-2, th4-4, th1-4, t-harness3-4 (first half), t-harness5-3.
Home: tests/harness/cases/_make.py (the loader skips names with an underscore). Add:
```python
def appender(area):            # -> CASES, case(feature, name, setup, steps, **k)
def bad(run, **k)              # = no
def rows(n, f=lambda i: {})
def ix(key, **o); def coll(docs, *indexes, **options); NATURAL
def step(f, hint=None, **k)    # the find of the index files, with hint and group
def ins(*docs, **k); def upd(q, u, **k)     # on "c"
def adm(name, value=1, **more); EN2
def lists()                    # -> LISTS, area(name, **always)
```
Same today:
- `case`: coll_kinds:9, coll_collation:7, type_values:10, index_kinds:13, index_special:7. Not crud_basic:9 (splits refusals) nor index_options:8 (area in a tuple).
- `bad`: coll_kinds:10, crud_basic:14, coll_collation:8, type_values:11, and oplib:50 = `_make.no`.
- `rows`: coll_kinds:14, crud_basic:15. `EN2`: coll_kinds:23, coll_collation:47, crud_basic:17, index_options:85.
- `ix`: index_kinds:14, index_options:11, index_special:8. `coll`: the same three (special without options). `find` with hint: index_kinds:16, index_options:15, index_special:11.
- `upd(q, u)`: index_kinds:136, index_options:20, index_special:19. `ins(*docs)`: 135, 21, 20.
- `adm`: cmd_server:15, cmd_state:14. `outside` (cmd_server:34, cmd_state:18) uses the module's own `case`: leave.
- `area` + LISTS: found_changes:15, found_reads:15, found_writes:13.
- shard_cases:106 `even` = lib.sorted_fields.

Leave the builders whose arguments differ: `find`, `agg`, `upd`, `ins`, `mk` of found_*, coll_kinds, txn_cases and crud_basic. Bringing them to one signature means editing hundreds of cases, and a slip makes a case test nothing, which is how t-harness3-1 and -2 came about. Fix those two bugs by themselves.
th1-3 (tried, varied, values) and th4-5 (ids): two files each with another order of arguments. Optional: `ids` and IDS to oplib.py; leave the rest.
Proof: the list of all cases, dumped as text before and after, must be equal. That needs no server.
Files: 13. Lines: ~60. Risk: low with that proof. PRs: index_options(131, one line), shard_cases(124, 33 lines: do `even` after it).

## T5. check(), until(), "answer or error code", argv, value normalisers: DON'T
Merges: the rest of t-top1-10, t-top2-12.
check: attack:14, audit:16, limits:15, faults:13 are alike; expire:11, image:17, upgrade:21 take the name first; catalog:15 counts by name under a lock; state:19 compares; seekscan:34, skipscan:56, lists:26, many:26, joinstate:10, lookup:25, tls:39 print other things. Three to seven lines each. Swapped arguments would make checks that cannot fail.
until: expire:35, faults:34, image:33: five lines, three waiting times.
BARRIER and `same`/`shuffled` (joinpage:11, 59; pipeorder:13, 68): the same, but two files and eight lines.

---

# Findings that say the same thing
Keep the first, close the others with it.
- a02-5 = a07-10 (UUID part) = a06-8 (UUID part)
- a02-6 = a06-8 (framing part); a10-10 is a part of it
- a09-11 = a13-13
- a13-11 = a05-8 = a10-9; also the hex part of a07-10, a19-6 and a21-8
- a12-11 = a15-7
- a03-14 = a12-12
- a04-5 contains a18-7
- a09-12 = a22-4 = a15-4 (closure part)
- a07-12 (batch part) = a08-8
- a18-2 = a19-1; a18-1 is the bug behind them
- a15-5 and a20-7 overlap (constant expressions); only a15-5 is a pure clean-up
- a01-12 and a11-11 overlap (time-out errors)
- a06-9 and a19-6 overlap (UUID text)
- t-top2-11 = t-top3-6 = t-sets3-10 = the start part of t-top1-10
- t-harness2-2 = t-harness5-2 = th4-4 in kind; th1-4 is a part of t-harness2-2
- t-harness5-1 and t-harness3-5 are the same fault in two files
- tc1-1 = t-cases2-1 (nothing runs tests/cases)

Related, not the same: a18-1 (dec.rs) and a19-1 (show.rs) need one fix in order; t-harness3-1 and -2 are bugs that came from what t-harness3-4 describes.

# Suggested order
One owner for each file in each wave.

**Wave 0, shared helpers, one commit, everybody starts from it.** Only additions plus the re-exports:
- bson.rs: `as_v4`, `new_uuid`, `Write::bin`, `binary`, `uuid_in`, `doc`, `doc_of`
- oplog.rs: `pub use bson::doc`, `uuid` over `bin`, `session_part`, `part_number`
- err.rs + ops.rs: `fault` moves, with a re-export
- work.rs: `rusage`. store.rs: `internal_db`. mesh.rs: `batch`, `listing`, `put_left`. shard.rs: `stmt_error`
- cmd.rs: `Session::new`, MAX_WRITES pub. repl.rs: `update`, `repl` pub. convert_bin.rs: `vector_parts`. admin.rs: `FCV`
- A new free function in bson.rs reaches 122 files by glob import. A private function with the same name shadows it without an error (cluster.rs and store/repair.rs `new_uuid`, digest.rs, ejson.rs and recent.rs `binary`, explain.rs `doc_of`, schema.rs and mapreduce.rs `doc`), so this wave compiles alone; the lanes delete the private ones. recent.rs keeps its own `binary`.

**Wave 1, lanes with no file in common:**
| Lane | Files | Sections | PRs met |
|---|---|---|---|
| A cluster | cluster, moving, router, across, afar, flow, analyze, balance | 1, 2, 3, 6, 9, 10, 11, 12, 13 (afar) | 124 router, 130 afar |
| B replication, transactions | repl, member, pull, prepare, txn, follow, config, news | 2, 3, 5, 9, 14, 15, 16, 20 | 125 txn, 130 member |
| C values, scripts | js_types, compress, digest, ejson, show, schema, dec, dec_math, arith, convert, convert_ops, convert_bin, vector, auth, string, date_ops, many, geonear, update | 1, 2, 3, 4, 5, 8, 18, 19, 20 | 127 update, 135 ejson |
| D server | cmd, net, web, embed, admin, users, params, server, status, recent, seen, state, log, upkeep | 1, 2, 3, 5, 7, 9, 13, 20 | 111, 127, 130, 131, 132, 133, 134, 135 |
| E storage, aggregation | store (not section 17), exec, options, out, explain, mapreduce, shard | 1, 2, 3, 5, 6, 9 | 111, 122, 123, 125, 126, 128, 129, 131, 132, 134 |
| F tests | tests/harness (servers, wire, cases), tests/security, 11 programs of T1, indexes | T1, T2, T3, T4 | 131 index_options, 124 shard_cases |

store/repair.rs (1) goes with lane E. No lane needs plan.rs, query.rs, agg.rs, index.rs, spec.rs or optimize.rs for these sections, which keeps clear of 122, 123 and 128 there.

**Wave 2:** section 17 (store, store/repair, repl), after 125 and 132 or not at all. Then section 25, once the planner PRs have merged.

Do bug fixes that sit in the same lines first: a18-1 before section 19, t-harness3-1 and -2 before T4. Of the shared lines above, exec.rs, store.rs, cmd.rs and web.rs meet the most open PRs; the edits there are single lines, so conflicts should be small but likely.
