# KalkiDB and MongoDB as a collection grows

> **Fixed after these measurements:** the slowest reads on 2 cores no longer wait 4 ms, and memory after a restart is lower. [Before and after](after-the-fixes.md)

Medians (min to max) of 3 rounds on 29 December 2026. Each server had 2 cores and 4 GB. "About the same" means that the ranges overlap or the medians are within 5%.

**In short:** KalkiDB does more work in a second at every size, except for bulk load at the largest, which is a tie. MongoDB takes less disk and starts faster. With 100 million documents, 29 GB of data on 4 GB of memory:

- **KalkiDB leads** in reads by id (2.6x with 1 connection, 4.7x with 64), indexed queries (2.7x to 3.6x), inserts (2.1x to 2.2x) and updates (6.8x). Bulk load is about the same there.
- **MongoDB leads** in disk space (KalkiDB takes 1.9x), in starting (0.8 s against 33 s) and slightly in memory (KalkiDB takes 1.1x). After a restart KalkiDB takes 2.6 GB.
- **MongoDB's slowest 1% of requests are faster** for reads and indexed queries that fit in memory, 1.0 to 2.3 ms against 4.1 to 4.3 ms, with many connections and default settings. See [issue 156](https://github.com/vinitkumargoel/kalkidb/issues/156): `--threads 2` brought KalkiDB to 0.4 ms in a separate check.

## Where speed drops

- **KalkiDB** drops between 10 and 30 million documents, when its files (3.1 GB, then 9.6 GB) no longer fit beside the indexes in 4 GB. Reads by id go from 188,900 to 72,900 a second. Queries from a random date fall most, from 58,000 to 5,600, because each reads up to 20 documents from different places on the disk.
- **MongoDB** drops earlier, between 1 and 10 million, when the documents outgrow its own cache. Its files still fit in memory then, but it has to unpack them again. Reads go from 45,900 to 22,100, and queries from a random date from 15,900 to 3,200. So the lead is largest at 10 million: 8.6x and 18x.
- **What is read often stays fast.** Reads among the same 1 million documents, and queries for the newest 20, hardly change up to 100 million in either database.
- **KalkiDB's memory grows with the data**, about 21 bytes for each document here, because indexes must fit in memory. MongoDB's stops at about 1.9 GB. With more documents or indexes, KalkiDB would refuse new documents once indexes fill three quarters of the memory (3 GB here). That limit was not reached.

## Speed

