# SandpiperDB or SQLite?

SQLite 3.54.1 is a library: it runs inside your program and reads a file. SandpiperDB is a server: programs send it requests.
That decides more than any number below.

| Your situation | Better fit |
| --- | --- |
| An app on a phone, a desktop or a small device | **SQLite**: nothing to run, 1 MB, any system. SandpiperDB needs Linux. |
| One program that mostly reads, or does one thing at a time | **SQLite**: 2 to 17 times faster, except for totals and full scans |
| Tables that refer to each other, reports in SQL | **SQLite** |
| Data that has to be safe in production today | **SQLite**: used everywhere for two decades. SandpiperDB is a beta. |
| Many clients that write at the same time | **SandpiperDB**: 3 to 8 times faster |
| Several programs or machines that share the data | **SandpiperDB** |
| Documents of varying shape, or code that uses a MongoDB driver | **SandpiperDB** |
| Users with rights, a standby that takes over, change streams, expiring data | **SandpiperDB** |

SQLite's own authors [draw the line in the same place](https://www.sqlite.org/whentouse.html): a network between the program and its data, or many writers at once, call for a server.

## Speed

Three rounds on 26 December 2026 on one 4-core Linux machine with 1 million documents of about 290 bytes; medians.

"SQLite" has whole numbers as ids, which suits it best. "Random ids" gives it the 12 random bytes that SandpiperDB had, and "JSON" also keeps
each document in SQLite's binary JSON instead of columns.

### One client, one request at a time

| Work, per second | SQLite | Random ids | JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read by id | 505,900 | 303,400 | 294,800 | 29,700 | 0.06x |
| Indexed query, 20 results | 84,400 | 83,000 | 68,000 | 21,200 | 0.25x |
| Group about 1,000 documents | 1,240 | 1,180 | 886 | 3,540 | 2.9x |
| Full scan of 1M documents | 22 | 22 | 10 | 30 | 1.3x |
| Insert | 88,500 | 36,900 | 32,300 | 27,700 | 0.31x |
| Insert confirmed on disk | 15,700 | 11,500 | 10,800 | 7,260 | 0.46x |
| Update | 51,300 | 48,200 | 47,000 | 25,500 | 0.50x |
| Mixed reads and updates | 93,000 | 82,200 | 76,400 | 27,400 | 0.29x |

A request to a server takes about 30 microseconds to go there and back. SQLite has nothing to send.

### Many at once

SQLite had a thread and a connection for each of the 4 cores. SandpiperDB had 64 connections (16 for groups, 2 for scans).

| Work, per second | SQLite | Random ids | JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read by id | 1,182,000 | 1,032,000 | 966,900 | 342,500 | 0.29x |
| Indexed query, 20 results | 311,200 | 339,100 | 255,900 | 151,800 | 0.49x |
| Group about 1,000 documents | 5,020 | 4,990 | 3,280 | 8,080 | 1.6x |
| Full scan of 1M documents | 92 | 88 | 34 | 56 | 0.61x |
| Insert | 88,500 | 36,900 | 32,300 | 298,500 | 3.4x |
| Insert confirmed on disk | 15,700 | 11,500 | 10,800 | 126,700 | 8.1x |
| Update | 51,300 | 48,200 | 47,000 | 222,800 | 4.3x |
| Mixed reads and updates | 93,000 | 82,200 | 76,400 | 251,500 | 2.7x |
| Bulk load, documents | 1,011,000 | 64,100 | 58,400 | 1,595,000 | 1.6x |

SQLite writes one transaction at a time, and four threads taking turns were slower than one. Its write rows above are therefore those of a single
thread, the best it did; with four it inserted 60,700 a second. SandpiperDB puts the writes of many clients on disk together.

### Footprint

| | SQLite | Random ids | JSON | SandpiperDB |
| --- | ---: | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 2.5 MB | 2.6 MB | 2.6 MB | 22 MB |
| Most own memory in a round | 6.9 MB | 6.9 MB | 7.2 MB | 58 MB |
| Disk, 1M documents loaded | 173 MB | 216 MB | 303 MB | 319 MB |
| From opening to the first answer, 1M documents | 1 ms | 2 ms | 1 ms | 302 ms |
| Program | 1.1 MB | | | 15 MB |

SandpiperDB keeps its indexes in memory and rebuilds them at every start, so both of its figures grow with the data.
By the end of a round it held more documents, because it inserted more in the same time.

## Features

| | SQLite | SandpiperDB |
| --- | --- | --- |
| Language | SQL | MongoDB's commands and aggregation |
| Joins, transactions, views, window functions | yes | yes (transactions on a replica set) |
| Foreign keys, triggers | yes | no |
| Documents | JSON in a column, indexed by expression | native, with arrays indexed element by element |
| Text search | FTS5 | text indexes |
| Places on a map | R-Tree and Geopoly: boxes and polygons on a plane | points, lines and polygons on a sphere |
| Vector search | an extension | no |
| Clients over a network | no | yes, with TLS |
| Users, roles and rights | no | yes |
| Writers at the same time | one for each file | many |
| Standby that takes over | no | replica sets |
| Data spread over machines | no | sharding (new) |
| Following changes as they happen | hooks inside one program | change streams |
| Expiring data (TTL), capped collections, time series | no, you write it yourself | yes |
| Systems | nearly all | Linux |
| Largest database | 281 TB | 512 GB of data files |

## How it was measured

- `tests/bench/sqlite.c` does what `tests/bench/load.c` asks of a server, with the same documents and prepared statements. Every value read is looked at.
- SQLite ran in the program that used it, on all 4 cores. SandpiperDB had 2 cores and the program that called it the other 2.
- **Safety:** SQLite used its write-ahead log. "Confirmed on disk" is `synchronous = full` and `j: true`, which promise the same. The other rows are
  `synchronous = normal` and SandpiperDB's default. There a power cut costs SandpiperDB up to the last 100 ms, and SQLite whatever came after
  its last checkpoint. Neither loses anything when only the program crashes.
- SQLite's files were mapped into memory (`mmap_size`), which made its reads about a quarter faster. The rest are its defaults.
- SandpiperDB was commit 6a1547c. Its reads varied most between rounds, from 312,000 to 348,000 a second, and one later run gave 230,000. The figures in
  [benchmarks.md](benchmarks.md) come from another machine, so don't set them beside these.
- Behind a slow driver, such as one Node.js process, SandpiperDB's figures are lower.

The first lines of `tests/bench/sqlite.c` and `tests/bench/run.py` say how to repeat it.
