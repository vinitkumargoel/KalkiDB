# A video streaming platform on KalkiDB and MongoDB

Uploads and byte ranges through GridFS, a processing pipeline with leases, watch progress from several devices, viewing rights by region, plan and date, recommendations
from watch history, similar titles by vectors, payouts in transactions, and a capped playback log that readers tail. `streaming.py` is the application: it only makes commands and does
not know which server gets them. The other programs send them to both and compare each answer strictly, down to the order of fields and the types of numbers.

```bash
cargo build --release && cd tests/apps/video-streaming && pip install pymongo && npm install
./servers.sh start            # MongoDB 9.0.9 (Docker) on 27131, KalkiDB on 27231, both empty. "start 3" for sets of three, "stop" to end
python3 repro.py              # each difference below, as small as it gets; or repro.py 3 8
```

| Program | What it does |
| --- | --- |
| `day.py [seed] [steps]` | a day on the platform: 28 reports, rights, progress, jobs, payouts, roll-ups, then all that is stored |
| `playlog.py [seed] [steps]` | the capped log: writes, up to a dozen readers that fall behind, changes of size, renames. `--all` includes what is known to differ |
| `files.py`, `player.mjs` | GridFS with the Python and the Node.js driver: ranges, two versions, damaged files, deletes under a reader, uploads in transactions |
| `fuzz.py [seed] [seconds] [parts]` | random vector searches, `$score`, `$scoreFusion`, `$rankFusion`, rights filters, reports and updates |
| `corners.py` | unusual readers of the log, scores in views, fusion with odd parts |
| `crowd.py kalkidb\|mongodb [seconds] [none\|kill\|stepdown]` | 24 processes at once, then 16 rules that must hold |
| `members.py kalkidb\|mongodb` | the log and its readers on all three members, through step downs |
| `plans.py [seed] [questions]` | random pages over the benchmark's data; lists where KalkiDB reads much more (run `bench/make.py` first) |
| `bench/run.sh` | the benchmark below |

## What was found on 30 December 2026, commit `6b9da90`

The numbers are those of `repro.py`. Nothing here loses a confirmed write. 1 to 4 and 8 matter most.

**All of these are fixed since** except 12 and 13, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

### Tailing readers and capped collections

- **1, 2. A tailable cursor with read concern `majority` or `snapshot` is closed as soon as it has caught up**, without an error. The reader never sees another document. If `majority` is the server's default
  (`setDefaultRWConcern`), that is so for every tailing reader. MongoDB keeps it open. Probably because
  such a read makes a list of its documents first (`order_seen`, called by `Cursor::open` in `src/engine/exec/cursor.rs`) and ends with that list. That is from reading the code and not tried.
- **3. `collMod` with `cappedSize` or `cappedMax` ends all tailing readers** with 175, "collection dropped". PyMongo takes that as the end of the cursor, without an error, so a reader that doesn't open a new one stops silently.
  In MongoDB they read on. `limit` in `src/storage/store/change.rs` replaces the collection by a new one (`move_to`), and the cursors hold the old one.
- **4. No `delete` events for documents that a capped collection lets go of.** MongoDB 9 puts them into the oplog and into change streams. A copy that is fed by a stream keeps them for ever here. It is on purpose
  (`evict` in `src/storage/store/write.rs` hides them from the oplog), but no document says so.
- **5. `convertToCapped` and `cloneCollectionAsCapped` lose `max`** when the collection was capped already. MongoDB keeps it. `convert` in `src/commands/upkeep.rs` passes 0.
- **6. `cloneCollectionAsCapped` leaves out a document that is larger than the new size by itself.** MongoDB keeps it, as `convertToCapped` does on both.
- **7. A tailable cursor ignores `hint: {$natural: -1}`** and reads forwards. `src/commands/cmd/find.rs` overwrites the hint.

### Slow queries

- **8. An `$or` with a sort reads and sorts every match**, even if an index gives each branch in the order of the sort. This is how a queue with leases takes its next job:
  `{$or: [{state: "queued"}, {state: "running", lease: {$lt: now}}]}`, sorted by `{prio: -1, _id: 1}`, with an index on `{state: 1, prio: -1, _id: 1}`. MongoDB merges the branches (`SORT_MERGE`) and reads 1 document,
  KalkiDB all: 100,000 in 14 ms, 200,000 in 33 ms. It grows with the queue, and workers that disturb each other do it again. In the benchmark, with 200,000 jobs waiting, one worker takes 29 jobs a second instead of 516. *Fixed since:* of the branches with that order only the first
  ones are read, and the other, which has few, is read whole. Eight workers take about 6,000 jobs a second.
  `$in` on two states is fast on both.
