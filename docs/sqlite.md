# KalkiDB or SQLite?

Both can run inside your program and keep their data in files. SQLite 3.54.1 takes SQL and keeps tables; KalkiDB takes MongoDB's queries and keeps
documents. KalkiDB is also a server, for data that several programs share. [How to use it as a library](embedded.md)

| Your situation | Better fit |
| --- | --- |
| An app on a phone, Windows or a Mac, or a very small device | **SQLite**: 1 MB, any system. KalkiDB needs Linux and 14 MB. |
| A program that starts often, looks something up and ends | **SQLite**: opens a million documents in 2 ms, KalkiDB in 211 ms |
| Least memory | **SQLite**: 2.5 MB with a million documents, KalkiDB 12 MB |
| Tables that refer to each other, reports in SQL | **SQLite** |
| Data that has to be safe in production today | **SQLite**: used everywhere for two decades. KalkiDB is a beta. |
| Mostly reads by id from Python or Node.js | **SQLite**: 2 to 3.5 times faster there. From C with one thread the two are about equal. |
| Many writes, or several threads that write | **KalkiDB**: 4 to 6 times as fast from C, 1.4 to 2.5 times from Python and Node.js. One thread that waits for the disk on each write: SQLite is 1.8 times as fast |
| Documents of varying shape, or code that uses a MongoDB driver | **KalkiDB** |
| Several programs or machines that share the data | **KalkiDB** as a server |
| Users with rights, a standby that takes over | **KalkiDB** as a server |

## Speed inside a program

Three rounds on 26 December 2026 on one 4-core Linux machine (Xeon at 2.1 GHz) with 1 million documents of about 290 bytes, called from C; medians per second.
KalkiDB's figures are for commit [`21a66c9`](https://github.com/vinitkumargoel/kalkidb/commit/21a66c9fc08d4d220f8f19954437dfbd611e5a12), brought to that machine on 29 December: the library as it was on
the 26th and the new one took turns for five rounds on another, faster machine, and each figure is the published one times new / old. So they are estimates, as in [benchmarks.md](benchmarks.md#how-kalkidbs-figures-were-brought-up-to-date).

"SQLite" is a table with a column for each field and whole numbers as ids, which suits it best. "JSON" has the 12 random bytes that KalkiDB had
as ids, and keeps each document in SQLite's binary JSON.

| One thread | SQLite | SQLite, JSON | KalkiDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 412,500 | 244,100 | 386,600 | 0.9x |
| Indexed query, 20 results | 68,400 | 57,200 | 90,300 | 1.3x |
| Group about 1,000 documents | 969 | 739 | 13,000 | 13x |
| Full scan of 1M documents | 19 | 8.9 | 3,260 | 172x |
| Insert | 66,000 | 26,200 | 282,400 | 4.3x |
| Insert confirmed on disk | 12,900 | 8,870 | 7,260 | 0.6x |
| Update | 39,300 | 36,300 | 187,700 | 4.8x |
| Mixed reads and updates | 68,500 | 60,100 | 197,500 | 2.9x |

| Four threads | SQLite | SQLite, JSON | KalkiDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 812,900 | 720,300 | 1,200,000 | 1.5x |
| Indexed query, 20 results | 282,600 | 228,500 | 241,000 | 0.9x |
| Group about 1,000 documents | 4,320 | 2,930 | 47,600 | 11x |
| Full scan of 1M documents | 80 | 35 | 14,200 | 178x |
| Insert | 50,000 | 18,600 | 284,900 | 5.7x |
| Insert confirmed on disk | 11,700 | 8,770 | 10,300 | 0.9x |
| Update | 25,600 | 22,700 | 150,200 | 5.9x |
| Mixed reads and updates | 31,500 | 28,300 | 227,600 | 7.2x |
| Bulk load, documents | 756,800 | 40,500 | 675,500 | 0.9x |

SQLite writes one transaction at a time, so more threads make its writes slower. It loaded with one thread for the same reason, and KalkiDB with four.
KalkiDB answers the full scan and the groups from [columns](columns.md) that it keeps in memory. The first scan of a field reads the documents, at 29 a second with one thread.
Alone and into an empty directory, the bulk load is only 4% slower than on the 26th, which would make it 1.1x.
With the option for transactions, KalkiDB's writes were 14 to 23% slower, except those confirmed on disk, and reads by id 11 to 16% (one round on the 26th).

### From other languages

One thread and 50,000 documents. Both sides make a document or row of 10 values and read all of them back.

| Per second | Python: sqlite3 | KalkiDB | Node.js: better-sqlite3 | KalkiDB | Rust: rusqlite | KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read by id | 216,400 | 110,800 | 399,600 | 115,500 | 483,700 | 226,100 |
| Indexed query, 20 results | 23,900 | 24,400 | 43,000 | 16,800 | 47,000 | 39,200 |
| Insert | 38,600 | 85,500 | 41,500 | 101,800 | 39,300 | 181,900 |
| Update | 48,700 | 68,700 | 52,700 | 110,100 | 51,400 | 154,500 |

Here most of the time of a read goes into turning BSON into objects of the language, which KalkiDB leaves to MongoDB's own packages.

### As a server

A request to the server takes about 26 microseconds to go there and back, so one client at a time gets 36,000 reads and 31,800 inserts a second.
With 64 connections it is 223,300 reads and 199,900 inserts, and 73,600 inserts confirmed on disk: the server puts the writes of many clients on disk together.

### Footprint

| | SQLite | SQLite, JSON | KalkiDB |
| --- | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 2.5 MB | 2.6 MB | 12 MB |
| Most own memory in a round | 6.8 MB | 6.8 MB | 40 MB |
| Disk, 1M documents loaded | 165 MB | 289 MB | 312 MB |
| From opening to the first answer, 1M documents | 2 ms | 2 ms | 211 ms |
| Library | 1.1 MB | | 14 MB |

KalkiDB keeps its indexes in memory and reads all data whenever it opens, so its memory and its time to open grow with the data. It saves its indexes, so
opening takes about the same time with one more index.
By the end of a round it held several times as many documents, because it inserted more in the same time.

## Features

| | SQLite | KalkiDB |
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
  `synchronous = normal` and KalkiDB's default. There a power cut costs KalkiDB up to the last 100 ms, and SQLite whatever came after
  its last checkpoint. Neither loses anything when only the program crashes.
- SQLite's files were mapped into memory (`mmap_size`), which made its reads about a quarter faster. The rest are its defaults.
- The other languages: `tests/bench/languages/`, medians of 3 rounds, with Python 3.13, Node.js 22, better-sqlite3 12 and rusqlite 0.37. KalkiDB's figures
  were brought up to date with five rounds.
- The server's figures are those of [benchmarks.md](benchmarks.md).

The first lines of `tests/bench/sqlite.c`, `load.c` and `run.py` say how to repeat it.
