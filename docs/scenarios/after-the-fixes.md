# Before and after the fixes of 29 December 2026

[Twelve comparisons](../scenarios.md) with MongoDB found places where KalkiDB was slow. Most were fixed the same day. This page has the rows that the fixes were for, before and after.

- **Before:** commit [`21a66c9`](https://github.com/vinitkumargoel/kalkidb/commit/21a66c9fc08d4d220f8f19954437dfbd611e5a12), medians of three rounds (memory after the deletes: two), as on the page of each comparison.
- **After:** commit [`9625c25`](https://github.com/vinitkumargoel/kalkidb/commit/9625c251a9f8814ce6251fd2513884fb8dc54c73), tuned build, with MongoDB 9.0.9 measured again beside it. This was **a quick check: one round**, or two for hard disks with 1 million documents, and three for many connections and for the fast disk.
- The two came from different virtual machines of the same kind, and MongoDB's own figures show how much that matters: compare how many times as good KalkiDB is, not the plain speeds.
- **Bold** means that MongoDB is ahead.

## Hard disks (simulated, 7,200 rpm)

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Inserts confirmed on disk, 64 clients, 1 million, /s | 843 | 881 | 1.0x | 811 | 6,640 | 8.2x |
| Updates confirmed on disk, 16 clients, 1 million, /s | 501 | 307 | **0.61x** | 438 | 1,833 | 4.2x |
| Inserts confirmed on disk, 16 clients, 1 million, /s | 340 | 313 | **0.92x** | 327 | 1,841 | 5.6x |
| Updates confirmed on disk, 64 clients, 16 million, /s | 235 | 338 | 1.4x | 269 | 576 | 2.1x |
| Second search, which makes the column | 17.7 s | 76.9 s | **0.23x** | 18.3 s | 23.6 s | **0.78x** |
| Second total, which makes the columns | 18.3 s | 81.9 s | **0.22x** | 17.9 s | 23.6 s | **0.76x** |
| Bulk load of 16 million documents, /s | 444,654 | 352,252 | **0.79x** | 434,664 | 396,766 | **0.91x** |
| Open 16 million documents | 1.96 s | 28.5 s | **0.07x** | 1.94 s | 29.1 s | **0.07x** |

Many clients now share one turn of the disk for their confirmed writes ([180](https://github.com/vinitkumargoel/kalkidb/issues/180)), and columns are made with fewer and larger reads ([153](https://github.com/vinitkumargoel/kalkidb/issues/153)).
The disk was mounted with `no_prefetch_block_bitmaps` this time, for both, so that Linux doesn't read its lists of free blocks during the test.

## Many connections, default settings

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Slowest 1% of reads take at least, 16 connections | 0.41 ms | 4.06 ms | **0.10x** | 0.414 ms | 0.152 ms | 2.7x |
| Slowest 1% of reads take at least, 64 connections | 1.75 ms | 4.26 ms | **0.41x** | 1.79 ms | 0.373 ms | 4.8x |
| Reads, 16 connections, /s | 49,270 | 167,014 | 3.4x | 54,551 | 201,239 | 3.7x |
| Reads, 7,500 connections, /s | 26,280 | 183,824 | 7.0x | 28,565 | 212,163 | 7.4x |
| Updates, 7,500 connections, /s | 15,035 | 103,914 | 6.9x | 18,834 | 155,220 | 8.2x |
| Inserts, 7,500 connections, /s | 18,481 | 121,752 | 6.6x | 21,521 | 195,063 | 9.1x |

With 4 event loops on 2 cores, some loops waited 4 ms for their turn ([156](https://github.com/vinitkumargoel/kalkidb/issues/156)).

## Writes confirmed on a fast disk

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| On disk (`j: true`), 256 clients, /s | 38,143 | 169,300 | 4.4x | 33,714 | 146,173 | 4.3x |
| On disk (`j: true`), 64 clients, /s | 38,382 | 114,062 | 3.0x | 33,868 | 95,671 | 2.8x |
| On disk (`j: true`), 8 clients, /s | 25,166 | 26,021 | 1.0x | 21,758 | 27,540 | 1.3x |
| On disk (`j: true`), 1 client, /s | 6,284 | 6,532 | 1.0x | 5,328 | 8,647 | 1.6x |

[149](https://github.com/vinitkumargoel/kalkidb/issues/149). This disk confirms a write in about 0.1 ms.

## Indexes, 64 connections

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Skip 10,000, take 20, /s | 718 | 655 | **0.91x** | 728 | 160,676 | 221x |
| Count documents with any of 3 tags, /s | 1,541 | 296 | **0.19x** | 1,693 | 21,634 | 13x |
| Match, sort, skip 500, take 20, /s | 8,018 | 5,815 | **0.73x** | 8,388 | 116,753 | 14x |
| Deletes with a text index, /s | 17,584 | 14,071 | **0.80x** | 21,146 | 36,026 | 1.7x |
| Deletes with an index on an array, /s | 23,392 | 32,232 | 1.4x | 30,822 | 68,492 | 2.2x |

Pages far from the start and counts over arrays no longer go through every entry ([160](https://github.com/vinitkumargoel/kalkidb/issues/160), [161](https://github.com/vinitkumargoel/kalkidb/issues/161)),
and mass deletes in one part of the collection keep their speed ([159](https://github.com/vinitkumargoel/kalkidb/issues/159)).

## Nested documents

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read one field 10 levels deep, documents of 1 MB, 16 connections, /s | 28,779 | 45,081 | 1.6x | 33,367 | 172,171 | 5.2x |
| The same, documents of 8 MB, /s | 28,984 | 36,406 | 1.3x | 34,780 | 187,223 | 5.4x |

[157](https://github.com/vinitkumargoel/kalkidb/issues/157)

## Reports

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Delivery time by country, from the third run on | 411 ms | 366 ms | 1.1x | 424 ms | 7.5 ms | 57x |
| The same, second run | 412 ms | 499 ms | **0.83x** | 424 ms | 130 ms | 3.3x |
| Key figures with indexes made for the reports | 25.3 ms | 69.9 ms | **0.36x** | 25.5 ms | 1.98 ms | 13x |
| Sorted export with indexes made for the reports, from the third run on | 1,865 ms | 435 ms | 4.3x | 1,877 ms | 99.3 ms | 19x |
| All 24 reports in a row, first time | 10.0 s | 5.0 s | 2.0x | 10.7 s | 4.72 s | 2.3x |
| All 24 reports in a row, fourth time | 9.7 s | 3.3 s | 2.9x | 9.91 s | 2.94 s | 3.4x |
| Revenue by day, second run | 48.6 ms | 115 ms | **0.42x** | 51.9 ms | 98.5 ms | **0.53x** |

[162](https://github.com/vinitkumargoel/kalkidb/issues/162), [163](https://github.com/vinitkumargoel/kalkidb/issues/163), [164](https://github.com/vinitkumargoel/kalkidb/issues/164). The second run of a report, which copies
fields into memory, is still slower than its first in some reports.

## Backups

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| First answer on restored files, 1 million documents | 1.12 s | 0.852 s | 1.3x | 1.16 s | 0.518 s | 2.2x |
| First answer on restored files, 5 million documents | 2.04 s | 5.42 s | **0.38x** | 1.71 s | 2.38 s | **0.72x** |
| The backup's size, 5 million documents | 1,252 MB | 1,560 MB | **0.80x** | 1,241 MB | 1,648 MB | **0.75x** |

A backup now has the saved indexes too, so the first start from it doesn't build them again ([158](https://github.com/vinitkumargoel/kalkidb/issues/158)). That makes it larger.

## Memory

| | MongoDB | KalkiDB before | | MongoDB again | KalkiDB after | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Own memory after the deletes | 1,421 MB | 86 MB | 17x | 1,144 MB | 56.0 MB | 20x |
| Own memory just after a restart, 1 million documents | 66.4 MB | 49.8 MB | 1.3x | 66.7 MB | 39.5 MB | 1.7x |
| The same, 10 million documents | 67.6 MB | 294 MB | **0.23x** | 67.4 MB | 237 MB | **0.28x** |

Indexes give memory back after mass deletes ([165](https://github.com/vinitkumargoel/kalkidb/issues/165)) and take less after a restart ([166](https://github.com/vinitkumargoel/kalkidb/issues/166)).
The retest of the deletes ran for 2 minutes before them instead of 22, so part of that difference is the shorter run. After a restart MongoDB's cache is still empty; KalkiDB's indexes always are in memory.

## The server's main table

Against the build of the morning, on [the same machine](../benchmarks.md#how-kalkidbs-figures-were-brought-up-to-date): bulk loads were 26% below the build of 26 December and are now 16% above it, updates were 28% below and are level,
mixed work was 18% below and is 12% above, inserts confirmed on disk were 4% below and are 7% above ([149](https://github.com/vinitkumargoel/kalkidb/issues/149), [155](https://github.com/vinitkumargoel/kalkidb/issues/155)).
In the [library](../sqlite.md), inserts confirmed on disk were 28 to 32% below and are now level within 6%. Its bulk load was still 9% below, and a later change put it 5% above ([151](https://github.com/vinitkumargoel/kalkidb/issues/151)). Both bulk loads here are with that change, commit [`c80b6b1`](https://github.com/vinitkumargoel/kalkidb/commit/c80b6b1508b4d925aef0b1225c71b260e056a369); the hard disk's above is without it.

[All scenarios](../scenarios.md) · [the numbers for programs](../benchmarks.json) · [the scripts](../../tests/bench/scenarios/)
