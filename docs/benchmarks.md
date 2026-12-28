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
milliseconds of three rounds on the same machine, MongoDB's on 27 and KalkiDB's on 28 December 2026, with [columns](columns.md), which are newer than the table above. "Indexed" means that both servers
have an index made for each of these queries, with all the fields that it reads.

| Query | MongoDB, ms | KalkiDB, ms | faster | MongoDB indexed, ms | KalkiDB indexed, ms | faster |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Count, one of 500 cities | 239 | 0.72 | 333x | 0.87 | 0.16 | 5.4x |
| Count, a range of amounts | 245 | 1.58 | 155x | 11.0 | 0.18 | 63x |
| Count, two conditions | 304 | 1.15 | 264x | 9.29 | 0.20 | 46x |
| Find a name that isn't there | 203 | 0.68 | 298x | 0.16 | 0.15 | 1.0x |
| Find by three conditions | 289 | 1.00 | 290x | 0.56 | 0.22 | 2.6x |
| Count by age | 195 | 2.25 | 86x | 193 | 2.16 | 89x |
| Sum and average by city | 402 | 6.90 | 58x | 370 | 7.00 | 53x |
| Total and maximum | 234 | 13.9 | 17x | 223 | 14.0 | 16x |
| Sums by group of a tenth | 288 | 4.30 | 67x | 35.6 | 4.32 | 8.2x |
| Revenue with tax by month | 608 | 15.2 | 40x | 580 | 15.3 | 38x |
| Highest 10 | 267 | 0.95 | 282x | 0.29 | 0.17 | 1.6x |
| Highest 10 of a half | 288 | 1.21 | 237x | 0.22 | 0.19 | 1.2x |
| Distinct cities | 467 | 3.07 | 152x | 2.11 | 0.81 | 2.6x |
| Distinct ages of a half | 320 | 1.77 | 181x | 0.54 | 0.20 | 2.7x |
| Averages by age of 1,000 | 3.14 | 0.27 | 12x | 1.10 | 0.64 | 1.7x |

- Without a fitting index KalkiDB finds and counts 152 to 333 times as fast. Totals and groups are 17 to 86 times as fast: every number is added up in the order
  of the documents, so that the last digit is the one that these give.
- With an index made for the query, MongoDB finds a few documents in under a millisecond too. Most of what is left is the way there and back, so the lead is
  1 to 5 times. Counts of many keys are 46 to 63 times as fast, and totals over everything 16 to 89 times, because MongoDB reads every key for them.
- The last query has an index on the group's number in all four cases, and in the "indexed" ones also the other fields.
- The first query or two for a field read the documents, and make the column. That took KalkiDB 30 to 300 ms here.
- The database has to have memory for the columns: 2 to 8 MB for each field here.

Under load on the same day, two rows of the first table changed much. The others are as they were, within the differences between rounds:

| Work | MongoDB | KalkiDB | against MongoDB |
| --- | ---: | ---: | ---: |
| Full scan of 1M documents, 2 connections, /s | 10 | 3,420 | 342x |
| Group by over an index, 16 connections, /s | 896 | 15,000 | 17x |
| Read by id, 64 connections, /s | 42,300 | 235,200 | 5.6x |
| Insert, /s | 36,400 | 199,200 | 5.5x |
| Update, /s | 27,700 | 152,600 | 5.5x |

SQLite is a library, not a server, so it has [a page of its own](sqlite.md). So has [a server with 1 core and 1 GB](small-servers.md).

## Run it yourself

`tests/bench/run.py` runs one round of one server; its first lines say how. `tests/bench/whole.py` does the same for the queries about a whole collection. The charts in the README are drawn by `tools/readme_chart.py`
from the numbers on this page.
