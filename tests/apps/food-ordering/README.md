# A food ordering company in nine languages

A company whose services were each written in another language, all on one database, by the official driver of that language and often an
object mapper too. Python, Node.js, Go, Java, C#, PHP, Ruby, Rust and C take orders, reserve stock, book money in a ledger with two sides,
number each restaurant's orders without gaps, send couriers, and follow change streams. The same code runs on KalkiDB and on MongoDB.

| Language | Driver | Mappers |
| --- | --- | --- |
| Python | PyMongo 4.20.3 | MongoEngine 0.29.3, Beanie 2.4.0 |
| Node.js | mongodb 8 | Mongoose 9.14, MikroORM 7.2 |
| Go | 2.11.0 | |
| Java | 5.17.0 | Spring Data MongoDB 5.2.1 |
| C# | 3.14.2 with LINQ | Entity Framework Core provider 8.5.0 |
| PHP | extension 2.1.4, library 2.1 | Doctrine ODM 2.18 |
| Ruby | 2.26.2 | Mongoid 9.1.3 |
| Rust | 3 | |
| C | libmongoc 1.26.0 | |

Elixir was left out: its package sites could not be reached from the test machine.

## Running it

```bash
./build.sh                                                  # fetches libraries, builds; needs the nine toolchains
export MONGO_ROOT=/path/to/unpacked/mongo-9.0.9-image       # or MONGOD=/path/to/mongod
./servers.sh start kalki 1; ./servers.sh start mongo 1      # replica sets on ports 27201.. and 27301..
M='mongodb://127.0.0.1:27301/?replicaSet=food' K='mongodb://127.0.0.1:27201/?replicaSet=food'
```

| Command | What it does |
| --- | --- |
| `./features.sh "$M" "$K"` | every driver's and mapper's features on both, prints what differs |
| `./types.sh "$M" "$K"` | every language writes every type and reads what the other eight wrote |
| `python3 storm.py kalki` | the rush hour on three members with faults; `mongo` for the control, `--shards` for two shards, two routers and moving chunks |
| `python3 probes.py 27301 27201 [case]` | 330 messages that drivers send below their API, byte by byte |
| `python3 connections.py 27301 27201 5000` | many clients at once |
| `python3 sharded_repro.py <mongos> <router>` | 46 transactions through a router, after a statement has failed or a session was killed |
| `python3 bench.py run 1; python3 bench.py table` | the benchmark |

## What was found on 30 December 2026

Commit `6b9da90` against MongoDB 9.0.9. 1 and 2 matter; 3 is small. **All of these are fixed since** except a few of the small ones, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

### 1. Through a router, a refused statement does not end the transaction (serious, open)

`python3 refused_statement.py <mongos> <router>`, and `sharded_repro.py` for each kind.

A transaction inserts an order, then runs something that is not allowed inside a transaction. The statement fails with the same code on both. MongoDB
has given the transaction up: commit answers 251 with `TransientTransactionError`, and nothing is stored. KalkiDB's router lets the commit
succeed, and **the insert is stored**, though the transaction had failed.

Seen for `$out`, `$unionWith`, `$currentOp` and a tailable `find`, with sharded and unsharded collections. `$merge`, `$collStats`, `$listSessions`
and `$changeStream` commit in the same way in `probes.py <mongos> <router> transactions`. Only an application that catches the error and
commits anyway is affected. KalkiDB without a router does it as MongoDB does. Other failures (a conflict, a duplicate key, a bad
operator, a division by zero) end the transaction on both.

Likely cause, from reading only: `fits` in `src/commands/transactions.rs` says that the transaction does not survive this. On a router the
refusal seems to come without `across::leave` marking the transaction as aborted.

### 2. Through a router, `killSessions` and `killAllSessions` leave open transactions alive (serious, open)

`python3 sharded_repro.py <mongos> <router>`, the cases with `killSessions` and `killAllSessions`.

A transaction inserts, an administrator kills its session through the router and is told `ok: 1`, then the client commits. MongoDB answers 251 and
stores nothing. KalkiDB commits. So a stuck transaction and its locks cannot be ended from a router in this way.
Without a router it works.

