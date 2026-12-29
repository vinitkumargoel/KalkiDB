# Many connections: KalkiDB against MongoDB

> **Fixed after these measurements:** KalkiDB's slowest reads and updates on 2 cores no longer wait 4 ms, and thousands of connections are served faster. [Before and after](after-the-fixes.md)

Median (min to max) of 3 rounds that took turns on 29 December 2026. 

**In short:** From 1 to 7,500 busy connections, KalkiDB answers 2.2 to 11 times as many requests as MongoDB. An idle connection costs it about 2 KB, and MongoDB about 123 KB.
Both get slower with thousands of busy connections. KalkiDB loses on the slowest 1% of reads with 16 or 64 busy connections: about 4 ms against MongoDB's 0.4 and 1.8 ms.

## Work done, every connection busy

### Reads by `_id`

| Connections | MongoDB, /s | KalkiDB, /s | | MongoDB, slowest 1% from, ms | KalkiDB, slowest 1% from, ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 18,589 (17,620 to 18,621) | 40,141 (39,925 to 41,105) | 2.2x | 0.10 (0.10 to 0.10) | 0.05 (0.05 to 0.05) |
| 16 | 49,270 (47,858 to 50,199) | 167,014 (166,475 to 172,200) | 3.4x | 0.41 (0.41 to 0.43) | 4.06 (4.06 to 4.06) |
| 64 | 43,720 (33,903 to 43,991) | 246,106 (228,417 to 257,072) | 5.6x | 1.75 (1.65 to 2.52) | 4.26 (4.26 to 4.26) |
| 256 | 39,100 (36,184 to 46,478) | 266,394 (259,067 to 299,968) | 6.8x | 8.00 (6.49 to 9.44) | 4.85 (4.78 to 4.98) |
| 1,000 | 27,364 (27,159 to 28,589) | 239,604 (232,200 to 283,077) | 8.8x | 43.0 (40.9 to 43.5) | 8.52 (7.80 to 10.2) |
| 4,000 | 27,650 (26,341 to 29,610) | 185,978 (182,521 to 188,412) | 6.7x | 161 (143 to 166) | 37.2 (29.1 to 46.1) |
| 7,500 | 26,280 (25,358 to 26,468) | 183,824 (168,267 to 192,392) | 7.0x | 336 (319 to 394) | 75.5 (71.3 to 76.5) |

### Updates by `_id`

| Connections | MongoDB, /s | KalkiDB, /s | | MongoDB, slowest 1% from, ms | KalkiDB, slowest 1% from, ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 10,123 (9,369 to 10,371) | 34,393 (33,885 to 34,655) | 3.4x | 0.33 (0.28 to 0.36) | 0.06 (0.05 to 0.06) |
| 16 | 16,263 (15,239 to 18,953) | 106,437 (99,360 to 116,367) | 6.5x | 11.9 (8.06 to 12.1) | 0.99 (0.97 to 1.39) |
| 64 | 14,571 (11,878 to 17,133) | 134,962 (123,401 to 148,367) | 9.3x | 17.3 (16.4 to 19.4) | 2.16 (2.13 to 2.39) |
| 256 | 12,685 (11,690 to 13,940) | 140,111 (136,643 to 182,171) | 11.0x | 35.1 (31.7 to 37.2) | 9.18 (8.39 to 9.44) |
| 1,000 | 15,304 (12,971 to 15,386) | 125,132 (114,242 to 157,122) | 8.2x | 94.4 (91.2 to 122) | 24.1 (21.8 to 25.7) |
| 4,000 | 16,482 (14,462 to 17,014) | 95,375 (90,901 to 112,585) | 5.8x | 306 (306 to 931) | 91.2 (82.8 to 96.5) |
| 7,500 | 15,035 (14,390 to 17,147) | 103,914 (101,807 to 112,991) | 6.9x | 713 (629 to 789) | 151 (147 to 151) |

### Inserts

| Connections | MongoDB, /s | KalkiDB, /s | | MongoDB, slowest 1% from, ms | KalkiDB, slowest 1% from, ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 13,828 (12,922 to 14,169) | 37,216 (36,667 to 37,310) | 2.7x | 0.14 (0.13 to 0.14) | 0.05 (0.05 to 0.05) |
| 16 | 23,415 (22,711 to 27,065) | 153,909 (150,337 to 156,365) | 6.6x | 4.03 (2.82 to 5.70) | 1.33 (1.31 to 1.36) |
| 64 | 24,502 (23,753 to 25,295) | 205,266 (198,080 to 224,928) | 8.4x | 15.9 (8.19 to 16.0) | 2.49 (2.26 to 2.62) |
| 256 | 20,511 (18,775 to 25,657) | 195,480 (181,361 to 242,006) | 9.5x | 28.0 (23.3 to 29.1) | 7.67 (6.23 to 7.73) |
| 1,000 | 18,901 (16,834 to 19,160) | 178,688 (157,968 to 208,159) | 9.5x | 77.6 (69.2 to 95.4) | 20.2 (16.8 to 21.0) |
| 4,000 | 18,306 (17,977 to 18,314) | 132,182 (123,112 to 147,275) | 7.2x | 327 (285 to 327) | 71.3 (61.9 to 74.4) |
| 7,500 | 18,481 (16,308 to 18,863) | 121,752 (117,270 to 140,507) | 6.6x | 533 (524 to 1,074) | 130 (117 to 141) |

