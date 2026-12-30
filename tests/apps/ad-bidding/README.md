# A real-time ad bidding platform

Requests for ads are matched against thousands of targeting rules, bidders hold an auction, budgets and frequency caps are counted while many clients fight for them, late sales are attributed
to earlier clicks and views, events come in as mixed bulk writes, and campaign reports run beside it all. The same code runs on KalkiDB and on MongoDB, each a replica set of one member.

Run on 30 December 2026 with commit `6b9da90` (0.1.71, an ordinary release build), MongoDB 9.0.9, driver `mongodb` 8, on one machine with 4 cores. The numbers are those of that commit.

**All of these are fixed since** except 11 and 14, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

## What was found

No budget was overspent, no cap exceeded, and no auction, view or click was lost or counted twice, also not when the server was killed. `node repro.js` shows each numbered row on both servers, `node repro.js 1` only one.

### Serious

| | What | How to see it |
| --- | --- | --- |
| 1 | **`bulkWrite` can delete the wrong document.** An update with `constants: {k: 3}` comes before a delete whose filter uses `$$k`, and the command has `let: {k: 5}`. The delete must use 5, but uses 3, so `{x: 3}` is gone and `{x: 5}` still there. No error is given. The `update` and `delete` commands are right, and so are updates after it. Cause: `Change::read` in `src/commands/cmd/writes.rs` sets the known variables to the constants, and the delete in `src/commands/bulk.rs` (about line 225) reads its filter before they are set back, which the `delete` command does first | `node repro.js 1` |

### Slow

The answers are right. Counted on 60,000 documents.

| | What | KalkiDB | MongoDB | Where |
| --- | --- | ---: | ---: | --- |
| 2 | `$or` with an equality in `$expr` in one of its branches uses no index. The same `$expr` alone does | 60,000 read, 9.3 ms | 40 read, 0.5 ms | `src/engine/plan/either.rs` |
| 3 | A wildcard index isn't used for a place in an array: `{"freq.1.n": 777}` with an index on `freq.$**` | 60,000 read, 6.9 ms | 1 read, 0.28 ms | `src/engine/plan/wild.rs`, which leaves out paths with numbers |
| 4 | A `2dsphere` index over polygons: a document is read again for each of its keys that is found | 9,936 read, 14 ms | 459 read, 3 to 4 ms | geo scans |
| 15 | **Reports that run at once hold each other up.** Grouping by two fields (`_id: {d, c}`) with an accumulator that needs whole documents, such as `$topN`: alone 49 ms, four at once 194 ms on 4 cores. In a container with 2 cores two reports at once now and then took 900 ms instead of 120, with 4 times the processor time | 49 to 194 ms | 27 to 28 ms | `set_up_memory` in `src/base/sys/linux.rs` |

About 15: each group key grows a buffer with `realloc`, and glibc's allocator is limited to 4 arenas (`M_ARENA_MAX`), so the threads of two reports can share one and wait for its lock 15,000 times a second. With a limit of 64
the same program takes 52 ms for four at once. A buffer that is kept from row to row would avoid it without more arenas. `node crowd.js` shows it; it depends on which arenas the threads got, so not every start does.
The build for Alpine has another allocator and was not measured.

### Smaller

| | What | KalkiDB | MongoDB |
| --- | --- | --- | --- |
| 5 | A malformed statement in a transaction (an update without `u`, a wrong namespace number in `bulkWrite`) | ends the transaction | leaves it open, it can still commit |
| 6 | An unknown index as `hint` of an upsert in a transaction, when the collection doesn't exist | carries it out | error 2 |
| 7 | An update of a capped collection in a transaction that finds nothing | accepted | always error 263 |
| 8 | An unordered `bulkWrite` that is sent again after a lost answer | lists the operations out of order (`idx` 0, 2, 1) | in order |
| 9 | A capped collection drops its oldest document | no change event | a `delete` event |
| 10 | `findAndModify` with `$expr` in the filter and a positional projection (`"g.$": 1`) | carries it out | error 224 |
| 12 | `sort` with `multi: true` in a later statement of `update` | refuses the whole command, nothing changes | carries out the statements before it, then error 9 |
| 13 | A mistake in the filter and one in the update | names that of the filter | names that of the update |

