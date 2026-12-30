# The backend of a multiplayer game

`game.mjs` is a role-playing game's backend: matchmaking by rating, inventories of bags of items with affixes, sockets, gems and runes, loot tables, trades and an
auction house in transactions, ledgers, guilds, quests, seasons with ranks, ties, rewards and resets, and small saves of player state all the time. It has 18 collections, 36 indexes, a validator,
a view, a capped log and a clustered collection. The same code runs on KalkiDB and on MongoDB, and knows neither.

Run on 30 December 2026: KalkiDB `6b9da90`, ordinary release build, MongoDB 9.0.9, Node.js driver 8.0.0, 4 cores.

## What was found

`node repro.mjs` shows each one. **All of these are fixed since**; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before. No item was ever doubled, no gold or confirmed save was lost.

| | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| **1** | An index or a sort on two fields of the same list, one by a place in it and on through a second list: `{"bags.0.items.uid": 1, "bags.id": 1}` | the document is stored, the sort works | **the insert is refused** with code 171, "cannot index parallel arrays", and the sort with code 2 |
| 1.3 | Also the other way round: `{"bags.items.qty": 1, "bags.0.items.0.qty": 1}` | refused, code 171 | accepted |
| **2** | `distinct("guild", {guild: {$exists: true}})` with a sparse index on `{guild: 1, rating: -1}`, when some document has only `rating` | `["a"]` | **`[null, "a"]`**: a value that the filter rules out |
| **3** | One update with two paths that meet in an inner list, `bags.$[].items.0.new` and `bags.$[b].items.$[i].qty` | refused, code 40 (conflict) | **both are applied** (3.1, 3.3), or another error is told (3.2) |
| 4 | `$set: {"bags.$[b].items.$.qty": 9}` when no bag fits `b` and the filter matched no list | matches 1, changes 0 | code 2, "The positional operator did not find the match" |
| **5** | **Speed:** count all items by kind and rarity (two `$unwind`, then `$group` by two fields), several such reports at once | 13 a second alone, 40 with 4 at once | 13 alone, **26 with 4 at once** |
| 6 | **Speed, KalkiDB alone:** "my rank" of a weak player, `count({season: 1, points: {$gt: 50}})`, with indexes on `{season, points, reachedAt}` and `{season, tier, points}` | 36 to 49 ms with 16 at once (it reads every key) | 0.3 ms by the first index, but **now and then the second is taken: 7 ms** |

Where to look:

1. `go` in `src/language/joint.rs` lets every path run on until it meets a list. `bags.0.items.uid` runs past `bags` to `items`, while `bags.id` stops at `bags`: two lists, so it is refused. MongoDB takes the
   items of the outer list first. All pairs of 17 such paths on 4 documents: in 120 cases of 1,088 only KalkiDB refuses, in 14 only MongoDB.
2. `telling` in `src/engine/plan/telling.rs` takes the filter as fully served by the index. A sparse index on two fields has a null for a document that lacks only the first, and `$exists: true` lets it
   through. `find` and `count` are right.
3. `change` in `src/language/update/edit.rs` looks for clashes item by item, and only among the items that the filters took. MongoDB joins the two paths as soon as one bag is taken by both, whatever is in it.
4. `placed` in `src/language/update.rs` tells the error for every `$`, also for one that is never reached.
5. Not looked into. `$count` instead of `$group` is not slower than on MongoDB. A `$group` of 20,000 documents by `_id`, without `$unwind`, shows it too: 202 a second against 374 with 4 at once.
6. When nearly all entries match, the choice between the two falls by a hair, different from one collection to the next. But the first can be counted without reading the keys, and the second, with `tier` left open, can't. The price of a count should know that.

Only words differ in: an update by two paths in conflict (`items.$[i]` or `items.2`), `multi: true` with a retryable write ("Cannot use (or request) ..."), and a tailable cursor that was overtaken.

## Speed

`./bench.sh 3 4`: both in containers with 2 cores and 4 GB, the players on the other 2 cores, one database at a time, 100,000 players with about 800,000 items, medians of 3 rounds of 4 seconds. Up to 32 requests at once.
Writes use `w: 1`, which both answer before the disk has them, apart from the line that says so (`w: "majority", j: true`). It is one machine and a short run.