Likely cause, from reading only: `end` and `end_all` in `src/commands/session.rs` stop what this process holds, and the router's
own list of transactions (`src/sharding/across.rs`) and the shards are not told.

### 3. Small differences

No driver or mapper used here was affected. Each is shown by `python3 probes.py 27301 27201 <case>`, or with two routers' ports where it says router.

| Case | MongoDB | KalkiDB |
| --- | --- | --- |
| `handshake` | the old `OP_QUERY` message runs only `hello` and `isMaster`; `ping` and `find` get 352 | runs them |
| `handshake` | `OP_QUERY` on a collection: 5739101, "no longer supported" | 9, "no command given" |
| `lengths` | `OP_GET_MORE`: the same 5739101 | closes the connection without a word |
| `generic` | an empty command: 59 | 9 |
| `generic` | `help: true` describes the command | runs it |
| `generic` | takes `txnRetryCounter` | 40415, unknown field |
| `sections` | `ping` with a document sequence is accepted | 40415 |
| `handshake`, router | `maxAwaitTimeMS` without `topologyVersion`, or the reverse: 51760 | 31368 |
| `handshake`, router | `hello` has no `readOnly` | has `readOnly` |
| `transaction_cursors`, router | a cursor used with the wrong session or transaction: 50799 to 50803 | 50736 to 50740 |
| `retries`, router | `bulkWrite` says `retriedStmtIds`; a session number that is too old is a write error in an `ok: 1` reply | no such field; the command fails, with the same code 225 |
| `generic`, router | `createIndexes` has `raw` and `commitQuorum`; `count` has `shards` | has not |

The other differences are the words of messages. The largest group: a router says `no such cmd: x` on MongoDB and `no such command: 'x'` on KalkiDB.

## What held

- **Features** of nine drivers and eight mappers, on replica sets and through routers: the same answers. What differs is the order of results without a sort, the last digits of `$stdDevPop`, and the replies in the table above.
- **Data types**: nine languages wrote, nine read. Nothing differed, and all nine stored documents are the same bytes on both.
- **Rush hour on KalkiDB**, 3 members, killed, stepped down, frozen and stopped, with and without compression: up to 54,638 orders in a run, every rule held in each run. In the run with audits 6,310 snapshots balanced and 7,895 reads saw their own writes.
- **Rush hour on MongoDB**: the same rules held (5,805 orders, 13,823 snapshots and 16,367 reads of own writes in the run with audits).
- **Primary back after a kill**: 0.1 to 0.6 s on KalkiDB, 7.2 to 7.8 s on MongoDB, both with default settings. The time is taken from when the killed member was started again, about 3 s after the kill.
- **Sharded rush hour on KalkiDB**, two shards and two routers, 5 kills, chunks moving all the time: 9,612 orders, every rule held. 6 of 1,449 snapshots were refused with 246 `SnapshotUnavailable`, which clients may try again.
- **The same on MongoDB**: 2,708 orders. The stored data was right, but 12 of 1,202 snapshots showed books that did not balance, while chunks moved. The cause was not looked into, so this may be a fault of the audit as well. KalkiDB showed none.
- **Many clients**: 5,000 connections, none without an answer. Memory went from 16 to 19 MB on KalkiDB and from 307 to 963 MB on MongoDB.

An early suspicion was dropped: after a conflict the C driver sometimes gets 50940 for its commit through two routers. MongoDB does the same,
as the driver goes to the other router without a token.

## Benchmark

One machine with 4 cores and 15 GB: servers on cores 0 and 1, clients on cores 2 and 3. One database at a time, each a replica set of one
member with default settings, 200,000 orders, the same indexes, 8 workers, three rounds that take turns in who goes first, medians shown. No memory limit was set. Both
write to the disk before they confirm: 500 single inserts gave 501 `fdatasync` calls on KalkiDB and 506 on MongoDB.

The first table is the geometric mean over nine languages. Python and Ruby are limited by the client, so they show about the same speed on both.

Where KalkiDB is slower: Java's find by id (1.3×) and bulk insert (1.3×), PHP's bulk insert (1.4×), C#'s find by id (1.2×), and the disk use after a round of writes.
A longer Java run after a warm-up had KalkiDB level or ahead, so the client probably explains that one. PHP and C# were not looked into.
The last column tells how far the rounds were apart; where it is 1.4 or more, small differences mean nothing.

