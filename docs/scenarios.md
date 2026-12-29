# KalkiDB and MongoDB in more situations

Twelve comparisons beyond [the main table](benchmarks.md). Both databases ran on the same machine and took turns, on 29 December 2026: KalkiDB at commit
[`21a66c9`](https://github.com/vinitkumargoel/kalkidb/commit/21a66c9fc08d4d220f8f19954437dfbd611e5a12), the tuned build, and MongoDB 9.0.9. Figures are medians. The last column says how many times as good KalkiDB is;
**bold** means that MongoDB is ahead.

Each comparison had a virtual machine of its own (Intel Xeon at 2.3 GHz, 4 cores, 15 GB) and settings that its page explains. So compare within a table, not between them.
Everything fits in memory unless a page says otherwise. Each table shows KalkiDB's weak points beside its strong ones.

The numbers don't include later changes. Some of the weak points were fixed the same day: the slowest reads on 2 cores (issue 156, with Linux 6.12 or later), confirmed inserts (149), nested fields of large documents (157),
the first start from a backup (158), and deletes, counts over arrays and paging with `skip` (159 to 161).

## [Server hard disks (simulated)](scenarios/hard-disks.md)

A simulated 7,200 rpm server drive. No physical disk was used, so every number here is simulated. 1 million documents fit in memory; 16 million do not, as each server had 2 GB.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| Inserts, 64 clients, 1 million documents, /s | 27,919 | 111,645 | 4.0x |
| Updates, 64 clients, 1 million, /s | 11,268 | 113,583 | 10x |
| Inserts confirmed on disk, 64 clients, 1 million, /s | 843 | 881 | 1.0x |
| Updates confirmed on disk, 16 clients, 1 million, /s | 501 | 307 | **0.61x** |
| Reads by id, 1 client, 16 million, /s | 99.6 | 225 | 2.3x |
| Reads by id, 64 clients, 16 million, /s | 494 | 899 | 1.8x |
| Indexed query, 16 clients, 16 million, /s | 51.0 | 46.0 | **0.90x** |
| Bulk load of 16 million documents, /s | 444,654 | 352,252 | **0.79x** |
| First search of all 16 million | 24.2 s | 23.1 s | 1.0x |
| Second search, which makes the column | 17.7 s | 76.9 s | **0.23x** |
| Third search and later ones | 18.9 s | 0.014 s | 1350x |
| Open 16 million documents | 1.96 s | 28.5 s | **0.07x** |
| Disk, 16 million documents | 2,945 MB | 5,128 MB | **0.57x** |

KalkiDB is well ahead where memory does the work. The disk sets the pace of confirmed writes, so those are mostly even. The page also has a 15,000 rpm drive, where most leads on large data are smaller, and a script for a real disk.

## [Many connections](scenarios/many-connections.md)

From 1 to 7,500 connections on 2 cores, busy and idle.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| Reads, 256 connections, /s | 39,100 | 266,394 | 6.8x |
| Reads, 7,500 connections, /s | 26,280 | 183,824 | 7.0x |
| Updates, 7,500 connections, /s | 15,035 | 103,914 | 6.9x |
| Inserts, 7,500 connections, /s | 18,481 | 121,752 | 6.6x |
| Slowest 1% of reads take at least, 7,500 connections | 336 ms | 75.5 ms | 4.5x |
| Slowest 1% of reads take at least, 64 connections | 1.75 ms | 4.26 ms | **0.41x** |
| Slowest 1% of reads take at least, 16 connections | 0.41 ms | 4.06 ms | **0.10x** |

An idle connection costs KalkiDB about 2 KB and MongoDB about 123 KB. With the default of 4 event loops on 2 cores, KalkiDB's slowest reads take longer than MongoDB's ([issue 156](https://github.com/vinitkumargoel/kalkidb/issues/156)).

## [Response times at a fixed rate](scenarios/latency.md)

How long an answer takes when requests arrive on a timetable. It counts from the moment a request was due.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| 10,000 mixed requests a second for 130 s: slowest 1% take at least | 3.54 ms | 0.2 ms | 18x |
| The same: slowest 0.1% take at least | 34 ms | 1.6 ms | 21x |
| The same: the slowest answer | 60 ms | 15 ms | 4.0x |
| Highest tested rate of mixed work with 99% answered within 5 ms, /s | 10,000 | 100,000 | 10x |
| Highest tested rate of writes with 99% answered within 5 ms, /s | 10,000 | 100,000 | 10x |
| 20,000 reads a second: slowest 1% take at least | 0.09 ms | 0.11 ms | **0.82x** |

At low rates of plain reads the two are close. KalkiDB can't hold 150,000 writes a second on two cores.

## [Mixed work: YCSB A to F](scenarios/ycsb.md)

The usual cloud benchmark, with PingCAP's go-ycsb 1.0.3: 1 million documents of 1 KB and 64 connections. The server had 1 core and the client 3.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| A: half reads, half updates, /s | 16,319 | 67,960 | 4.2x |
| B: 95% reads, 5% updates, /s | 23,600 | 67,007 | 2.8x |
| C: reads only, /s | 26,172 | 68,497 | 2.6x |
| D: 95% reads of the newest, 5% inserts, /s | 26,316 | 62,805 | 2.4x |
| E: 95% short scans, 5% inserts, /s | 8,440 | 8,658 | 1.0x |
| F: half reads, half read-modify-write, /s | 11,519 | 42,106 | 3.7x |

With 2 cores for each side the YCSB client is the limit: 1.7x in A, 1.4x in F and about even in the others, and loading one document at a time is 0.9x. Don't compare with results of the Java YCSB.

## [Writes confirmed on disk](scenarios/durability.md)

Inserts of one document at each level of safety.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| In memory first (`w: 1`), 64 clients, /s | 47,395 | 295,230 | 6.2x |
| On disk (`j: true`), 256 clients, /s | 38,143 | 169,300 | 4.4x |
| On disk (`j: true`), 64 clients, /s | 38,382 | 114,062 | 3.0x |
| On disk (`j: true`), 8 clients, /s | 25,166 | 26,021 | 1.0x |
| On disk (`j: true`), 1 client, /s | 6,284 | 6,532 | 1.0x |
| On disk, 64 clients, 1 ms added to each sync, /s | 21,222 | 23,284 | 1.1x |

This disk confirms a write in about 0.1 ms, and nothing tells it to empty its own cache. With 1 ms more, a simulation, the lead with 64 clients falls from 3.0x to 1.1x. Neither lost a write confirmed on disk in a simulated power cut.

## [Transactions](scenarios/transactions.md)

Transactions over several documents, on disk before the answer, on a replica set of one member.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| 2 updates, 1 client, /s | 1,666 | 3,275 | 2.0x |
| 2 updates, 64 clients, /s | 7,740 | 28,674 | 3.7x |
| Transfer: read, 2 updates, insert; 64 clients, /s | 4,276 | 19,538 | 4.6x |
| 64 clients on the same 10 accounts, with the drivers' pause, /s | 1,715 | 8,704 | 5.1x |
| 100 updates in one command, 16 clients, /s | 1,010 | 1,427 | 1.4x |
| Totals over all accounts beside writers, /s | 15.2 | 14.9 | 1.0x |

KalkiDB's totals in a snapshot become 8 times slower beside writers, MongoDB's 2.4 times, so its lead there is gone.

## [Reports and dashboards](scenarios/aggregation-reports.md)

24 aggregation reports over a web shop with 1 million orders, with an ordinary application's indexes.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| All 24 reports in a row, first time | 10.0 s | 5.0 s | 2.0x |
| All 24 reports in a row, fourth time | 9.7 s | 3.3 s | 2.9x |
| 20 largest orders, from the third run on | 246 ms | 0.9 ms | 273x |
| Orders and revenue by status, first run | 519 ms | 164 ms | 3.2x |
| Orders and revenue by status, from the third run on | 214 ms | 8.19 ms | 26x |
| Revenue by category with joins, from the third run on | 990 ms | 204 ms | 4.9x |
| Top 10 customers, with names, from the third run on | 613 ms | 633 ms | 1.0x |
| Revenue by day, second run | 48.6 ms | 115 ms | **0.42x** |
| Key figures with indexes made for the reports | 25.3 ms | 69.9 ms | **0.36x** |

The leads of 26x to 275x begin with the third run, once fields are in [columns](columns.md). On the second run, which copies them, 3 of the 24 reports are slower than MongoDB. [Issue 163](https://github.com/vinitkumargoel/kalkidb/issues/163) is about the last row.

## [Every kind of index](scenarios/indexes-sorts.md)

49 kinds of query over 17 kinds of index, 1 million documents, 64 connections.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| Exact match on a field, /s | 31,630 | 169,454 | 5.4x |
| Match, sort by a second field, take 20, /s | 20,568 | 88,144 | 4.3x |
| Text search, best 20 of two words, /s | 104 | 300 | 2.9x |
| Nearest 20 places (2dsphere), /s | 2,254 | 3,641 | 1.6x |
| Inserts with 8 indexes, /s | 7,773 | 25,992 | 3.3x |
| Build an index on one field | 0.92 s | 1.17 s | **0.79x** |
| Build a unique index | 0.78 s | 1.19 s | **0.66x** |
| Skip 10,000, take 20, /s | 718 | 655 | **0.91x** |
| Count documents with any of 3 tags, /s | 1,541 | 296 | **0.19x** |

KalkiDB is faster in 45 of 48 kinds of query with 64 connections, typically 3.6x, and all 28,023 compared answers agree. Counting several array values ([issue 160](https://github.com/vinitkumargoel/kalkidb/issues/160)) and paging with `skip` ([issue 161](https://github.com/vinitkumargoel/kalkidb/issues/161)) are slower.

## [Small and large documents](scenarios/document-sizes.md)

Documents of 100 bytes to 8 MB, flat and nested, text and random bytes. These rows are flat text with 16 connections.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| Read, 1 KB, /s | 49,770 | 165,915 | 3.3x |
| Read, 100 KB, /s | 29,613 | 45,772 | 1.5x |
| Read, 8 MB, /s | 252 | 489 | 1.9x |
| Read one field of 8 MB, /s | 1,304 | 114,562 | 88x |
| Insert, 100 KB, /s | 2,451 | 10,280 | 4.2x |
| Update one number in 1 KB, /s | 19,066 | 96,054 | 5.0x |
| Update one number in 100 KB, /s | 9,530 | 8,658 | **0.91x** |
| Update one number in 1 MB, /s | 1,531 | 795 | **0.52x** |
| Data files for 255 MB of text in 10 KB documents | 174 MB | 260 MB | **0.67x** |

KalkiDB writes the whole document again for each change, so small updates of large documents are slower than MongoDB's. MongoDB compresses by default and KalkiDB does not ([how to](compression.md)).

## [Restarts, crashes and backups](scenarios/recovery-and-backups.md)

How long until the first answer, what a kill costs, and what a backup does to the work beside it.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| First answer after a kill, 1 million documents | 3.87 s | 1.3 s | 3.0x |
| First answer after a kill, 20 million documents | 27.1 s | 7.09 s | 3.8x |
| First answer after a clean stop, 1 million documents | 0.346 s | 0.219 s | 1.6x |
| First answer after a clean stop, 5 million documents | 0.335 s | 0.94 s | **0.36x** |
| First answer after a clean stop, 20 million documents | 0.465 s | 3.9 s | **0.12x** |
| mongorestore of 5 million documents | 64.8 s | 48.2 s | 1.3x |
| First answer on restored files, 5 million documents | 2.04 s | 5.42 s | **0.38x** |
| Reads during mongodump, /s | 46,902 | 232,445 | 5.0x |

With default settings a single MongoDB server lost the last writes in each of 3 kills (439 of 442,900) and KalkiDB none. With `j: true` neither lost any. A power cut can cost either of them the last 100 ms without `j: true`.

## [Long runs](scenarios/stability.md)

15 minutes at full speed and 7 at a steady load, then 80% of 2 million documents deleted. Two rounds instead of three; figures are their mean.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| 15 minutes of inserts, updates and deletes, /s | 13,900 | 102,600 | 7.4x |
| The same: slowest 1% take at least | 20.0 ms | 1.9 ms | 11x |
| 8,000 operations a second: slowest 1% take at least | 71 ms | 0.18 ms | 394x |
| 8,000 operations a second: the longest | 406 ms | 106 ms | 3.8x |
| Disk after deleting 80% of the documents | 1,842 MB | 246 MB | 7.5x |
| The same, after `compact` | 546 MB | 246 MB | 2.2x |
| Own memory after the deletes | 1,421 MB | 86 MB | 17x |

Neither slows down over time. KalkiDB stalled for up to 146 ms at the steady load, for a reason not yet known, and it keeps memory after mass deletes ([issue 165](https://github.com/vinitkumargoel/kalkidb/issues/165)).

## [As the data grows](scenarios/growth.md)

100,000 to 100 million documents on 2 cores and 4 GB. With 100 million, 29 GB of data are far more than the memory.

| | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| Reads by id, 1 million documents, 64 connections, /s | 45,851 | 234,837 | 5.1x |
| Reads by id, 10 million, /s | 22,059 | 188,916 | 8.6x |
| Reads by id, 100 million, /s | 11,426 | 53,756 | 4.7x |
| Newest 20 of a group, 100 million, 16 connections, /s | 20,989 | 74,460 | 3.5x |
| Inserts, 100 million, 64 connections, /s | 31,409 | 69,878 | 2.2x |
| Updates, 100 million, 64 connections, /s | 4,709 | 31,970 | 6.8x |
| Bulk load to 100 million, documents, /s | 478,214 | 480,624 | 1.0x |
| Slowest 1% of reads take at least, 1 million | 1.93 ms | 4.2 ms | **0.46x** |
| Own memory, 100 million | 1,869 MB | 2,099 MB | **0.89x** |
| Disk, 100 million | 17,232 MB | 32,567 MB | **0.53x** |
| Start, 100 million | 0.79 s | 33.1 s | **0.02x** |

The lead is largest at 10 million documents, where MongoDB's cache is full and KalkiDB's files still fit in memory, so those rows aren't typical. KalkiDB's memory grows by about 21 bytes for each document here, because its indexes must fit in memory.

[`benchmarks.json`](benchmarks.json) has these rows for programs, and [`scenarios/data/`](scenarios/data) every number behind them. The scripts are in [`tests/bench/scenarios/`](../tests/bench/scenarios), as they ran: adjust the folders named in them.
