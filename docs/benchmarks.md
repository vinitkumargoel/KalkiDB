# Benchmark against MongoDB 9.0.9 and DocumentDB 1.3.0

One 4-core Linux machine: the server had 2 cores and the load generator the other 2, over loopback, with 1 million
documents. Figures are medians of three rounds that took turns on 26 December 2026, on a Xeon at 2.1 GHz, with KalkiDB at commit
[`d0a6768`](https://github.com/vinitkumargoel/kalkidb/commit/d0a6768a39c9e8a72192f69d4fb7fddb9493ab50). Each connection sends one request and waits for its answer.
DocumentDB is the open source one, in its official Docker image: PostgreSQL 17 with DocumentDB's extensions and gateway.

| Work | MongoDB | DocumentDB | KalkiDB | against MongoDB | against DocumentDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 339,200 | 180,800 | 1,013,000 | 3.0x | 5.6x |
| Read by id, 64 connections, /s | 37,000 | 13,600 | 224,500 | 6.1x | 16x |
| Read by id, 1 connection, /s | 16,800 | 4,710 | 35,400 | 2.1x | 7.5x |
| Indexed query, /s | 16,200 | 6,930 | 112,100 | 6.9x | 16x |
| Group by, /s | 770 | 337 | 7,600 | 9.9x | 23x |
| Full scan of 1M documents, /s | 11 | 0.4 | 55 | 5.1x | 155x |
| Insert, /s | 32,500 | 13,700 | 196,600 | 6.0x | 14x |
| Insert, 1 connection, /s | 14,900 | 3,640 | 31,100 | 2.1x | 8.6x |
| Insert confirmed on disk (`j: true`), /s | 25,200 | 11,800 | 77,000 | 3.1x | 6.5x |
| Update, /s | 23,300 | 10,700 | 140,100 | 6.0x | 13x |
| Mixed reads and writes, /s | 28,300 | 11,200 | 158,300 | 5.6x | 14x |
| Build an index on 1M documents | 1.22 s | 6.0 s | 1.11 s | 1.1x | 5.4x |
| Slowest 1% of reads take at least | 2.5 ms | 8.4 ms | 0.51 ms | 4.8x | 17x |

| Footprint | MongoDB | DocumentDB | KalkiDB |
| --- | ---: | ---: | ---: |
| Own memory, idle | 78 MB | 34 MB | 0.6 MB |
| Own memory, 1M documents loaded | 702 MB | 182 MB | 10 MB |
| Own memory, with a second index | 772 MB | 309 MB | 23 MB |
| Own memory, end of the round | 876 MB | 356 MB | 23 MB |
| Disk, 1M documents loaded | 404 MB | 963 MB | 304 MB |

- **Settings:** DocumentDB puts every write on disk before it answers unless told otherwise. That was switched off
  (`synchronous_commit`) except for `j: true`, so that all three promise the same. The rest are defaults. With a cache of a quarter of
  the machine's memory (`documentdb-tuned` in `tests/bench/run.py`) it used 563 MB in an earlier
  round on another machine; most speeds changed little, but it made 1.7 full scans a second.
- DocumentDB's connections were signed in before the clock started; the other two ran without users. No connection was encrypted.
- DocumentDB's own memory is that of all its processes with shared pages counted once. Its disk space includes PostgreSQL's
  write-ahead log. Its index time includes waiting for the background job that builds indexes.
- In the rows above, KalkiDB's three rounds differ by up to 13%. MongoDB's differ by up to a third, and its full scans by half;
  DocumentDB's by up to 13%, but with one connection by up to three quarters. The medians even that out only in part.
- The rounds are timed, so by the end of a round a faster server has inserted more documents.
- KalkiDB leaves documents in the operating system's file cache instead of a cache of its own. That memory counts as
  resident, but the system takes it back whenever another program needs it. Reads are slower until it fills again.
- Why reads stop short of 10x MongoDB's: about 70% of KalkiDB's time per read is spent in the kernel's network code. An empty
  command (`ping`) reaches 319,900 a second, so a database that did no work would be about 9x here. The lead depends on the machine:
  an earlier round on a slower one gave 7.1x for reads and 9.8x for indexed queries.
- Through one Node.js process the difference is small (from 11% slower to 75% faster in a benchmark of one application),
  because the driver is the bottleneck.

## Queries about a whole collection

Counts, totals, groups, sorts and searches that look at all of 1 million documents, one after the other over one connection. These are medians in
milliseconds of three rounds in which the servers took turns on 28 December 2026, with [columns](columns.md), which are newer than the table above. "Indexed"
means that both servers have an index made for each of these queries, with all the fields that it reads.

| Query | MongoDB, ms | KalkiDB, ms | faster | MongoDB indexed, ms | KalkiDB indexed, ms | faster |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Count, one of 500 cities | 374 | 1.20 | 311x | 0.84 | 0.23 | 3.6x |
| Count, a range of amounts | 362 | 3.01 | 120x | 15.1 | 0.26 | 59x |
| Count, two conditions | 537 | 1.80 | 298x | 11.7 | 0.21 | 57x |
| Find a name that isn't there | 298 | 1.50 | 199x | 0.23 | 0.22 | 1.0x |
| Find by three conditions | 422 | 2.47 | 171x | 0.54 | 0.38 | 1.4x |
| Count by age | 286 | 3.87 | 74x | 290 | 3.02 | 96x |
| Sum and average by city | 685 | 10.3 | 67x | 699 | 8.73 | 80x |
| Total and maximum | 323 | 17.5 | 18x | 395 | 15.9 | 25x |
| Sums by group of a tenth | 394 | 6.92 | 57x | 47.2 | 6.39 | 7.4x |
| Revenue with tax by month | 828 | 18.1 | 46x | 809 | 19.0 | 43x |
| Highest 10 | 284 | 2.16 | 131x | 0.44 | 0.30 | 1.5x |
| Highest 10 of a half | 473 | 2.78 | 170x | 0.48 | 0.32 | 1.5x |
| Distinct cities | 679 | 4.12 | 165x | 2.86 | 0.76 | 3.8x |
| Distinct ages of a half | 470 | 2.46 | 191x | 0.52 | 0.24 | 2.1x |
| Averages by age of 1,000 | 4.01 | 0.52 | 7.7x | 1.51 | 0.72 | 2.1x |

- Without a fitting index KalkiDB finds, counts and sorts 120 to 311 times as fast. Totals and groups are 18 to 74 times as fast: every number is added up in the
  order of the documents, so that the last digit is the one that these give.
- With an index made for the query, MongoDB finds a few documents in under a millisecond too. Most of what is left is the way there and back, so the lead is
  1 to 4 times. Counts of many keys are 57 to 59 times as fast, and totals over everything 25 to 96 times, because MongoDB reads every key for them.
- The last query has an index on the group's number in all four cases, and in the "indexed" ones also the other fields.
- The first query or two for a field read the documents, and make the column. That took KalkiDB 30 to 500 ms here.
- The database has to have memory for the columns: 2 to 8 MB for each field here.
- This is a shared machine, and both servers took up to twice as long as on another day. So compare only what was measured in the same hour.

Under load in the same rounds:

| Work | MongoDB | KalkiDB | against MongoDB |
| --- | ---: | ---: | ---: |
| Full scan of 1M documents, 2 connections, /s | 4 | 1,810 | 453x |
| Group by over an index, 16 connections, /s | 474 | 8,220 | 17x |
| Read by id, 64 connections, /s | 21,800 | 167,700 | 7.7x |
| Insert, /s | 16,000 | 137,000 | 8.6x |
| Update, /s | 11,000 | 92,900 | 8.4x |

Reads, inserts and updates do not use columns. The lead over MongoDB is larger here than in the first table only because MongoDB lost more on the slower machine: a build without
columns and one with them were equally fast in nine rounds that took turns.

SQLite is a library, not a server, so it has [a page of its own](sqlite.md). So has [a server with 1 core and 1 GB](small-servers.md).

## Run it yourself

`tests/bench/run.py` runs one round of one server; its first lines say how. `tests/bench/whole.py` does the same for the queries about a whole collection. The charts in the README are drawn by `tools/readme_chart.py`
from the numbers on this page.