With thousands of busy connections most of the time is spent waiting in line, so these latencies follow from the speed.

## A fixed load spread over more connections

This is closer to real applications, whose connections mostly rest. Latency counts from the moment a request was due.

| Load | Connections | MongoDB, median ms | KalkiDB, median ms | MongoDB, slowest 1% from, ms | KalkiDB, slowest 1% from, ms | MongoDB, cores used | KalkiDB, cores used |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 7,500 reads/s | 100 | 0.07 (0.07 to 0.07) | 0.04 (0.04 to 0.04) | 0.54 (0.34 to 0.92) | 0.26 (0.20 to 0.26) | 0.46 (0.44 to 0.50) | 0.15 (0.14 to 0.16) |
| 7,500 reads/s | 1,000 | 0.08 (0.07 to 0.08) | 0.04 (0.04 to 0.04) | 0.42 (0.35 to 0.68) | 0.17 (0.17 to 0.41) | 0.47 (0.46 to 0.50) | 0.14 (0.14 to 0.15) |
| 7,500 reads/s | 7,500 | 0.07 (0.07 to 0.08) | 0.04 (0.04 to 0.05) | 0.39 (0.35 to 1.25) | 0.33 (0.29 to 0.45) | 0.47 (0.45 to 0.52) | 0.16 (0.15 to 0.17) |
| 5,000 updates/s | 100 | 0.15 (0.11 to 0.15) | 0.05 (0.05 to 0.05) | 4.06 (1.69 to 5.77) | 0.22 (0.21 to 0.40) | 0.94 (0.72 to 1.03) | 0.14 (0.13 to 0.15) |
| 5,000 updates/s | 1,000 | 0.14 (0.12 to 0.14) | 0.05 (0.05 to 0.05) | 5.37 (4.85 to 5.37) | 0.42 (0.24 to 0.51) | 0.84 (0.74 to 0.92) | 0.16 (0.15 to 0.17) |
| 5,000 updates/s | 7,500 | 0.15 (0.12 to 0.19) | 0.06 (0.04 to 0.06) | 5.90 (5.44 to 7.21) | 0.68 (0.35 to 0.75) | 0.94 (0.71 to 1.05) | 0.18 (0.14 to 0.21) |

Both kept up with this load on all connections. For the slowest 0.1% of reads the two are about equal here (0.6 to 1.9 ms against 1.5 to 2.2 ms, and the rounds overlap).

## Idle connections

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| 1,000 connections: own memory for each, KB | 102 (102 to 102) | 0.79 (0.19 to 0.80) |
| 1,000 connections: kernel memory for each, KB | 25.8 (25.8 to 25.8) | 1.45 (1.44 to 1.45) |
| 1,000 connections: cores used while all are idle | 0.0090 (0.0076 to 0.0096) | 0.0008 (0.0007 to 0.0008) |
| 1,000 connections: opened a second, with `hello` | 3,663 (3,401 to 3,802) | 5,405 (5,181 to 6,250) |
| 7,500 connections: own memory for each, KB | 97.2 (97.2 to 97.2) | 0.71 (0.67 to 0.71) |
| 7,500 connections: kernel memory for each, KB | 25.9 (25.9 to 25.9) | 1.45 (1.45 to 1.45) |
| 7,500 connections: cores used while all are idle | 0.0200 (0.0168 to 0.0204) | 0.0008 (0.0007 to 0.0009) |
| 7,500 connections: opened a second, with `hello` | 8,073 (8,073 to 9,328) | 15,369 (14,677 to 15,560) |
| Reads/s, 64 busy, no idle ones | 43,720 (33,903 to 43,991) | 246,106 (228,417 to 257,072) |
| Reads/s, 64 busy and 7,436 idle | 43,304 (42,688 to 43,395) | 250,647 (200,393 to 254,475) |
| Own memory, 7,500 connections all reading, MB | 2,326 (2,295 to 2,354) | 18.1 (17.7 to 18.3) |