Only the words differ: "Cannot use (or request) retryable writes with multi=true" lacks "(or request)" for `update`; a failed `$push` of an upsert says `{no id}` and not `{_id: 5}`; "Invalid $set :: caused by ::" is sometimes missing;
the text of `NoSuchTransaction`; `hexEncoded` in duplicate key errors for `_id` with a collation; which index is named when two unique ones are violated.

### Where MongoDB is the odd one

| | What |
| --- | --- |
| 11 | `findAndModify` whose positional projection fails (51246): MongoDB gives the error but has changed the document. KalkiDB takes the change back |
| 14 | `$rank` and `$denseRank` give equal values different ranks when a `$sort` by more fields follows the window: 1, 2, 3, 4 and not 1, 2, 2, 4. KalkiDB is right |

## How fast it is

**KalkiDB is faster in 14 of 16 operations: 1.2 to 7 times.** Two reports are slower, both because of 15. `./bench.sh 3` made these numbers, `node bench.js table bench-results.jsonl` shows them again.

| Operation | Clients | MongoDB, per second | KalkiDB, per second | KalkiDB is | MongoDB median / 99% (ms) | KalkiDB median / 99% (ms) | Spread of the ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Read one user | 16 | 25,701 | 31,079 | **1.21x faster** | 0.41 / 4.56 | 0.33 / 4.33 | 1.17 to 1.22 |
| Match a request against 20,000 rules | 8 | 31.8 | 221 | **6.97x faster** | 267 / 411 | 34.8 / 71.5 | 5.36 to 7.02 |
| Report: campaign board | 2 | 13.3 | 16.3 | **1.23x faster** | 150 / 175 | 72.0 / 354 | 1.19 to 1.90 |
| Report: pacing by hour with gaps filled | 2 | 7.88 | 12.0 | **1.52x faster** | 250 / 354 | 159 / 288 | 1.49 to 1.52 |
| Report: why auctions were lost | 2 | 11.9 | 77.0 | **6.48x faster** | 169 / 182 | 16.2 / 101 | 6.42 to 6.58 |
| Report: prices by device and country | 2 | 10.3 | 4.13 | **2.48x slower** | 196 / 210 | 192 / 1,049 | 0.37 to 0.91 |
| Report: reach and frequency | 2 | 15.5 | 7.38 | **2.10x slower** | 128 / 150 | 104 / 747 | 0.44 to 0.72 |
| Report: funnel with five parts | 2 | 3.75 | 4.25 | **1.13x faster** | 540 / 640 | 685 / 1,005 | 1.00 to 1.60 |
| Attribute late sales to clicks and views | 2 | 26.0 | 67.5 | **2.60x faster** | 70.1 / 202 | 26.8 / 84.4 | 2.48 to 2.65 |
| Whole auction: match, hold budget, count cap, record | 8 | 42.0 | 215 | **5.12x faster** | 182 / 347 | 35.7 / 73.9 | 4.95 to 6.56 |
| Hold budget, 16 clients on 4 campaigns | 16 | 5,803 | 27,242 | **4.69x faster** | 2.45 / 8.96 | 0.51 / 2.37 | 4.34 to 4.73 |
| Count a view against the frequency cap (upsert) | 16 | 8,489 | 34,432 | **4.06x faster** | 1.72 / 5.59 | 0.39 / 2.14 | 3.81 to 4.06 |
| Win in a transaction, 8 clients on 20 campaigns | 8 | 2,401 | 6,096 | **2.54x faster** | 2.41 / 16.4 | 0.72 / 10.6 | 2.35 to 2.61 |
| Record 100 impressions (insertMany) | 8 | 3,165 | 5,445 | **1.72x faster** | 1.96 / 11.8 | 1.12 / 7.30 | 1.56 to 1.79 |
| Count 50 events (bulk upserts) | 8 | 845 | 2,236 | **2.65x faster** | 8.01 / 35.6 | 3.47 / 8.42 | 2.65 to 2.75 |
| bulkWrite of 40 mixed operations, some refused | 8 | 839 | 3,032 | **3.61x faster** | 7.73 / 29.9 | 2.43 / 7.66 | 3.35 to 3.70 |

