# A sales CRM for many companies on a sharded cluster, on KalkiDB and MongoDB

61 companies in three regions, one of them with more than half of all data, on three shards, one config server and two routers. Accounts are kept in
their region by zones, contacts are unique by e-mail address in each company, deals have a key that is half ranged and half hashed, activities a
hashed one, and tasks change their shard key whenever they are given to somebody else. `crm.py` has the details. The same code runs on KalkiDB and on a real MongoDB 9.0.9.

```bash
cargo build --release && cd tests/apps/sharded-crm && pip install pymongo
python3 repro.py                       # each difference below alone, on both; or repro.py <name>. Ends with 1 while there is one
python3 day.py 1 600                   # seed and steps: one fixed history on both, every answer, document and change event compared
python3 admin.py 1 0                   # sharding commands, right and wrong ones; --only keys,zones,chunks,reshard,status,writes,hashed
python3 admin.py 11 250 --only random  # a random walk of splits, moves, merges and zones
python3 live.py kalki --seconds 40 --faults moves,reshard,kill,freeze,router,config,stepdown,all --members 3     # or mongo
python3 bench.py kalki 1; python3 bench.py mongo 1; python3 bench.py table
```

Everything starts servers of its own, in `/tmp/crm-...`, and takes them away. MongoDB comes from the harness.

## What was found on 30 December 2026

KalkiDB at `6b9da90` and MongoDB 9.0.9, each shard with one member unless said otherwise. The names are those of `repro.py`.

**All of these are fixed since** except sharded time series and `presetReshardedChunks`, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

### Serious

**1. A change of the shard key hangs for 20 seconds and then fails** (`shard_key_change_hangs`). A chunk moves. A router that knew the old place and has not heard of the
move is asked to give a document a shard key that belongs to that chunk. KalkiDB tries for 20 seconds and answers `13388 StaleConfig`. The next such write through this router does
the same, and so on, until something else makes the router look, such as a read of that chunk. MongoDB answers 13388 too, but once and at once, and the next write works.
It needs a filter with the shard key and a retryable write, the default of drivers. With many clients (`live.py`) it also happened without the key in the filter, up to six times in one run. No data is wrong afterwards.

*Likely cause, from reading the code and not tried:* `own_txn` in `src/sharding/router/rehome.rs` ends in `STALE_CONFIG`, and `give_away` in `write.rs` begins again, but nobody makes the router
read its table anew for the shard that the document is to go to.

**2. A new primary in one shard stops every client of the router for up to 10 seconds** (`router_says_not_primary`). While a shard changes its primary, the router hands that shard's
`10107 NotWritablePrimary` and `189 PrimarySteppedDown` on to the client as its own. Drivers take that as "this router is no primary", drop all connections to it and wait for their next look, 10 seconds later.
A client that only read another collection waited 9.9 seconds, and 0.1 with MongoDB. MongoDB's router says `6 HostUnreachable` inside `writeErrors` instead, which leaves the router usable.
Seen with `update_many`, which drivers do not repeat, and with write concern errors.

**3. `reshardCollection` removes all zones and spreads the regions over all shards** (`reshard_drops_zones`). MongoDB refuses to reshard a collection with zones unless the command has `zones`
("Must specify value for zones field"). KalkiDB says ok, deletes the ranges, and places the chunks anywhere: in the example all European documents went to the US shard. Whoever uses zones to keep data in a country
breaks that rule without a warning, and the balancer will not repair it, as the ranges are gone.

**4. Zones are not used for a new collection** (`zones_not_used_for_first_chunks`). With zones set before `shardCollection`, MongoDB makes a chunk for each zone on its shard. KalkiDB makes one chunk on the
primary shard (or deals hashed ones out evenly, whatever the zones say), so the first documents of every region lie there until the balancer has moved them, 9 seconds in the example. With the balancer off they stay.

### Medium

**5. The index of the shard key can be lost** (`index_of_the_shard_key_dropped`). `dropIndexes: "*"` removes it, MongoDB keeps it. `collMod` hides it, MongoDB refuses (72). By name both refuse (370), unless
the build of a unique index that starts with the key has failed on one shard only: then KalkiDB says ok and that shard has no such index any more. Moves and splits still work after it.

**6. `moveRange` moves a part and says ok** (`move_range_moves_a_part`). For a range over several chunks only what lies in the first one is moved. MongoDB refuses (11089203).

**7. Time series cannot be sharded** (`time_series_not_sharded`), code 238. `docs/sharding.md` and `docs/limits.md` do not say so.

