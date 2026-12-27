# SandpiperDB or SQLite?

Both can run inside your program and keep their data in files. SQLite 3.54.1 takes SQL and keeps tables; SandpiperDB takes MongoDB's queries and keeps
documents. SandpiperDB is also a server, for data that several programs share. [How to use it as a library](embedded.md)

| Your situation | Better fit |
| --- | --- |
| An app on a phone, Windows or a Mac, or a very small device | **SQLite**: 1 MB, any system. SandpiperDB needs Linux and 13 MB. |
| A program that starts often, looks something up and ends | **SQLite**: opens a million documents in 2 ms, SandpiperDB in 389 ms |
| Least memory | **SQLite**: 2.5 MB with a million documents, SandpiperDB 11 MB |
| Tables that refer to each other, reports in SQL | **SQLite** |
| Data that has to be safe in production today | **SQLite**: used everywhere for two decades. SandpiperDB is a beta. |
| Mostly reads by id from Python or Node.js | **SQLite**: 1.7 to 3.2 times faster there. From C with one thread the two are about equal. |
| Many writes, or several threads that write | **SandpiperDB**: 4 to 7 times as fast from C, 1.5 to 2.5 times from Python and Node.js. One thread that waits for the disk on each write: SQLite is slightly faster |
| Documents of varying shape, or code that uses a MongoDB driver | **SandpiperDB** |
| Several programs or machines that share the data | **SandpiperDB** as a server |
| Users with rights, a standby that takes over | **SandpiperDB** as a server |

## Speed inside a program

