# A project tracker on MongoDB and KalkiDB

A multi-tenant tracker written with Mongoose 9: organizations with seats and roles, projects with custom fields, nested tasks, dependencies, sprints,
comments, history, time sheets, imports and dashboards. It has unique partial, multikey, wildcard, text and collation indexes, a `$jsonSchema` validator, a view and
transactions. `service.js` holds what its API would do and doesn't know which server it talks to; there is no web page or HTTP layer.

```bash
npm install
docker run -d --name mongo --network host mongo:9.0 --port 27117 --replSet rs0       # then rs.initiate(), with the member 127.0.0.1:27117
kalkidb --dbpath /tmp/kdata --port 27217 --replSet rs0                               # the same with 27217
node repro.js            # each finding below on its own
node workload.js 1 2500  # seeded: every step on both, every answer and then all data compared
node fuzz.js 1 1 45      # random queries, updates and reports over the data of workload 1. With SCALE=1 it reads scale.js's data and lists what is slower
node migrate.js          # validators, index changes, renames, views, capped and time series collections
node stress.js kalkidb 20 32 1   # 32 users at once and a change stream, then checks the tracker's rules. KILL="<command>" runs a command half way
node scale.js 60000      # 60,000 tasks and 180,000 events: pages and reports with times
```

`MONGODB` and `KALKIDB` set other addresses, with a `/?` in them. The programs drop databases named `tracker_*`, `fuzz*`, `stress_*`, `scale`, `admin_t` and `tracker_repro`.
`node show.js /tmp/diffs-1.json` prints where answers differ.

## Findings, 30 December 2026

KalkiDB at `88cfc91`, ordinary release build, and MongoDB 9.0.9, on 4 cores. `repro.js` with 100,000 documents.

**All of these are fixed since**, except 8 and the part of 6 about windows and views, which [compatibility.md](../../../docs/compatibility.md) explains. The numbers below are from before. `repro.js` shows
today's, and `tests/indexes/rightindex.py` keeps them so.

They had one cause: several places in the planner each had their own list of which conditions mean that a field is there, or null, and each list lacked something. Now `needs` in `src/storage/index/bounds.rs` and `implies` in
`src/engine/plan/conditions.rs` are the only ones. And plans were left out by rule where their cost could be compared.

**No wrong result, lost write or broken rule was found.** What was found are queries that don't use an index that fits, so they get slower as data grows.

| | Query | Documents read, MongoDB | KalkiDB | Queries a second, 32 clients, MongoDB | KalkiDB |
| --- | --- | ---: | ---: | ---: | ---: |
| 1 | `{org: 1, user: 7, deletedAt: null}` with a partial index on `{deletedAt: null}` | 20 | 50,000 | 8,654 | 782 |
| 2 | `{org: 1, $or: [{parent: 7}, {blockedBy: 9}]}` with an index on each field | 27 | 50,000 | 7,549 | 597 |
| 3 | `{custom: {}}` with a wildcard index on `custom.$**` | 0 | 100,010 | 16,176 | 548 |
| 4 | `{ext: {$ne: null}}` with a partial index on `{ext: {$exists: true}}` | 100 | 100,000 | 3,103 | 3,037 |
| 5 | `{'custom.risk': {$ne: null}}` with a wildcard index | 10 | 100,000 | 10,786 | 9,247 |

1. **A partial index on `field: null` is never used.** This is how soft delete is usually indexed. `implies` in `src/engine/plan/conditions.rs` leaves out null
   (`plain`), so that the filter `{deletedAt: null}` does not count as promising `{deletedAt: null}`. It is worst for writes and in transactions: with 100,000 documents,
   an import of 200 upserts by `{ext, deletedAt: null}` took 71 ms where MongoDB took 8 ms, and one read in a transaction 4.3 ms against 0.9 ms.
   The index still keeps values unique as it should.
2. **An `$or` is not considered once another field has an equality.** `among` in `src/engine/plan/choose.rs` calls `either` only when the best single index has no
   equality (`bound == 0`), whatever that index costs. In a multi-tenant application every query has `org: ...`, so the whole tenant is read. Putting the field into each branch helped:
   `{$or: [{org: 1, parent: 7}, {org: 1, blockedBy: 9}]}` reads 27.
3. An empty object equals nothing that the wildcard index is looked up for: the whole index and all documents are read.
4. and 5. `$ne: null` is not taken to mean that the field exists, though `$exists: true` is. Columns make up for it in simple reads, so the times are alike.

Smaller differences:

6. **Order of fields** when a stage writes over a field that was there and a `$project` follows: `[{$set: {pos: 1}}, {$set: {rank: 2}}, {$project: {pos: 1, rank: 1}}]` on `{rank: 5}` gives
   `pos, rank` in MongoDB and `rank, pos` in KalkiDB. With two `$setWindowFields` it is the other way round. Values are the same. `$set` behind the `$lookup` of a view shows it too.
7. `createCollection` with the name of a view and itself as its source fails with code 5 (cycle), in MongoDB with 48 (exists already).
8. `dbStats.objects` counts the measurements of time series collections, MongoDB their buckets.
9. The message of an index build that finds duplicates lacks "Index build failed: ...". Code and keys are the same.

No fault, but seen: when a command has several mistakes, or `$expr` fails for some documents, which one is reported (or whether that document is reached) can differ.

## What gave the same

- 4 runs of `workload.js`, about 18,500 steps: all answers, error codes and messages, and all documents down to the types of numbers, apart from the order of fields and once the last digit of a `$stdDevPop`,
  which depends on the order in which documents are read.
- About 10,000 random commands of `fuzz.js` in its final form (seeds 21 to 23), and more with earlier ones. What still differed had no one right answer: MongoDB, too, gave another one when it read in another order,
  or sort keys were equal.
- The 71 steps of `migrate.js`, apart from what 7 to 9 say, the order of options in a message, and how often `$indexStats` says that an index was used. MongoDB
  changes the order of fields in time series documents from run to run.
- `stress.js`: 16 to 48 users for 12 to 20 seconds, 3 times with `kill -9` half way: counters, numbers, paths, costs and dependencies held, no confirmed task was missing, and the change stream
  went on after the crash and gave the collection when replayed. (Two rules broke on both servers at first: the tracker needed a lock against write skew, which it now has.)
- `mongodump` and `mongorestore` from MongoDB to KalkiDB and back: 16 collections with options, indexes and documents.
- `scale.js`: of 34 pages and reports, 32 were 1.3 to 30 times as fast as on MongoDB (which had 2 of the 4 cores in that run). The two slower ones, 10.7 ms against 3.5 and 4.1, are finding 1.