Medians of 3 rounds.

| Operation (all languages) | KalkiDB ops/s | MongoDB ops/s | KalkiDB p50 / p99 ms | MongoDB p50 / p99 ms | KalkiDB is |
| --- | ---: | ---: | ---: | ---: | ---: |
| insert | 12,397 | 7,619 | 0.57 / 1.79 | 0.90 / 3.02 | 1.6× faster |
| find by id | 19,767 | 19,422 | 0.34 / 1.25 | 0.35 / 1.16 | 1.0× faster |
| recent orders | 10,534 | 9,039 | 0.65 / 2.16 | 0.79 / 2.03 | 1.2× faster |
| update | 14,064 | 7,514 | 0.52 / 1.36 | 0.94 / 2.33 | 1.9× faster |
| find and modify | 17,467 | 7,218 | 0.41 / 1.06 | 0.98 / 2.74 | 2.4× faster |
| transaction | 3,973 | 2,803 | 1.88 / 3.82 | 2.73 / 4.91 | 1.4× faster |
| bulk insert 500 | 360 | 338 | 18.8 / 38.2 | 19.9 / 41.7 | 1.1× faster |
| report | 4,533 | 989 | 1.37 / 3.31 | 6.76 / 12.4 | 4.6× faster |

| Memory and disk | KalkiDB | MongoDB |
| --- | ---: | ---: |
| Loading 200,000 orders, s | 2.73 | 3.08 |
| Building two indexes, s | 0.04 | 0.52 |
| Memory after loading, MB | 110 | 474 |
| Disk after loading, MB | 96.0 | 218 |
| Memory after the round, MB | 233 | 1,038 |
| of it not files the system may drop, MB | 26.4 | 950 |
| Highest memory, MB | 235 | 1,038 |
| Disk after the round, MB | 379 | 339 |

