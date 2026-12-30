# A content management system on KalkiDB and MongoDB

Editors make their own content types here, as in Contentful or Strapi, so nobody knows beforehand which fields exist, what is in them or what will be asked:

- fields of any type, also mixed ones, with names like `price.eur`, `$ref`, `größe`, `a.` or an empty one; fields are added, renamed and converted while there is content
- a validation rule per type, made from its fields and changed all the time, with a list of the entries that no longer fit
- wildcard, partial, sparse, text and many overlapping indexes; filters that are put together from what a user clicks
- drafts, revisions with a comparison and a way back, publishing at once or at a set time, in a transaction
- translations with fallbacks (`de-AT`, then `de`, then `en`), references followed several levels deep, a tree of pages, views, facets, search and reports

```bash
pip install pymongo && cargo build --release
python3 servers.py                  # MongoDB 9.0.9 on 27317 and KalkiDB on 27318, both empty replica sets of one member
python3 repro.py                    # each difference below, alone; python3 repro.py 1 2 for only these
```

| Program | What it does |
| --- | --- |
| `cms.py` | the application |
| `lockstep.py [seed] [steps]` | a newsroom at work, the same steps on both servers; every answer and at the end every document is compared |
| `fuzz.py [find\|update\|rules\|names\|joins\|events\|specs] [seed]` | random filters, updates, rules, joins and index options on mixed content |
| `live.py kalkidb\|mongodb [seconds] [editors] [kills]` | many editors, a scheduler, changing rules and indexes and a mirror fed by change events, with `kill -9`; then the rules of the application are checked |
| `bench.py` | the benchmark below |
| `repro.py` | each difference below |

## What was found on 30 December 2026

KalkiDB at commit `6b9da90`, an ordinary release build, against MongoDB 9.0.9. **All of these are fixed since** except 10, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

