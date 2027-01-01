# KalkiDB or SQLite?

Both can run inside your program and keep their data in files. SQLite 3.54.1 takes SQL and keeps tables; KalkiDB takes MongoDB's queries and keeps
documents. KalkiDB is also a server, for data that several programs share. [How to use it as a library](embedded.md)

| Your situation | Better fit |
| --- | --- |
| An app on a phone, Windows or a Mac, or a very small device | **SQLite**: 1 MB, any system. KalkiDB needs 14 MB and Linux: on Windows and macOS it is new and untried. |
| A program that starts often, looks something up and ends | **SQLite**: opens a million documents in 2 ms, KalkiDB in 211 ms |
| Least memory | **SQLite**: 2.5 MB with a million documents, KalkiDB 12 MB |
| Tables that refer to each other, reports in SQL | **SQLite** |
| Data that has to be safe in production today | **SQLite**: used everywhere for two decades. Nobody has run KalkiDB in production yet. |
| Mostly reads by id from Python or Node.js | **SQLite**: 1.8 to 3.4 times as fast there. From C with one thread the two are about equal. |
| Many writes, or several threads that write | **KalkiDB**: 4.6 to 6.7 times as fast from C, 1.4 to 2.4 times from Python and Node.js. One thread that waits for the disk on each write: SQLite is 1.3 times as fast |
| Documents of varying shape, or code that uses a MongoDB driver | **KalkiDB** |
| Several programs or machines that share the data | **KalkiDB** as a server |
| Users with rights, a standby that takes over | **KalkiDB** as a server |

## Speed inside a program

Three rounds on 26 December 2026 on one 4-core Linux machine (Xeon at 2.1 GHz) with 1 million documents of about 290 bytes, called from C; medians per second.
KalkiDB's figures are for commit [`9625c25`](https://github.com/vinitkumargoel/kalkidb/commit/9625c251a9f8814ce6251fd2513884fb8dc54c73), brought to that machine on 29 December: the library as it was on
the 26th and the new one took turns for four rounds on another, faster machine, and each figure is the published one times new / old. So they are estimates, as in [benchmarks.md](benchmarks.md#how-kalkidbs-figures-were-brought-up-to-date).

"SQLite" is a table with a column for each field and whole numbers as ids, which suits it best. "JSON" has the 12 random bytes that KalkiDB had
as ids, and keeps each document in SQLite's binary JSON.

| One thread | SQLite | SQLite, JSON | KalkiDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 412,500 | 244,100 | 379,000 | 0.9x |
| Indexed query, 20 results | 68,400 | 57,200 | 98,900 | 1.4x |
| Group about 1,000 documents | 969 | 739 | 12,900 | 13x |
| Full scan of 1M documents | 19 | 8.9 | 3,130 | 165x |
| Insert | 66,000 | 26,200 | 305,200 | 4.6x |
| Insert confirmed on disk | 12,900 | 8,870 | 10,100 | 0.8x |
| Update | 39,300 | 36,300 | 188,900 | 4.8x |
| Mixed reads and updates | 68,500 | 60,100 | 216,300 | 3.2x |

| Four threads | SQLite | SQLite, JSON | KalkiDB | against SQLite |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 812,900 | 720,300 | 1,031,300 | 1.3x |
| Indexed query, 20 results | 282,600 | 228,500 | 300,900 | 1.1x |
| Group about 1,000 documents | 4,320 | 2,930 | 59,300 | 14x |
| Full scan of 1M documents | 80 | 35 | 9,230 | 115x |
| Insert | 50,000 | 18,600 | 269,200 | 5.4x |
| Insert confirmed on disk | 11,700 | 8,770 | 14,400 | 1.2x |
| Update | 25,600 | 22,700 | 170,400 | 6.7x |
| Mixed reads and updates | 31,500 | 28,300 | 218,500 | 6.9x |
| Bulk load, documents | 756,800 | 40,500 | 926,800 | 1.2x |

SQLite writes one transaction at a time, so more threads make its writes slower. It loaded with one thread for the same reason, and KalkiDB with four.
KalkiDB's bulk load is for a later commit of the 29th, [`c80b6b1`](https://github.com/vinitkumargoel/kalkidb/commit/c80b6b1508b4d925aef0b1225c71b260e056a369), measured the same way in four rounds.
KalkiDB answers the full scan and the groups from [columns](columns.md) that it keeps in memory. The first scan of a field reads the documents, at 29 a second with one thread.
With the option for transactions, KalkiDB's writes were 14 to 23% slower, except those confirmed on disk, and reads by id 11 to 16% (one round on the 26th).

### From other languages

One thread and 50,000 documents. Both sides make a document or row of 10 values and read all of them back.

| Per second | Python: sqlite3 | KalkiDB | Node.js: better-sqlite3 | KalkiDB | Rust: rusqlite | KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read by id | 216,400 | 118,800 | 399,600 | 118,300 | 483,700 | 233,800 |
| Indexed query, 20 results | 23,900 | 25,200 | 43,000 | 17,700 | 47,000 | 40,300 |
| Insert | 38,600 | 90,400 | 41,500 | 101,400 | 39,300 | 188,800 |
| Update | 48,700 | 70,600 | 52,700 | 109,200 | 51,400 | 155,800 |

Here most of the time of a read goes into turning BSON into objects of the language, which KalkiDB leaves to MongoDB's own packages.

### As a server

A request to the server takes about 26 microseconds to go there and back, so one client at a time gets 36,900 reads and 31,600 inserts a second.
With 64 connections it is 238,700 reads and 202,100 inserts, and 82,200 inserts confirmed on disk: the server puts the writes of many clients on disk together.

### Footprint

| | SQLite | SQLite, JSON | KalkiDB |
| --- | ---: | ---: | ---: |
| Own memory, 1M documents loaded | 2.5 MB | 2.6 MB | 12 MB |
| Most own memory in a round | 6.8 MB | 6.8 MB | 40 MB |
| Disk, 1M documents loaded | 165 MB | 289 MB | 312 MB |
| From opening to the first answer, 1M documents | 2 ms | 2 ms | 211 ms |
| Library | 1.1 MB | | 14 MB |

KalkiDB keeps the indexes it uses in memory, so its memory grows with the data. These numbers are from before it opened a database without reading it: that
now takes milliseconds too, unless the program had crashed.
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
| Vector search | an extension | [`$vectorSearch`, with an index in memory](search.md#search-by-meaning) |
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
