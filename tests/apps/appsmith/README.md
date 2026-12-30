# Appsmith, unmodified

[Appsmith](https://github.com/appsmithorg/appsmith) is a builder for internal tools, one of the largest open source products that keep everything in MongoDB. These scripts run its official
image, v2.8.4, on KalkiDB and on MongoDB 9.0.9 and compare them. Its source is not copied here. Measured on 30 December 2026 on 4 cores with 16 GB, with an ordinary release build of KalkiDB `6b9da90`.

It was picked because it differs from Rocket.Chat, the product of the round before: a Java server with MongoDB's **reactive** driver and Spring Data, not Node.js. It has few but large documents (a page is one
document, 85 KB on average here, always written whole), filters nested six deep, 11 overlapping indexes on one collection, long transactions (import, clone, restore), and 150 migrations.
It is also a client of its customers' own databases, with a MongoDB connector of its own.

## New finding

**All of these are fixed since**; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

**1. A regular expression on an indexed field reads every document, where MongoDB tests it on the keys.** The answers are right, only slow. [`repro/index_regex.py`](repro/index_regex.py) shows it; it ends with 1 while the fault is there.

| 20,000 documents of 5 KB with 40 fields, 20 match `/.*App 0007.*/i` on `name` | Documents read, MongoDB | KalkiDB | ms, MongoDB | KalkiDB |
| --- | ---: | ---: | ---: | ---: |
| no index | 20,000 | 20,000 | 5.7 | 0.7 |
| index on `{name: 1, deleted: 1}` | 20 | 20,000 | 6.2 | 1.9 |
| the same, with Appsmith's "not deleted" (`$or` on `deleted`, and `deletedAt: null`) and a sort | 20 | 20,000 | 7.3 | **17.1** |
| `{ws: 2, name: /…/}`, index on `{ws: 1, name: 1}` or on `{ws: 1, "in.name": 1}` | 20 | 4,000 | 1.7 | 1.1 to 1.2 |

- In Appsmith this is the search box. With 10,000 applications it is the only operation that is slower than on MongoDB: 135 searches a second against 172 through Appsmith, and 13 to 14 ms against 6 to 12 ms for the query on applications alone.
- **The index makes it worse than none:** with `hint({$natural: 1})` the same query takes KalkiDB 2 ms instead of 14. So there are two things to mend: test the condition on the key before the document is read, and
  don't prefer an index whose bounds are everything to the scan by [columns](../../../docs/columns.md).
- Also `/^\QApi1\E$/i` and `/^App 00.7/`: whatever the bounds don't settle is asked of the documents.
- Likely cause: `reach` in `src/engine/plan/reach.rs` gives `on_key` only conditions that name a field **after** the last bounded one (`later.iter().skip(1)`), as if the bounds always settled that field.
  For a regular expression they don't. It also leaves out dotted fields (`p.segs.len() == 1`). `$not` and `$nin` on a later field are tested on the keys already (seen in `explain`).

**2. Conditions that exclude each other are not noticed without an index** (small). `{$and: [{a: "JS"}, {a: {$ne: "JS"}}]}` reads the whole collection, where MongoDB answers from the plan (`EOF`). Seen with random queries, not in Appsmith.

No wrong answer, no lost write, no error that MongoDB does not give too. No fault of round one came back in what was run here.

## What was the same