| Work | Documents | KalkiDB | MongoDB | KalkiDB against MongoDB |
| --- | ---: | ---: | ---: | --- |
| Bulk load, documents/s | 100,000 | 915,672 (833,364 to 927,804) | 608,287 (554,427 to 610,759) | **1.51x** better |
|  | 1,000,000 | 827,140 (823,018 to 858,844) | 563,313 (522,387 to 607,476) | **1.47x** better |
|  | 10,000,000 | 627,692 (602,380 to 647,715) | 476,199 (465,101 to 509,421) | **1.32x** better |
|  | 30,000,000 | 535,026 (487,423 to 578,898) | 468,499 (453,631 to 469,773) | **1.14x** better |
|  | 100,000,000 | 480,624 (472,224 to 568,042) | 478,214 (464,753 to 484,056) | about the same |
| Read by id, random over all documents, 64 connections, /s | 100,000 | 250,403 (231,524 to 264,335) | 44,637 (43,194 to 47,476) | **5.61x** better |
|  | 1,000,000 | 234,837 (219,771 to 238,135) | 45,851 (44,735 to 46,129) | **5.12x** better |
|  | 10,000,000 | 188,916 (187,639 to 206,450) | 22,059 (20,790 to 23,255) | **8.56x** better |
|  | 30,000,000 | 72,936 (67,688 to 75,023) | 13,574 (13,230 to 14,242) | **5.37x** better |
|  | 100,000,000 | 53,756 (52,952 to 64,323) | 11,426 (10,769 to 11,950) | **4.7x** better |
| The same, 1 connection, /s | 100,000 | 40,413 (39,151 to 41,081) | 18,997 (18,657 to 19,158) | **2.13x** better |
|  | 1,000,000 | 38,672 (38,299 to 41,343) | 18,627 (17,993 to 18,886) | **2.08x** better |
|  | 10,000,000 | 37,891 (37,651 to 38,411) | 10,650 (10,173 to 11,510) | **3.56x** better |
|  | 30,000,000 | 12,678 (12,354 to 13,203) | 4,811 (4,499 to 5,134) | **2.64x** better |
|  | 100,000,000 | 9,196 (9,002 to 9,724) | 3,602 (3,473 to 3,736) | **2.55x** better |
| Read by id among the oldest 1 million only, 64 connections, /s | 100,000 | 251,888 (207,415 to 255,897) | 44,182 (42,709 to 46,543) | **5.7x** better |
|  | 1,000,000 | 207,739 (192,527 to 237,545) | 44,224 (40,980 to 46,478) | **4.7x** better |
|  | 10,000,000 | 210,954 (194,192 to 215,730) | 43,468 (40,828 to 45,011) | **4.85x** better |
|  | 30,000,000 | 200,580 (193,025 to 224,574) | 43,621 (41,024 to 44,358) | **4.6x** better |
|  | 100,000,000 | 200,543 (186,142 to 210,233) | 43,987 (42,411 to 51,109) | **4.56x** better |
| Indexed query, newest 20 of a group, 16 connections, /s | 100,000 | 82,103 (74,131 to 94,747) | 22,056 (21,496 to 22,327) | **3.72x** better |
|  | 1,000,000 | 83,889 (75,864 to 89,796) | 22,361 (21,231 to 23,498) | **3.75x** better |
|  | 10,000,000 | 78,175 (75,613 to 81,293) | 20,651 (19,521 to 20,681) | **3.79x** better |
|  | 30,000,000 | 78,599 (77,507 to 84,667) | 19,806 (18,388 to 21,407) | **3.97x** better |
|  | 100,000,000 | 74,460 (69,513 to 90,179) | 20,989 (20,544 to 25,383) | **3.55x** better |
| Indexed query, 20 of a group from a random date, 16 connections, /s | 100,000 | 72,171 (72,077 to 73,049) | 18,944 (16,499 to 19,464) | **3.81x** better |
|  | 1,000,000 | 56,044 (55,509 to 57,869) | 15,879 (15,695 to 16,252) | **3.53x** better |
|  | 10,000,000 | 58,021 (57,553 to 62,774) | 3,165 (3,132 to 3,647) | **18.3x** better |
|  | 30,000,000 | 5,552 (5,352 to 5,789) | 1,742 (1,655 to 1,824) | **3.19x** better |
|  | 100,000,000 | 4,090 (3,749 to 4,248) | 1,454 (1,427 to 1,580) | **2.81x** better |
| The same, 1 connection, /s | 100,000 | 22,864 (22,422 to 23,346) | 8,708 (8,264 to 8,837) | **2.63x** better |
|  | 1,000,000 | 19,334 (19,053 to 19,384) | 7,486 (7,310 to 7,588) | **2.58x** better |
|  | 10,000,000 | 20,446 (20,246 to 20,735) | 1,691 (1,568 to 1,791) | **12.1x** better |
|  | 30,000,000 | 1,569 (1,476 to 1,631) | 580 (529 to 616) | **2.71x** better |
|  | 100,000,000 | 1,123 (1,049 to 1,195) | 410 (401 to 421) | **2.74x** better |
| Insert, 64 connections, /s | 100,000 | 131,339 (129,101 to 139,028) | 34,438 (32,275 to 36,513) | **3.81x** better |
|  | 1,000,000 | 121,617 (110,983 to 125,205) | 32,072 (29,701 to 34,459) | **3.79x** better |
|  | 10,000,000 | 86,111 (81,454 to 93,494) | 29,369 (29,285 to 30,097) | **2.93x** better |
|  | 30,000,000 | 87,567 (84,935 to 87,758) | 31,131 (30,474 to 31,985) | **2.81x** better |
|  | 100,000,000 | 69,878 (64,788 to 83,301) | 31,409 (30,658 to 34,437) | **2.22x** better |
| Insert, 1 connection, /s | 100,000 | 34,468 (32,690 to 35,598) | 15,900 (15,046 to 16,131) | **2.17x** better |
|  | 1,000,000 | 33,239 (32,437 to 34,398) | 15,192 (14,926 to 16,226) | **2.19x** better |
|  | 10,000,000 | 32,512 (31,595 to 32,701) | 14,923 (14,191 to 15,206) | **2.18x** better |
|  | 30,000,000 | 32,632 (31,314 to 34,339) | 15,338 (14,900 to 15,521) | **2.13x** better |
|  | 100,000,000 | 31,504 (31,275 to 32,348) | 15,327 (15,055 to 15,397) | **2.06x** better |
| Update by id, 64 connections, /s | 100,000 | 152,721 (146,460 to 153,549) | 31,862 (29,661 to 32,696) | **4.79x** better |
|  | 1,000,000 | 128,729 (121,518 to 133,463) | 16,256 (16,239 to 16,998) | **7.92x** better |
|  | 10,000,000 | 106,680 (98,091 to 106,892) | 7,913 (7,159 to 8,310) | **13.5x** better |
|  | 30,000,000 | 44,263 (42,201 to 44,619) | 4,866 (4,721 to 5,327) | **9.1x** better |
|  | 100,000,000 | 31,970 (31,702 to 38,453) | 4,709 (4,397 to 4,891) | **6.79x** better |