| Operation | Language | KalkiDB ops/s | MongoDB ops/s | KalkiDB p50 / p99 ms | MongoDB p50 / p99 ms | KalkiDB is | Fastest round / slowest |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| insert | python | 4,390 | 4,347 | 1.66 / 4.61 | 1.70 / 4.35 | 1.0× faster | 1.1 |
| insert | node | 12,243 | 8,338 | 0.51 / 2.77 | 0.73 / 4.01 | 1.5× faster | 1.2 |
| insert | go | 28,425 | 11,213 | 0.25 / 0.81 | 0.61 / 1.77 | 2.5× faster | 1.2 |
| insert | java | 13,055 | 9,667 | 0.46 / 4.09 | 0.72 / 2.85 | 1.4× faster | 1.3 |
| insert | csharp | 7,813 | 8,407 | 0.91 / 4.48 | 0.81 / 3.25 | 1.1× slower | 1.1 |
| insert | php | 26,488 | 10,515 | 0.25 / 0.66 | 0.63 / 1.79 | 2.5× faster | 1.1 |
| insert | ruby | 2,016 | 2,132 | 3.94 / 5.30 | 3.72 / 5.46 | 1.1× slower | 1.2 |
| insert | rust | 25,601 | 11,208 | 0.30 / 0.58 | 0.64 / 1.61 | 2.3× faster | 1.2 |
| insert | c | 32,481 | 10,421 | 0.22 / 0.48 | 0.61 / 4.58 | 3.1× faster | 1.2 |
| find by id | python | 4,804 | 4,594 | 1.52 / 4.14 | 1.57 / 4.60 | 1.0× faster | 1.1 |
| find by id | node | 17,296 | 15,074 | 0.34 / 2.59 | 0.39 / 2.66 | 1.1× faster | 1.0 |
| find by id | go | 48,898 | 44,694 | 0.11 / 0.86 | 0.12 / 0.85 | 1.1× faster | 1.2 |
| find by id | java | 20,475 | 26,339 | 0.32 / 3.05 | 0.25 / 2.06 | 1.3× slower | 1.1 |
| find by id | csharp | 19,110 | 22,532 | 0.38 / 1.34 | 0.30 / 0.90 | 1.2× slower | 1.4 |
| find by id | php | 48,061 | 49,071 | 0.12 / 0.42 | 0.13 / 0.43 | 1.0× slower | 1.2 |
| find by id | ruby | 2,026 | 2,066 | 3.91 / 5.32 | 3.83 / 5.28 | 1.0× slower | 1.1 |
| find by id | rust | 36,212 | 32,633 | 0.22 / 0.41 | 0.24 / 0.42 | 1.1× faster | 1.1 |
| find by id | c | 82,201 | 64,687 | 0.09 / 0.22 | 0.12 / 0.22 | 1.3× faster | 1.2 |
| recent orders | python | 3,196 | 3,009 | 2.28 / 6.62 | 2.41 / 6.88 | 1.1× faster | 1.1 |
| recent orders | node | 6,220 | 5,971 | 0.84 / 4.51 | 0.88 / 4.34 | 1.0× faster | 1.3 |
| recent orders | go | 10,199 | 9,914 | 0.66 / 2.64 | 0.69 / 2.72 | 1.0× faster | 1.2 |
| recent orders | java | 18,158 | 19,587 | 0.36 / 3.36 | 0.36 / 1.35 | 1.1× slower | 1.1 |
| recent orders | csharp | 16,025 | 15,304 | 0.44 / 2.17 | 0.50 / 2.13 | 1.0× faster | 1.2 |
| recent orders | php | 22,162 | 20,261 | 0.28 / 0.85 | 0.36 / 0.65 | 1.1× faster | 1.8 |
| recent orders | ruby | 1,133 | 1,142 | 7.06 / 8.64 | 6.99 / 8.06 | 1.0× slower | 1.1 |
| recent orders | rust | 14,733 | 14,735 | 0.54 / 0.99 | 0.53 / 1.03 | 1.0× slower | 1.3 |
| recent orders | c | 73,204 | 22,134 | 0.10 / 0.25 | 0.36 / 0.46 | 3.3× faster | 1.2 |
| update | python | 4,665 | 4,672 | 1.57 / 4.35 | 1.57 / 3.86 | 1.0× slower | 1.0 |
| update | node | 15,846 | 9,028 | 0.43 / 1.66 | 0.78 / 2.26 | 1.8× faster | 1.6 |
| update | go | 29,647 | 9,889 | 0.25 / 0.66 | 0.63 / 1.83 | 3.0× faster | 1.1 |
| update | java | 17,099 | 9,280 | 0.40 / 1.95 | 0.78 / 2.23 | 1.8× faster | 1.4 |
| update | csharp | 17,877 | 9,670 | 0.40 / 1.02 | 0.74 / 1.77 | 1.8× faster | 1.3 |
| update | php | 25,219 | 10,193 | 0.28 / 0.72 | 0.65 / 1.82 | 2.5× faster | 1.2 |
| update | ruby | 2,106 | 2,051 | 3.74 / 5.26 | 3.87 / 5.28 | 1.0× faster | 1.2 |
| update | rust | 21,825 | 10,144 | 0.34 / 0.79 | 0.71 / 1.74 | 2.2× faster | 1.2 |
| update | c | 27,716 | 9,614 | 0.27 / 0.58 | 0.71 / 1.94 | 2.9× faster | 1.2 |
| find and modify | python | 4,726 | 4,812 | 1.54 / 4.34 | 1.56 / 3.87 | 1.0× slower | 1.0 |
| find and modify | node | 17,278 | 8,298 | 0.38 / 1.53 | 0.86 / 2.27 | 2.1× faster | 1.3 |
| find and modify | go | 38,471 | 10,231 | 0.19 / 0.60 | 0.69 / 1.78 | 3.8× faster | 1.2 |
| find and modify | java | 24,858 | 8,700 | 0.28 / 0.90 | 0.78 / 2.74 | 2.9× faster | 1.1 |
| find and modify | csharp | 26,032 | 9,182 | 0.27 / 0.75 | 0.74 / 2.08 | 2.8× faster | 1.3 |
| find and modify | php | 29,751 | 8,287 | 0.22 / 0.62 | 0.76 / 2.21 | 3.6× faster | 1.6 |
| find and modify | ruby | 2,174 | 2,104 | 3.64 / 5.09 | 3.81 / 5.22 | 1.0× faster | 1.3 |
| find and modify | rust | 30,359 | 9,499 | 0.24 / 0.49 | 0.76 / 4.63 | 3.2× faster | 1.3 |
| find and modify | c | 37,928 | 9,841 | 0.20 / 0.40 | 0.74 / 1.81 | 3.9× faster | 1.1 |
| transaction | python | 922 | 907 | 8.55 / 14.0 | 8.63 / 14.4 | 1.0× faster | 1.1 |
| transaction | node | 3,696 | 3,274 | 1.92 / 4.23 | 2.23 / 4.72 | 1.1× faster | 1.1 |
| transaction | go | 9,448 | 4,601 | 0.78 / 2.29 | 1.60 / 3.24 | 2.1× faster | 1.1 |
| transaction | java | 5,715 | 4,597 | 1.24 / 4.77 | 1.68 / 3.13 | 1.2× faster | 1.4 |
| transaction | csharp | 5,761 | 3,995 | 1.30 / 2.78 | 1.90 / 3.52 | 1.4× faster | 1.2 |
| transaction | php | 7,525 | 4,481 | 0.90 / 2.24 | 1.70 / 3.51 | 1.7× faster | 1.2 |
| transaction | ruby | 441 | 413 | 18.2 / 21.6 | 19.4 / 23.5 | 1.1× faster | 1.1 |
| transaction | rust | 7,086 | 4,821 | 1.13 / 1.51 | 1.57 / 2.95 | 1.5× faster | 1.1 |
| transaction | c | 9,909 | 4,764 | 0.79 / 1.33 | 1.64 / 2.82 | 2.1× faster | 1.2 |
| bulk insert 500 | python | 145 | 149 | 45.1 / 109 | 46.1 / 106 | 1.0× slower | 1.0 |
| bulk insert 500 | node | 223 | 219 | 32.3 / 66.5 | 30.3 / 64.5 | 1.0× faster | 1.2 |
| bulk insert 500 | go | 372 | 362 | 20.0 / 37.7 | 18.3 / 50.2 | 1.0× faster | 1.3 |
| bulk insert 500 | java | 364 | 483 | 19.0 / 39.4 | 12.3 / 28.2 | 1.3× slower | 1.5 |
| bulk insert 500 | csharp | 989 | 619 | 7.21 / 11.0 | 12.6 / 18.5 | 1.6× faster | 1.9 |
| bulk insert 500 | php | 447 | 643 | 11.8 / 23.7 | 9.42 / 18.5 | 1.4× slower | 1.6 |
| bulk insert 500 | ruby | 47.3 | 46.9 | 168 / 271 | 154 / 316 | 1.0× faster | 1.1 |
| bulk insert 500 | rust | 906 | 609 | 7.01 / 16.6 | 11.3 / 24.1 | 1.5× faster | 1.4 |
| bulk insert 500 | c | 1,212 | 898 | 5.37 / 13.6 | 7.53 / 15.0 | 1.3× faster | 1.3 |
| report | python | 4,716 | 1,170 | 1.48 / 4.09 | 6.62 / 11.6 | 4.0× faster | 1.1 |
| report | node | 5,707 | 1,198 | 1.29 / 2.80 | 6.52 / 11.7 | 4.8× faster | 1.1 |
| report | go | 5,483 | 1,097 | 1.25 / 4.73 | 6.81 / 13.3 | 5.0× faster | 1.2 |
| report | java | 5,212 | 986 | 1.27 / 3.32 | 8.23 / 17.8 | 5.3× faster | 1.2 |
| report | csharp | 4,949 | 982 | 0.60 / 0.97 | 2.30 / 3.29 | 5.0× faster | 1.8 |
| report | php | 3,911 | 850 | 1.30 / 9.29 | 8.31 / 18.5 | 4.6× faster | 1.1 |
| report | ruby | 1,947 | 903 | 3.94 / 5.33 | 8.32 / 14.4 | 2.2× faster | 1.2 |
| report | rust | 4,862 | 900 | 1.42 / 2.75 | 8.52 / 15.2 | 5.4× faster | 1.5 |
| report | c | 5,738 | 876 | 1.24 / 2.02 | 8.95 / 15.7 | 6.6× faster | 1.5 |
