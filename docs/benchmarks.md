# Benchmark against MongoDB 9.0.9 and DocumentDB 1.3.0

One 4-core Linux machine: the server had 2 cores and the load generator the other 2, over loopback, with 1 million
documents. MongoDB's and DocumentDB's figures are medians of three rounds that took turns on 26 December 2026, on a Xeon at 2.1 GHz.
KalkiDB's are for the tuned build of commit [`21a66c9`](https://github.com/vinitkumargoel/kalkidb/commit/21a66c9fc08d4d220f8f19954437dfbd611e5a12), **brought to that machine** from
measurements on another one on 29 December 2026: [how, and what was measured](#how-kalkidbs-figures-were-brought-up-to-date).
Each connection sends one request and waits for its answer.
DocumentDB is the open source one, in its official Docker image: PostgreSQL 17 with DocumentDB's extensions and gateway.

| Work | MongoDB | DocumentDB | KalkiDB | against MongoDB | against DocumentDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 339,200 | 180,800 | 745,300 | 2.2x | 4.1x |
| Read by id, 64 connections, /s | 37,000 | 13,600 | 223,300 | 6.0x | 16x |
| Read by id, 1 connection, /s | 16,800 | 4,710 | 36,000 | 2.1x | 7.6x |
| Indexed query, /s | 16,200 | 6,930 | 114,700 | 7.1x | 17x |
| Group by, /s | 770 | 337 | 23,200 | 30x | 69x |
| Full scan of 1M documents, /s | 11 | 0.4 | 4,040 | 367x | 10,100x |
| Insert, /s | 32,500 | 13,700 | 199,900 | 6.2x | 15x |
| Insert, 1 connection, /s | 14,900 | 3,640 | 31,800 | 2.1x | 8.7x |
| Insert confirmed on disk (`j: true`), /s | 25,200 | 11,800 | 73,600 | 2.9x | 6.2x |
| Update, /s | 23,300 | 10,700 | 100,500 | 4.3x | 9.4x |
| Mixed reads and writes, /s | 28,300 | 11,200 | 129,800 | 4.6x | 12x |
| Build an index on 1M documents | 1.22 s | 6.0 s | 1.14 s | 1.1x | 5.3x |
| Slowest 1% of reads take at least | 2.5 ms | 8.4 ms | 0.50 ms | 5.0x | 17x |

| Footprint | MongoDB | DocumentDB | KalkiDB |
| --- | ---: | ---: | ---: |
| Own memory, idle | 78 MB | 34 MB | 1.6 MB |
| Own memory, 1M documents loaded | 702 MB | 182 MB | 13 MB |
| Own memory, with a second index | 772 MB | 309 MB | 31 MB |
| Own memory, end of the round | 876 MB | 356 MB | 38 MB |
| Disk, 1M documents loaded | 404 MB | 963 MB | 307 MB |

- **Full scan and group by** are answered from [columns](columns.md), numbers kept in memory. The first query or two for a field
  still read the documents, about 55 scans a second.
- **Slower than before:** bulk loads by a quarter, updates by 28% and mixed work by 18% compared with commit `d0a6768`. Measured without the
  work that comes before them in a round, updates are as fast as before. Later commits improve this
  (issues [149](https://github.com/vinitkumargoel/kalkidb/issues/149) and [155](https://github.com/vinitkumargoel/kalkidb/issues/155)), which these figures don't include.
- **Settings:** DocumentDB puts every write on disk before it answers unless told otherwise. That was switched off
  (`synchronous_commit`) except for `j: true`, so that all three promise the same. KalkiDB ran with `--threads 2`, one event loop for each core, where
  its default is at least 4: with those, its slowest reads take longer ([issue 156](https://github.com/vinitkumargoel/kalkidb/issues/156)). The rest are defaults. With a cache of a quarter of
  the machine's memory (`documentdb-tuned` in `tests/bench/run.py`) it used 563 MB in an earlier
  round on another machine; most speeds changed little, but it made 1.7 full scans a second.
- DocumentDB's connections were signed in before the clock started; the other two ran without users. No connection was encrypted.
- DocumentDB's own memory is that of all its processes with shared pages counted once. Its disk space includes PostgreSQL's
  write-ahead log. Its index time includes waiting for the background job that builds indexes.
- KalkiDB's rounds differ by up to 27%, but bulk loads, updates and mixed work by 37 to 56%, and the slowest 1% of reads twofold. MongoDB's three rounds differ by up to a third, and its full scans by half;
  DocumentDB's by up to 13%, but with one connection by up to three quarters. The medians even that out only in part.
- The rounds are timed, so by the end of a round a faster server has inserted more documents.
- KalkiDB leaves documents in the operating system's file cache instead of a cache of its own. That memory counts as
  resident, but the system takes it back whenever another program needs it. Reads are slower until it fills again.
- Why reads stop short of 10x MongoDB's: about 70% of KalkiDB's time per read is spent in the kernel's network code. An empty
  command (`ping`) reaches 319,900 a second, so a database that did no work would be about 9x here. The lead depends on the machine:
  an earlier round on a slower one gave 7.1x for reads and 9.8x for indexed queries.
- Through one Node.js process the difference is small (from 11% slower to 75% faster in a benchmark of one application),
  because the driver is the bottleneck.

## How KalkiDB's figures were brought up to date

The machine of 26 December was not at hand on the 29th, and the new one is faster: MongoDB and the old KalkiDB both did 20 to 45% more on it in most rows. New
figures from there beside old ones from here would credit KalkiDB with a faster processor. So the old and the new KalkiDB took turns on the new machine,
and each figure above is the published one times new / old. That is an estimate for the first machine, not a measurement on it.

As a check, MongoDB ran on the new machine too. These are plain measurements, medians of three rounds, and of eight for KalkiDB in the rows that were repeated:

| Work, all on the machine of 29 December | MongoDB | KalkiDB `d0a6768` | KalkiDB `21a66c9` | against MongoDB |
| --- | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 452,000 | 1,330,800 | 979,100 | 2.2x |
| Read by id, 64 connections, /s | 49,800 | 308,600 | 307,000 | 6.2x |
| Read by id, 1 connection, /s | 20,200 | 42,400 | 43,200 | 2.1x |
| Indexed query, /s | 25,300 | 145,300 | 148,700 | 5.9x |
| Group by, /s | 1,040 | 8,450 | 25,800 | 25x |
| Full scan of 1M documents, /s | 7 | 62 | 4,600 | 656x |
| Insert, /s | 42,900 | 270,100 | 274,600 | 6.4x |
| Insert, 1 connection, /s | 18,200 | 39,100 | 40,000 | 2.2x |
| Insert confirmed on disk (`j: true`), /s | 36,100 | 112,300 | 107,300 | 3.0x |
| Update, /s | 33,900 | 198,500 | 142,400 | 4.2x |
| Mixed reads and writes, /s | 39,400 | 210,900 | 173,000 | 4.4x |
| Own memory, 1M documents loaded | 588 MB | 10 MB | 13 MB | |

The leads agree with the table above within a fifth, except for the full scan, where MongoDB's own rounds differ twofold. For the queries below, the new
build took turns with commit `237a53c`, which has the same source without the tuning, and the whole-collection figures were brought up to date in the same way.

## Queries about a whole collection

Counts, totals, groups, sorts and searches that look at all of 1 million documents, one after the other over one connection. These are medians in
milliseconds of three rounds in which the servers took turns on 28 December 2026, with [columns](columns.md). KalkiDB's were [brought up to date](#how-kalkidbs-figures-were-brought-up-to-date) on the 29th. "Indexed"
means that both servers have an index made for each of these queries, with all the fields that it reads.

| Query | MongoDB, ms | KalkiDB, ms | faster | MongoDB indexed, ms | KalkiDB indexed, ms | faster |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Count, one of 500 cities | 374 | 1.20 | 312x | 0.84 | 0.23 | 3.7x |
| Count, a range of amounts | 362 | 2.66 | 136x | 15.1 | 0.26 | 58x |
| Count, two conditions | 537 | 1.90 | 283x | 11.7 | 0.21 | 56x |
| Find a name that isn't there | 298 | 1.58 | 189x | 0.23 | 0.22 | 1.0x |
| Find by three conditions | 422 | 2.50 | 169x | 0.54 | 0.38 | 1.4x |
| Count by age | 286 | 4.71 | 61x | 290 | 3.54 | 82x |
| Sum and average by city | 685 | 11.3 | 61x | 699 | 9.48 | 74x |
| Total and maximum | 323 | 18.0 | 18x | 395 | 16.2 | 24x |
| Sums by group of a tenth | 394 | 7.00 | 56x | 47.2 | 6.36 | 7.4x |
| Revenue with tax by month | 828 | 21.9 | 38x | 809 | 24.0 | 34x |
| Highest 10 | 284 | 2.12 | 134x | 0.44 | 0.30 | 1.5x |
| Highest 10 of a half | 473 | 2.57 | 184x | 0.48 | 0.32 | 1.5x |
| Distinct cities | 679 | 3.44 | 197x | 2.86 | 0.84 | 3.4x |
| Distinct ages of a half | 470 | 2.25 | 209x | 0.52 | 0.24 | 2.2x |
| Averages by age of 1,000 | 4.01 | 0.50 | 8.0x | 1.51 | 0.73 | 2.1x |

- Without a fitting index KalkiDB finds, counts and sorts 134 to 312 times as fast. Totals and groups are 18 to 61 times as fast: every number is added up in the
  order of the documents, so that the last digit is the one that these give.
- With an index made for the query, MongoDB finds a few documents in under a millisecond too. Most of what is left is the way there and back, so the lead is
  1 to 4 times. Counts of many keys are 56 to 58 times as fast, and totals over everything 24 to 82 times, because MongoDB reads every key for them.
- The last query has an index on the group's number in all four cases, and in the "indexed" ones also the other fields.
- The first query or two for a field read the documents, and make the column. That took KalkiDB 30 to 500 ms here.
- The database has to have memory for the columns: 2 to 8 MB for each field here.
- This is a shared machine, and both servers took up to twice as long as on another day. So compare only what was measured in the same hour.

Under load in the same rounds, brought up to date in the same way:

| Work | MongoDB | KalkiDB | against MongoDB |
| --- | ---: | ---: | ---: |
| Full scan of 1M documents, 2 connections, /s | 4 | 1,900 | 475x |
| Group by over an index, 16 connections, /s | 474 | 8,450 | 18x |
| Read by id, 64 connections, /s | 21,800 | 171,700 | 7.9x |
| Insert, /s | 16,000 | 144,900 | 9.1x |
| Update, /s | 11,000 | 87,400 | 7.9x |

Reads, inserts and updates do not use columns. The lead over MongoDB is larger here than in the first table because MongoDB lost more on the slower machine.

[Twelve more situations](scenarios.md), from hard disks to 100 million documents, were measured beside MongoDB. SQLite is a library, not a server, so it has [a page of its own](sqlite.md). So has [a server with 1 core and 1 GB](small-servers.md).

## Run it yourself

`tests/bench/run.py` runs one round of one server; its first lines say how. `tests/bench/whole.py` does the same for the queries about a whole collection. [`benchmarks.json`](benchmarks.json) has all
numbers of this page, of [sqlite.md](sqlite.md) and of [small-servers.md](small-servers.md) for programs, and `tools/readme_chart.py` draws the charts in the README from it.