| Operation | MongoDB a second | KalkiDB a second | KalkiDB is | Median ms, MongoDB | KalkiDB | 99% ms, MongoDB | KalkiDB |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: |
| load players | 47,828 | 62,566 | **1.3 times as fast** |  |  |  |  |
| load inventories | 16,757 | 23,161 | **1.4 times as fast** |  |  |  |  |
| load items | 305,818 | 450,916 | **1.5 times as fast** |  |  |  |  |
| load standings | 181,319 | 248,720 | **1.4 times as fast** |  |  |  |  |
| load auctions | 72,168 | 96,801 | **1.3 times as fast** |  |  |  |  |
| load guilds | 3,507 | 10,391 | **3.0 times as fast** |  |  |  |  |
| log in: read player and inventory | 17,764 | 21,077 | **1.2 times as fast** | 1.58 | 1.33 | 4.19 | 3.47 |
| find who holds an item (nested index) | 32,571 | 44,364 | **1.4 times as fast** | 0.88 | 0.66 | 1.93 | 1.41 |
| roll loot by weight | 18,268 | 37,061 | **2.0 times as fast** | 0.82 | 0.31 | 4.59 | 2.65 |
| auction house page (index, 20 rows) | 16,560 | 17,877 | **1.1 times as fast** | 1.08 | 0.94 | 11.3 | 10.3 |
| auction search with counts ($facet) | 979 | 3,191 | **3.3 times as fast** | 8.02 | 2.23 | 16.4 | 3.96 |
| top 100 of a season (index) | 7,426 | 7,654 | about the same (1.03) | 1.75 | 1.60 | 17.4 | 16.7 |
| my rank (count of those ahead) | 391 | 18,445 | **47.1 times as fast** | 40.2 | 0.60 | 72.8 | 3.53 |
| players around me | 9,752 | 10,512 | **1.1 times as fast** | 2.52 | 2.34 | 11.5 | 10.6 |
| guild page with its members ($lookup) | 4,625 | 16,792 | **3.6 times as fast** | 6.80 | 1.78 | 12.0 | 7.54 |
| rank everyone, with ties ($rank, whole season) | 6.75 | 23.3 | **3.4 times as fast** | 296 | 88.1 | 306 | 152 |
| ratings by region and level (whole collection) | 48.6 | 1,698 | **35.0 times as fast** | 41.1 | 0.98 | 45.6 | 2.80 |
| most common items (all inventories unwound) | 4.57 | 3.76 | **1.2 times slower** | 438 | 556 | 447 | 642 |
| save position, health and XP | 12,800 | 32,962 | **2.6 times as fast** | 1.92 | 0.91 | 11.4 | 4.67 |
| the same save, on disk before the answer | 8,174 | 30,880 | **3.8 times as fast** | 3.29 | 0.92 | 13.2 | 3.45 |
| wear items (nested array filters) | 8,473 | 24,369 | **2.9 times as fast** | 2.24 | 1.25 | 17.3 | 4.81 |
| move an item between bags (pipeline update) | 3,677 | 22,668 | **6.2 times as fast** | 6.51 | 1.32 | 23.7 | 5.31 |
| trade two items and gold (transaction) | 533 | 2,204 | **4.1 times as fast** | 38.4 | 14.1 | 214 | 32.1 |
| bid at an auction (transaction) | 2,872 | 9,156 | **3.2 times as fast** | 10.2 | 3.11 | 39.6 | 11.3 |
| queue and match four players (transaction) | 1,010 | 3,004 | **3.0 times as fast** | 7.51 | 1.87 | 136 | 48.2 |
| soft reset of 5,000 ratings (pipeline update) | 11.4 | 26.8 | **2.4 times as fast** | 142 | 47.5 | 356 | 262 |

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Own memory after loading | 945 MB | 65 MB |
| Own memory after the run | 1,496 MB | 89 MB |
| Cached files after the run | 476 MB | 1,055 MB |
| Disk after loading, with the log | 495 MB | 426 MB |
| Disk after the run, with the log | 831 MB | 1,043 MB |
| Size of the documents | 324 MB | 324 MB |

- For logins, the holder of an item, the auction page, the top 100 and players around me, the players' 2 cores were fully busy on both. The databases themselves may be further apart there. For the loot, my rank and the bids that was so on KalkiDB only, so it may be faster than shown.
- **My rank** was uneven on KalkiDB: 1,563, 18,445 and 19,984 a second in the three rounds, and 3,758 to 21,508 in four more. The slow rounds are finding 6, still 4 times MongoDB's speed.
- "About the same" means that the rounds of both overlap.
- Memory and disk after the run are not for equal work: in the same time KalkiDB did 2 to 6 times as many writes, and both keep a log of them. Compare those after loading.

## What was run

| Program | What it does | Result |
| --- | --- | --- |
| `workload.mjs` | a game world, the same steps on both: every answer, all that is stored and every change event | 7 worlds, about 27,800 answers, 46,000 events: the same |
| `fuzz.mjs saves` | random updates of inventories of up to 400 kB with nested filters, also in transactions and with `kill -9` | about 56,000 steps: 3 and 4 |
| `fuzz.mjs items` | random searches, sorts and reports in nested items with 7 random indexes | 108,000: 1 |
| `fuzz.mjs boards` | ranks, windows, groups and joins over a leaderboard with ties and mixed numbers | about 100,000: 2 |
| `corners.mjs` | 22 rare situations: numbers that run over, upserts, bits, maps, capped and clustered collections, swaps, retries | 211 answers: words only |
| `crowd.mjs` | 32 players at once, audits in snapshots, and a change stream that must see each save once. Also with 7 kills and 5 stepdowns, on one server and a set of three | every rule held |

## Where MongoDB is the odd one

- `$rank` and `$denseRank`, and then a `$sort` by the same field and one more, give **1, 2, 3 for equal scores** in MongoDB 9.0.9: `[{$setWindowFields: {sortBy: {g: 1}, output: {r: {$rank: {}}}}}, {$sort: {g: 1, _id: 1}}]`. KalkiDB gives 1, 1, 1.
- `{"bags.0.id": null}` finds 193 documents by a scan and 11 by an index on `bags.0.id`. KalkiDB finds 193 both ways ([known](../../../docs/compatibility.md) for a `hint`).

## Run it

Needs Docker, Node.js 22 and `cargo build --release`.

```bash
npm install
./servers.sh start mongodb; ./servers.sh start kalkidb      # ports 27501 and 27502
node repro.mjs                                              # or repro.mjs 1
node workload.mjs 1 4000                                    # seed, steps
node fuzz.mjs saves 1 30                                    # or boards, items; seed, seconds. TXN=1, KILL=1. It leaves the differences above out
node corners.mjs
node crowd.mjs kalkidb 24 32 kill                           # or mongodb. With ./set.sh start and SET=1: a set of three, kill or stepdown
./bench.sh 3 4                                              # stop the servers first. Rounds, seconds for each operation
```

They drop and fill databases of their own, such as `game_1` and `crowd`.
