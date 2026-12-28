# Review of lane storage

Programs: old /tmp/t/kalkidb, new /tmp/new/kalkidb-5 (debug, tiny segments).

## Problems

1. **src/log/recover.rs:223-226, 348 (a03-2): after a crash that cut a transaction or insertMany short, the oplog's entry count of the newest segment becomes 0.** Reproduced; a regression.
   - `counted` is filled only `if cut.is_some()`, but the cut block also runs without `cut`: "dropping a transaction whose commit was cut short" sets `cut_at` (line 307). `counted` is empty then, and line 348 stores 0.
   - Seen: member of a set, 200 inserts, a transaction of 50 inserts, SIGKILL, last record of the file truncated, start again. `collStats` of `local.oplog.rs` gives count 1 where the oplog has 204 documents. The old program gives 205.
   - Reaches collStats (info.rs:381) and admin.rs:446. Only a number in memory: no data is concerned. It stays wrong until the next clean start.
   - The unit test `cut_entries_are_not_counted` opens with `Some(cut)` only, so it does not see it. LANES.md asked for a recount of the segment that is cut in the middle.
   - Smallest fix: drop `counted`; count in the loop just above (`while p < pos`), which goes through every record that is left: one more where `rec.stamp()` has another ts than the one before. Add a test with a torn group and `cut` None. (Or fill `counted` always, at 8 bytes for each entry of the log at every start.)

2. **src/index.rs:390 (a05-1): the limit of 16 for merging is too low; low severity.** Measured with a small optimised program of the same two loops, not in the server.
   - With 100,000 known paths, 17 new ones take 2.5 ms by sort + dedup and 0.4 ms one by one; with 400,000, 9.8 and 2.7 ms. They meet at about 50 to 70 new paths.
   - So documents with 17 to 50 new array paths, in an index with very many, are now up to 6 times slower than before. The usual case (none new) is not touched.
   - Fix: 64 in place of 16. `dedup()` is not needed either: the new ones are not in `paths`, and `Keys.paths` comes out of a set.

3. **src/store/clean.rs, clean() returning Ok(false) on a replica set; low severity, traced only.** "The next round takes it" does not always hold.
   - tidy_up puts the segment on `stuck`, which is cleared only when a dropped collection was accounted for or none is waiting. While an old snapshot keeps a dropped collection, a segment left because of a rename is not looked at again, so its space comes back later. Before, a set never got here. Nothing is lost.
   - Fix, if wanted: do not put a segment on `stuck` beyond this call when the reason was a rename. Else correct the comment.

## Looked at and found right

- a02-1: the check comes after every `c.write()`; the lock goes before the catalog is read (move_to and the applier hold it while they wait for the catalog); it returns before `live` is judged and before retire/release. All three places that set `drop` do so under the collection's lock, so there is no gap between check and use. A failed save swaps the data back before anyone sees it. Renamed and then dropped: goes on as before, and the old copies are retired or left. Copies made before the early return are harmless: a marker is written only while the rid is free, under the lock. rename_clean.py: 5099 and 5431 of 6000 came back with the old program, 0 with the new.
- Crashes: own test with renames, hot updates and compact running, SIGKILL at a random moment, restart, all _ids compared with a model by scan and in _id order. 48 kills, standalone and set: no difference. (SIGKILL, not a power cut.)
- a02-2: both places drop the half-built by_id before the data moves, under the lock; replay.rs leaves `idx` alone. limit() without indexes that fails gives a half-built index back to the same Coll under the same lock, and its builder goes on. rename_build.py fails with the old program and passes with the new. It is standalone only: the line in replay.rs has no test, I only read it.
- a02-3: only the one condition was added. batch_by_id.py: 175 missing before, 0 after.
- a02-4: the same order in store(): validate, sync, fail::check, link of the old file, write. Directories went old to new to old and new to old to new, standalone and set, with wildcard, text and partial indexes, view, time series, capped, user and role: contents equal each time. The catalog documents both programs write for the same state are the same bytes apart from next, nextLocal and ts, which were left out of the comparison as the states differ there.
- a02-7, a03-15: pure moves. Sorted lines differ only in `pub(super)`, `mod`/`use`, headings and impl braces, and every pair of neighbouring lines was there before except at the new seams.
- a03-1, a02-12, a05-1: the tests fail with the old program and pass with the new (60,000 array paths: 6 to 8 s before, 0.1 s after). behind() is less strict than shaped(), as asked in LANES.md, but refuses all that made rec() panic.
- a03-3, a03-4, a03-5, and the clean-ups of e39a800: same answers and texts; the chain constant and uuid_in are what stood there.

Not tested: power cuts, full disk, --repairTo beyond the two tests, the server's speed with an optimised build.
