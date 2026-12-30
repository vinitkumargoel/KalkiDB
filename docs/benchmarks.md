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
- Through one Node.js process with MongoDB's driver the difference is small, because the driver is the bottleneck. [Our own client](#from-nodejs) is about 10 times as fast there.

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

One Node.js 22 process with 64 requests at a time, 200,000 documents, on 30 December 2026. The server had 2 cores of a virtual machine and Node.js the other 2. Medians of three rounds in which all took turns, with
MongoDB's driver 8.0.0 and [`packages/client`](../packages/client/README.md), which has the same methods. KalkiDB is a plain build with its default settings.

| Work, /s | MongoDB 9.0.9, its driver | KalkiDB before, same driver | KalkiDB, same driver | KalkiDB, `packages/client` | against MongoDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Read by id | 16,500 | 16,100 | 19,300 | 177,500 | 10.8x |
| Insert | 21,900 | 21,500 | 32,000 | 230,600 | 10.5x |
| Update | 22,600 | 22,800 | 31,000 | 227,300 | 10.1x |
| 70% reads, 15% updates, 15% inserts | 16,000 | 16,500 | 20,000 | 184,900 | 11.6x |
| Indexed query for 20 documents | 5,700 | 5,600 | 5,700 | 21,800 | 3.8x |
| Read by id, one request at a time | 12,000 | 16,600 | 17,200 | 27,200 | 2.3x |
| Insert, two processes | 56,300 | 43,600 | 55,500 | 430,000 | 7.6x |
| Web server on one core, a read for each page | 9,100 | 9,300 | 9,800 | 36,900 | 4.0x |

- **The driver is the limit.** It keeps Node.js busy for about 70 µs with each read, and the client for about 6. While MongoDB's driver runs at full speed, KalkiDB uses a tenth of its two cores for reads.
- **"Before"** is KalkiDB up to commit `8df713e4`. Its event loops went to sleep between the messages of more than four connections, and whoever sends to a loop that sleeps has to wake it. In a virtual machine that costs the sender
  more than the sending. MongoDB is slower and so rarely asleep, which is why it was ahead for inserts from two processes. Now up to half as many loops as there are cores look out for the next message for
  200 µs first, as long as that helps. With 4 cores for all, that gives MongoDB's driver 40% more reads and 54% more inserts.
- **What that costs:** up to that half of the cores while clients keep the server busy, but whoever else can use them goes first. With 1,000 reads a second the server took 2.5% of a core instead of 2.0%, and nothing more when idle.
  Where a container's CPU limit covers the application as well, both share it: with a limit of 2 cores for both, an experimental build with these settings gave 22% more reads and 26% more inserts, but the slowest 1% took up to twice as long.
- **Why three rows stay below 10x:** with 20 documents, making JavaScript objects of the answer takes most of the time: the `bson` package alone reaches about 30,000 such answers a second. With one request at a time, there is nothing to
  send together. And Node.js serves only 46,000 pages a second on that core without any database.
- **The client would speed up MongoDB too:** an early version of it got 87,000 reads, 73,000 inserts and 46,000 updates a second from MongoDB.

`tests/bench/node.js` measures this.

## Run it yourself

`tests/bench/run.py` runs one round of one server; its first lines say how. `tests/bench/whole.py` does the same for the queries about a whole collection. [`benchmarks.json`](benchmarks.json) has all
numbers of this page, of [sqlite.md](sqlite.md) and of [small-servers.md](small-servers.md) for programs, and `tools/readme_chart.py` draws the charts in the README from it.