Times are the middle one of three rounds; the last column is the lowest and highest ratio of a round (below 1: KalkiDB is slower). A single run of a report has few samples, 30 to 120 in 8 seconds on most, so its 99% is close to its slowest.
The medians of the two slower reports are lower than or equal to MongoDB's; it is the runs that wait for each other that cost the time.

| Memory and disk, in MB | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Loading 302,400 documents with their indexes | 3.6 s | 2.5 s |
| Memory after the load | 532 | 45 |
| Disk after the load | 293, of which 200 journal | 116 |
| Documents after all operations | 2.09 million | 3.31 million |
| Memory at the end | 1,482 | 713, of which 85 its own and 628 pages of its files that the system can take back |
| Disk at the end | 612, of which 200 journal | 1,088 |

The operations run for a fixed time, so the faster database has written more by the end. Per document KalkiDB then takes more disk: about 340 bytes, MongoDB 210 without its journal.

**The same for both:** a new server for each round in a container with 2 cores and 4 GB, one server at a time and nothing else running, the clients on the other 2 cores, the same data and indexes, and `{w: "majority", j: true}`
for each write. Both were seen to call `fdatasync` for such writes. 1 second to warm up, then 4 seconds for each operation and 8 for a report. What only reads runs first, on the same 302,400 documents.
MongoDB has its default cache, 1.5 GB in such a container. The disk is a fast virtual one that answers `fdatasync` in 0.1 ms: on a slower one writes come closer together. Other machines give other numbers.

## What was run

| Program | What it does | Result |
| --- | --- | --- |
| `day.js` | a simulated day in lockstep: requests, auctions, late clicks and sales, reports. Answers, change events, indexes and stored documents are compared | 3 days, 29,000 answers: the same |
| `bulk.js` | random mixed bulk writes, plain, in transactions, and sent twice | 15 runs, over 100,000 answers: 1 and 5 to 13. It also shows ids that the servers make up for upserts, which always differ |
| `match.js` | random targeting queries while indexes come and go; `PLANS=1` compares the documents read | 6 runs, 18,000 answers: none wrong; 2 to 4 |
| `reports.js` | random reports and `$merge`/`$out` over the day's data | 3 runs, about 9,000 answers: none wrong; 14 |
| `rush.js` | 24 clients on few budgets and caps, beacons sent several times, audits in snapshots, a copy kept by a change stream; `KILL=4` kills the server four times | every rule held on both, nothing confirmed was lost |

## Running it

```bash
cargo build --release                      # or KALKIDB=<program>
cd tests/apps/ad-bidding && npm install    # Node.js 22 or later; MongoDB runs in Docker
./servers.sh start                         # MongoDB on port 27140, KalkiDB on 27141, data in /tmp/ad-bidding
node repro.js                              # the numbered differences; ends with 1 while there are any
node crowd.js                              # 15
node day.js 1 600                          # seed, requests
node bulk.js 5 20                          # seed, seconds; ALL=1 also shows the known differences
node match.js 5 20
node day.js 2 1500 && node reports.js 2 7 20   # the day's seed, seed, seconds
KILL=4 node rush.js kalkidb 25 24 2        # or mongodb; seconds, clients, seed
./servers.sh wipe
./bench.sh 3                               # starts its own servers; nothing else should run
```