## Slowest 1% of requests take at least, ms

| Work | Documents | KalkiDB | MongoDB | KalkiDB against MongoDB |
| --- | ---: | ---: | ---: | --- |
| Read by id, 64 connections | 100,000 | 4.18 (4.17 to 4.23) | 2.19 (1.65 to 2.32) | 1.91x worse |
|  | 1,000,000 | 4.2 (4.19 to 4.23) | 1.93 (1.86 to 2.06) | 2.18x worse |
|  | 10,000,000 | 4.26 (4.24 to 4.26) | 5.35 (4.71 to 5.88) | **1.26x** better |
|  | 30,000,000 | 7.37 (7.16 to 8.17) | 8.21 (7.72 to 8.7) | about the same |
|  | 100,000,000 | 7.35 (5.82 to 7.48) | 10.3 (9.63 to 10.6) | **1.4x** better |
| Newest 20 of a group, 16 connections | 100,000 | 4.15 (4.1 to 4.15) | 1.02 (0.959 to 1.1) | 4.05x worse |
|  | 1,000,000 | 4.13 (4.12 to 4.15) | 1.11 (0.976 to 1.29) | 3.72x worse |
|  | 10,000,000 | 4.14 (4.13 to 4.14) | 1.31 (1.14 to 1.37) | 3.16x worse |
|  | 30,000,000 | 4.13 (4.13 to 4.14) | 1.11 (1.1 to 1.51) | 3.74x worse |
|  | 100,000,000 | 4.14 (4.11 to 4.16) | 1.1 (0.956 to 1.13) | 3.77x worse |
| 20 from a random date, 16 connections | 100,000 | 4.15 (4.15 to 4.16) | 1.37 (1.35 to 1.61) | 3.04x worse |
|  | 1,000,000 | 4.19 (4.19 to 4.2) | 1.53 (1.43 to 1.71) | 2.73x worse |
|  | 10,000,000 | 4.19 (4.17 to 4.19) | 10.3 (8.96 to 11.7) | **2.46x** better |
|  | 30,000,000 | 6.11 (5.82 to 6.53) | 18.2 (15.7 to 20.1) | **2.97x** better |
|  | 100,000,000 | 7.48 (7.3 to 8.57) | 21 (18.9 to 21.6) | **2.81x** better |
| Update by id, 64 connections | 100,000 | 2.59 (2.41 to 2.64) | 2.85 (2.83 to 3.06) | **1.1x** better |
|  | 1,000,000 | 1.95 (1.75 to 2.28) | 17.8 (16.5 to 19) | **9.18x** better |
|  | 10,000,000 | 1.94 (1.88 to 2.25) | 23.4 (22.9 to 23.7) | **12.1x** better |
|  | 30,000,000 | 3.43 (3.39 to 3.69) | 47 (43.6 to 48.1) | **13.7x** better |
|  | 100,000,000 | 4.46 (3.84 to 4.54) | 52.6 (41.3 to 57.2) | **11.8x** better |
| Insert, 64 connections | 100,000 | 1.86 (1.78 to 1.98) | 6.11 (5.48 to 7.62) | **3.28x** better |
|  | 1,000,000 | 1.66 (1.47 to 1.95) | 10.2 (6.98 to 16.4) | **6.13x** better |
|  | 10,000,000 | 1.89 (1.8 to 1.99) | 9.98 (8.73 to 10.3) | **5.29x** better |
|  | 30,000,000 | 1.8 (1.78 to 1.88) | 11.6 (7.87 to 11.7) | **6.44x** better |
|  | 100,000,000 | 2.15 (1.9 to 2.43) | 10.6 (7.74 to 10.7) | **4.92x** better |
| Read by id, 1 connection | 100,000 | 0.048 (0.047 to 0.05) | 0.087 (0.087 to 0.091) | **1.81x** better |
|  | 1,000,000 | 0.052 (0.047 to 0.059) | 0.091 (0.091 to 0.096) | **1.75x** better |
|  | 10,000,000 | 0.051 (0.051 to 0.054) | 0.182 (0.169 to 0.196) | **3.57x** better |
|  | 30,000,000 | 0.243 (0.202 to 0.268) | 0.613 (0.581 to 0.715) | **2.52x** better |
|  | 100,000,000 | 0.321 (0.293 to 0.382) | 0.71 (0.589 to 0.715) | **2.21x** better |

