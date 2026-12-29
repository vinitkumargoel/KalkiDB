# YCSB workloads A to F: KalkiDB and MongoDB 9.0.9

Measured on 29 December 2026: KalkiDB at commit `21a66c9` (tuned build), 1 million documents of 1 KB (ten 100-byte fields, YCSB's standard), 64 connections, on a 4-core Intel Xeon at 2.30 GHz (family 6, model 167) with 15 GiB.
Figures are medians of three rounds in which the servers took turns, with the lowest and highest in brackets.

**What it shows**

- **With the server on 1 core and the client on 3**, KalkiDB does 2.4 to 4.2 times as many operations a second in A, B, C, D and F. MongoDB's core is full; KalkiDB's is not quite, because the client's three cores are nearly full, so these are lower bounds for KalkiDB.
- **With the server on 2 cores and the client on 2**, the YCSB client is the limit for KalkiDB. KalkiDB leads only in A (1.7x) and F (1.4x), and slightly in B (1.1x). C, D and E are ties. This is not the most either server can do.
- **Short scans (E) are a tie in both setups.** Unpacking about 50 documents for each scan fills the client.
- **CPU:** KalkiDB's server needs a half to a quarter of the CPU for each operation in the 2-core setup, in E about half (96 µs against 184 µs).
- **At the same load**, KalkiDB's slowest 1% of requests take at least 1.1 to 2.9 ms and MongoDB's 1.4 to 17 ms. The gap is 5 to 11 times in A and in F, where there are many writes, and only 1.2 to 1.7 times in the others.

**Where KalkiDB loses or does not win**

- Loading one document at a time with a 2-core client: 0.9x, with ranges that overlap. The client is full with KalkiDB.
- With the server on 1 core, the slowest 1% of scans (E) take at least 33 ms against 23 ms, and of reads (C) 4.8 ms against 4.1 ms, while the client is nearly full.
- The first range query on `_id` after loading takes about 1 second against 4 ms, because KalkiDB then reads the whole collection once (docs/limits.md). It was done before E's clock started.
- The client uses more CPU for each reply from KalkiDB (about 48 µs against 40 µs in C). It makes the same number of sends to both and slightly fewer reads with KalkiDB, so the cause seems to be in how the Go client waits and wakes up. That is a guess.

**How**

- Client: [go-ycsb](https://github.com/pingcap/go-ycsb) 1.0.3, PingCAP's Go version of YCSB, unmodified, with its MongoDB driver (Go driver 1.11.3). The original Java YCSB was not used: its MongoDB part is not on Maven Central. Results are not comparable with ones from the Java tool.
- go-ycsb's workload files differ from YCSB's own, so two settings were put back to YCSB's: requests follow a Zipf distribution (A, B, C, E, F) and scans take up to 100 documents (E).
- Both servers ran in the image `mongo:9`, with the same CPUs, a limit of 6 GB and default settings. All data fits in memory. MongoDB's cache was 2.7 GB. Not encrypted, no users, one server without replication.
- Writes are answered before they are on disk (`w: 1`, no `j`), so a power cut may lose the last 100 ms with either.
- Each round: new data, load, A, B, C, F, D, then new data, load and E, as YCSB says. Each workload ran 5 seconds unmeasured and 10 measured. At the fixed load the warm-up was a separate read or scan run.
- An operation of F that reads and then writes counts as one. The client times requests from when it sends them, so waiting in the client before that is not counted.
- "Own memory" is without the system's file cache, which both use and the system can take back.
- Beforehand, 100,000 operations of each of A, B, C, D and F and 10,000 of E ran on both with YCSB's data check on. No read value was wrong. A few reads on both found nothing, because go-ycsb sometimes asks for the key just after the last.
- Errors in the raw data (at most 65 a run) are mostly the requests in flight when a run was stopped, on both servers alike.
- Skipped: data larger than memory, other numbers of connections, confirmed writes, replica sets.

## Server on 1 core, client on 3

| Workload | MongoDB, ops/s | KalkiDB, ops/s | KalkiDB is | p99 MongoDB | p99 KalkiDB | server CPU per op, MongoDB | KalkiDB | client CPU used with MongoDB | with KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A: half reads, half updates | 16,319 (12,605 to 16,673) | 67,960 (63,146 to 76,297) | 4.2x | 20.4 ms | 4.5 ms | 61 µs | 13 µs | 0.9 | 2.4 |
| B: 95% reads, 5% updates | 23,600 (22,573 to 23,609) | 67,007 (65,582 to 71,149) | 2.8x | 7.7 ms | 4.9 ms | 42 µs | 12 µs | 1.2 | 2.6 |
| C: reads only | 26,172 (23,951 to 26,541) | 68,497 (65,773 to 72,889) | 2.6x | 4.1 ms | 4.8 ms | 38 µs | 11 µs | 1.4 | 2.7 |
| D: 95% reads of the newest, 5% inserts | 26,316 (23,115 to 27,524) | 62,805 (62,440 to 70,284) | 2.4x | 4.8 ms | 5.0 ms | 38 µs | 12 µs | 1.4 | 2.7 |
| E: 95% short scans, 5% inserts | 8,440 (6,930 to 8,728) | 8,658 (7,518 to 9,603) | 1.0x | 22.9 ms | 32.6 ms | 117 µs | 78 µs | 2.7 | 2.8 |
| F: half reads, half read-modify-write | 11,519 (9,439 to 11,632) | 42,106 (41,672 to 46,847) | 3.7x | 36.6 ms | 7.8 ms | 87 µs | 20 µs | 1.0 | 2.5 |
| Loading 1M documents, one by one | 33,114 (30,018 to 34,928) | 70,719 (62,862 to 78,495) | 2.1x | 9.3 ms | 4.4 ms | | | | |

## Server on 2 cores, client on 2

| Workload | MongoDB, ops/s | KalkiDB, ops/s | KalkiDB is | p99 MongoDB | p99 KalkiDB | server CPU per op, MongoDB | KalkiDB | client CPU used with MongoDB | with KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A: half reads, half updates | 26,496 (25,619 to 29,864) | 45,057 (43,970 to 51,390) | 1.7x | 15.6 ms | 6.1 ms | 72 µs | 19 µs | 1.1 | 1.9 |
| B: 95% reads, 5% updates | 36,278 (36,010 to 36,680) | 39,563 (39,105 to 43,208) | 1.1x | 8.7 ms | 6.5 ms | 46 µs | 18 µs | 1.5 | 1.9 |
| C: reads only | 40,385 (38,678 to 40,942) | 39,941 (37,088 to 43,412) | 1.0x | 7.8 ms | 6.3 ms | 40 µs | 18 µs | 1.6 | 1.9 |
| D: 95% reads of the newest, 5% inserts | 38,612 (37,698 to 44,113) | 39,439 (35,233 to 43,467) | 1.0x | 7.9 ms | 6.4 ms | 42 µs | 18 µs | 1.6 | 1.9 |
| E: 95% short scans, 5% inserts | 5,697 (5,182 to 6,628) | 5,809 (4,852 to 5,937) | 1.0x | 46.3 ms | 46.0 ms | 184 µs | 96 µs | 1.9 | 1.9 |
| F: half reads, half read-modify-write | 20,412 (19,682 to 21,860) | 28,421 (25,495 to 31,366) | 1.4x | 24.7 ms | 9.4 ms | 89 µs | 28 µs | 1.2 | 1.9 |
| Loading 1M documents, one by one | 41,746 (38,207 to 45,995) | 38,780 (35,812 to 42,946) | 0.9x | 8.0 ms | 6.3 ms | | | | |

## Latency at the same load (server on 2 cores, client on 2)

10,000 operations a second, 2,000 in E.

| Workload | Request | p50 MongoDB | p50 KalkiDB | p99 MongoDB | p99 KalkiDB | p99.9 MongoDB | p99.9 KalkiDB | server cores MongoDB | KalkiDB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A | read | 0.32 ms | 0.19 ms | 12.68 ms (11.8 to 15.1) | 1.25 ms (1.1 to 1.3) | 35.65 ms | 2.66 ms | 1.02 | 0.27 |
| A | update | 0.33 ms | 0.18 ms | 13.42 ms (11.7 to 15.0) | 1.19 ms (1.1 to 1.3) | 36.90 ms | 2.42 ms | 1.02 | 0.27 |
| B | read | 0.26 ms | 0.16 ms | 1.93 ms (1.5 to 2.5) | 1.63 ms (1.4 to 1.7) | 5.15 ms | 3.13 ms | 0.73 | 0.24 |
| B | update | 0.31 ms | 0.17 ms | 1.77 ms (1.6 to 2.7) | 1.48 ms (1.2 to 1.7) | 6.33 ms | 2.90 ms | 0.73 | 0.24 |
| C | read | 0.22 ms | 0.16 ms | 1.42 ms (0.9 to 1.6) | 1.09 ms (0.8 to 1.6) | 2.75 ms | 2.43 ms | 0.66 | 0.21 |
| D | insert | 0.25 ms | 0.17 ms | 1.84 ms (1.1 to 2.1) | 1.22 ms (1.2 to 1.3) | 7.77 ms | 2.59 ms | 0.68 | 0.22 |
| D | read | 0.23 ms | 0.17 ms | 1.91 ms (1.0 to 2.1) | 1.32 ms (1.2 to 1.4) | 4.86 ms | 2.59 ms | 0.68 | 0.22 |
| E | insert | 0.44 ms | 0.27 ms | 3.77 ms (3.4 to 4.3) | 2.25 ms (1.9 to 2.8) | 5.83 ms | 4.32 ms | 0.47 | 0.23 |
| E | scan | 0.84 ms | 0.55 ms | 4.32 ms (3.8 to 5.8) | 2.88 ms (2.5 to 3.6) | 6.62 ms | 4.47 ms | 0.47 | 0.23 |
| F | read | 0.30 ms | 0.18 ms | 9.18 ms (7.8 to 11.9) | 1.84 ms (1.5 to 2.3) | 17.38 ms | 3.47 ms | 1.19 | 0.31 |
| F | read modify write | 0.66 ms | 0.32 ms | 16.77 ms (14.0 to 21.1) | 2.71 ms (2.3 to 3.6) | 28.25 ms | 5.00 ms | 1.19 | 0.31 |
| F | update | 0.31 ms | 0.10 ms | 8.78 ms (7.6 to 12.0) | 1.25 ms (1.2 to 1.8) | 16.51 ms | 3.06 ms | 1.19 | 0.31 |

## Memory and disk (server on 2 cores, at full speed)

| After | own memory MongoDB | KalkiDB | file cache MongoDB | KalkiDB | disk MongoDB | KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Loading | 1,423 MB | 12 MB | 2,579 MB | 632 MB | 2,654 MB | 1,191 MB |
| A: half reads, half updates | 1,451 MB | 15 MB | 2,670 MB | 1,593 MB | 2,689 MB | 1,594 MB |
| B: 95% reads, 5% updates | 1,460 MB | 15 MB | 1,424 MB | 1,650 MB | 1,434 MB | 1,636 MB |
| F: half reads, half read-modify-write | 1,467 MB | 22 MB | 2,544 MB | 1,793 MB | 2,609 MB | 1,787 MB |
| D: 95% reads of the newest, 5% inserts | 1,500 MB | 16 MB | 2,603 MB | 1,801 MB | 2,630 MB | 1,795 MB |
| E: 95% short scans, 5% inserts | 1,431 MB | 43 MB | 2,584 MB | 1,200 MB | 2,654 MB | 1,191 MB |

First range query on `_id` after loading: MongoDB 4 ms, KalkiDB 1,057 ms.

[All scenarios](../scenarios.md) · [the numbers for programs](data/ycsb.json) · [the scripts](../../tests/bench/scenarios/ycsb/)
