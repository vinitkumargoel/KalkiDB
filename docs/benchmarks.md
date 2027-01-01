# Benchmark against MongoDB 9.0.9 and DocumentDB 1.3.0

One 4-core Linux machine: the server had 2 cores and the load generator the other 2, over loopback, with 1 million
documents. MongoDB's and DocumentDB's figures are medians of three rounds that took turns on 26 December 2026, on a Xeon at 2.1 GHz.
KalkiDB's are for the tuned build of commit [`9625c25`](https://github.com/vinitkumargoel/kalkidb/commit/9625c251a9f8814ce6251fd2513884fb8dc54c73), **brought to that machine** from
measurements on another one on 29 December 2026: [how, and what was measured](#how-kalkidbs-figures-were-brought-up-to-date).
Each connection sends one request and waits for its answer.
DocumentDB is the open source one, in its official Docker image: PostgreSQL 17 with DocumentDB's extensions and gateway.

| Work | MongoDB | DocumentDB | KalkiDB | against MongoDB | against DocumentDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 339,200 | 180,800 | 1,179,000 | 3.5x | 6.5x |
| Read by id, 64 connections, /s | 37,000 | 13,600 | 238,700 | 6.5x | 18x |
| Read by id, 1 connection, /s | 16,800 | 4,710 | 36,900 | 2.2x | 7.8x |
| Indexed query, /s | 16,200 | 6,930 | 135,300 | 8.4x | 20x |
| Group by, /s | 770 | 337 | 27,100 | 35x | 80x |
| Full scan of 1M documents, /s | 11 | 0.4 | 4,020 | 365x | 10,050x |
| Insert, /s | 32,500 | 13,700 | 202,100 | 6.2x | 15x |
| Insert, 1 connection, /s | 14,900 | 3,640 | 31,600 | 2.1x | 8.7x |
| Insert confirmed on disk (`j: true`), /s | 25,200 | 11,800 | 82,200 | 3.3x | 7.0x |
| Update, /s | 23,300 | 10,700 | 141,400 | 6.1x | 13x |
| Mixed reads and writes, /s | 28,300 | 11,200 | 177,300 | 6.3x | 16x |
| Build an index on 1M documents | 1.22 s | 6.0 s | 1.11 s | 1.1x | 5.4x |
| Slowest 1% of reads take at least | 2.5 ms | 8.4 ms | 0.42 ms | 6.0x | 20x |

| Footprint | MongoDB | DocumentDB | KalkiDB |
| --- | ---: | ---: | ---: |
| Own memory, idle | 78 MB | 34 MB | 1.9 MB |
| Own memory, 1M documents loaded | 702 MB | 182 MB | 12 MB |
| Own memory, with a second index | 772 MB | 309 MB | 29 MB |
| Own memory, end of the round | 876 MB | 356 MB | 39 MB |
| Disk, 1M documents loaded | 404 MB | 963 MB | 309 MB |

- **Full scan and group by** are answered from [columns](columns.md), numbers kept in memory. The first query or two for a field
  still read the documents, about 55 scans a second.
- **The bulk load** is for commit [`c80b6b1`](https://github.com/vinitkumargoel/kalkidb/commit/c80b6b1508b4d925aef0b1225c71b260e056a369), a later one of the 29th that loads faster. It was measured the same way, in five rounds.
- **Against commit `d0a6768` of the 26th** no row is slower, and mixed work is 12% faster. That is with these settings: a plain build with its default threads and 8 connections
  was 11% slower at bulk loads and 28% at inserts ([195](https://github.com/vinitkumargoel/kalkidb/issues/195)). An earlier build of the 29th was slower at bulk loads, updates and mixed work;
  that is fixed ([149](https://github.com/vinitkumargoel/kalkidb/issues/149), [155](https://github.com/vinitkumargoel/kalkidb/issues/155), [before and after](scenarios/after-the-fixes.md)).
- **Settings:** DocumentDB puts every write on disk before it answers unless told otherwise. That was switched off
  (`synchronous_commit`) except for `j: true`, so that all three promise the same. KalkiDB ran with `--threads 2`, one event loop for each core, where
  its default is at least 4 ([how those do](scenarios/after-the-fixes.md#many-connections-default-settings)). The rest are defaults. With a cache of a quarter of
  the machine's memory (`documentdb-tuned` in `tests/bench/run.py`) it used 563 MB in an earlier
  round on another machine; most speeds changed little, but it made 1.7 full scans a second.
- DocumentDB's connections were signed in before the clock started; the other two ran without users. No connection was encrypted.
- DocumentDB's own memory is that of all its processes with shared pages counted once. Its disk space includes PostgreSQL's
  write-ahead log. Its index time includes waiting for the background job that builds indexes.
- KalkiDB's rounds differ by up to 26%, but inserts confirmed on disk by 44%, and the old build's slowest 1% of reads twofold. MongoDB's three rounds differ by up to a third, and its full scans by half;
  DocumentDB's by up to 13%, but with one connection by up to three quarters. The medians even that out only in part.
- The rounds are timed, so by the end of a round a faster server has inserted more documents.
- KalkiDB leaves documents in the operating system's file cache instead of a cache of its own. That memory counts as
  resident, but the system takes it back whenever another program needs it. Reads are slower until it fills again.
- Why reads stop short of 10x MongoDB's: about 70% of KalkiDB's time per read is spent in the kernel's network code. An empty
  command (`ping`) reaches 319,900 a second, so a database that did no work would be about 9x here. The lead depends on the machine:
  an earlier round on a slower one gave 7.1x for reads and 9.8x for indexed queries.
- Through one Node.js process with MongoDB's driver the difference is small, because the driver is the bottleneck. [Our own client](#from-nodejs) is about 10 times as fast there, and MongoDB gains from it as well.

## How KalkiDB's figures were brought up to date

The machine of 26 December was not at hand on the 29th, and the new one is faster: MongoDB and the old KalkiDB both did 20 to 45% more on it in most rows. New
figures from there beside old ones from here would credit KalkiDB with a faster processor. So the old and the new KalkiDB took turns on the new machine,
and each figure above is the published one times new / old. That is an estimate for the first machine, not a measurement on it.

As a check, MongoDB ran on the new machine too. These are plain measurements, medians of three rounds for MongoDB and five for each KalkiDB:

| Work, all on the machine of 29 December | MongoDB | KalkiDB `d0a6768` | KalkiDB `9625c25` | against MongoDB |
| --- | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 435,000 | 1,375,700 | 1,461,200 | 3.4x |
| Read by id, 64 connections, /s | 49,400 | 311,000 | 330,600 | 6.7x |
| Read by id, 1 connection, /s | 19,700 | 42,200 | 44,000 | 2.2x |
| Indexed query, /s | 24,200 | 146,100 | 176,300 | 7.3x |
| Group by, /s | 1,000 | 8,750 | 31,200 | 31x |
| Full scan of 1M documents, /s | 15 | 61 | 4,450 | 297x |
| Insert, /s | 37,700 | 272,100 | 279,700 | 7.4x |
| Insert, 1 connection, /s | 17,900 | 39,900 | 40,500 | 2.3x |
| Insert confirmed on disk (`j: true`), /s | 34,700 | 105,600 | 112,800 | 3.3x |
| Update, /s | 33,300 | 199,800 | 201,700 | 6.1x |
| Mixed reads and writes, /s | 37,600 | 211,200 | 236,600 | 6.3x |
| Own memory, 1M documents loaded | 598 MB | 10 MB | 12 MB |  |

The leads agree with the table above within a fifth, except for the full scan, where MongoDB's own rounds differ twofold. For the queries below, the new
build took turns with commit `237a53c`, which has the same source without the tuning, and the whole-collection figures were brought up to date in the same way.

## Queries about a whole collection

Counts, totals, groups, sorts and searches that look at all of 1 million documents, one after the other over one connection. These are medians in
milliseconds of three rounds in which the servers took turns on 28 December 2026, with [columns](columns.md). KalkiDB's were [brought up to date](#how-kalkidbs-figures-were-brought-up-to-date) on the 29th. "Indexed"
means that both servers have an index made for each of these queries, with all the fields that it reads.

| Query | MongoDB, ms | KalkiDB, ms | faster | MongoDB indexed, ms | KalkiDB indexed, ms | faster |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Count, one of 500 cities | 374 | 1.12 | 334x | 0.84 | 0.21 | 4.0x |
| Count, a range of amounts | 362 | 2.73 | 133x | 15.1 | 0.24 | 63x |
| Count, two conditions | 537 | 1.75 | 307x | 11.7 | 0.20 | 58x |
| Find a name that isn't there | 298 | 1.45 | 206x | 0.23 | 0.21 | 1.1x |
| Find by three conditions | 422 | 2.42 | 174x | 0.54 | 0.37 | 1.5x |
| Count by age | 286 | 3.92 | 73x | 290 | 3.00 | 97x |
| Sum and average by city | 685 | 10.2 | 67x | 699 | 8.93 | 78x |
| Total and maximum | 323 | 17.7 | 18x | 395 | 15.8 | 25x |
| Sums by group of a tenth | 394 | 7.14 | 55x | 47.2 | 6.15 | 7.7x |
| Revenue with tax by month | 828 | 21.2 | 39x | 809 | 24.0 | 34x |
| Highest 10 | 284 | 2.02 | 141x | 0.44 | 0.30 | 1.5x |
| Highest 10 of a half | 473 | 2.61 | 181x | 0.48 | 0.30 | 1.6x |
| Distinct cities | 679 | 3.75 | 181x | 2.86 | 0.72 | 4.0x |
| Distinct ages of a half | 470 | 2.22 | 212x | 0.52 | 0.23 | 2.3x |
| Averages by age of 1,000 | 4.01 | 0.39 | 10x | 1.51 | 0.67 | 2.3x |

- Without a fitting index KalkiDB finds, counts and sorts 133 to 334 times as fast. Totals and groups are 18 to 73 times as fast: every number is added up in the
  order of the documents, so that the last digit is the one that these give.
- With an index made for the query, MongoDB finds a few documents in under a millisecond too. Most of what is left is the way there and back, so the lead is
  1 to 4 times. Counts of many keys are 58 to 63 times as fast, and totals over everything 25 to 97 times, because MongoDB reads every key for them.
- The last query has an index on the group's number in all four cases, and in the "indexed" ones also the other fields.
- The first query or two for a field read the documents, and make the column. That took KalkiDB 30 to 500 ms here.
- The database has to have memory for the columns: 2 to 8 MB for each field here.
- This is a shared machine, and both servers took up to twice as long as on another day. So compare only what was measured in the same hour.

Under load in the same rounds, brought up to date in the same way, but for commit `21a66c9`, before the fixes of the 29th:

| Work | MongoDB | KalkiDB | against MongoDB |
| --- | ---: | ---: | ---: |
| Full scan of 1M documents, 2 connections, /s | 4 | 1,900 | 475x |
| Group by over an index, 16 connections, /s | 474 | 8,450 | 18x |
| Read by id, 64 connections, /s | 21,800 | 171,700 | 7.9x |
| Insert, /s | 16,000 | 144,900 | 9.1x |
| Update, /s | 11,000 | 87,400 | 7.9x |

Reads, inserts and updates do not use columns. The lead over MongoDB is larger here than in the first table because MongoDB lost more on the slower machine.

[Twelve more situations](scenarios.md), from hard disks to 100 million documents, were measured beside MongoDB. SQLite is a library, not a server, so it has [a page of its own](sqlite.md). So has [a server with 1 core and 1 GB](small-servers.md).

## From Node.js

One Node.js 22 process with 64 requests at a time unless the table says otherwise, 200,000 documents, on 30 December 2026. The server had 2 cores of a virtual machine and Node.js the other 2. All took turns, and the figures
are medians of three rounds or more. KalkiDB is a plain build of commit `03be8030` with its default settings. [`benchmarks.json`](benchmarks.json) has all figures with the versions and settings of both sides, in the sections `nodejs…`.

### With Mongoose

The package from npm as it is, Mongoose 9.14.1 with its own driver 7.10.1. Only the address differs.

| Work, /s | MongoDB 9.0.9 | KalkiDB | |
| --- | ---: | ---: | ---: |
| `findById` | 13,500 | 15,600 | 1.2x |
| `findById` with `lean()` | 16,100 | 21,300 | 1.3x |
| `create` | 11,300 | 13,400 | 1.2x |
| `updateOne` | 19,400 | 28,900 | 1.5x |
| `findById`, a change, and `save()` | 5,580 | 6,120 | 1.1x |
| 70% `findById`, 15% `updateOne`, 15% `create` | 9,380 | 10,200 | 1.1x |
| `find` with an index, 20 documents | 2,320 | 2,280 | 1.0x |
| `findById`, one request at a time | 9,260 | 12,900 | 1.4x |
| `create`, one request at a time | 7,590 | 10,700 | 1.4x |
| Web server on one core, a `findById` for each page | 7,100 | 7,680 | 1.1x |
| `updateOne`, two processes | 52,600 | 52,000 | 1.0x |
| `create`, three processes, one core for the server | 31,100 | 28,200 | 0.9x |
| `updateOne`, three processes, one core for the server | 25,500 | 76,300 | 3.0x |
| `$group` over all documents, 16 at a time | 41.7 | 1,030 | 25x |
| `find` by a field without an index, sorted, 16 at a time | 39.2 | 8,390 | 214x |
| `countDocuments` with a filter no index serves, 16 at a time | 50 | 15,100 | 302x |

- **For single documents, Node.js is the limit, not the database.** Mongoose, the driver and the `bson` package use up the process's core long before either database is busy. Even an experimental KalkiDB that never sleeps, and so keeps two
  cores fully busy, gave only 40% more `findById`, 22% more `create` and 10% more `updateOne`.
- **Where the database does the work, the gain is large:** counts, groups and searches over a whole collection, which KalkiDB answers from columns, and updates once enough Node.js processes keep the server busy.
- **CPU:** under this load KalkiDB used about 0.95 cores and MongoDB about 0.45, because KalkiDB looks out for the next message instead of sleeping. See below.

### With Mongoose and our package for it

[`packages/mongoose`](../packages/mongoose/README.md) puts our client under an unchanged Mongoose, with one more line in the program. It works with MongoDB too, so each database was measured with and without it: one process, 64 requests
at a time, medians of three rounds of their own, KalkiDB at main `a361f452`.

| Work, /s | MongoDB, plain Mongoose | MongoDB, with the package | KalkiDB, plain Mongoose | KalkiDB, with the package | KalkiDB's lead, the package on both |
| --- | ---: | ---: | ---: | ---: | ---: |
| `findById` | 14,000 | 71,500 | 16,100 | 73,400 | 1.0x |
| `findById` with `lean()` | 16,200 | 96,700 | 19,400 | 115,000 | 1.2x |
| `create` | 11,800 | 33,400 | 13,200 | 34,100 | 1.0x |
| `updateOne` | 20,400 | 62,300 | 27,400 | 127,000 | 2.0x |
| `findById`, a change, and `save()` | 5,110 | 27,700 | 6,170 | 29,700 | 1.1x |
| 70% `findById`, 15% `updateOne`, 15% `create` | 9,560 | 50,700 | 9,990 | 50,000 | 1.0x |
| `find` with an index, 20 documents | 2,620 | 6,820 | 2,640 | 7,050 | 1.0x |

- **Most of the gain is the package's.** It makes Mongoose about 3 to 6 times as fast on either database. With it on both, KalkiDB is ahead for updates and reads with `lean()`, and about level for the rest, where Mongoose's own work is the limit.

### With MongoDB's driver and with our client

MongoDB's driver 8.0.0 and [`packages/client`](../packages/client/README.md), which has the same methods. The client works with MongoDB too, so each database was measured with both.

| Work, /s | MongoDB, its driver | MongoDB, our client | KalkiDB, MongoDB's driver | KalkiDB, our client | KalkiDB's lead, our client on both |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read by id | 15,600 | 89,200 | 18,800 | 186,000 | 2.1x |
| Insert | 21,900 | 77,600 | 27,400 | 228,000 | 2.9x |
| Update | 22,600 | 49,700 | 32,700 | 223,000 | 4.5x |
| 70% reads, 15% updates, 15% inserts | 16,200 | 79,400 | 19,800 | 180,000 | 2.3x |
| Indexed query for 20 documents | 5,300 | 21,400 | 5,780 | 21,800 | 1.0x |
| Read by id, one request at a time | 11,900 | 16,500 | 17,500 | 26,100 | 1.6x |
| Read by id, two processes | 26,000 | 68,400 | 30,000 | 347,000 | 5.1x |
| Insert, two processes | 48,300 | 60,600 | 54,500 | 414,000 | 6.8x |
| Update, two processes | 39,100 | 41,200 | 56,900 | 282,000 | 6.8x |
| Web server on one core, a read for each page | 8,850 | 33,400 | 9,550 | 34,800 | 1.0x |

- **Part of the gain is the client's, part the database's.** From MongoDB with its driver to KalkiDB with our client, reads, inserts and updates of one process get about 10 times as fast. The client alone makes them 2 to 6 times as fast on MongoDB.
- **The driver is the limit.** It keeps Node.js busy for about 70 µs with each read, and the client for about 6. While MongoDB's driver runs at full speed, KalkiDB uses a tenth of its two cores for reads.
- **What changed in KalkiDB on that day:** up to commit `8df713e4` its event loops went to sleep between the messages of more than four connections, and whoever sends to a loop that sleeps has to wake it. In a virtual machine that costs the sender
  more than the sending. MongoDB is slower and so rarely asleep, which is why it was ahead for inserts from two processes. Now up to half as many loops as there are cores look out for the next message for
  200 µs first, as long as that helps. With 4 cores for all, that gives MongoDB's driver 40% more reads and 54% more inserts.
- **What that costs:** up to that half of the cores while clients keep the server busy, but whoever else can use them goes first. With 1,000 reads a second the server took 2.5% of a core instead of 2.0%, and nothing more when idle.
  Where a container's CPU limit covers the application as well, both share it: with a limit of 2 cores for both, an experimental build with these settings gave 22% more reads and 26% more inserts, but the slowest 1% took up to twice as long.
- **Why lists, single requests and pages gain less:** with 20 documents, making JavaScript objects of the answer takes most of the time: the `bson` package alone reaches about 30,000 such answers a second. With one request at a time, there is nothing to
  send together. And Node.js serves only 46,000 pages a second on that core without any database.

### The libraries compared, all on MongoDB

| Work, /s | Mongoose | Mongoose, `lean()` | MongoDB's driver | Our client |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 12,800 | 14,900 | 15,400 | 94,500 |
| Insert | 10,800 | | 21,600 | 59,400 |
| Update | 19,300 | | 21,600 | 45,400 |
| 70% reads, 15% updates, 15% inserts | 8,270 | | 15,700 | 66,400 |
| Indexed query for 20 documents | 2,190 | 6,460 | 5,400 | 21,300 |
| Read by id, one request at a time | 9,240 | | 12,300 | 16,600 |

Mongoose does more than the other two: it checks documents against a schema, converts types and makes objects with methods of them. These rounds were separate ones, so the figures differ a little from those above.

`tests/bench/mongoose.js` and `tests/bench/node.js` measure all this.

## Vector search

Searches for the nearest of 100,000 and of 1,000,000 documents, with vectors of 768 dimensions (texts from Wikipedia, `float32`, cosine), on 1 January 2027. The server had 2 cores of a Xeon at 2.1 GHz, and
the clients the other 2. MongoDB is 9.0.9 with its own search server, `mongot` 1.80.0, in the official Docker images. Each answer was compared with the true nearest documents, and the percentage is how
many of these it found, as a fast wrong answer is worth nothing.

| ms for a search (found) | MongoDB, 100,000 | KalkiDB, 100,000 | | MongoDB, 1M | KalkiDB, 1M | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Top 10 | 14.0 (99.2%) | 1.6 (99.6%) | 8.9x | 63 (98.6%) | 2.3 (99.1%) | 27.0x |
| Top 100 | 14.8 (99.4%) | 2.1 (99.6%) | 7.1x | 54 (98.9%) | 3.7 (99.0%) | 14.4x |
| Top 10, whole documents | 12.9 (99.2%) | 1.7 (99.6%) | 7.6x | 50 (98.6%) | 2.2 (99.1%) | 22.5x |
| Filter that keeps half | 11.5 (99.3%) | 1.9 (99.9%) | 6.2x | 105 (99.5%) | 4.6 (98.8%) | 22.7x |
| Filter that keeps 10% | 11.4 (99.8%) | 1.8 (99.4%) | 6.4x | 43 (99.6%) | 7.7 (99.2%) | 5.5x |
| Filter that keeps 1% | 5.6 (100.0%) | 1.3 (99.7%) | 4.5x | 13.8 (100.0%) | 5.4 (99.7%) | 2.6x |
| Filter that keeps 0.1% | 5.1 (100.0%) | 0.9 (100.0%) | 5.4x | 5.9 (100.0%) | 2.4 (99.7%) | 2.5x |
| Within the category that the query is about | 8.2 (99.1%) | 1.6 (99.9%) | 5.1x | 22 (99.8%) | 4.3 (99.6%) | 5.2x |
| Within one that is about something else | 5.5 (100.0%) | 1.4 (99.6%) | 4.0x | 11.1 (100.0%) | 2.8 (99.3%) | 3.9x |
| Two filters | 11.5 (99.3%) | 2.0 (99.6%) | 5.7x | 64 (99.6%) | 6.0 (99.2%) | 10.8x |
| `exact: true` | 33 (100.0%) | 28 (100.0%) | 1.2x | 345 (100.0%) | 272 (100.0%) | 1.3x |

| searches/s | MongoDB, 100,000 | KalkiDB, 100,000 | | MongoDB, 1M | KalkiDB, 1M | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Top 10, 1 client | 81 | 616 | 8x | 18 | 458 | 26x |
| Top 10, 8 clients | 130 | 1,915 | 15x | 21 | 1,159 | 55x |
| Top 10, 32 clients | 142 | 2,070 | 15x | 28 | 1,204 | 43x |
| Filter that keeps 10%, 1 client | 100 | 563 | 6x | 22 | 128 | 6x |
| Filter that keeps 10%, 8 clients | 210 | 1,702 | 8x | 30 | 350 | 12x |
| Filter that keeps 10%, 32 clients | 213 | 1,862 | 9x | 38 | 362 | 9x |

| With 100,000 vectors | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Top 10 while another client writes as fast as 2,000 times a second | 18.8 ms | 1.7 ms |
| Until an inserted document is found | 1,019 ms | 1.7 ms |
| Top 10 after a third of all vectors were replaced | 30 ms | 1.7 ms |
| The index is ready after | 58 s (1M: 597 s) | 1 s (1M: 9 s, with groups 75 s) |
| Own memory (with a million) | 868 MB (492 MB) | 26 MB (172 MB) |

- **MongoDB ran without quantization,** its default, which was its best here. In each situation it got the smallest `numCandidates` with which it found 99%, up to 10,000; with a
  million vectors it stayed at 98.7% in the first row even so. With fewer candidates it is faster and misses more: 13 ms and 91% with 100 candidates and a million vectors.
- **Its other settings with 100,000 vectors:** `scalar` never found more than 94% of the top 10, and took 13.7 ms for that. `binary` needed 6,400 candidates and 49 ms for 99%. They were not tried with a million.
- **A million vectors** took more memory than the machine had while other programs ran, so MongoDB's cache was set to 4 GB for these.
- **KalkiDB** was a plain build (`--profile quick`) with default settings. `exact: true` is the only row where both do the same work, which is to read all vectors.
- This is one set of vectors on one machine, each measured once. Differences of a tenth mean nothing.

`tests/bench/vectors.py` measures all this, for either server.

## Run it yourself

`tests/bench/run.py` runs one round of one server; its first lines say how. `tests/bench/whole.py` does the same for the queries about a whole collection. [`benchmarks.json`](benchmarks.json) has all
numbers of this page, of [sqlite.md](sqlite.md) and of [small-servers.md](small-servers.md) for programs, and `tools/readme_chart.py` draws the charts in the README from it.