**8. `reshardCollection` has no `zones` and no `shardDistribution`** (`reshard_options`), code 238. Not in the docs either. With 3 there is no way to reshard a collection and keep its zones.

**9. Nobody can tell which shard numbers belong to** (`stages_do_not_name_the_shard`). `$collStats` and `$indexStats` lack `shard`, and `$shardedDataDistribution` is refused at a router with "can only be run on router".

### Small

- **10. A split where two chunks already meet** is an error (2), and ok in MongoDB. A script that prepares a cluster fails when it runs a second time (`split_again`).
- **11. A `reshardCollection` that is refused leaves the index it made** for the new key (`refused_reshard_leaves_an_index`).
- **12. A collection that `moveCollection` has moved can't be sharded** (code 20, "use reshardCollection") (`moved_collection_cannot_be_sharded`).
- **13. Options that MongoDB refuses are accepted** (`wrong_options_accepted`): `presplitHashedZones` without zones, a collation other than `simple` in `shardCollection` and `reshardCollection`, `implicitlyCreateIndex: false`
  without an index, `split` with `find` and `middle`, `split` at a list, `moveChunk` with `find` and `bounds`.
- **14. The duplicate key error of a shard key change** lacks `keyPattern` and `keyValue` (`duplicate_without_key_pattern`).
- `admin.py` shows more: other codes for wrong arguments, `numInitialChunks` with a ranged key (72, ok in MongoDB), no `filter` in `listShards`, `moveRange` to the shard that has the range already splits it, `explain` without `SHARDING_FILTER`.

## Where MongoDB is the odd one

- `findOneAndUpdate` with a projection that moves the document to another shard gives the whole document. KalkiDB gives what was asked for.
- `deleteOne({_id})` removes one document on every shard if several have the same `_id`. KalkiDB removes one.
- The `count` command without a filter counts the copies that wait for the cleanup.
- `live.py mongo` finds wrong sums and missing accounts in snapshot sessions while accounts change their shard, 26 times in one run without any fault or move. In transactions the same sum is right. KalkiDB never
  failed this check. Why MongoDB does is not looked into; it may be a setting of these small clusters.

Not faults, the same on both: a document whose shard key changes appears in change streams as an insert and a delete with times of their own, in any order. After a chunk has moved away, a document can't come back by a change
of its shard key until the copy is deleted (11000). A search without the shard key can miss a document that changes its shard at that moment.

## What held

- `day.py`: five histories, about 4,400 answers and 8,700 change events. KalkiDB gave no wrong answer. What differed was the projection above, the plain `count`, a repeated split (10) and, in change streams,
  the order of the insert and the delete of a shard key change and of two changes of one document in an unordered bulk write. MongoDB also refused some moves, before a server parameter allowed them.
- `admin.py random`: three walks of 250 steps of splits, moves, merges and zones, 1,300 answers compared, led to the same chunks on both. Only the codes for refused merges and (14) differed.
- `live.py kalki`: seven runs with 14 clients, 131,000 operations and 207,000 change events, while 2,000 chunks moved, collections were resharded 228 times, and shards were killed 6 times, all shards at once 5 times,
  config servers killed 12 times, routers 4 times, servers frozen 11 times and primaries stepped down 18 times. No confirmed write was lost or done twice, no money appeared or vanished, no task was given out twice, no sorted reading
  missed or repeated a document, a copy made from the change stream was equal to the database, indexes agreed with documents, members held the same data, and nothing was left behind by moves.
  Two of these runs did print a complaint: twice an account was not found while it changed its shard (the same happens on MongoDB, see above), and once the program did not know a write concern error for what it was, which is corrected.
  An eighth run is not counted. Its check stopped at an index that was on some shards only; the client had been told of an error when the index was made or dropped. The checks before that had passed.
- Not tried: power cuts, sign-in and TLS, more data than memory, more than one config server, the balancer under load, shards on other machines.

## Speed

KalkiDB was faster in each of the 19 operations, 2.6 to 6.9 times in 15 of them and more in four. Medians of three runs each, which took turns; one database ran at a time.

