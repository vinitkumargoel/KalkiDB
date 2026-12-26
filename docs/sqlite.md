# SandpiperDB or SQLite?

Both can run inside your program and keep their data in files. SQLite 3.54.1 takes SQL and keeps tables; SandpiperDB takes MongoDB's queries and keeps
documents. SandpiperDB is also a server, for data that several programs share. [How to use it as a library](embedded.md)

| Your situation | Better fit |
| --- | --- |
| An app on a phone, Windows or a Mac, or a very small device | **SQLite**: 1 MB, any system. SandpiperDB needs Linux and 13 MB. |
| A program that starts often, looks something up and ends | **SQLite**: opens a million documents in 1 ms, SandpiperDB in 293 ms |
| Least memory | **SQLite**: 2.5 MB with a million documents, SandpiperDB 11 MB |
| Tables that refer to each other, reports in SQL | **SQLite** |
| Data that has to be safe in production today | **SQLite**: used everywhere for two decades. SandpiperDB is a beta. |
| Mostly reads by id from Python or Node.js | **SQLite**: 1.7 to 3.2 times faster there. From C, SandpiperDB is slightly faster. |
| Many writes, or several threads that write | **SandpiperDB**: 3 to 8 times faster from C, 1.4 to 2.7 times from Python and Node.js |
| Documents of varying shape, or code that uses a MongoDB driver | **SandpiperDB** |
| Several programs or machines that share the data | **SandpiperDB** as a server |
| Users with rights, a standby that takes over | **SandpiperDB** as a server |

## Speed inside a program

Three rounds on 26 December 2026 on one 4-core Linux machine with 1 million documents of about 290 bytes, called from C; medians per second.

"SQLite" is a table with a column for each field and whole numbers as ids, which suits it best. "JSON" has the 12 random bytes that SandpiperDB had
as ids, and keeps each document in SQLite's binary JSON.

| One thread | SQLite | SQLite, JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 550,800 | 294,800 | 630,800 | 1.1x |
| Indexed query, 20 results | 90,900 | 68,000 | 114,200 | 1.3x |
| Group about 1,000 documents | 1,460 | 886 | 6,330 | 4.3x |
| Full scan of 1M documents | 25 | 10 | 38 | 1.5x |
| Insert | 147,900 | 32,300 | 379,500 | 2.6x |
| Insert confirmed on disk | 15,500 | 10,800 | 16,900 | 1.1x |
| Update | 64,700 | 47,000 | 256,500 | 4.0x |
| Mixed reads and updates | 115,500 | 76,400 | 337,300 | 2.9x |

| Four threads | SQLite | SQLite, JSON | SandpiperDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 1,125,000 | 966,900 | 1,668,000 | 1.5x |
| Indexed query, 20 results | 366,100 | 255,900 | 506,300 | 1.4x |
| Group about 1,000 documents | 6,820 | 3,280 | 23,530 | 3.4x |
| Full scan of 1M documents | 101 | 34 | 136 | 1.3x |
| Insert | 62,100 | 18,600 | 514,900 | 8.3x |
| Insert confirmed on disk | 15,100 | 8,750 | 23,600 | 1.6x |
| Update | 35,700 | 27,400 | 279,400 | 7.8x |
| Mixed reads and updates | 44,000 | 32,700 | 317,900 | 7.2x |
| Bulk load, documents | 1,036,000 | 58,400 | 1,297,000 | 1.3x |

SQLite writes one transaction at a time, so more threads make its writes slower. It loaded with one thread for the same reason, and SandpiperDB with four.
With the option for transactions, SandpiperDB's writes are 12 to 27% slower, except those confirmed on disk, and reads by id about 15%.

### From other languages

One thread and 50,000 documents. Both sides make a document or row of 10 values and read all of them back.

| Per second | Python: sqlite3 | SandpiperDB | Node.js: better-sqlite3 | SandpiperDB | Rust: rusqlite | SandpiperDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read by id | 289,400 | 166,900 | 592,300 | 187,800 | 683,500 | 319,300 |
| Indexed query, 20 results | 32,100 | 37,700 | 42,500 | 29,900 | 69,900 | 55,300 |
| Insert | 62,900 | 118,600 | 61,300 | 168,000 | 64,500 | 266,000 |
| Update | 85,900 | 118,400 | 89,700 | 153,900 | 90,600 | 229,500 |

Here most of the time of a read goes into turning BSON into objects of the language, which SandpiperDB leaves to MongoDB's own packages.

### As a server

A request to the server takes about 20 microseconds to go there and back, so one client at a time gets 48,400 reads and 44,700 inserts a second.
With 64 connections it is 376,700 reads and 323,800 inserts, and 136,400 inserts confirmed on disk: the server puts the writes of many clients on disk together.

### Footprint

| | SQLite | SQLite, JSON | SandpiperDB |
| --- | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 2.5 MB | 2.6 MB | 11 MB |
| Most own memory in a round | 6.8 MB | 7.2 MB | 40 MB |
| Disk, 1M documents loaded | 173 MB | 303 MB | 319 MB |
| From opening to the first answer, 1M documents | 1 ms | 1 ms | 293 ms |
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
  Both used up to 4 threads in one process on all 4 cores, and took turns within each round. "JSON" ran a few hours earlier,
  when SQLite was up to 30% slower on this machine.
- The server had 2 cores and the program that called it the other 2.
- **Safety:** SQLite used its write-ahead log. "Confirmed on disk" is `synchronous = full` and `j: true`, which promise the same. The other rows are
  `synchronous = normal` and SandpiperDB's default. There a power cut costs SandpiperDB up to the last 100 ms, and SQLite whatever came after
  its last checkpoint. Neither loses anything when only the program crashes.
- SQLite's files were mapped into memory (`mmap_size`), which made its reads about a quarter faster. The rest are its defaults.
- The other languages: `tests/bench/languages/`, medians of 3 rounds, with Python 3.13, Node.js 22 and rusqlite 0.37.
- The figures in [benchmarks.md](benchmarks.md) come from another machine, so don't set them beside these.

The first lines of `tests/bench/sqlite.c`, `load.c` and `run.py` say how to repeat it.