| Check | Result |
| --- | --- |
| The server's own tests | 2,874 tests, and the same ones fail on both: 1 asks for MongoDB 7.0.34 by name and 1 needs a file outside the server's folder. (31 tests about Git failed at first because of the test machine's own Git settings, and passed without them.) A 2,875th, an integration test that is not part of the normal run, also fails on both: it can't import its application |
| The tests of its MongoDB connector | 227 tests, the same 3 fail on both: they expect the words of MongoDB 4.4's errors |
| Every command of the live server sent to both: first start with all migrations, then each operation of `ops.py` | 8,544 commands. 6 answers had another order of documents, which MongoDB leaves open; no other difference |
| 111 kinds of read on a database of 5,000 users, 60,000 queries and 10,000 pages | the same answers, 36 ms in all against 47 ms. Only finding 1 read more |
| `fuzz.py`: 13,900 random reads, updates and reports of Appsmith's shape, 3 seeds | the same answers and the same data afterwards |
| `load.py`: 8 people for 20 s, `kill -9` of the database in the middle, 4 times, on KalkiDB | all that was confirmed was there, 0 to 2 requests failed each time. Not run on MongoDB |
| `shared.py`: 8 people change one application at once | the same kinds of write conflicts, and no damage, on both. Appsmith does not retry them, so people see errors: 16 and 18% of the operations on KalkiDB, 15 and 17% on MongoDB. KalkiDB got about a quarter more done. Now and then a clone gets no answer in 10 s, on both |

## Benchmarks

Each database alone on cores 0 and 1 with 4 GB of memory, the client on cores 2 and 3; the same data and indexes, default settings of both, so each write waits for the disk (`w: "majority"`). Median of three rounds in changing order.
The raw numbers are in [`results`](results).

### The database alone: the commands that Appsmith sends, by 32 connections

A Go program ([`dbload`](dbload/main.go)) sends the main commands of each operation, with Appsmith's filters and documents. An operation is 1 to 19 commands. **KalkiDB could do more:** it used 1.0 to 1.5 of its 2 cores where that was looked at, probably because the client was the limit, while MongoDB used all of its own.

| Operation | MongoDB per second | KalkiDB per second | KalkiDB is | MongoDB median / 99th, ms | KalkiDB median / 99th, ms | Rounds, KalkiDB to MongoDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| sign-in check | 10,769 | 16,982 | 1.6 times as fast | 2.8 / 9.0 | 1.4 / 8.5 | 1.5 to 1.7 |
| home page | 13,152 | 22,422 | 1.7 times as fast | 2.3 / 7.5 | 1.0 / 7.3 | 1.6 to 1.8 |
| open the editor | 2,672 | 4,425 | 1.7 times as fast | 10.8 / 24.3 | 4.2 / 23.7 | 1.6 to 1.7 |
| load one page | 15,173 | 18,113 | 1.2 times as fast | 1.3 / 10.8 | 0.92 / 10.9 | 1.2 to 1.2 |
| save a page | 1,437 | 1,994 | 1.4 times as fast | 17.9 / 55.9 | 10.7 / 54.9 | 1.3 to 1.4 |
| save a query | 6,158 | 16,347 | 2.7 times as fast | 4.7 / 14.8 | 1.4 / 9.7 | 2.6 to 2.8 |
| publish | 1,840 | 2,997 | 1.6 times as fast | 14.9 / 50.2 | 9.1 / 28.1 | 1.6 to 1.6 |
| import and delete an app | 500 | 1,042 | 2.1 times as fast | 49.8 / 136 | 26.0 / 64.5 | 1.8 to 2.1 |
| search by name | 119 | 138 | 1.2 times as fast | 208 / 482 | 221 / 275 | 1.1 to 1.2 |
| report over all queries | 45.4 | 7,951 | 175.1 times as fast | 577 / 1,052 | 2.9 / 15.9 | 159.8 to 183.2 |

"Report over all queries" is a `$group` over 60,000 documents, which KalkiDB answers from [columns](../../../docs/columns.md). With 8 others writing to the same collection it was 2,644 against 41.5 a second, 64 times as fast (one run).

### One connection

| Operation | MongoDB per second | KalkiDB per second | KalkiDB is | MongoDB median / 99th, ms | KalkiDB median / 99th, ms | Rounds, KalkiDB to MongoDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| sign-in check | 2,659 | 4,874 | 1.8 times as fast | 0.35 / 0.66 | 0.18 / 0.53 | 1.8 to 1.9 |
| home page | 3,532 | 5,655 | 1.6 times as fast | 0.27 / 0.48 | 0.16 / 0.37 | 1.6 to 1.6 |
| open the editor | 852 | 1,502 | 1.8 times as fast | 1.1 / 4.1 | 0.55 / 4.0 | 1.8 to 1.8 |
| load one page | 4,992 | 7,538 | 1.5 times as fast | 0.17 / 1.1 | 0.10 / 1.0 | 1.5 to 1.6 |
| save a page | 337 | 792 | 2.3 times as fast | 3.0 / 10.1 | 1.0 / 6.1 | 2.2 to 2.6 |
| save a query | 1,274 | 3,874 | 3.0 times as fast | 0.61 / 1.6 | 0.24 / 0.44 | 2.7 to 3.0 |
| publish | 441 | 1,030 | 2.3 times as fast | 2.0 / 6.7 | 0.87 / 4.6 | 2.2 to 2.4 |
| import and delete an app | 168 | 368 | 2.2 times as fast | 5.4 / 22.1 | 2.4 / 10.0 | 2.1 to 2.3 |
| search by name | 84.0 | 71.5 | 1.2 times slower | 11.1 / 21.8 | 13.7 / 17.0 | 0.5 to 1.0 |
| report over all queries | 24.0 | 3,180 | 132.5 times as fast | 41.3 / 42.8 | 0.30 / 0.45 | 121.7 to 140.0 |

The search was measured again on its own, three times each: 59 to 74 a second against 81 to 88, 1.2 to 1.4 times slower.

### Through Appsmith's web API, 8 people at once

Appsmith itself is the limit here: by MongoDB's profiler the database worked 0 to 40 ms on an operation, and most operations take Appsmith 50 to 1,400 ms. **So its users will notice no difference**, but for the search, which is slower (finding 1).

| Operation | MongoDB per second | KalkiDB per second | KalkiDB is | MongoDB median / 99th, ms | KalkiDB median / 99th, ms | Rounds, KalkiDB to MongoDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| home | 114 | 109 | the same | 68.3 / 101 | 71.3 / 101 | 1.0 to 1.1 |
| edit | 27.0 | 29.6 | 1.1 times as fast | 260 / 384 | 258 / 360 | 1.0 to 1.1 |
| view | 64.0 | 64.2 | the same | 121 / 175 | 117 / 218 | 1.0 to 1.0 |
| save_layout | 42.6 | 43.2 | the same | 179 / 246 | 175 / 264 | 0.9 to 1.1 |
| save_query | 34.6 | 35.2 | the same | 213 / 332 | 212 / 340 | 1.0 to 1.0 |
| publish | 57.0 | 58.0 | the same | 135 / 202 | 128 / 205 | 1.0 to 1.1 |
| export | 86.6 | 93.8 | 1.1 times as fast | 88.9 / 143 | 81.9 / 120 | 1.0 to 1.1 |
| import_delete | 20.2 | 20.2 | the same | 359 / 451 | 366 / 479 | 1.0 to 1.0 |
| clone_delete | 9.4 | 8.4 | 1.1 times slower | 750 / 883 | 742 / 860 | 0.9 to 1.0 |
| members | 48.0 | 47.2 | the same | 157 / 256 | 156 / 239 | 1.0 to 1.1 |
| search | 172 | 135 | 1.3 times slower | 37.8 / 110 | 59.0 / 93.3 | 0.8 to 0.8 |
| ask_mongo | 241 | 249 | the same | 31.8 / 53.3 | 30.8 / 50.2 | 1.0 to 1.1 |
| sign_in | 27.0 | 26.2 | the same | 279 / 356 | 284 / 377 | 0.9 to 1.0 |

Rows of 0.9 to 1.1 are within what the rounds differ by. `import_delete` and `clone_delete` make an application and delete it. `ask_mongo` is a customer's own query, run by Appsmith's connector.

### Memory and disk

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | --- |
| Own memory after the load, without the system's file cache | 1,517 MB | 46 MB | 33 times less |
| Own memory after a start | 673 MB | 3 MB | |
| Disk, right after filling (about 840 MB of documents) | 496 MB, of which 201 MB journal | 824 MB | 1.7 times more |
| Filling it: inserts, then all indexes | 5.4 s + 2.9 s | 2.6 s + 0.5 s | 2.1 and 5.8 times as fast |

MongoDB compresses its data. KalkiDB does so only with `--compress`, which was not measured here.

## What limits these tests

- One member in each replica set, one machine. Git sync was only run by the server's tests, and nothing that needs a paid licence or Appsmith's cloud.
- The web pages were not clicked through: the scripts send the requests that the pages send.
- `kill -9` loses no data that the system already has. A power cut was not tried.
- The server's tests ran on KalkiDB in one go and on MongoDB in two halves, after the report of the first run there was lost. One test of the search failed in a half because of what another test had left; alone it passes.

## Running it

It needs Docker, Python with `pymongo`, Go, and a copy of Appsmith's source at v2.8.4: `FIXTURES` for the applications that it imports, `SOURCE` for its tests (built with Java 25: `mvn install -DskipTests`).

```bash
cargo build --release
./servers.sh up m mongo 27018; ./servers.sh up k kalki 27019
python3 repro/index_regex.py 27018 27019                  # finding 1
python3 fuzz.py 27018 27019 40 1                          # seconds and seed

SOURCE=…/app/server ./suite.sh A 27018 <redis port>       # its tests, the same as B on the other; then compare.py /tmp/appsmith-out/A /tmp/appsmith-out/B

python3 ../shadow.py --listen 27017 --mongodb 27018 --ours 27019 --out differences.jsonl &       # or ../rocketchat/record.py, which also writes /out/reads.jsonl for replay.py
./app.sh up shadowed 27017 8200; MONGO=27017 python3 ops.py 8200 SampleAppIDETest.json            # each operation once

./app.sh up a 27019 8300; python3 load.py 8300 8 20 k; python3 shared.py 8300 8 20
```

For the benchmarks: `seed.py people <web port>` makes four people in an Appsmith on a third server, `seed.py 5000 <its database> <ports>` makes 5,000 of them on each of the others, then `bench.sh` and `appbench.py`; `table.py` prints the tables.
