<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-dark.svg">
    <img src="docs/brand/logo-light.svg" alt="SandpiperDB" height="150">
  </picture>
</h1>

A small, fast database that speaks the MongoDB 9.0 protocol, written in Rust. Its only libraries are `libc` and, for encrypted connections, `rustls`.
MongoDB's own drivers, `mongosh`, `mongodump` and `mongorestore` work with it.

**Status: beta.** Single servers and replica sets pass every test we have that kills, starves, attacks or confuses them (see [Tests](#tests)),
but nobody has run this in production yet. Start with data you have a copy of, and keep backups. Sharding is switched off: it can lose writes.

## Build and run

```bash
cargo build --release                          # about 3 minutes
./target/release/sandpiperdb --dbpath ./data --port 27017
```

`--bind_ip` sets the address (default 127.0.0.1), `--threads` the number of event loops (default one per core) and
`--auth` makes users sign in. As with MongoDB, the first user can be created from the same machine.

## What works

Every feature is run on SandpiperDB and on MongoDB 9.0.9 and the answers are compared (`tests/harness`). "Partly" means that
some options are refused or some answers differ. What isn't supported is refused with an error, not passed over.

| Area | Works | Partly | Not yet | Cases passed |
| --- | ---: | ---: | ---: | ---: |
| Reading and writing | 12 | 1 | 0 | 355 of 359 |
| Other commands | 67 | 11 | 0 | 1,578 of 1,609 |
| Query and projection operators | 37 | 0 | 0 | 680 of 680 |
| Update operators | 23 | 0 | 0 | 834 of 834 |
| Aggregation stages | 43 | 0 | 0 | 599 of 599 |
| Accumulators | 25 | 0 | 0 | 380 of 380 |
| Window functions | 36 | 0 | 0 | 567 of 567 |
| Expression operators | 170 | 0 | 0 | 4,102 of 4,102 |
| Aggregation variables | 7 | 0 | 0 | 16 of 16 |
| Index types and options | 13 | 5 | 0 | 486 of 494 |
| Collection types, validation and collation | 16 | 2 | 0 | 536 of 540 |
| BSON types | 25 | 0 | 0 | 471 of 471 |
| Users and security | 43 | 1 | 0 | 791 of 794 |
| Large features and tools | 17 | 3 | 1 | 874 of 963 |
| **Total** | **534** | **23** | **1** | **12,269 of 12,408** |

## Benchmark against MongoDB 9.0.9 and DocumentDB 1.3.0

One 4-core Linux machine: the server had 2 cores and the load generator the other 2, over loopback, with 1 million
documents. Figures are medians of three rounds on 26 December 2026, on a Xeon at 2.1 GHz. Each connection sends one request and waits for its answer.
DocumentDB is the open source one, in its official Docker image: PostgreSQL 17 with DocumentDB's extensions and gateway.

| Work | MongoDB | DocumentDB | SandpiperDB | against MongoDB | against DocumentDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 358,000 | 178,900 | 1,200,500 | 3.4x | 6.7x |
| Read by id, 64 connections, /s | 39,200 | 14,700 | 243,400 | 6.2x | 17x |
| Read by id, 1 connection, /s | 18,400 | 4,730 | 26,600 | 1.5x | 5.6x |
| Indexed query, /s | 19,600 | 8,310 | 129,700 | 6.6x | 16x |
| Group by, /s | 803 | 346 | 6,430 | 8.0x | 19x |
| Full scan of 1M documents, /s | 13 | 0.4 | 53 | 4.2x | 145x |
| Insert, /s | 35,200 | 14,600 | 224,700 | 6.4x | 15x |
| Insert confirmed on disk (`j: true`), /s | 25,400 | 12,100 | 93,800 | 3.7x | 7.7x |
| Update, /s | 25,600 | 10,600 | 178,100 | 6.9x | 17x |
| Mixed reads and writes, /s | 31,300 | 11,500 | 189,300 | 6.0x | 16x |
| Build an index on 1M documents | 1.23 s | 6.0 s | 1.04 s | 1.2x | 5.8x |
| Slowest 1% of reads take at least | 2.1 ms | 8.2 ms | 0.66 ms | 3.2x | 12x |

| Footprint | MongoDB | DocumentDB | SandpiperDB |
| --- | ---: | ---: | ---: |
| Own memory, idle | 78 MB | 34 MB | 0.5 MB |
| Own memory, 1M documents loaded | 611 MB | 182 MB | 22 MB |
| Own memory, end of the round | 905 MB | 349 MB | 42 MB |
| Disk, 1M documents loaded | 315 MB | 1,010 MB | 319 MB |

- **Settings:** DocumentDB puts every write on disk before it answers unless told otherwise. That was switched off
  (`synchronous_commit`) except for `j: true`, so that all three promise the same. The rest are defaults. With a cache of a quarter of
  the machine's memory (`documentdb-tuned` in `tests/bench/run.py`) it used 563 MB in an earlier
  round on another machine; most speeds changed little, but it made 1.7 full scans a second.
- DocumentDB's connections were signed in before the clock started; the other two ran without users. No connection was encrypted.
- DocumentDB's own memory is that of all its processes with shared pages counted once. Its disk space includes PostgreSQL's
  write-ahead log. Its index time includes waiting for the background job that builds indexes.
- **Features:** in the 1,385 cases of `features.py` and `format.py` at commit e62d1e1, over the 554 features above, DocumentDB gives
  MongoDB's answers for 310 features, partly for 93 and not for 151. SandpiperDB at aac8f3e: 356, 36 and 162. Leaving out differences
  in form only, such as the order of fields, DocumentDB has 320, 83 and 151. It has transactions and text and geo queries, which
  SandpiperDB didn't have yet at that commit. The stricter cases added since then haven't been run on DocumentDB.
- The rounds are timed, so by the end of a round a faster server has inserted more documents.
- SandpiperDB leaves documents in the operating system's file cache instead of a cache of its own. That memory counts as
  resident, but the system takes it back whenever another program needs it. Reads are slower until it fills again.
- Why reads stop short of 10x MongoDB's: about 70% of SandpiperDB's time per read is spent in the kernel's network code. An empty
  command (`ping`) reaches 365,000 a second, so a database that did no work would be about 9x here. The lead depends on the machine:
  an earlier round on a slower one gave 7.1x for reads and 9.8x for indexed queries.
- Through one Node.js process the difference is small (from 11% slower to 75% faster in a benchmark of one application),
  because the driver is the bottleneck.

Run it with `tests/bench/run.py`; its first lines say how.

## What it doesn't do

- **Sharding is switched off.** The code is here, but tests showed that a confirmed write can be lost when a chunk moves to another shard, so
  the server refuses the options for it until that is fixed ([docs/sharding.md](docs/sharding.md)). Its cases count as not passed above.
- **Replica sets** work (`--replSet`, with `--keyFile` when users sign in), but a MongoDB server cannot be a member of one.
  [docs/replication.md](docs/replication.md) lists where they differ. After a failover, a snapshot session may be refused as too old,
  which MongoDB would go on with.
- **Indexes live in memory** and are rebuilt at start, so start-up time and memory grow with the data. 2.5 million
  documents with one extra index took 2.1 seconds and 45 MB.
- **Won't be added:** FIPS mode, version 1 certificates, `tlsCertificateSelector`, and the parts of `serverStatus` that describe
  MongoDB's own storage engine and locks. The log goes to standard error, so there is no log rotation.
- **There is no cache of plans**: each query is planned anew. `$planCacheStats` lists the queries that several indexes could
  serve, with the plan each gets now. `$queryStats` counts a sample of one query in a hundred, up to the first batch of each.
- No compression of data files.
- **Nothing is spilled to disk.** A stage that sorts or groups may hold 512 MB, and all of them a third of the machine's memory; past that
  the query fails, also with `allowDiskUse`. The memory goes back to the system about a second after the query.
- **JavaScript** (`$where`, `$function`, `$accumulator`) runs on a small engine of our own. It has no `Proxy`, typed arrays,
  `with` or async generators, and `eval` sees global variables only. One call may take 60 seconds and 100 MB.
- At most 512 GB of data files.
- Without `j: true`, a power cut can lose up to the last 100 ms of writes, the same as MongoDB's own setting. A crash of the
  database alone loses nothing that was answered.

## Tests

| Test | What it does |
| --- | --- |
| `tests/compare.py` | sends the same random commands to SandpiperDB and MongoDB and compares the answers |
| `cargo test` | index tree, regular expressions, password hashes, roles, JavaScript |
| `tests/cases/js.py` | 887 cases of server-side JavaScript that are run on SandpiperDB and MongoDB and compared |
| `tests/crash.py` | kills the server or cuts its power (`powercut.c`) and checks every confirmed write |
| `tests/fuzz.py` | sends damaged messages |
| `tests/stress.py` | many clients changing the same data, then checks the totals |
| `tests/attack.py` | rights, sign-in, damaged messages, commands that never end, crowds of clients |
| `tests/disk.py` | full disk, failing system calls (`fail.c`), damaged and missing files, too little memory |
| `tests/notscan.py` | the same for `$ne`, `$nin`, `$not` and `$exists` over values of every type and kinds of index |
| `tests/geoscan.py` | geo indexes must find what a scan finds, and `$near` the order that distances give |
| `tests/indexscan.py` | random filters on arrays in arrays: an index must find what a scan finds |
| `tests/chaos/run.py` | replica sets and sharded clusters whose members are killed, cut off, frozen and run out of disk, while transactions and chunk moves go on |
| `tests/pipeorder.py` | random pipelines must answer the same when their stages may not change places |
| `tests/oplogdiff.py` | random updates must be told in the oplog as MongoDB tells them |
| `tests/swarm.py` | many clients at once with random features, settings, kills and restarts, then checks everything |
| `tests/harness/run.py` | runs cases for each of MongoDB's features on both, compares the answers and counts how many match ([how to use it and add cases](tests/harness/README.md)) |
| `tests/harness/speed.py` | compares the speed and memory of two builds, or of a build and MongoDB, with one kind of query at a time and under load |

## License

Apache 2.0, see `LICENSE`. The sort orders of languages come from Unicode data, see `src/collation-LICENSE.txt`, and the rules for reading dates from timelib (MIT), see `src/timelib-LICENSE.txt`. MongoDB is a trademark of MongoDB, Inc., which has nothing to do with this project.
