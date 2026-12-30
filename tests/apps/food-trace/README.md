# Food traceability, from farm to shop

Lots of food are harvested, mixed, split, repacked and put back into older lots, so that the graph of what is in what has cycles. Recalls walk it forwards and backwards.
Each site keeps a chain of events in which every hash covers the bytes of the event as stored, so one field in another place breaks it. Scanners that were
offline upload late, twice and out of order; temperatures go into a time series; certificates expire.

The same code runs on KalkiDB and MongoDB. Run on 30 December 2026 with KalkiDB `6b9da90` (an ordinary release build) and MongoDB 9.0.9, each a replica set of one member.

**Result:** no lost write, no broken chain and no wrong recall. 8 small differences that are not in the write-ups of the other applications; the first is the one to fix, as it changes what is stored.
KalkiDB was faster in 20 of 21 operations and as fast in the other.

## New differences

**All of these are fixed since**; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before. `python3 repro.py` shows each with both answers, `python3 repro.py 3` only the third. Causes were found by reading and are not tried out.

| | What | MongoDB | KalkiDB | Effect |
| --- | --- | --- | --- | --- |
| **1** | **Order of fields**: a stage sets a field to something missing (`$$REMOVE`, or a field that is not there), and a later stage gives it a value. In updates with a pipeline and in `aggregate`, also for fields that are new and for nested ones | keeps the field's place | puts it last | **The stored bytes differ**, and with them any hash or signature over the document. Values are right |
| 2 | `$toHashedIndexKey` of JavaScript code with a scope, also inside of a document | `2163994747521896452` | `5226703869743794274` | Such values only. Hashed indexes and hashed shard keys should be looked at too. See `describe` in `src/language/digest.rs`, which takes the raw bytes of such a value |
| 3 | `$dateAdd` and `$dateSubtract` to a time that the clock shows twice, in zones that changed more than summer time: Morocco around Ramadan, Samoa across 2011 | 02:30 UTC | 01:30 UTC | **One hour off**, for a certificate of six weeks for example. `utc_kept` in `src/types/date.rs` looks for the same offset; MongoDB's choice doesn't follow from that |
| 4 | `$merge` with `whenMatched: "replace"` and a document equal to the stored one that has no `_id`, or not in front, as after a `$project` that makes it | writes it, and change streams get a `replace` | does nothing | Listeners that wait for each run of a report |
| 5 | `$graphLookup` whose `depthField` writes over the field with the links (`from.d` or `from` beside `connectFromField: "from.lot"`) | writes the depth first, then finds no links and stops | goes on and finds all | More documents than on MongoDB |
| 6 | `$graphLookup` with `depthField: "_id"` | error 2398003 | works | Hardly any |
| 7 | `$merge` with a variable in `let` that is missing and is used in `whenMatched`, when no document matches | error 17276 | no error, or 13113 with `whenNotMatched: "fail"` | A mistake shows later |
| 8 | A `bulkWrite` command that is not ordered, had an error and is sent again with the same `txnNumber` | answers in the order of the operations | failed ones last | Drivers go by `idx` |

For 1, this is the shortest case: `[{$set: {prev: "$nothing"}}, {$set: {prev: 9}}]` on `{prev: 2, body: 3}` stores `{prev: 9, body: 3}` in MongoDB and `{body: 3, prev: 9}` in KalkiDB.
[compatibility.md](../../../docs/compatibility.md) names another case, with a `$setWindowFields`, `$lookup` or `$match` in between. Here nothing is in between.

## Benchmark

Loading and 20 operations of the application with 100,000 lots, about 176,000 links, 100,000 events, 400,000 scans and 600,000 temperatures. One server at a time in a container with 4 GB and 2 cores; the clients (Go driver)
have the other 2 cores of the same machine. Same data, same indexes, default settings, every write with `w: "majority", j: true`. Each operation ran 6 times for 1.5 seconds: 3 times on each of 2 fresh servers, in turn. Loading ran twice.
Numbers are medians of the 6, times in milliseconds; the last column has the lowest and highest rate for MongoDB, then KalkiDB. `bench/results.jsonl` has all of them.

