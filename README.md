# SandpiperDB

A small, fast database that speaks MongoDB's protocol, written in Rust. Its only library is `libc`.
MongoDB's own drivers, `mongosh`, `mongodump` and `mongorestore` work with it.

## Build and run

```bash
cargo build --release                          # about 35 seconds on 4 cores
./target/release/sandpiperdb --dbpath ./data --port 27017
```

`--bind_ip` sets the address (default 127.0.0.1), `--threads` the number of event loops (default one per core) and
`--auth` makes users sign in. As with MongoDB, the first user can be created from the same machine.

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
- Decimal128 values are stored exactly, but compared and calculated at double precision.
- No encrypted connections (TLS), so keep it on a private address, and no compression of messages or files.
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
| `tests/roles.py` | compares what each role may do with MongoDB |