Idle connections slow neither of them down. MongoDB runs a thread for each connection, KalkiDB a few event loops for all. MongoDB gives about two thirds
of the memory back when connections close; KalkiDB keeps its 5 MB. MongoDB's own memory in the last row includes its cache of the documents, about 750 MB. The kernel memory is what the control group is charged for and probably misses part of the sockets, for both alike.

## Where KalkiDB does worse

- **Slowest 1% of reads with 16 or 64 busy connections:** 4.06 and 4.26 ms, where MongoDB has 0.41 and 1.75 ms. KalkiDB starts 4 event loops also on 2 cores, which probably wait for each other's turn.
  With `--threads 2` it was 0.43 ms with 64 connections. Reported as [issue 156](https://github.com/vinitkumargoel/KalkiDB/issues/156).
- **It loses more of its speed for writes:** from its best to 7,500 connections, updates fall by 26% and inserts by 41%; MongoDB's fall by 9% and 25%. For reads it is 31% against MongoDB's 47%.
  KalkiDB stays 6.6 to 7.0 times as fast at 7,500.
- **One connection:** the lead is smallest there, 2.2x for reads.

## The same with `--threads 2`

| Work | Connections | KalkiDB, default, /s | `--threads 2`, /s | Default, slowest 1% from, ms | `--threads 2`, slowest 1% from, ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| read | 64 | 246,106 (228,417 to 257,072) | 267,701 (201,976 to 273,839) | 4.26 (4.26 to 4.26) | 0.43 (0.39 to 0.63) |
| read | 1,000 | 239,604 (232,200 to 283,077) | 225,797 (220,246 to 229,821) | 8.52 (7.80 to 10.2) | 6.68 (6.29 to 7.34) |
| read | 7,500 | 183,824 (168,267 to 192,392) | 170,145 (169,476 to 194,798) | 75.5 (71.3 to 76.5) | 61.3 (48.8 to 61.3) |
| update | 64 | 134,962 (123,401 to 148,367) | 150,374 (148,709 to 175,367) | 2.16 (2.13 to 2.39) | 1.18 (0.92 to 1.23) |
| update | 1,000 | 125,132 (114,242 to 157,122) | 134,039 (125,585 to 154,864) | 24.1 (21.8 to 25.7) | 19.1 (17.8 to 19.4) |
| update | 7,500 | 103,914 (101,807 to 112,991) | 126,127 (109,930 to 127,934) | 151 (147 to 151) | 134 (128 to 161) |

[benchmarks.md](../benchmarks.md) was measured with `--threads 2`, so its latency can't be put beside the default column here.

## How it was measured

- **Machine:** 4 virtual CPUs of an Intel Xeon at 2.30 GHz, 15 GiB, Linux 6.18. The server had CPUs 0-1 and 8 GB, the generator CPUs 2-3, over loopback. One server ran at a time.
- **Versions:** KalkiDB 0.1.1 at 21a66c9, tuned build. MongoDB 9.0.9 from its Docker image. Both ran in that same image with the same limits.
- **Settings:** defaults, except for KalkiDB's dashboard (off) and MongoDB's log (to a file). No sign-in, no encryption. Writes are `w: 1, j: false`: a power cut may lose the last 100 ms.
- **Data:** 1 million documents of about 290 bytes, new in each round. It fits in memory. Inserts came last, and as they are timed, KalkiDB had inserted several times as many documents.
- **Each figure:** all connections opened and used once, 1 s to warm up, 3 s measured. No reply had an error and no connection failed in the 3 rounds.
- **The generator was not the limit** in the runs with every connection busy: it used at most 1.4 of its 2 cores for reads and writes, while the server used 1.8 to 2.0 of its 2 (with one connection, one request at a time is the limit).
  With an empty command the same generator reached 381,000 a second. In the fixed-load runs it spins on purpose, to send on time.
- **Generator:** `many-connections/conns.c`, which reuses the documents, commands and reply checks of `tests/bench/load.c` but opens all connections before the clock starts. `many.py` runs a round.

## Not measured

- **More than 7,500 connections.** Here a process may open 20,000 files, and MongoDB takes 40% of that as connections: 8,000. That is a limit of this machine, not of MongoDB. KalkiDB would take 16,000.
- **MongoDB's advice on huge pages** (`transparent_hugepage` set to `always`) was not followed; this machine has it off. Its other startup warnings were about running as root and the file limit. `vm.max_map_count` was raised as it advises.
- **Real drivers, sign-in and TLS,** which make opening a connection dearer for both, and a real network.

[All scenarios](../scenarios.md) · [the numbers for programs](data/many-connections.json) · [the scripts](../../tests/bench/scenarios/many-connections/)