Three rounds on 26 December 2026 on one 4-core Linux machine (Xeon at 2.1 GHz) with 1 million documents of about 290 bytes, called from C; medians per second.
SandpiperDB is at commit [`d0a6768`](https://github.com/vinitkumargoel/sandpiperdb/commit/d0a6768a39c9e8a72192f69d4fb7fddb9493ab50).

"SQLite" is a table with a column for each field and whole numbers as ids, which suits it best. "JSON" has the 12 random bytes that SandpiperDB had
as ids, and keeps each document in SQLite's binary JSON.

| One thread | SQLite | SQLite, JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 412,500 | 244,100 | 388,000 | 0.9x |
| Indexed query, 20 results | 68,400 | 57,200 | 102,500 | 1.5x |
| Group about 1,000 documents | 969 | 739 | 4,140 | 4.3x |
| Full scan of 1M documents | 19 | 8.9 | 30 | 1.6x |
| Insert | 66,000 | 26,200 | 282,900 | 4.3x |
| Insert confirmed on disk | 12,900 | 8,870 | 10,700 | 0.8x |
| Update | 39,300 | 36,300 | 197,500 | 5.0x |
| Mixed reads and updates | 68,500 | 60,100 | 226,300 | 3.3x |

| Four threads | SQLite | SQLite, JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 812,900 | 720,300 | 1,136,000 | 1.4x |
| Indexed query, 20 results | 282,600 | 228,500 | 359,800 | 1.3x |
| Group about 1,000 documents | 4,320 | 2,930 | 16,900 | 3.9x |
| Full scan of 1M documents | 80 | 35 | 114 | 1.4x |
| Insert | 50,000 | 18,600 | 303,600 | 6.1x |
| Insert confirmed on disk | 11,700 | 8,770 | 14,300 | 1.2x |
| Update | 25,600 | 22,700 | 171,900 | 6.7x |
| Mixed reads and updates | 31,500 | 28,300 | 219,400 | 7.0x |
| Bulk load, documents | 756,800 | 40,500 | 883,100 | 1.2x |

SQLite writes one transaction at a time, so more threads make its writes slower. It loaded with one thread for the same reason, and SandpiperDB with four.
With the option for transactions, SandpiperDB's writes are 14 to 23% slower, except those confirmed on disk, and reads by id 11 to 16% (one round).

### From other languages

One thread and 50,000 documents. Both sides make a document or row of 10 values and read all of them back.

| Per second | Python: sqlite3 | SandpiperDB | Node.js: better-sqlite3 | SandpiperDB | Rust: rusqlite | SandpiperDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read by id | 216,400 | 124,600 | 399,600 | 124,400 | 483,700 | 244,400 |
| Indexed query, 20 results | 23,900 | 26,000 | 43,000 | 18,100 | 47,000 | 41,900 |
| Insert | 38,600 | 92,800 | 41,500 | 104,600 | 39,300 | 190,600 |
| Update | 48,700 | 75,000 | 52,700 | 112,000 | 51,400 | 166,300 |

Here most of the time of a read goes into turning BSON into objects of the language, which SandpiperDB leaves to MongoDB's own packages.

### As a server

A request to the server takes about 26 microseconds to go there and back, so one client at a time gets 35,400 reads and 31,100 inserts a second.
With 64 connections it is 224,500 reads and 196,600 inserts, and 77,000 inserts confirmed on disk: the server puts the writes of many clients on disk together.

### Footprint

| | SQLite | SQLite, JSON | SandpiperDB |
| --- | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 2.5 MB | 2.6 MB | 11 MB |
| Most own memory in a round | 6.8 MB | 6.8 MB | 29 MB |
| Disk, 1M documents loaded | 165 MB | 289 MB | 304 MB |
| From opening to the first answer, 1M documents | 2 ms | 2 ms | 389 ms |
| Library | 1.1 MB | | 13 MB |

SandpiperDB keeps its indexes in memory and reads all data whenever it opens, so its memory and its time to open grow with the data. (It rebuilt the
indexes at each opening when this was measured. Now it saves them, so opening again is faster than this.)
By the end of a round it held several times as many documents, because it inserted more in the same time.

## Features

| | SQLite | SandpiperDB |
| --- | --- | --- |
| Language | SQL | MongoDB's commands and aggregation |
| Joins, transactions, views, window functions | yes | yes (transactions are an option) |
| Foreign keys, triggers | yes | no |
| Documents | JSON in a column, indexed by expression | native, with arrays indexed element by element |
| Text search | FTS5 | text indexes |
| Places on a map | R-Tree and Geopoly: boxes and polygons on a plane | points, lines and polygons on a sphere |
| Vector search | an extension | no |
| Inside a program | yes | yes |
| Clients over a network | no | yes, with TLS |
| Users, roles and rights | no | yes, as a server |
| Writers at the same time | one for each file | many |
| Standby that takes over | no | replica sets, as a server |
| Data spread over machines | no | sharding (new), as a server |
| Following changes as they happen | hooks inside one program | change streams |
| Expiring data (TTL), capped collections, time series | no, you write it yourself | yes |
| Systems | nearly all | Linux |
| Largest database | 281 TB | 512 GB of data files |

## How it was measured

- `tests/bench/sqlite.c` and `tests/bench/load.c` do the same work with the same documents. SQLite has prepared statements, and every value read is looked at.
  Both used up to 4 threads in one process on all 4 cores, and took turns within each round.
  Another machine earlier that day gave 1.1x for reads by id and 2.6x for inserts with one thread, so expect some difference on yours.
- The server had 2 cores and the program that called it the other 2.
- **Safety:** SQLite used its write-ahead log. "Confirmed on disk" is `synchronous = full` and `j: true`, which promise the same. The other rows are
  `synchronous = normal` and SandpiperDB's default. There a power cut costs SandpiperDB up to the last 100 ms, and SQLite whatever came after
  its last checkpoint. Neither loses anything when only the program crashes.
- SQLite's files were mapped into memory (`mmap_size`), which made its reads about a quarter faster. The rest are its defaults.
- The other languages: `tests/bench/languages/`, medians of 3 rounds, with Python 3.13, Node.js 22, better-sqlite3 12 and rusqlite 0.37. Later
  changes to the packages aren't in the table.
- The server's figures are those of [benchmarks.md](benchmarks.md), measured on the same machine an hour before.

The first lines of `tests/bench/sqlite.c`, `load.c` and `run.py` say how to repeat it.
