# SandpiperDB or SQLite?

Both can run inside your program and keep their data in files. SQLite 3.54.1 takes SQL and keeps tables; SandpiperDB takes MongoDB's queries and keeps
documents. SandpiperDB is also a server, for data that several programs share. [How to use it as a library](embedded.md)

| Your situation | Better fit |
| --- | --- |
| An app on a phone, Windows or a Mac, or a very small device | **SQLite**: 1 MB, any system. SandpiperDB needs Linux and 13 MB. |
| A program that starts often, looks something up and ends | **SQLite**: opens a million documents in 1 ms, SandpiperDB in 254 ms |
| Least memory | **SQLite**: 2.4 MB with a million documents, SandpiperDB 22 MB |
| Tables that refer to each other, reports in SQL | **SQLite** |
| Data that has to be safe in production today | **SQLite**: used everywhere for two decades. SandpiperDB is a beta. |
| Mostly reads by id from Python or Node.js | **SQLite**: 1.7 to 3.3 times faster there. From C they are equal. |
| Many writes, or several threads that write | **SandpiperDB**: 4 to 10 times faster from C, 1.4 to 2.6 times from Python and Node.js |
| Documents of varying shape, or code that uses a MongoDB driver | **SandpiperDB** |
| Several programs or machines that share the data | **SandpiperDB** as a server |
| Users with rights, a standby that takes over | **SandpiperDB** as a server |

## Speed inside a program

Three rounds on 26 December 2026 on one 4-core Linux machine with 1 million documents of about 290 bytes, called from C; medians per second.

"SQLite" is a table with a column for each field and whole numbers as ids, which suits it best. "JSON" has the 12 random bytes that SandpiperDB had
as ids, and keeps each document in SQLite's binary JSON.

| One thread | SQLite | SQLite, JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 493,300 | 294,800 | 532,500 | 1.1x |
| Indexed query, 20 results | 87,200 | 68,000 | 132,600 | 1.5x |
| Group about 1,000 documents | 1,180 | 886 | 4,870 | 4.1x |
| Full scan of 1M documents | 22 | 10 | 29 | 1.3x |
| Insert | 103,900 | 32,300 | 385,500 | 3.7x |
| Insert confirmed on disk | 15,500 | 10,800 | 16,600 | 1.1x |
| Update | 58,000 | 47,000 | 241,300 | 4.2x |
| Mixed reads and updates | 97,300 | 76,400 | 316,800 | 3.3x |

| Four threads | SQLite | SQLite, JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 1,097,000 | 966,900 | 1,533,000 | 1.4x |
| Indexed query, 20 results | 355,700 | 255,900 | 492,000 | 1.4x |
| Group about 1,000 documents | 5,180 | 3,280 | 18,480 | 3.6x |
| Full scan of 1M documents | 89 | 34 | 109 | 1.2x |
| Insert | 58,800 | 18,600 | 571,100 | 9.7x |
| Insert confirmed on disk | 13,400 | 8,750 | 24,200 | 1.8x |
| Update | 33,400 | 27,400 | 289,800 | 8.7x |
| Mixed reads and updates | 41,000 | 32,700 | 329,800 | 8.0x |
| Bulk load, documents | 995,800 | 58,400 | 1,445,000 | 1.5x |

SQLite writes one transaction at a time, so more threads make its writes slower. It loaded with one thread for the same reason, and SandpiperDB with four.
With the option for transactions, SandpiperDB's writes are 17 to 31% slower, except those confirmed on disk, and reads up to 12%.

### From other languages

One thread and 50,000 documents. Both sides make a document or row of 10 values and read all of them back.

| Per second | Python: sqlite3 | SandpiperDB | Node.js: better-sqlite3 | SandpiperDB | Rust: rusqlite | SandpiperDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read by id | 265,600 | 156,100 | 553,600 | 167,800 | 652,400 | 326,300 |
| Indexed query, 20 results | 30,600 | 35,000 | 39,000 | 23,500 | 65,700 | 50,300 |
| Insert | 56,800 | 118,300 | 58,100 | 153,400 | 58,500 | 255,300 |
| Update | 76,200 | 108,100 | 77,500 | 147,200 | 78,300 | 194,600 |

Here most of the time of a read goes into turning BSON into objects of the language, which SandpiperDB leaves to MongoDB's own packages.

### As a server

A request to the server takes about 30 microseconds to go there and back, so one client at a time gets 29,700 reads and 27,700 inserts a second.
With 64 connections it is 342,500 reads and 298,500 inserts, and 126,700 inserts confirmed on disk: the server puts the writes of many clients on disk together.

### Footprint

| | SQLite | SQLite, JSON | SandpiperDB |
| --- | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 2.4 MB | 2.6 MB | 22 MB |
| Most own memory in a round | 6.9 MB | 7.2 MB | 88 MB |
| Disk, 1M documents loaded | 173 MB | 303 MB | 319 MB |
| From opening to the first answer, 1M documents | 1 ms | 1 ms | 254 ms |
| Library | 1.1 MB | | 13 MB |

SandpiperDB keeps its indexes in memory and rebuilds them whenever it opens, so its memory and its time to open grow with the data.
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
  Both used up to 4 threads in one process on all 4 cores, and took turns within each round. "JSON" ran a few hours earlier.
- The server had 2 cores and the program that called it the other 2.
- **Safety:** SQLite used its write-ahead log. "Confirmed on disk" is `synchronous = full` and `j: true`, which promise the same. The other rows are
  `synchronous = normal` and SandpiperDB's default. There a power cut costs SandpiperDB up to the last 100 ms, and SQLite whatever came after
  its last checkpoint. Neither loses anything when only the program crashes.
- SQLite's files were mapped into memory (`mmap_size`), which made its reads about a quarter faster. The rest are its defaults.
- The other languages: `tests/bench/languages/`, medians of 3 rounds, with Python 3.13, Node.js 22 and rusqlite 0.37.
- The figures in [benchmarks.md](benchmarks.md) come from another machine, so don't set them beside these.

The first lines of `tests/bench/sqlite.c`, `load.c` and `run.py` say how to repeat it.