- **9. A condition on an array that every branch of an `$or` shares** is not used when a wider one stands beside it: `{"buf.ms": {$gt: 10}, $or: [{"buf.ms": {$gt: 9900}, dev: 1}, {"buf.ms": {$gt: 9900}, s: 2}]}` reads 99,890
  documents instead of 990. A rare way to write it.

### Small

- **10.** A view may contain `$score`, `$scoreFusion` or `$rankFusion`, also inside `$lookup`, `$unionWith` and `$facet`. MongoDB refuses that with 167.
- **11.** `killCursors` on a cursor that waits in a `getMore`: that `getMore` answers 43, in MongoDB 237 (`CursorKilled`).
- **12.** `find` doesn't know `$_requestResumeToken` and `$_resumeAfter`.
- **13.** A tailable `find` with `batchSize: 0` on an empty log leaves a cursor open, which is the more useful answer. MongoDB gives a finished one.
- `corners.py` shows a few more: the words of error 136, a tailable `find` with `min` and a hint (291, MongoDB ignores them), `max: 2147483647` missing among the options after `cappedMax: -1`, and code 16410 instead of 12108712 for `$sort: {$natural: 1}` in `$scoreFusion`.

### No faults of KalkiDB

- How far an update of many documents came before one failed depends on the index that is read, as does which of two errors is reported, or whether a document that would fail is reached at all.
- `$vectorSearch` and `$search` are refused by both with the same error. "Similar titles" uses `$similarityCosine` and its kind.
- With step downs, MongoDB's tailing readers did not have the last entry of the log 2 seconds after it was written. KalkiDB's had it.
- MongoDB's `findAndModify` with a sort sometimes finds nothing though jobs are waiting, when several workers want the same one. KalkiDB's never did.

### What held

- `day.py`: about 20,000 answers in 9 runs, the same but for the words of one error. `fuzz.py`: about 240,000 answers in 17 runs, nothing but what is listed above and known differences.
- `files.py` and `player.mjs`: about 2,400 steps and 5,000 ranges, no difference and no wrong byte.
- `playlog.py`: about 90,000 answers in 55 runs. Leaving out what is listed above, only readers across a rename and back differ, which KalkiDB ends.
- `crowd.py`: no rule broken on KalkiDB in runs without faults, with 8 kills in 30 seconds and with 6 step downs in 20. No entry of the log was missed by a reader, no job done twice, no payout lost, no file damaged.
- `members.py`: the same log on all three members after every kind of change; readers on secondaries had an entry after 0.5 ms (median).
- `plans.py`: 3,600 pages with the same answers, 7.6 times as fast as MongoDB in all. 8 and 9 are the only kinds that read much more there.

## Benchmark

KalkiDB is faster in 24 of the 26 rows, mostly 1.3 to 3 times, and **13 to 18 times slower in taking jobs from the queue** (finding 8).