| Operation | Clients | MongoDB ops/s | KalkiDB ops/s | MongoDB p50 ms | KalkiDB p50 ms | MongoDB p99 ms | KalkiDB p99 ms | KalkiDB is | Spread of ops/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |
| fill: documents loaded, in batches of 2,000 by one client | 1 | 33,539 | 133,490 |  |  |  |  | 4.0 times as fast | 32,955–34,122, 128,673–138,307 |
| read one lot by id | 16 | 52,457 | 67,947 | 0.19 | 0.15 | 2.5 | 1.5 | 1.3 times as fast | 50,719–53,329, 64,770–70,013 |
| next lots to sell (by site, first expired first out, 10) | 16 | 23,181 | 24,539 | 0.57 | 0.48 | 2.8 | 2.7 | 1.1 times as fast | 21,998–24,031, 24,059–25,063 |
| events of one lot, across all chains | 16 | 34,966 | 49,504 | 0.37 | 0.19 | 2.8 | 2.4 | 1.4 times as fast | 31,376–36,009, 48,890–50,258 |
| recall forwards, all lots reached ($graphLookup, $lookup) | 8 | 1,822 | 6,439 | 3.4 | 0.91 | 15.7 | 5.4 | 3.5 times as fast | 1,695–1,886, 6,004–6,587 |
| recall backwards, all sources ($graphLookup, $lookup) | 8 | 1,849 | 6,560 | 3.5 | 0.94 | 14.5 | 4.9 | 3.5 times as fast | 1,718–1,888, 6,304–6,736 |
| check one site's chain of 500 events ($setWindowFields) | 4 | 1,587 | 3,484 | 2.5 | 1.4 | 4.2 | 1.6 | 2.2 times as fast | 1,345–1,710, 2,053–5,224 |
| fetch and hash one site's chain of 500 events | 4 | 690 | 713 | 5.4 | 5.3 | 11.2 | 11.4 | the same | 675–719, 704–721 |
| temperatures of one lot, minutes too warm | 4 | 1,177 | 1,950 | 3.3 | 1.7 | 5.9 | 5.3 | 1.7 times as fast | 1,131–1,236, 1,725–2,281 |
| report: temperatures of all lots, minutes too warm | 1 | 0.60 | 1.6 | 1,670 | 620 | 1,687 | 629 | 2.7 times as fast | 0.58–0.61, 1.6–1.7 |
| report: mass balance of all lots ($group, $lookup) | 1 | 1.8 | 7.7 | 569 | 130 | 580 | 137 | 4.4 times as fast | 1.6–1.8, 7.2–8.5 |
| report: sites without valid papers, and their stock | 1 | 41.2 | 393 | 24.2 | 2.5 | 26.0 | 3.0 | 9.5 times as fast | 38.4–42.6, 346–421 |
| report: movements by day and kind of site, saved ($lookup, $merge) | 1 | 1.5 | 14.4 | 653 | 69.2 | 656 | 72.5 | 9.4 times as fast | 1.5–1.5, 13.3–15.5 |
| report: overview of stock and tags ($facet) | 1 | 10.3 | 15.8 | 97.5 | 63.2 | 99.4 | 64.3 | 1.5 times as fast | 9.8–11.0, 15.7–15.9 |
| insert one lot | 16 | 13,926 | 33,783 | 0.95 | 0.38 | 5.8 | 1.9 | 2.4 times as fast | 12,327–14,500, 32,084–36,058 |
| take some of a lot (findAndModify, pipeline) | 16 | 7,248 | 29,164 | 1.9 | 0.48 | 8.8 | 2.1 | 4.0 times as fast | 6,390–8,099, 26,459–29,912 |
| mix two lots (transaction over 5 collections) | 16 | 1,719 | 4,488 | 7.5 | 3.1 | 46.0 | 12.3 | 2.6 times as fast | 1,542–1,986, 4,369–4,901 |
| upload of 50 scans, half of them sent before | 8 | 1,109 | 5,061 | 6.0 | 1.4 | 22.9 | 4.7 | 4.6 times as fast | 1,046–1,196, 4,541–5,704 |
| last place of 20 lots (one bulkWrite, pipeline updates) | 8 | 2,171 | 5,787 | 3.2 | 1.3 | 14.5 | 3.6 | 2.7 times as fast | 1,598–2,270, 5,447–6,075 |
| insert 200 temperatures (time series) | 8 | 164 | 1,827 | 41.7 | 4.0 | 138 | 10.2 | 11.1 times as fast | 140–182, 1,653–2,025 |
| the same while 4,000 new temperatures arrive each second | 4 | 943 | 1,405 | 3.3 | 2.5 | 13.3 | 8.2 | 1.5 times as fast | 899–1,052, 1,185–1,721 |