| | What | How bad |
| --- | --- | --- |
| [1](#1-a-partial-index-for-one-type-of-number-hides-documents) | A partial index for one type of number hides documents | **wrong answers, second copies** |
| [2](#2-lookup-with-a-computed-value-reads-the-whole-collection) | `$lookup` with a value computed from `let` reads the whole collection | **slow, the more the larger** |
| [3](#3-and-4-indexes-on-a-position-in-an-array), 4 | Indexes on a position in an array take and refuse other documents | medium |
| [5 to 11](#5-to-11-small-ones) | Rules, index options, error cases | small |

### 1. A partial index for one type of number hides documents

`repro.py 1`

The index is `{sku: 1}` with `partialFilterExpression: {sku: {$type: "int"}}`. The documents hold 5 as a long, as a decimal and in a list, and 7 as a double.

| | MongoDB | KalkiDB |
| --- | --- | --- |
| `find({sku: 5})` | 3 documents | 1 |
| `find({sku: {$in: [5, 7]}})` | 4 | 1 |
| `updateOne({sku: 7}, {$inc: {n: 1}}, {upsert: true})` | changes the one that is there | **stores a second one** |
| `deleteMany({sku: 5})` | deletes 3 | deletes 1 |

An equality also finds the same number stored as another type, but the index holds only one type, so it may not be used for it. The same happens with `long`, `double`,
`decimal` and lists of them such as `["int", "double"]`, and with compound and wildcard partial indexes. Ranges, `$type: "number"` and types that are no numbers are right.

**Where:** `narrower` in `src/engine/plan/conditions.rs`. Its closure `value` asks whether the *query's* number is of the type (`want.test(&h.el())`). The line for ranges further down leaves
numbers out for this reason (`class(h.t) != 10`), the ones for `Eq` and `In` do not. The code before PR 274 had the same rule.

### 2. `$lookup` with a computed value reads the whole collection

`repro.py 2`

`{$lookup: {from, let: {ids: "$ids"}, pipeline: [{$match: {$expr: {$in: ["$_id", {$ifNull: ["$$ids", []]}]}}}], as}}`, for 5 documents in a collection of 50,000:

| Right side of the comparison | MongoDB | KalkiDB |
| --- | ---: | ---: |
| `$eq` with `"$$own"`, for comparison | 0.41 ms | 0.15 ms |
| `$eq` with `{$toObjectId: "$$to"}` | 0.45 ms | 39.7 ms |
| `$in` with `{$ifNull: ["$$ids", []]}` | 0.44 ms | 23.2 ms |
| `$eq` with `{$add: ["$$n", 1]}` | 0.45 ms | 37.0 ms |

The time grows with the collection: 0.7, 6.4 and 29 ms at 2,000, 20,000 and 100,000 documents. `$toString`, `$first`, `$cond`, `$concatArrays`, `["$$a", "x"]`, `$or` and ranges are the same.
A variable alone, or a path in it, is fast, and so is `let` of `find`, `aggregate` and `update`. References kept as text, and lists that may be missing, make this a common way to write a join. In
the benchmark it makes the page with references 70 to 80 times slower than on MongoDB.

**Where, most likely:** `src/pipeline/stages/lookup.rs` puts the variables in (`bind`) for each document, but what is computed from them seems not to be worked out to a constant before the plan is chosen.
This was read from the code and the times, not proven. **Until then:** `localField` and `foreignField`, or computing the value in a `$set` before the `$lookup`.

### 3 and 4. Indexes on a position in an array

`repro.py 3 4`

| Index | Document | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| `{"a.0": 1, b: 1}` | `{a: [[1, 2]], b: [1]}` | error 171, parallel arrays | stored |
| `{d: 1, "f.d.0": 1}` | `{d: [null], f: {d: [-1, 2]}}` | error 171 | stored |
| `{"a.0.b": 1, a: 1}` | `{a: [[["x"], [1]]]}` | stored | **error 171** |
| `{"a.b": 1, "a.0.b": 1}` | `{a: [{b: [1, 2]}]}` | stored | **error 171** |
| `{"a.0": "hashed"}` | `{a: [1, 2]}` | error 16766 | stored |

The third and fourth refuse content that MongoDB takes. The text of the error is odd there too (`[a] [\u0000]`). Queries on the documents that only KalkiDB takes were answered as without the index.

**Where:** `src/language/joint.rs` (`follow`, `go`) and the check for hashed indexes in `src/storage/index.rs`.

### 5 to 11. Small ones

| `repro.py` | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| 5 | `createIndexes` with `default_language: {x: 1}` on an ordinary index | error 14 | builds it |
| 6 | An expression with a constant that fails, where it is never reached: `$setField` on a missing object | `null` | error 40390 |
| 7 | `arrayFilters: [{x: {$all: []}}]` | error 9 | accepted, changes nothing |
| 8 | Rule `{$sampleRate: 1}` | accepted | error 3040500 |
| 8 | `$jsonSchema` with `dependencies: {title: "x"}` (or `description`) | accepted | error 14 |
| 9 | A view with `$text` over a collection that does not exist | error 27 | no documents |
| 10 | Change event of an update that turns `_id` 0 into 0.0 | `documentKey` has the old one | the new one |
| 11 | `$project: {f: "$$REMOVE"}`, then `$set` of `a` and `f.b` | `f` keeps its place, before `a` | `f` comes after `a` |

When one command has several mistakes, KalkiDB sometimes tells another one of them, for example a missing array filter where MongoDB tells of paths in conflict. The words of some errors for index options differ. An `$and` of a
`$jsonSchema` that nothing can match and a `$near` without an index is error 291, and no documents on MongoDB. These are not in `repro.py`.

### No fault of KalkiDB

- With a wildcard index, `{d: {$exists: true}}` misses `{d: {"x.y": 1}}` on both servers.
- `$lookup` followed by `$graphLookup` or `$unwind` turns a MinKey or MaxKey into `{"": MaxKey}` on MongoDB.
- MongoDB refuses to write a field with a letter such as `名` under a `$jsonSchema` with `patternProperties: {".": ...}`, since its regular expression fails (12407700).
- MongoDB takes a rule for a field named `.` for one of the field with the empty name, and refuses good content. For a rule on the field with the empty name, its `errInfo` shows the whole document.
- MongoDB fails with 40353 when a field name ends with a dot and there is a wildcard index.
- For some filters on a position in nested arrays MongoDB answers differently with and without an index; KalkiDB always as without.

`lib.py` and `lockstep.py` leave these out as far as they can. What is left of them is printed as a difference.

### What held

- `lockstep.py`: 8 runs, up to 3,000 steps and 5,358 commands on each server. All that differed was one of MongoDB's own faults above and the order of facets that sort the same; one run drifted apart after MongoDB refused good content.
- `fuzz.py`: about 35 runs, most of them with 3,000 to 6,000 commands on each server. All differences are above.
- `live.py`: 12 seconds with 12 editors, and 20 seconds with 16 editors while KalkiDB was killed 3 times with `kill -9`. No confirmed edit was lost and no version was missing, no job ran twice, what was published matched its version, strict rules held, indexes and scans gave the same counts, `validate` found
  nothing, and the mirror was the same as the collection. MongoDB held too in 8 seconds, without being killed.

## Benchmark

KalkiDB is faster in 19 of 20 operations and in the 3 large ones. The one exception is the page with references, 70 to 80 times slower because of [finding 2](#2-lookup-with-a-computed-value-reads-the-whole-collection).

```bash
for d in mongodb kalkidb; do env SECONDS=1.5 python3 bench.py $d bench.jsonl 50000 3; done; python3 bench.py table bench.jsonl
```

- **Machine:** 4 cores and 15 GB in the cloud. One server at a time, on 2 cores with a limit of 4 GB; the clients (Python processes) on the other 2 cores. MongoDB got a cache of 1.5 GB, what it takes by itself with 4 GB.
- **Data:** 50,000 entries in 6 languages with their revisions, published copies and jobs, 159 MB, made from the same random numbers; the same indexes and rules.
- **Writes:** `{w: "majority", j: true}` on both, a replica set of one member.
- **Runs:** 3 of each, 1.5 seconds, or 3 for the slow ones. The tables show the median of the 3 runs. Created entries are removed after each run, so that the faster server does not have more to read.
- The fastest operations are held back by the clients, not the servers: at 20,000 a second and more the real distance may be larger.
- Where fewer than about 30 operations a second are done, a run has fewer than 100 of them, and the 99th percentile is about the slowest one.
- "Take a scheduled job" is there twice. The index is on state and time; MongoDB sorts all 10,000 that wait when `_id` is in the sort too, KalkiDB only those with the same time. So the 150 times are about that one case, and the fair figure for a queue is the 4.6 times.

### 8 clients

| Operation | MongoDB ops/s | KalkiDB ops/s | KalkiDB is | MongoDB median / p99 ms | KalkiDB median / p99 ms | ops/s in each run, MongoDB; KalkiDB |
| --- | ---: | ---: | --- | ---: | ---: | --- |
| page with references, 3 levels | 1,817 | 23.2 | 78.2x slower | 4.25 / 8.06 | 298 / 1,085 | 1,812, 1,817, 1,817; 18.2, 27.0, 23.2 |
| page by its address | 20,734 | 23,031 | 1.1x faster | 0.38 / 0.80 | 0.35 / 0.66 | 20,734, 20,937, 20,500; 23,435, 22,757, 23,031 |
| filter: brand and rating | 1,784 | 8,321 | 4.7x faster | 4.36 / 11.1 | 0.94 / 1.58 | 1,784, 1,984, 1,691; 7,896, 8,321, 8,440 |
| filter: one of several fields | 1,607 | 6,820 | 4.2x faster | 5.04 / 10.00 | 1.18 / 1.78 | 1,607, 1,659, 1,538; 6,709, 6,826, 6,820 |
| filter: mixed values of a size | 69.9 | 553 | 7.9x faster | 114 / 142 | 12.7 / 36.7 | 69.9, 76.0, 68.2; 177, 596, 553 |
| filter: field with a dot in its name | 55.1 | 166 | 3.0x faster | 131 / 227 | 46.3 / 81.0 | 56.8, 55.1, 52.9; 182, 166, 147 |
| facets of a type | 112 | 222 | 2.0x faster | 70.6 / 101 | 35.4 / 64.4 | 112, 113, 97.0; 225, 222, 205 |
| full text search | 3.56 | 19.4 | 5.4x faster | 2,319 / 2,419 | 413 / 561 | 3.58, 3.56, 3.24; 21.2, 19.4, 17.5 |
| newest entries through a view | 14.2 | 44.2 | 3.1x faster | 562 / 624 | 177 / 287 | 14.9, 14.2, 13.6; 45.5, 44.2, 40.6 |
| who refers to an entry | 21,496 | 24,148 | 1.1x faster | 0.37 / 0.72 | 0.33 / 0.66 | 21,604, 21,496, 21,223; 24,185, 24,148, 23,959 |
| edit a field, keep the version | 2,945 | 5,737 | 1.9x faster | 2.40 / 12.3 | 1.37 / 2.16 | 2,945, 3,031, 2,833; 5,737, 5,957, 5,425 |
| edit a field with a dot in its name | 2,956 | 5,801 | 2.0x faster | 2.49 / 6.95 | 1.35 / 2.14 | 2,967, 2,956, 2,632; 5,801, 6,449, 5,711 |
| edit blocks in a list | 5,938 | 13,385 | 2.3x faster | 1.21 / 5.26 | 0.58 / 1.06 | 5,938, 5,941, 5,438; 13,385, 13,677, 12,995 |
| translate a field | 2,980 | 5,761 | 1.9x faster | 2.32 / 14.0 | 1.36 / 2.18 | 3,079, 2,827, 2,980; 5,761, 5,874, 5,344 |
| create an entry | 2,683 | 5,414 | 2.0x faster | 2.72 / 13.7 | 1.45 / 2.38 | 2,683, 2,776, 2,555; 5,414, 5,546, 5,217 |
| publish in a transaction | 1,310 | 2,948 | 2.2x faster | 5.46 / 33.1 | 2.67 / 4.07 | 1,353, 1,310, 1,307; 2,920, 2,963, 2,948 |
| take a scheduled job, by time | 4,388 | 19,986 | 4.6x faster | 1.75 / 3.66 | 0.37 / 0.86 | 5,401, 4,388, 2,541; 19,637, 19,986, 20,144 |
| take a scheduled job, by time and _id | 134 | 20,046 | 149.6x faster | 60.2 / 84.4 | 0.37 / 0.82 | 151, 134, 124; 20,466, 20,046, 19,429 |
| report: what is not translated | 11.7 | 16.8 | 1.4x faster | 688 / 768 | 484 / 640 | 11.7, 11.8, 11.5; 17.1, 16.8, 16.4 |
| dashboard of all entries | 81.7 | 341 | 4.2x faster | 98.8 / 140 | 22.6 / 53.0 | 84.5, 81.7, 78.6; 341, 345, 335 |

### 1 client

| Operation | MongoDB ops/s | KalkiDB ops/s | KalkiDB is | MongoDB median / p99 ms | KalkiDB median / p99 ms | ops/s in each run, MongoDB; KalkiDB |
| --- | ---: | ---: | --- | ---: | ---: | --- |
| page with references, 3 levels | 761 | 11.0 | 69.2x slower | 1.32 / 2.03 | 87.8 / 212 | 761, 761, 748; 11.3, 10.3, 11.0 |
| page by its address | 7,090 | 9,447 | 1.3x faster | 0.14 / 0.19 | 0.10 / 0.13 | 6,994, 7,214, 7,090; 9,447, 9,452, 9,374 |
| filter: brand and rating | 718 | 2,687 | 3.7x faster | 1.37 / 1.81 | 0.37 / 0.43 | 718, 822, 694; 2,401, 2,687, 2,781 |
| filter: one of several fields | 700 | 2,334 | 3.3x faster | 1.42 / 1.72 | 0.42 / 0.51 | 700, 730, 643; 2,130, 2,334, 2,430 |
| filter: mixed values of a size | 30.6 | 231 | 7.5x faster | 31.8 / 37.0 | 4.28 / 5.38 | 30.6, 39.8, 29.8; 97.0, 262, 231 |
| filter: field with a dot in its name | 27.5 | 69.3 | 2.5x faster | 36.2 / 41.7 | 14.7 / 16.3 | 27.5, 27.9, 26.2; 60.0, 74.4, 69.3 |
| facets of a type | 57.6 | 112 | 1.9x faster | 17.4 / 20.4 | 8.77 / 10.1 | 59.8, 57.6, 52.8; 112, 114, 104 |
| full text search | 1.78 | 9.89 | 5.6x faster | 564 / 568 | 101 / 107 | 1.86, 1.78, 1.72; 10.8, 9.89, 9.13 |
| newest entries through a view | 7.83 | 24.2 | 3.1x faster | 128 / 130 | 40.8 / 46.6 | 8.28, 7.83, 7.38; 24.4, 24.2, 22.2 |
| who refers to an entry | 6,820 | 9,706 | 1.4x faster | 0.14 / 0.20 | 0.10 / 0.13 | 6,820, 6,832, 6,541; 9,712, 9,706, 9,686 |
| edit a field, keep the version | 688 | 1,653 | 2.4x faster | 1.16 / 2.43 | 0.58 / 0.93 | 688, 724, 677; 1,653, 1,799, 1,538 |
| edit a field with a dot in its name | 613 | 1,639 | 2.7x faster | 1.69 / 2.74 | 0.59 / 0.92 | 613, 610, 622; 1,639, 1,937, 1,613 |
| edit blocks in a list | 1,641 | 4,395 | 2.7x faster | 0.47 / 1.65 | 0.26 / 0.46 | 1,120, 1,641, 1,669; 3,574, 4,617, 4,395 |
| translate a field | 717 | 1,650 | 2.3x faster | 1.14 / 2.47 | 0.59 / 0.90 | 738, 644, 717; 1,611, 1,766, 1,650 |
| create an entry | 579 | 1,612 | 2.8x faster | 1.80 / 8.41 | 0.59 / 0.93 | 579, 619, 480; 1,612, 1,710, 1,588 |
| publish in a transaction | 365 | 1,045 | 2.9x faster | 2.64 / 10.3 | 0.97 / 1.32 | 349, 365, 377; 954, 1,045, 1,118 |
| take a scheduled job, by time | 1,410 | 5,728 | 4.1x faster | 0.74 / 1.41 | 0.16 / 0.30 | 1,410, 1,526, 1,006; 5,728, 5,713, 5,737 |
| take a scheduled job, by time and _id | 70.4 | 5,679 | 80.7x faster | 14.0 / 16.7 | 0.17 / 0.30 | 77.8, 70.4, 56.1; 5,703, 5,679, 5,606 |
| report: what is not translated | 6.16 | 8.77 | 1.4x faster | 162 / 165 | 114 / 116 | 6.27, 6.16, 5.92; 9.06, 8.77, 8.77 |
| dashboard of all entries | 32.9 | 166 | 5.0x faster | 30.9 / 32.7 | 5.75 / 6.83 | 39.4, 32.9, 30.7; 166, 167, 161 |

### Single large operations, median of 3

| Once | MongoDB ms | KalkiDB ms | KalkiDB is |
| --- | ---: | ---: | --- |
| build a wildcard index | 1,760 | 315 | 5.6x faster |
| add a field to a fifth of all entries | 563 | 400 | 1.4x faster |
| new rule and look for what breaks it | 39.0 | 34.1 | 1.1x faster |

### Memory and disk

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Loading 50,000 entries | 10 s | 5 s |
| Memory after loading | 741 MB | 106 MB |
| Disk after loading, the whole data folder with logs | 449 MB | 200 MB |
| of it documents, as `dbStats` tells | 56 MB | 164 MB |
| of it indexes, as `dbStats` tells | 137 MB | 84 MB |
| Memory at the end | 1,488 MB | 1,002 MB |
| Disk at the end | 835 MB | 1,018 MB |

The runs have a set time, so KalkiDB made about twice as many writes, and its history is larger at the end. The disk after loading is the one to compare.
`bench.jsonl` has every single run.