| Operation | KalkiDB per second | MongoDB per second | KalkiDB median / p99 ms | MongoDB median / p99 ms | KalkiDB is |
| --- | ---: | ---: | ---: | ---: | --- |
| account by shard key | 16,492 | 5,607 | 0.48 / 0.94 | 1.39 / 2.68 | 2.9 times faster |
| deal by id on all shards | 14,042 | 3,474 | 0.52 / 1.41 | 2.29 / 3.50 | 4.0 times faster |
| page of deals merged from shards | 9,496 | 196 | 0.77 / 2.29 | 39.74 / 64.33 | 48.6 times faster |
| page of deals in index order | 10,162 | 2,242 | 0.76 / 1.92 | 3.56 / 5.68 | 4.5 times faster |
| tasks of a seller | 12,834 | 4,252 | 0.59 / 1.42 | 1.82 / 3.53 | 3.0 times faster |
| board of a small company | 7,123 | 1,630 | 1.06 / 2.42 | 4.86 / 9.69 | 4.4 times faster |
| board of the huge company | 192 | 36 | 38.41 / 81.05 | 231.43 / 272.25 | 5.4 times faster |
| account with people deals log | 2,644 | 449 | 2.90 / 5.76 | 17.40 / 32.37 | 5.9 times faster |
| time line of a company | 1,818 | 397 | 4.28 / 7.42 | 20.20 / 35.79 | 4.6 times faster |
| search in activities | 242 | 10 | 31.11 / 70.12 | 662.20 / 1029.57 | 23.0 times faster |
| forecast over all deals | 84 | 33 | 91.88 / 149.99 | 242.56 / 327.26 | 2.6 times faster |
| sales by product with names | 1,098 | 74 | 7.25 / 11.88 | 107.52 / 149.62 | 14.7 times faster |
| audit in a snapshot | 1,627 | 82 | 4.73 / 9.92 | 99.36 / 134.97 | 19.8 times faster |
| insert 10 activities | 2,050 | 602 | 3.86 / 5.51 | 12.72 / 28.00 | 3.4 times faster |
| change stage by shard key | 11,893 | 3,020 | 0.63 / 1.49 | 2.50 / 6.49 | 3.9 times faster |
| update deal by id only | 5,920 | 2,013 | 1.30 / 2.63 | 3.87 / 7.51 | 2.9 times faster |
| bulk of 50 updates | 2,124 | 395 | 3.66 / 6.70 | 18.86 / 42.71 | 5.4 times faster |
| new deal in a transaction | 1,754 | 454 | 4.46 / 7.83 | 17.21 / 36.51 | 3.9 times faster |
| task to another seller | 2,294 | 332 | 3.02 / 8.13 | 16.21 / 61.13 | 6.9 times faster |

| | KalkiDB | MongoDB |
| --- | ---: | ---: |
| Load, seconds | 1.73 | 3.42 |
| Move a chunk of contacts, seconds | 0.18 | 0.17 |
| Reshard all deals, seconds | 0.54 | 1.85 |
| memory MB, after load | 130 | 970 |
| disk MB, after load | 112 | 877 |
| disk without journal MB, after load | 112 | 77 |
| memory MB, at the end | 453 | 1,267 |
| disk MB, at the end | 289 | 937 |
| disk without journal MB, at the end | 289 | 137 |

- **The same for both:** three shards of one member, one config server and one router on two cores together (`taskset`), 8 client processes on the two others, 228,081 documents with the same indexes and nearly the same chunks,
  and `{w: "majority", j: true}` for all writes. `strace` showed one `fdatasync` for each single write on both.
- **Mind the disk.** A flush took 0.06 ms on this machine, far less than on most disks. Where it takes 1 ms or more, both wait for it and the writes come closer to each other.
- **Mind the memory.** Each MongoDB shard may use 0.4 GB of cache, and all data fits into memory on both. MongoDB takes memory that is there, so its figure is no lower limit.
- **Four are far apart for a reason.** The page merged from shards sorts by `close` and `_id`, for which the index has only the first: KalkiDB reads the index until it has enough, MongoDB sorts all matches. With a sort that
  the index has ("in index order") it is 4.5 times. The products and reports read data that did not change meanwhile, which probably suits KalkiDB's [columns](../../../docs/columns.md); that is a guess. The search is for frequent words, which many activities have. MongoDB's audit in a snapshot varied between 81 and 228 a second from run to run, KalkiDB's between 1,586 and 1,682.
- **Disk:** MongoDB sets 100 MB of journal aside for each server at the start. Without that it needs less than KalkiDB, 77 against 112 MB, and 137 against 289 after the writes, as it compresses and KalkiDB does so only with `--compress`.
- From the slowest to the fastest run, the other operations differed by 21% at most, and most of them by less than 12%. `bench/` has all runs.