| Operation | Clients | MongoDB /s | KalkiDB /s | KalkiDB is | MongoDB median, 99% (ms) | KalkiDB median, 99% (ms) | Spread of rounds, M / K |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| load all data, documents | 4 | 185,394 | 281,987 | 1.5x as fast |  |  | 10% / 9% |
| build 22 indexes, runs | 1 | 0.24 | 1.44 | 6.1x as fast | 4,249, 4,249 | 697, 697 | 4% / 21% |
| open a video page (2 reads by id) | 16 | 26,033 | 37,242 | 1.4x as fast | 0.44, 4.25 | 0.33, 2.34 | 4% / 7% |
| browse a category with viewing rights | 16 | 10,098 | 29,673 | 2.9x as fast | 1.57, 2.07 | 0.51, 1.33 | 8% / 6% |
| continue watching | 16 | 35,722 | 77,028 | 2.2x as fast | 0.44, 1.15 | 0.14, 1.41 | 20% / 12% |
| save watch progress | 16 | 11,499 | 27,640 | 2.4x as fast | 1.18, 5.60 | 0.50, 1.75 | 0% / 4% |
| start a view (insert and count) | 16 | 5,364 | 14,578 | 2.7x as fast | 2.29, 20.3 | 1.03, 2.96 | 12% / 2% |
| write to the playback log (capped) | 16 | 28,451 | 70,465 | 2.5x as fast | 0.51, 1.60 | 0.16, 1.18 | 7% / 3% |
| read 1 MB of a video from GridFS | 16 | 2,844 | 3,553 | 1.2x as fast | 5.23, 13.7 | 4.07, 12.2 | 16% / 8% |
| upload 1 MB to GridFS | 4 | 386 | 768 | 2.0x as fast | 6.60, 71.1 | 5.06, 8.76 | 27% / 10% |
| take and finish a pipeline job | 8 | 89.2 | 6.97 | **12.8x slower** | 21.5, 42.6 | 617, 4,081 | 5% / 32% |
| one worker alone: a pipeline job | 1 | 516 | 28.6 | **18.1x slower** | 1.99, 3.00 | 34.7, 39.4 | 3% / 15% |
| pay a creator (transaction) | 16 | 6,374 | 13,715 | 2.2x as fast | 2.26, 8.74 | 0.96, 6.07 | 8% / 1% |
| search by text with rights | 16 | 26.0 | 180 | 6.9x as fast | 568, 767 | 83.7, 200 | 10% / 10% |
| similar titles (128 numbers each) | 8 | 202 | 386 | 1.9x as fast | 39.2, 49.7 | 24.7, 26.6 | 7% / 1% |
| search by text and similarity | 8 | 14.2 | 43.3 | 3.1x as fast | 552, 619 | 179, 288 | 11% / 6% |
| watched together | 8 | 4.05 | 12.0 | 3.0x as fast | 1,696, 2,462 | 636, 956 | 25% / 4% |
| taste of a user | 8 | 36.4 | 48.0 | 1.3x as fast | 212, 246 | 164, 244 | 8% / 2% |
| retention of a video | 8 | 2,887 | 4,699 | 1.6x as fast | 2.36, 8.11 | 1.36, 8.45 | 11% / 5% |
| stalls by device | 4 | 4.95 | 12.1 | 2.4x as fast | 355, 1,473 | 161, 1,208 | 43% / 5% |
| views by day and region | 4 | 6.45 | 19.7 | 3.1x as fast | 324, 1,542 | 112, 692 | 19% / 10% |
| a creator's month | 8 | 489 | 1,583 | 3.2x as fast | 16.0, 31.1 | 4.99, 10.0 | 8% / 2% |
| people watching at once | 4 | 0.78 | 3.58 | 4.6x as fast | 1,180, 5,369 | 488, 3,324 | 22% / 46% |
| change a creator's viewing rights | 8 | 924 | 2,125 | 2.3x as fast | 7.60, 22.4 | 3.25, 10.5 | 16% / 5% |
| roll up a day ($merge) | 4 | 20.1 | 114 | 5.7x as fast | 209, 312 | 29.2, 98.2 | 5% / 25% |
| log entry reaches a tailing reader | 4 |  |  | 1.3x as fast | 0.21, 0.40 | 0.16, 0.33 |  /  |

| Memory and disk, MB | MongoDB | KalkiDB |
| --- | ---: | ---: |
| idle: own memory | 105 | 1.61 |
| idle: file pages mapped, which the system can take back | 84.7 | 9.80 |
| idle: disk | 201 | 0.28 |
| loaded: own memory | 1,495 | 70.5 |
| loaded: file pages mapped, which the system can take back | 87.2 | 1,035 |
| loaded: disk | 2,216 | 1,136 |
| end: own memory | 1,919 | 129 |
| end: file pages mapped, which the system can take back | 73.0 | 1,497 |
| end: disk | 8,473 | 8,129 |

- **How:** `bench/run.sh 3 6` on a 4-core machine with 16 GB. One server at a time, in a container of the same image with cores 0 and 1 and 4 GB; the load generator, with the official Go driver 2.11.0, had cores 2 and 3. Three rounds, each on
  an empty folder and with the order of the servers changed; the table has the medians. Each operation ran 6 seconds after 1.5 of warming up. The two rows about jobs come from three rounds of their own (`ONLY="pipeline job"`), because
  the first version of the load generator let a client stop when MongoDB found no job.
- **The same for both:** a replica set of one member with default settings, 22 indexes besides `_id`, and the same commands. Every write is confirmed with `{w: "majority", j: true}`, except those to the playback log with `{w: 1}`.
- **Data:** 20,000 videos with 128 numbers each, 500,000 views, 200,000 positions, 200,000 jobs, 50,000 users and 780 MB of video in GridFS.
- `bench/results` has the figures of each round, `python3 bench/report.py <folder>` makes the tables.
- KalkiDB was an ordinary `cargo build --release`, not the tuned build of the downloads.
- "Spread" is the distance between the best and the worst round. Rows with few operations a second are rough, above all "people watching at once".
- The more writes a server did in its time, the more it has on disk at the end. "Loaded" is the fair comparison. MongoDB keeps documents in a cache of its own, KalkiDB in the system's file cache; "own memory" doesn't count that.
- With one worker for the pipeline, nobody else disturbs it, so that row shows the query itself.
