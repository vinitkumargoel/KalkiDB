# A workflow engine on KalkiDB and MongoDB

An automation engine such as Temporal or n8n, small but complete: random workflows with branches, joins, fan-outs, timers, approvals and
child workflows; workers in Python, Node.js and Go that take steps from one queue with leases, heartbeats, retries and a limit per
workflow; a failed step undoes all earlier ones, in child workflows too; runs move to a newer version of their workflow while they run.
Half of the runs save each step in a transaction, the other half with single writes and an outbox.

What a step answers is decided by a hash, so the end of every run is known beforehand (`core.py`). While it runs, workers, servers
and the network are broken at random. Afterwards every run, step, payment, history line, balance and change stream event is checked.

```bash
pip install pymongo && npm install          # in this folder; also needs Go
(cd worker && go build -o worker .) && (cd proxy && go build -o proxy .)
python3 run.py --db kalki --topo set --runs 700 --rate 12 --chaos workers,database,freeze,stepdown,cuts,block,slow --every 0.8
python3 run.py --db mongo --mongod /path/to/mongod --keep     # the same on MongoDB; --topo single, set or shards (needs --mongos)
```

| Program | What it does |
| --- | --- |
| `run.py` | the engine, the faults and the checks above |
| `console.py` | reports, searches, bulk changes, transactions and change streams on two servers with the same runs, compared answer by answer; `--scale 16` looks for slow ones |
| `boards.py` | teams that change their steps and ask for counts, groups and lists all the time; each answer is checked against a model |
| `repro.py` | each difference below, alone: `python3 repro.py kalki` or `python3 repro.py mongo --mongod ...` |

## What was found on 30 December 2026

Against MongoDB 9.0.9, on commit `8df713e4`. All are open.

### 1. Reports on a replica set wait for other people's writes, and fail (serious)

`repro.py secondary_report primary_report`

An `aggregate` that only reads is treated as a write when anybody else writes meanwhile.

- **On a secondary** it hangs for up to 10 seconds, or fails with code 189, "Primary stepped down while waiting for replication", though nothing stepped down.
  Drivers believe that and stop using the server for up to 10 seconds. In 30 seconds one reader got 21 answers; from MongoDB it got 300 in 0.8 seconds.
- **On the primary** it waits until the secondaries have the others' writes. With both frozen for 1.2 seconds it took 1.1 seconds, where `find` took 2 ms and MongoDB's `aggregate` 3 ms.

`count_documents` of the drivers is such an `aggregate` too. `find`, `distinct` and the `count` command are not affected, nor is a server without other members.

**Cause:** `owes_members` in `src/commands/cmd/reply.rs` decides whether a command wrote by `now != turn.wrote && cx.command.has(WRITES)`. The first half
compares the place of the whole log, which any write moves, and `aggregate` has `WRITES` because of `$out` and `$merge`.

### 2. A second `$match` does not reach the index (slow)

`repro.py two_matches`

`[{$unwind: "$log"}, {$match: {"log.ms": ...}}, {$match: {r: 5}}]` reads the whole collection, although `r` has an index. As one `$match`
it uses the index. MongoDB joins neighbouring `$match` stages first. It is the same after `$set` and `$lookup`, and it is what happens when a view ends in a `$match`: a `$lookup` of
200 runs in such a view of 20,000 steps took 1,609 ms, and 16 ms on MongoDB.

### 3. Change streams say "update" where MongoDB says "replace" (small)

`repro.py change_events`

An update with a pipeline that puts a new field before all others is an `update` event when `_id` has 14 characters or more. MongoDB sends `replace`, with
`fullDocument`. A stream that filters by `operationType` or `fullDocument` misses it. The length of `_id` seems to be counted in the comparison of sizes.

### 4. `removedFields` after `$rename` is in another order (cosmetic)

`repro.py change_events`

KalkiDB sorts the names, MongoDB keeps the order of the document. After `$unset` both sort them.

### What held

24 runs with faults on KalkiDB, 7 on one server, 11 on a set of three and 6 on a cluster of two shards: 23,269 workflows and 329,815 steps, while servers were killed 170 times and
frozen 175 times, workers killed or frozen 124 times, primaries stepped down 44 times, chunks moved 48 times and the network failed 97 times. No confirmed write was lost, no step took effect twice,
no balance was wrong, no change stream event was missing, repeated or out of order, and the members held the same data. Most of these runs used commit `88cfc914`, the last four `8df713e4`.
Three such runs on MongoDB were clean too. The answers of `boards.py` were right on one server, a set and a cluster, except that on secondaries most of them hung (1).

Not a bug: a transaction through one router may not see a write just confirmed through another. MongoDB does the same.
