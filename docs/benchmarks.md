# Benchmark against MongoDB 9.0.9 and DocumentDB 1.3.0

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
- The rounds are timed, so by the end of a round a faster server has inserted more documents.
- SandpiperDB leaves documents in the operating system's file cache instead of a cache of its own. That memory counts as
  resident, but the system takes it back whenever another program needs it. Reads are slower until it fills again.
- Why reads stop short of 10x MongoDB's: about 70% of SandpiperDB's time per read is spent in the kernel's network code. An empty
  command (`ping`) reaches 365,000 a second, so a database that did no work would be about 9x here. The lead depends on the machine:
  an earlier round on a slower one gave 7.1x for reads and 9.8x for indexed queries.
- Through one Node.js process the difference is small (from 11% slower to 75% faster in a benchmark of one application),
  because the driver is the bottleneck.

SQLite is a library, not a server, so it has [a page of its own](sqlite.md).

## After the memory work

The table above was measured before the index of documents was made smaller. This compares the versions before and after on one
other machine (4 cores, Xeon at 2.8 GHz), again as medians of three rounds that took turns. Rounds differ by up to 15% here.

| Work | Before | After | Change |
| --- | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 21.8 MB | 10.4 MB | -52% |
| Own memory, with a second index | 35.4 MB | 24.1 MB | -32% |
| Own memory, end of the round | 43.4 MB | 24.7 MB | -43% |
| Read by id, 1 connection, /s | 21,300 | 31,700 | +49% |
| Read by id, 64 connections, /s | 293,900 | 284,700 | -3% |
| Indexed query, /s | 111,700 | 131,900 | +18% |
| Group by, /s | 6,040 | 7,310 | +21% |
| Full scan of 1M documents, /s | 48 | 62 | +29% |
| Bulk load, documents/s | 1,199,000 | 1,098,100 | -8% |
| Insert, /s | 263,100 | 231,100 | -12% |
| Insert confirmed on disk, /s | 103,000 | 98,800 | -4% |
| Update, /s | 183,700 | 171,300 | -7% |
| Mixed reads and writes, /s | 221,000 | 194,900 | -12% |
| Scan of 200,000 documents after each was updated once more, in random order | 717 ms | 10 ms | 70x as fast |

Smaller entries take more work to add, which is what inserts and loads lose.

## Run it yourself

`tests/bench/run.py` runs one round of one server; its first lines say how. The charts in the README are drawn by `tools/readme_chart.py`
from the numbers on this page.
