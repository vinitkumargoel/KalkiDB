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

KalkiDB at commit `6b9da90`, an ordinary release build, against MongoDB 9.0.9. Nothing was changed in KalkiDB: all of these are open.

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
the benchmark it makes the page with references 80 times slower than on MongoDB.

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

<!-- benchmark -->
