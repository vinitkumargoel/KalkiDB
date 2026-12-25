# SandpiperDB

A small, fast database that speaks the MongoDB 9.0 protocol, written in Rust. Its only libraries are `libc` and, for encrypted connections, `rustls`.
MongoDB's own drivers, `mongosh`, `mongodump` and `mongorestore` work with it.

**Not ready for production yet.** Tests that try to break it are still running and features are being added.

## Build and run

```bash
cargo build --release                          # about 35 seconds on 4 cores
./target/release/sandpiperdb --dbpath ./data --port 27017
```

`--bind_ip` sets the address (default 127.0.0.1), `--threads` the number of event loops (default one per core) and
`--auth` makes users sign in. As with MongoDB, the first user can be created from the same machine.

## What works

Every feature is run on SandpiperDB and on MongoDB 9.0.9 and the answers are compared (`tests/harness`). "Partly" means that
some options are refused or some answers differ. What isn't supported is refused with an error, not passed over.

| Area | Works | Partly | Not yet | Total |
| --- | ---: | ---: | ---: | ---: |
| Reading and writing | 3 | 8 | 2 | 13 |
| Other commands | 24 | 12 | 42 | 78 |
| Query and projection operators | 28 | 1 | 8 | 37 |
| Update operators | 23 | 0 | 0 | 23 |
| Aggregation stages | 23 | 1 | 19 | 43 |
| Accumulators | 20 | 0 | 5 | 25 |
| Window functions | 23 | 1 | 12 | 36 |
| Expression operators | 120 | 11 | 39 | 170 |
| Aggregation variables | 4 | 0 | 3 | 7 |
| Index types and options | 11 | 0 | 7 | 18 |
| Collection types, validation and collation | 2 | 0 | 16 | 18 |
| BSON types | 23 | 1 | 1 | 25 |
| Users and security | 29 | 7 | 4 | 40 |
| Large features and tools | 10 | 1 | 10 | 21 |
| **Total** | **343** | **43** | **168** | **554** |

## Benchmark against MongoDB 9.0.9

One 4-core Linux machine: the server had 2 cores and the load generator the other 2, over loopback, with 1 million
documents. Figures are medians of three rounds. Each connection sends one request and waits for its answer.

| Work | MongoDB 9.0.9 | SandpiperDB | Ratio |
| --- | ---: | ---: | ---: |
| Bulk load, documents/s | 342,000 | 1,569,000 | 4.6x |
| Read by id, 64 connections, /s | 34,900 | 302,600 | 8.7x |
| Read by id, 1 connection, /s | 17,400 | 28,600 | 1.6x |
| Indexed query, /s | 15,500 | 140,500 | 9.1x |
| Group by, /s | 743 | 6,799 | 9.2x |
| Full scan of 1M documents, /s | 12 | 52 | 4.3x |
| Insert, /s | 31,800 | 259,200 | 8.2x |
| Insert confirmed on disk (`j: true`), /s | 25,000 | 93,800 | 3.7x |
| Update, /s | 24,800 | 199,800 | 8.1x |
| Mixed reads and writes, /s | 29,100 | 220,900 | 7.6x |
| Build an index on 1M documents | 1.57 s | 1.02 s | 1.5x |
| Slowest 1% of reads take at least | 2.5 ms | 0.37 ms | 6.7x |

| Footprint | MongoDB 9.0.9 | SandpiperDB |
| --- | ---: | ---: |
| Own memory, idle | 78 MB | 0.4 MB |
| Own memory, 1M documents loaded | 677 MB | 21 MB |
| Own memory, end of the round | 938 MB | 41 MB |
| Resident memory with cached files, end of the round | 1,025 MB | 666 MB |
| Disk, 1M documents loaded | 434 MB | 319 MB |
| Disk, end of the round | 646 MB | 1,091 MB |

- The rounds are timed, so SandpiperDB had inserted about 1.4 million more documents by the end and MongoDB about 0.23 million.
  The rows for the end of the round are therefore not like for like.
- SandpiperDB leaves documents in the operating system's file cache instead of a cache of its own. That memory counts as
  resident, but the system takes it back whenever another program needs it. Reads are slower until it fills again.
- Why reads stop short of 10x: about 70% of SandpiperDB's time per read is spent in the kernel's network code. An empty
  command (`ping`) reaches 412,000 a second, so a database that did no work would be about 12x here.
- Through one Node.js process the difference is small (from 11% slower to 75% faster in a benchmark of one application),
  because the driver is the bottleneck.

Run it with `tests/bench/run.py`; its first lines say how.

## What it doesn't do

- **No transactions, replication, sharding or change streams.** One server, no standby. Use `mongodump` for backups.
- **Indexes live in memory** and are rebuilt at start, so start-up time and memory grow with the data. 2.5 million
  documents with one extra index took 2.1 seconds and 45 MB.
- **Stages:** `$merge`, `$out`, `$graphLookup`, `$bucketAuto`, `$geoNear`. **Accumulators:** `$median`, `$percentile`.
- **Indexes:** text, geo, wildcard. **Collections:** views, time series, validators. Only the simple collation.
- `$exp`, `$ln`, `$log`, `$log10` and `$pow` of Decimal128 values are worked out at double precision; everything else is exact.
- No compression of messages or files.
- At most 512 GB of data files.
- Without `j: true`, a power cut can lose up to the last 100 ms of writes, the same as MongoDB's own setting. A crash of the
  database alone loses nothing that was answered.

## Tests

| Test | What it does |
| --- | --- |
| `cargo test` | index tree, regular expressions, password hashes, roles |
| `tests/compare.py` | sends the same random commands to SandpiperDB and MongoDB and compares the answers |
| `tests/crash.py` | kills the server or cuts its power (`powercut.c`) and checks every confirmed write |
| `tests/fuzz.py` | sends damaged messages |
| `tests/stress.py` | many clients changing the same data, then checks the totals |
| `tests/attack.py` | rights, sign-in, damaged messages, commands that never end, crowds of clients |
| `tests/disk.py` | full disk, failing system calls (`fail.c`), damaged and missing files, too little memory |
| `tests/indexscan.py` | random filters on arrays in arrays: an index must find what a scan finds |
| `tests/swarm.py` | many clients at once with random features, settings, kills and restarts, then checks everything |
| `tests/harness/run.py` | runs cases for each of MongoDB's features on both, compares the answers and counts how many match ([how to use it and add cases](tests/harness/README.md)) |
| `tests/harness/speed.py` | compares the speed and memory of two builds, or of a build and MongoDB, with one kind of query at a time and under load |

## License

Apache 2.0, see `LICENSE`. MongoDB is a trademark of MongoDB, Inc., which has nothing to do with this project.