## Memory, disk and time

| Work | Documents | KalkiDB | MongoDB | KalkiDB against MongoDB |
| --- | ---: | ---: | ---: | --- |
| Build the second index, s | 100,000 | 0.08 (0.07 to 0.08) | 0.09 (0.09 to 0.1) | **1.12x** better |
|  | 1,000,000 | 1.01 (0.92 to 1.18) | 1.13 (1.11 to 1.21) | about the same |
|  | 10,000,000 | 13.2 (11.9 to 14.3) | 13.8 (12.4 to 14.1) | about the same |
|  | 30,000,000 | 47.4 (45.8 to 47.7) | 48.4 (48 to 50) | about the same |
|  | 100,000,000 | 188 (153 to 189) | 157 (145 to 166) | about the same |
| Own memory, loaded and indexed, MB | 100,000 | 10 (9.7 to 10.1) | 200 (188 to 203) | **20x** better |
|  | 1,000,000 | 28.6 (28.6 to 28.7) | 584 (575 to 585) | **20.4x** better |
|  | 10,000,000 | 217 (217 to 217) | 1,825 (1,779 to 1,830) | **8.41x** better |
|  | 30,000,000 | 642 (642 to 644) | 1,893 (1,849 to 1,905) | **2.95x** better |
|  | 100,000,000 | 2,099 (2,090 to 2,101) | 1,869 (1,856 to 1,886) | 1.12x worse |
| Own memory after all the work, MB | 100,000 | 33.9 (32.5 to 34.3) | 285 (282 to 302) | **8.41x** better |
|  | 1,000,000 | 46.8 (46.3 to 51.8) | 707 (702 to 734) | **15.1x** better |
|  | 10,000,000 | 243 (241 to 256) | 1,882 (1,849 to 1,885) | **7.73x** better |
|  | 30,000,000 | 696 (695 to 697) | 1,967 (1,946 to 1,971) | **2.83x** better |
|  | 100,000,000 | 2,213 (2,211 to 2,216) | 1,970 (1,946 to 1,986) | 1.12x worse |
| Own memory just after a restart, MB | 100,000 | 27.4 (27 to 28) | 66.4 (66.3 to 66.4) | **2.42x** better |
|  | 1,000,000 | 49.8 (49.1 to 50) | 66.4 (66.3 to 66.5) | **1.33x** better |
|  | 10,000,000 | 294 (293 to 296) | 67.6 (67.4 to 67.7) | 4.35x worse |
|  | 30,000,000 | 815 (815 to 816) | 68.2 (68.2 to 68.5) | 12x worse |
|  | 100,000,000 | 2,643 (2,643 to 2,655) | 82.8 (68.9 to 83) | 31.9x worse |
| Index size that the server reports, both indexes, MB | 100,000 | 3.4 (3.4 to 3.4) | 2.1 (2.1 to 2.2) | 1.62x worse |
|  | 1,000,000 | 21.3 (21.2 to 21.3) | 23.3 (23.3 to 23.3) | **1.09x** better |
|  | 10,000,000 | 208 (208 to 208) | 239 (239 to 239) | **1.15x** better |
|  | 30,000,000 | 599 (599 to 599) | 719 (717 to 719) | **1.2x** better |
|  | 100,000,000 | 2,018 (2,018 to 2,018) | 2,474 (2,474 to 2,474) | **1.23x** better |
| Disk, without MongoDB's journal and diagnostics, MB | 100,000 | 34.5 (34.5 to 34.5) | 16.9 (16.4 to 17.2) | 2.04x worse |
|  | 1,000,000 | 322 (322 to 322) | 168 (166 to 171) | 1.91x worse |
|  | 10,000,000 | 3,124 (3,124 to 3,124) | 1,688 (1,687 to 1,690) | 1.85x worse |
|  | 30,000,000 | 9,602 (9,601 to 9,602) | 5,076 (5,055 to 5,080) | 1.89x worse |
|  | 100,000,000 | 32,567 (32,365 to 33,052) | 17,022 (16,985 to 17,028) | 1.91x worse |
| Disk, all files, MB | 100,000 | 34.5 (34.5 to 34.5) | 227 (226 to 227) | **6.57x** better |
|  | 1,000,000 | 322 (322 to 322) | 378 (376 to 381) | **1.17x** better |
|  | 10,000,000 | 3,124 (3,124 to 3,124) | 1,898 (1,897 to 1,900) | 1.65x worse |
|  | 30,000,000 | 9,602 (9,601 to 9,602) | 5,286 (5,265 to 5,290) | 1.82x worse |
|  | 100,000,000 | 32,567 (32,365 to 33,052) | 17,232 (17,195 to 17,238) | 1.89x worse |
| Start with a cold cache until the first document is found, s | 100,000 | 0.79 (0.78 to 0.8) | 0.79 (0.77 to 0.82) | about the same |
|  | 1,000,000 | 0.77 (0.75 to 1.33) | 0.77 (0.77 to 0.77) | about the same |
|  | 10,000,000 | 3.54 (3.52 to 4.11) | 0.8 (0.78 to 0.85) | 4.42x worse |
|  | 30,000,000 | 8.43 (8.43 to 9) | 0.83 (0.81 to 0.83) | 10.2x worse |
|  | 100,000,000 | 33.1 (28.6 to 37) | 0.79 (0.78 to 0.82) | 41.9x worse |