| Size | MongoDB | KalkiDB |
| --- | ---: | ---: |
| empty: own memory, MB | 87.5 | 1.0 |
| filled: own memory, MB | 1,102 | 62.0 |
| after the run: own memory, MB | 1,565 | 168 |
| empty: memory with file cache mapped, MB | 172 | 11.5 |
| filled: memory with file cache mapped, MB | 1,188 | 81.0 |
| after the run: memory with file cache mapped, MB | 1,657 | 1,150 |
| empty: data folder, MB | 201 | 1.0 |
| filled: data folder, MB | 961 | 272 |
| after the run: data folder, MB | 986 | 1,104 |

- **Reads of one document** are probably limited by the clients here: 2 cores for 16 of them. "Fetch and hash" spends most of its time hashing in the client.
- **99th percentiles of reports** come from as few as 3 runs in each 1.5 seconds, so there they are simply the slowest.
- **After the run** the folders hold different amounts: KalkiDB wrote 2 to 11 times as many documents in the same time. "Filled" compares the same data.
- **Temperatures of one lot** have no fitting index on either (the default one is on the whole `m`). KalkiDB reads the collection, and the first 29 such queries of one run after loading took 20 to 120 ms, until it had [columns](../../../docs/columns.md).
  An earlier trial that measured just that moment had a 99th percentile of 122 ms.

## What held

| Program | What it does | Result |
| --- | --- | --- |
| `run.py` | the application step by step on both; every answer and all stored bytes compared, and every chain checked | about 40,000 answers: only 2 above, and the order of fields in time series, which is [known](../../../docs/compatibility.md) |
| `graphs.py` | random graphs with cycles, odd links, collations, views, indexes, and stages behind `$graphLookup` | the last 40,000 answers without a difference, once 5 and 6 were left out |
| `bytes.py` | entries of every type, changed in every way and read back in many | 1 and 2, and the words of some errors |
| `uploads.py` | batches for several collections, duplicates, repeated commands, `$merge` and `$out`, and all change events | 4, 7 and 8 |
| `certs.py` | 16 kinds of TTL index with 16 kinds of date, then random date arithmetic and periods | 3 |
| `crowd.py` | 10 sites at once: transactions, uploads sent twice, recalls in snapshots, a change stream, `kill -9` of the server | with 5 kills in 30 seconds nothing confirmed was lost, no chain broken, no gram gained or lost, every event told once. The same on MongoDB with 3 kills |

Where MongoDB contradicts itself: a `$graphLookup` that follows a `null` or an empty list gives the first document of the input more than the next ones, which ask the same (`ODDLINKS=1 python3 graphs.py`).
KalkiDB gives all of them the same.

Not tested: several members, sharding, sign-in, power cuts, and data larger than memory.

## Run it

```bash
cargo build --release && pip install pymongo         # also needs Docker, and Go for the benchmark
cd tests/apps/food-trace
./servers.sh start                 # MongoDB on 27117, KalkiDB on 27118. Empties $DATA (default /tmp/food-trace); for the fuzzers see MARGS in it
python3 repro.py
python3 run.py 1 2500              # seed, steps
python3 graphs.py 1 40             # seed, seconds; the same for bytes.py, uploads.py and certs.py (seeds 1, 5, 9, ... begin with the TTL indexes)
python3 crowd.py kalki 30 10 5     # or mongo; seconds, clients, kills
./bench.sh /tmp/bench 2 1.5 3 && python3 bench/table.py /tmp/bench/results.jsonl     # about 12 minutes; stops both servers
```