- "Own memory" leaves out the file cache. With 10 million documents or more both servers fill most of the 4 GB when that is counted.
- The start includes starting the container, which is most of the 0.8 s at the small sizes. MongoDB's memory just after it is low because its cache is still empty. It fills up again with use, and KalkiDB's stays about the same.
- By the end of a round the faster server holds more documents: up to about 1 million more for KalkiDB. "Loaded and indexed" compares the same number.
- After a restart KalkiDB takes about 19% more memory for the same data: [issue 166](https://github.com/vinitkumargoel/kalkidb/issues/166).

## How it was measured

- **machine:** cloud VM, Intel Xeon 2.30 GHz (family 6 model 167), 4 cores, 15 GiB, Linux 6.18, ext4
- **server:** CPUs 0-1, 4 GiB container limit including file cache, no swap
- **client:** tests/bench/load.c, unchanged, CPUs 2-3 of the same machine, loopback, ORDERED=1 (ascending _ids)
- **disk fio:** random 4k reads s depth 1 19,519, random 4k reads s depth 32 152,797, sequential read mb s 2,581, sequential write mb s 2,306, fdatasync 4k writes s 4,387
- **kalkidb:** commit 21a66c9, tuned build (sha256 5e8f279c...266312b), default options (4 event loops on 2 cores)
- **mongodb:** 9.0.9, image mongo:9.0.9, default options (default cache of WiredTiger, snappy compression)
- **durability:** w:1, j:false for both: a power cut can lose about the last 100 ms
- **document:** about 290 bytes, 10 fields; second index {group:1, created:-1} with 1,000 groups
- **rounds:** 3
- **order:** servers in turns, the order swapped every round, fresh data each time
- **seconds per measurement:** 5 up to 1M documents, 8 above (5 for 1 connection), after a warm-up of 3 or 20 s
- **date:** 2026-12-29

The disk is a fast virtual one. A slower disk lowers both once data outgrows memory. Each measurement ran for 8 seconds at most, too short to show what work in the background, such as MongoDB's checkpoint each minute, does to a longer run. Every reply was checked, and none had an error.

**Not measured:**

- 1 billion documents, or 200 million: KalkiDB would need about 65 GB and the disk had 60 GB free.
- Hard disks, j:true, random _ids and a warm restart.
- KalkiDB's --compress, which needs btrfs.
- MongoDB's cache size and compression were not tuned; KalkiDB's --threads neither.

`tests/bench/scenarios/growth/round.sh 1 100000 1000000` repeats a round, once the paths at the top of the scripts are set for your machine.

[All scenarios](../scenarios.md) · [the numbers for programs](data/growth.json) · [the scripts](../../tests/bench/scenarios/growth/)
