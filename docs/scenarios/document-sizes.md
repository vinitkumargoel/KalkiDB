# Small and large documents: KalkiDB and MongoDB 9.0.9

> **Fixed after these measurements:** one field deep inside large nested documents is read at the speed of small ones, and the slowest reads on 2 cores no longer wait 4 ms. [Before and after](after-the-fixes.md)

Median (min to max) of 3 rounds that took turns on 29 December 2026. No request failed. The factor is above 1 where KalkiDB is better and below 1 where MongoDB is.

## In short

**KalkiDB is ahead**

- Reads of whole documents: 1.4 to 3.7 times as fast at every size, for flat and nested ones.
- One field of a large flat document: 18 times as fast at 1 MB and 81 to 88 times at 8 MB, with 16 connections. Up to 100 KB it is 2 to 4 times. Deep inside nested documents it is 1.3 to 4.9 times with 10 levels, and 9 to 13 times with 80.
- Inserts one by one: 1.5 to 4.4 times as fast, except random bytes at 1 MB, where it is 1.0 to 1.2 times.
- Updates of one number in documents up to 10 KB: 1.5 to 5.1 times as fast.
- Own memory: 5 to 68 MB after the reads, against 351 to 392 MB.

**MongoDB is ahead**

- **Small updates inside large documents.** From 100 KB on KalkiDB reaches 0.29 to 0.91 times MongoDB's speed. It writes the whole document again for each change, MongoDB only the change to its journal and
  the document now and then. With 16 connections KalkiDB wrote 26 to 49 times as much to the disk for each update at 100 KB and 1 MB, and 20 to 35 times at 8 MB.
- **Disk space for text.** MongoDB compresses by default and KalkiDB does not, so MongoDB's data files are 1.5 to 2.4 times smaller. In these small databases its journal of about 210 MB
  more than makes up for that, but the journal should not grow with the data. Random bytes take the same space in both. With compression turned on in both, MongoDB's files are still smaller here.
- **Bulk loads of random bytes** from 10 KB to 1 MB: KalkiDB reaches 0.78 to 0.94 times the speed. With text it is 1.5 to 3.4 times as fast.
- **The slowest 1% of reads** with 16 connections, up to 100 KB: 1.6 to 4.3 ms against 0.4 to 1.3 ms, though KalkiDB's median is 3 to 8 times lower. With one connection KalkiDB's are lower at every size. See issue 156.

One field deep inside nested documents of 1 MB is read at a third of the speed that KalkiDB has at 100 KB, because it counts as heavy work by mistake. It is still 1.6 times as fast as MongoDB. See issue 157.

## How it was measured

- **Machine:** 4 cores of an Intel Xeon at 2.30 GHz and 15 GiB, a shared virtual machine. Each server had 2 cores and 4 GB of memory in turn, in the same Docker image, and the client the other 2 cores.
- **Versions:** KalkiDB main at 21a66c9, tuned build. MongoDB 9.0.9. Both with default settings, without users or encryption. So KalkiDB ran 4 event loops here, while `tests/bench/run.py` gives it `--threads 2`.
- **Durability:** `w: 1, j: false` for both, so a power cut can lose the last 100 ms.
- **Documents:** about 255 MB for each case (95 MB at 100 bytes): 1,000,000 of 100 bytes down to 32 of 8 MB. Everything fits in memory, so this says nothing about reads from a disk.
- **Text** is made of 18,318 English sentences from software documentation, in random order. **Random bytes** cannot be compressed, like pictures or encrypted data.
- **Flat** documents have 1 to 20 large fields. **Nested** ones have 10 levels (or 80), each with small fields and, from 10 KB on, lists of comments. The field that is read and the number that is updated are at the end, at the deepest level.
- **Client:** a C program. Each connection sends one request, waits for the whole answer and checks it. One field means a projection of one small field.
- **Time:** 2 seconds with 16 connections (5 for inserts and updates from 100 KB on) and 1.5 with one. These are short bursts; a slower disk would slow down whoever writes more, which for updates of large documents is KalkiDB.
- **Memory:** KalkiDB leaves documents in the system's file cache, which is not counted here. MongoDB has a cache of its own, which is.
- **Not measured:** writes with `j: true`, data larger than memory, documents near the limit of 16 MB, random bytes in nested documents.

The JSON has all medians, the latencies and what was written to disk.

## Speed

### Bulk load, 4 connections

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 1,133,567 (1,054,589 to 1,224,025) | 745,723 (729,811 to 773,076) | 1.52x |
| Text, flat | 1KB | 593,240 (585,121 to 797,572) | 248,327 (244,089 to 261,955) | 2.39x |
| Text, flat | 10KB | 70,265 (66,954 to 79,308) | 31,447 (26,778 to 34,626) | 2.23x |
| Text, flat | 100KB | 7,646 (7,346 to 7,670) | 3,505 (3,443 to 3,900) | 2.18x |
| Text, flat | 1MB | 784 (674 to 806) | 302 (289 to 303) | 2.60x |
| Text, flat | 8MB | 104 (95.3 to 111) | 30.4 (29.9 to 33.5) | 3.41x |
| Text, 10 levels deep | 1KB | 548,245 (536,666 to 594,475) | 276,844 (266,574 to 298,896) | 1.98x |
| Text, 10 levels deep | 10KB | 66,461 (52,888 to 68,023) | 27,139 (26,778 to 28,697) | 2.45x |
| Text, 10 levels deep | 100KB | 5,992 (4,889 to 6,296) | 3,022 (2,719 to 3,036) | 1.98x |
| Text, 10 levels deep | 1MB | 660 (529 to 686) | 302 (270 to 329) | 2.19x |
| Text, 10 levels deep | 8MB | 93.4 (87.1 to 95.3) | 28.0 (26.6 to 32.7) | 3.34x |
| Random bytes, flat | 100B | 1,199,171 (1,145,339 to 1,718,854) | 767,282 (760,767 to 808,139) | 1.56x |
| Random bytes, flat | 1KB | 589,558 (563,527 to 616,326) | 386,138 (364,629 to 428,803) | 1.53x |
| Random bytes, flat | 10KB | 64,867 (64,307 to 77,071) | 83,330 (72,693 to 85,583) | 0.78x |
| Random bytes, flat | 100KB | 8,085 (8,084 to 8,230) | 8,585 (8,270 to 9,510) | 0.94x |
| Random bytes, flat | 1MB | 769 (683 to 772) | 837 (736 to 918) | 0.92x |
| Random bytes, flat | 8MB | 97.9 (87.4 to 100) | 54.6 (54.5 to 80.1) | 1.79x |
| Text, 80 levels deep | 10KB | 57,468 (47,444 to 58,687) | 31,353 (27,759 to 32,064) | 1.83x |

### Insert, 16 connections

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 153,130 (150,486 to 162,929) | 47,927 (45,994 to 48,603) | 3.20x |
| Text, flat | 1KB | 137,483 (136,078 to 140,794) | 43,546 (41,329 to 44,221) | 3.16x |
| Text, flat | 10KB | 53,219 (51,287 to 58,499) | 19,199 (17,622 to 20,159) | 2.77x |
| Text, flat | 100KB | 10,280 (9,545 to 10,539) | 2,451 (2,397 to 2,459) | 4.19x |
| Text, flat | 1MB | 795 (759 to 827) | 271 (271 to 292) | 2.93x |
| Text, flat | 8MB | 99.9 (99.6 to 122) | 29.7 (28.9 to 35.0) | 3.36x |
| Text, 10 levels deep | 1KB | 135,536 (123,279 to 138,332) | 43,788 (40,367 to 43,907) | 3.10x |
| Text, 10 levels deep | 10KB | 52,023 (46,126 to 55,182) | 18,496 (18,373 to 18,636) | 2.81x |
| Text, 10 levels deep | 100KB | 8,795 (7,996 to 9,318) | 2,517 (2,461 to 2,565) | 3.49x |
| Text, 10 levels deep | 1MB | 719 (594 to 722) | 272 (254 to 320) | 2.65x |
| Text, 10 levels deep | 8MB | 89.5 (89.0 to 95.5) | 26.0 (22.3 to 32.3) | 3.44x |
| Random bytes, flat | 100B | 182,616 (150,099 to 185,421) | 47,483 (46,533 to 52,567) | 3.85x |
| Random bytes, flat | 1KB | 136,273 (128,792 to 137,041) | 42,892 (42,398 to 48,236) | 3.18x |
| Random bytes, flat | 10KB | 55,455 (49,624 to 55,530) | 28,826 (28,455 to 30,385) | 1.92x |
| Random bytes, flat | 100KB | 9,841 (9,665 to 10,326) | 5,876 (5,529 to 6,025) | 1.67x |
| Random bytes, flat | 1MB | 795 (746 to 818) | 779 (771 to 820) | 1.02x |
| Random bytes, flat | 8MB | 105 (101 to 108) | 61.9 (55.5 to 75.2) | 1.70x |
| Text, 80 levels deep | 10KB | 48,554 (48,501 to 52,370) | 17,944 (17,112 to 18,015) | 2.71x |

### Insert, 1 connection

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 41,531 (41,482 to 41,855) | 19,379 (18,941 to 19,512) | 2.14x |
| Text, flat | 1KB | 39,488 (39,295 to 40,564) | 18,396 (18,089 to 18,526) | 2.15x |
| Text, flat | 10KB | 27,899 (26,828 to 28,272) | 10,948 (10,723 to 11,586) | 2.55x |
| Text, flat | 100KB | 8,093 (8,009 to 8,305) | 2,289 (2,161 to 2,438) | 3.54x |
| Text, flat | 1MB | 811 (802 to 814) | 266 (232 to 268) | 3.05x |
| Text, flat | 8MB | 75.1 (71.1 to 101) | 17.2 (17.2 to 17.6) | 4.37x |
| Text, 10 levels deep | 1KB | 38,812 (37,848 to 39,394) | 17,966 (17,321 to 18,486) | 2.16x |
| Text, 10 levels deep | 10KB | 24,389 (23,655 to 26,351) | 10,936 (10,698 to 11,032) | 2.23x |
| Text, 10 levels deep | 100KB | 7,231 (6,866 to 7,486) | 2,179 (2,028 to 2,185) | 3.32x |
| Text, 10 levels deep | 1MB | 680 (674 to 727) | 251 (226 to 268) | 2.71x |
| Text, 10 levels deep | 8MB | 66.3 (59.7 to 70.2) | 16.4 (16.3 to 17.4) | 4.04x |
| Random bytes, flat | 100B | 42,458 (41,419 to 42,796) | 18,852 (18,765 to 20,132) | 2.25x |
| Random bytes, flat | 1KB | 39,312 (38,570 to 39,816) | 18,428 (18,308 to 18,772) | 2.13x |
| Random bytes, flat | 10KB | 27,527 (27,106 to 27,639) | 14,682 (14,431 to 15,068) | 1.87x |
| Random bytes, flat | 100KB | 8,139 (7,551 to 8,547) | 5,355 (4,734 to 5,491) | 1.52x |
| Random bytes, flat | 1MB | 792 (791 to 846) | 660 (640 to 680) | 1.20x |
| Random bytes, flat | 8MB | 80.3 (78.0 to 86.4) | 47.7 (47.2 to 56.5) | 1.68x |
| Text, 80 levels deep | 10KB | 25,183 (24,924 to 25,939) | 10,505 (9,862 to 10,663) | 2.40x |

### Read by id, 16 connections

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 169,192 (137,654 to 172,120) | 49,214 (48,289 to 51,296) | 3.44x |
| Text, flat | 1KB | 165,915 (155,782 to 196,430) | 49,770 (47,688 to 51,280) | 3.33x |
| Text, flat | 10KB | 137,125 (126,094 to 157,495) | 49,926 (48,131 to 51,840) | 2.75x |
| Text, flat | 100KB | 45,772 (42,950 to 62,717) | 29,613 (25,538 to 30,956) | 1.55x |
| Text, flat | 1MB | 6,216 (6,024 to 6,828) | 2,549 (2,453 to 2,599) | 2.44x |
| Text, flat | 8MB | 489 (467 to 592) | 252 (250 to 267) | 1.94x |
| Text, 10 levels deep | 1KB | 164,376 (150,259 to 169,552) | 49,904 (47,893 to 53,581) | 3.29x |
| Text, 10 levels deep | 10KB | 147,298 (135,147 to 162,933) | 46,738 (46,222 to 47,325) | 3.15x |
| Text, 10 levels deep | 100KB | 51,323 (44,248 to 55,146) | 21,109 (19,150 to 23,965) | 2.43x |
| Text, 10 levels deep | 1MB | 6,018 (5,134 to 6,966) | 2,207 (1,953 to 2,279) | 2.73x |
| Text, 10 levels deep | 8MB | 496 (424 to 591) | 221 (200 to 226) | 2.25x |
| Random bytes, flat | 100B | 177,391 (174,032 to 200,313) | 50,838 (50,334 to 53,435) | 3.49x |
| Random bytes, flat | 1KB | 163,473 (163,296 to 176,095) | 52,086 (49,861 to 58,333) | 3.14x |
| Random bytes, flat | 10KB | 140,779 (133,192 to 153,627) | 50,411 (46,410 to 52,795) | 2.79x |
| Random bytes, flat | 100KB | 58,580 (46,489 to 64,168) | 27,306 (25,662 to 30,233) | 2.15x |
| Random bytes, flat | 1MB | 5,728 (5,061 to 6,463) | 2,551 (2,373 to 2,604) | 2.25x |
| Random bytes, flat | 8MB | 433 (420 to 476) | 280 (246 to 292) | 1.55x |
| Text, 80 levels deep | 10KB | 146,512 (144,858 to 151,159) | 39,247 (37,258 to 39,467) | 3.73x |

### Read by id, 1 connection

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 42,119 (41,968 to 42,257) | 19,478 (19,474 to 19,731) | 2.16x |
| Text, flat | 1KB | 41,960 (41,254 to 42,686) | 19,846 (19,199 to 20,174) | 2.11x |
| Text, flat | 10KB | 38,009 (36,510 to 39,175) | 19,554 (19,489 to 19,619) | 1.94x |
| Text, flat | 100KB | 24,055 (23,190 to 24,694) | 13,908 (13,169 to 14,084) | 1.73x |
| Text, flat | 1MB | 4,008 (3,898 to 4,063) | 1,527 (1,502 to 1,554) | 2.62x |
| Text, flat | 8MB | 255 (251 to 269) | 186 (184 to 194) | 1.37x |
| Text, 10 levels deep | 1KB | 40,927 (39,628 to 41,969) | 19,778 (18,776 to 20,471) | 2.07x |
| Text, 10 levels deep | 10KB | 38,957 (38,496 to 39,216) | 18,701 (18,213 to 18,839) | 2.08x |
| Text, 10 levels deep | 100KB | 25,129 (21,596 to 26,001) | 11,180 (10,752 to 11,243) | 2.25x |
| Text, 10 levels deep | 1MB | 3,719 (3,666 to 3,853) | 1,177 (1,147 to 1,184) | 3.16x |
| Text, 10 levels deep | 8MB | 296 (261 to 298) | 151 (143 to 156) | 1.96x |
| Random bytes, flat | 100B | 42,550 (41,889 to 43,078) | 19,722 (19,318 to 20,119) | 2.16x |
| Random bytes, flat | 1KB | 41,715 (41,678 to 41,726) | 19,854 (19,792 to 20,552) | 2.10x |
| Random bytes, flat | 10KB | 39,246 (32,534 to 39,328) | 19,424 (19,134 to 20,190) | 2.02x |
| Random bytes, flat | 100KB | 24,830 (24,334 to 25,936) | 13,586 (13,303 to 13,786) | 1.83x |
| Random bytes, flat | 1MB | 3,703 (3,569 to 3,937) | 1,531 (1,530 to 1,555) | 2.42x |
| Random bytes, flat | 8MB | 238 (226 to 240) | 172 (164 to 184) | 1.38x |
| Text, 80 levels deep | 10KB | 38,260 (37,971 to 38,608) | 15,817 (15,750 to 15,901) | 2.42x |

### Read one field by id, 16 connections

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 155,600 (152,842 to 170,187) | 47,446 (45,445 to 47,848) | 3.28x |
| Text, flat | 1KB | 156,417 (147,092 to 171,564) | 47,290 (45,207 to 47,422) | 3.31x |
| Text, flat | 10KB | 139,450 (137,446 to 141,086) | 46,809 (46,743 to 48,528) | 2.98x |
| Text, flat | 100KB | 139,397 (132,592 to 150,874) | 35,750 (34,004 to 40,548) | 3.90x |
| Text, flat | 1MB | 155,476 (147,045 to 155,944) | 8,607 (8,445 to 9,720) | 18.10x |
| Text, flat | 8MB | 114,562 (112,174 to 119,889) | 1,304 (1,301 to 1,333) | 87.90x |
| Text, 10 levels deep | 1KB | 138,864 (123,000 to 142,055) | 28,652 (27,413 to 29,168) | 4.85x |
| Text, 10 levels deep | 10KB | 119,277 (103,536 to 131,168) | 28,876 (27,702 to 30,349) | 4.13x |
| Text, 10 levels deep | 100KB | 121,856 (114,444 to 131,142) | 29,037 (26,375 to 29,733) | 4.20x |
| Text, 10 levels deep | 1MB | 45,081 (43,177 to 45,923) | 28,779 (28,553 to 29,585) | 1.57x |
| Text, 10 levels deep | 8MB | 36,406 (35,439 to 38,482) | 28,984 (28,964 to 29,598) | 1.26x |
| Random bytes, flat | 100B | 171,249 (160,400 to 183,437) | 48,045 (45,609 to 48,123) | 3.56x |
| Random bytes, flat | 1KB | 149,848 (137,525 to 149,864) | 48,432 (47,788 to 48,803) | 3.09x |
| Random bytes, flat | 10KB | 141,860 (139,393 to 152,090) | 47,396 (45,953 to 48,985) | 2.99x |
| Random bytes, flat | 100KB | 139,472 (127,702 to 142,004) | 37,086 (33,366 to 40,235) | 3.76x |
| Random bytes, flat | 1MB | 156,265 (133,769 to 157,202) | 8,690 (8,342 to 8,954) | 18.00x |
| Random bytes, flat | 8MB | 107,073 (99,765 to 108,047) | 1,329 (1,325 to 1,536) | 80.60x |
| Text, 80 levels deep | 10KB | 43,409 (41,347 to 48,473) | 3,366 (3,347 to 3,966) | 12.90x |

### Read one field by id, 1 connection

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 40,310 (39,939 to 40,462) | 18,932 (17,990 to 19,376) | 2.13x |
| Text, flat | 1KB | 39,686 (39,245 to 40,684) | 19,220 (17,754 to 19,320) | 2.06x |
| Text, flat | 10KB | 38,076 (36,102 to 38,623) | 18,906 (18,827 to 19,562) | 2.01x |
| Text, flat | 100KB | 37,796 (36,990 to 37,992) | 16,256 (16,240 to 16,475) | 2.33x |
| Text, flat | 1MB | 39,443 (39,242 to 39,952) | 5,294 (5,210 to 5,429) | 7.45x |
| Text, flat | 8MB | 34,662 (34,174 to 34,793) | 912 (869 to 1,003) | 38.00x |
| Text, 10 levels deep | 1KB | 36,001 (35,614 to 36,246) | 12,122 (11,573 to 12,553) | 2.97x |
| Text, 10 levels deep | 10KB | 34,181 (32,139 to 35,234) | 12,183 (11,662 to 12,290) | 2.81x |
| Text, 10 levels deep | 100KB | 35,065 (33,782 to 35,080) | 12,210 (12,074 to 12,384) | 2.87x |
| Text, 10 levels deep | 1MB | 36,460 (36,005 to 37,068) | 12,402 (12,218 to 12,450) | 2.94x |
| Text, 10 levels deep | 8MB | 32,383 (31,576 to 32,914) | 12,903 (12,415 to 13,142) | 2.51x |
| Random bytes, flat | 100B | 40,616 (39,934 to 41,118) | 19,204 (17,418 to 19,287) | 2.11x |
| Random bytes, flat | 1KB | 39,232 (38,940 to 39,560) | 18,961 (18,892 to 19,265) | 2.07x |
| Random bytes, flat | 10KB | 38,122 (33,457 to 38,662) | 19,464 (19,166 to 19,688) | 1.96x |
| Random bytes, flat | 100KB | 37,312 (37,189 to 37,553) | 16,471 (16,324 to 16,581) | 2.27x |
| Random bytes, flat | 1MB | 39,156 (38,971 to 40,376) | 5,138 (4,988 to 5,238) | 7.62x |
| Random bytes, flat | 8MB | 33,937 (33,700 to 33,939) | 916 (854 to 954) | 37.00x |
| Text, 80 levels deep | 10KB | 18,266 (17,791 to 19,231) | 2,084 (2,018 to 2,150) | 8.76x |

### Update one number, 16 connections

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 116,647 (115,374 to 127,360) | 27,146 (24,316 to 29,962) | 4.30x |
| Text, flat | 1KB | 96,054 (94,281 to 106,669) | 19,066 (18,133 to 21,235) | 5.04x |
| Text, flat | 10KB | 42,569 (38,860 to 43,028) | 20,324 (18,613 to 21,503) | 2.09x |
| Text, flat | 100KB | 8,658 (8,377 to 8,853) | 9,530 (9,250 to 10,352) | 0.91x |
| Text, flat | 1MB | 795 (792 to 825) | 1,531 (1,522 to 1,811) | 0.52x |
| Text, flat | 8MB | 97.1 (84.2 to 106) | 133 (132 to 160) | 0.73x |
| Text, 10 levels deep | 1KB | 80,510 (76,357 to 80,516) | 15,828 (13,844 to 18,487) | 5.09x |
| Text, 10 levels deep | 10KB | 33,758 (33,464 to 37,740) | 14,504 (14,344 to 15,887) | 2.33x |
| Text, 10 levels deep | 100KB | 7,409 (6,793 to 7,695) | 8,436 (6,528 to 8,587) | 0.88x |
| Text, 10 levels deep | 1MB | 746 (645 to 750) | 1,429 (1,295 to 1,538) | 0.52x |
| Text, 10 levels deep | 8MB | 79.4 (72.4 to 88.0) | 121 (99.6 to 123) | 0.66x |
| Random bytes, flat | 100B | 137,247 (123,238 to 141,023) | 29,341 (28,762 to 32,993) | 4.68x |
| Random bytes, flat | 1KB | 94,168 (92,924 to 102,090) | 29,162 (27,934 to 35,985) | 3.23x |
| Random bytes, flat | 10KB | 41,660 (36,897 to 42,528) | 27,205 (26,525 to 28,559) | 1.53x |
| Random bytes, flat | 100KB | 8,685 (8,208 to 9,248) | 16,455 (14,863 to 17,621) | 0.53x |
| Random bytes, flat | 1MB | 773 (750 to 804) | 1,679 (1,668 to 2,201) | 0.46x |
| Random bytes, flat | 8MB | 85.0 (75.6 to 87.8) | 137 (134 to 182) | 0.62x |
| Text, 80 levels deep | 10KB | 21,242 (19,141 to 21,255) | 9,432 (7,749 to 10,805) | 2.25x |

### Update one number, 1 connection

| Documents | Size | KalkiDB, /s | MongoDB, /s | KalkiDB is |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 37,120 (35,006 to 37,139) | 14,990 (14,655 to 15,364) | 2.48x |
| Text, flat | 1KB | 34,045 (32,940 to 34,365) | 12,485 (12,320 to 13,205) | 2.73x |
| Text, flat | 10KB | 23,091 (22,372 to 23,347) | 13,653 (12,209 to 14,084) | 1.69x |
| Text, flat | 100KB | 5,948 (5,503 to 6,005) | 9,019 (7,363 to 9,056) | 0.66x |
| Text, flat | 1MB | 639 (558 to 662) | 1,448 (1,086 to 1,557) | 0.44x |
| Text, flat | 8MB | 64.4 (64.3 to 83.9) | 147 (131 to 176) | 0.44x |
| Text, 10 levels deep | 1KB | 31,083 (30,445 to 31,234) | 11,092 (11,032 to 11,590) | 2.80x |
| Text, 10 levels deep | 10KB | 20,210 (18,264 to 20,889) | 11,664 (11,121 to 11,681) | 1.73x |
| Text, 10 levels deep | 100KB | 5,217 (4,341 to 5,412) | 6,821 (6,800 to 6,949) | 0.77x |
| Text, 10 levels deep | 1MB | 490 (483 to 494) | 1,050 (1,046 to 1,114) | 0.47x |
| Text, 10 levels deep | 8MB | 57.9 (47.6 to 61.7) | 134 (128 to 145) | 0.43x |
| Random bytes, flat | 100B | 37,939 (37,012 to 39,010) | 14,989 (14,346 to 15,839) | 2.53x |
| Random bytes, flat | 1KB | 33,010 (32,464 to 33,210) | 14,403 (14,307 to 14,949) | 2.29x |
| Random bytes, flat | 10KB | 22,783 (18,426 to 23,721) | 14,021 (14,019 to 14,860) | 1.62x |
| Random bytes, flat | 100KB | 6,368 (5,407 to 6,633) | 10,864 (10,444 to 11,180) | 0.59x |
| Random bytes, flat | 1MB | 599 (548 to 637) | 1,683 (1,669 to 1,706) | 0.36x |
| Random bytes, flat | 8MB | 59.6 (58.5 to 61.6) | 203 (197 to 224) | 0.29x |
| Text, 80 levels deep | 10KB | 13,774 (13,592 to 14,464) | 6,661 (6,619 to 7,189) | 2.07x |

## Slowest 1% of reads by id, 16 connections

| Documents | Size | KalkiDB, ms | MongoDB, ms | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 1.76 (1.14 to 1.95) | 0.49 (0.43 to 0.53) | 0.28x |
| Text, flat | 1KB | 2.45 (1.51 to 3.34) | 0.44 (0.43 to 0.61) | 0.18x |
| Text, flat | 10KB | 4.03 (3.69 to 4.06) | 0.44 (0.42 to 0.53) | 0.11x |
| Text, flat | 100KB | 4.29 (4.19 to 4.31) | 0.90 (0.83 to 0.91) | 0.21x |
| Text, flat | 1MB | 9.04 (6.44 to 10.3) | 11.6 (11.5 to 14.0) | 1.28x |
| Text, flat | 8MB | 76.7 (70.7 to 97.1) | 100 (95.2 to 104) | 1.31x |
| Text, 10 levels deep | 1KB | 3.14 (2.20 to 3.33) | 0.50 (0.47 to 0.60) | 0.16x |
| Text, 10 levels deep | 10KB | 2.93 (2.75 to 3.95) | 0.53 (0.43 to 0.59) | 0.18x |
| Text, 10 levels deep | 100KB | 4.28 (4.22 to 4.30) | 1.32 (1.04 to 1.45) | 0.31x |
| Text, 10 levels deep | 1MB | 7.28 (6.07 to 8.66) | 15.5 (15.3 to 21.0) | 2.13x |
| Text, 10 levels deep | 8MB | 88.3 (73.0 to 110) | 121 (111 to 134) | 1.37x |
| Random bytes, flat | 100B | 1.61 (1.36 to 1.90) | 0.56 (0.46 to 0.62) | 0.35x |
| Random bytes, flat | 1KB | 3.08 (1.76 to 3.09) | 0.45 (0.44 to 0.63) | 0.14x |
| Random bytes, flat | 10KB | 3.77 (3.08 to 4.05) | 0.56 (0.42 to 0.57) | 0.15x |
| Random bytes, flat | 100KB | 4.21 (4.18 to 4.29) | 0.83 (0.82 to 0.94) | 0.20x |
| Random bytes, flat | 1MB | 9.24 (7.76 to 9.46) | 12.5 (11.5 to 15.0) | 1.35x |
| Random bytes, flat | 8MB | 99.0 (87.3 to 134) | 89.7 (85.2 to 100) | 0.91x |
| Text, 80 levels deep | 10KB | 3.53 (3.47 to 3.60) | 0.61 (0.57 to 0.71) | 0.17x |

## Written to disk for each update, 16 connections

KB, with everything flushed at the end.

| Documents | Size | KalkiDB, KB | MongoDB, KB | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 0.11 (0.11 to 0.11) | 0.89 (0.81 to 0.98) | 7.88x |
| Text, flat | 1KB | 1.39 (1.19 to 1.45) | 4.96 (4.48 to 5.22) | 3.57x |
| Text, flat | 10KB | 11.0 (10.9 to 11.4) | 4.75 (4.50 to 5.15) | 0.43x |
| Text, flat | 100KB | 103 (103 to 104) | 3.65 (3.37 to 3.75) | 0.04x |
| Text, flat | 1MB | 1,012 (1,009 to 1,015) | 20.7 (17.7 to 21.5) | 0.02x |
| Text, flat | 8MB | 8,113 (8,091 to 8,115) | 234 (209 to 252) | 0.03x |
| Text, 10 levels deep | 1KB | 1.12 (1.12 to 1.14) | 3.70 (3.19 to 4.25) | 3.31x |
| Text, 10 levels deep | 10KB | 10.9 (10.6 to 12.2) | 5.77 (5.32 to 5.92) | 0.53x |
| Text, 10 levels deep | 100KB | 103 (102 to 103) | 3.93 (3.87 to 4.96) | 0.04x |
| Text, 10 levels deep | 1MB | 1,030 (1,025 to 1,032) | 22.4 (20.4 to 23.9) | 0.02x |
| Text, 10 levels deep | 8MB | 8,232 (8,202 to 8,351) | 268 (258 to 296) | 0.03x |
| Random bytes, flat | 100B | 0.11 (0.11 to 0.11) | 0.88 (0.80 to 0.90) | 7.79x |
| Random bytes, flat | 1KB | 1.19 (1.13 to 1.19) | 4.63 (3.78 to 4.82) | 3.89x |
| Random bytes, flat | 10KB | 11.2 (10.8 to 11.4) | 4.88 (4.66 to 5.00) | 0.44x |
| Random bytes, flat | 100KB | 104 (101 to 104) | 3.32 (3.11 to 3.66) | 0.03x |
| Random bytes, flat | 1MB | 1,020 (1,018 to 1,023) | 31.3 (24.6 to 32.7) | 0.03x |
| Random bytes, flat | 8MB | 8,148 (8,126 to 8,208) | 404 (301 to 411) | 0.05x |
| Text, 80 levels deep | 10KB | 9.32 (9.26 to 9.38) | 7.06 (6.05 to 8.47) | 0.76x |

## Memory

The program's own memory, without the system's file cache.

### Own memory, after the reads

| Documents | Size | KalkiDB, MB | MongoDB, MB | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 13.3 (13.3 to 13.6) | 387 (380 to 390) | 29.10x |
| Text, flat | 1KB | 7.90 (6.40 to 8.10) | 389 (387 to 392) | 49.30x |
| Text, flat | 10KB | 4.90 (4.30 to 5.00) | 369 (364 to 369) | 75.30x |
| Text, flat | 100KB | 5.80 (5.80 to 6.10) | 371 (370 to 372) | 64.00x |
| Text, flat | 1MB | 21.5 (21.2 to 21.7) | 352 (349 to 354) | 16.40x |
| Text, flat | 8MB | 67.4 (67.3 to 68.6) | 382 (380 to 423) | 5.67x |
| Text, 10 levels deep | 1KB | 7.80 (7.50 to 7.90) | 386 (378 to 386) | 49.50x |
| Text, 10 levels deep | 10KB | 4.80 (4.80 to 5.00) | 382 (381 to 382) | 79.50x |
| Text, 10 levels deep | 100KB | 5.80 (5.80 to 5.90) | 368 (365 to 371) | 63.40x |
| Text, 10 levels deep | 1MB | 23.8 (16.1 to 23.8) | 354 (352 to 354) | 14.90x |
| Text, 10 levels deep | 8MB | 7.60 (7.10 to 8.10) | 367 (364 to 377) | 48.30x |
| Random bytes, flat | 100B | 13.3 (12.9 to 13.3) | 383 (356 to 385) | 28.80x |
| Random bytes, flat | 1KB | 8.20 (8.00 to 8.30) | 392 (388 to 394) | 47.70x |
| Random bytes, flat | 10KB | 4.80 (4.80 to 5.10) | 372 (368 to 373) | 77.50x |
| Random bytes, flat | 100KB | 5.70 (5.60 to 5.90) | 372 (371 to 373) | 65.30x |
| Random bytes, flat | 1MB | 21.4 (20.5 to 21.6) | 352 (350 to 354) | 16.40x |
| Random bytes, flat | 8MB | 68.4 (68.1 to 68.7) | 390 (385 to 394) | 5.69x |
| Text, 80 levels deep | 10KB | 5.10 (5.00 to 5.20) | 351 (344 to 355) | 68.80x |

### Own memory, highest in the round

| Documents | Size | KalkiDB, MB | MongoDB, MB | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 17.7 (17.5 to 17.8) | 415 (415 to 416) | 23.50x |
| Text, flat | 1KB | 12.5 (11.0 to 19.6) | 453 (448 to 459) | 36.20x |
| Text, flat | 10KB | 23.2 (21.8 to 24.0) | 659 (657 to 690) | 28.40x |
| Text, flat | 100KB | 26.7 (26.5 to 27.4) | 962 (938 to 1,288) | 36.00x |
| Text, flat | 1MB | 46.0 (44.4 to 47.1) | 674 (667 to 709) | 14.70x |
| Text, flat | 8MB | 150 (149 to 157) | 1,531 (1,095 to 1,592) | 10.20x |
| Text, 10 levels deep | 1KB | 12.7 (10.2 to 22.9) | 439 (432 to 445) | 34.60x |
| Text, 10 levels deep | 10KB | 23.4 (23.1 to 24.0) | 737 (708 to 749) | 31.50x |
| Text, 10 levels deep | 100KB | 25.9 (25.3 to 28.4) | 987 (976 to 1,139) | 38.10x |
| Text, 10 levels deep | 1MB | 45.9 (44.9 to 49.9) | 690 (611 to 784) | 15.00x |
| Text, 10 levels deep | 8MB | 151 (151 to 152) | 1,291 (1,256 to 1,835) | 8.56x |
| Random bytes, flat | 100B | 17.9 (17.5 to 18.1) | 405 (386 to 417) | 22.60x |
| Random bytes, flat | 1KB | 10.5 (10.4 to 11.2) | 452 (445 to 472) | 43.00x |
| Random bytes, flat | 10KB | 25.5 (25.1 to 27.6) | 827 (723 to 916) | 32.40x |
| Random bytes, flat | 100KB | 28.6 (22.3 to 29.6) | 1,466 (1,455 to 1,466) | 51.30x |
| Random bytes, flat | 1MB | 47.9 (45.6 to 48.0) | 940 (880 to 1,136) | 19.60x |
| Random bytes, flat | 8MB | 149 (149 to 150) | 1,698 (1,670 to 1,704) | 11.40x |
| Text, 80 levels deep | 10KB | 22.9 (22.6 to 28.0) | 623 (622 to 680) | 27.20x |

## Disk

### Disk, documents loaded

| Documents | Size | KalkiDB, MB | MongoDB, MB | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 122 (121 to 126) | 261 (261 to 261) | 2.15x |
| Text, flat | 1KB | 262 (262 to 262) | 380 (379 to 382) | 1.45x |
| Text, flat | 10KB | 260 (260 to 260) | 384 (382 to 384) | 1.47x |
| Text, flat | 100KB | 264 (264 to 264) | 377 (377 to 377) | 1.43x |
| Text, flat | 1MB | 257 (257 to 257) | 367 (367 to 367) | 1.42x |
| Text, flat | 8MB | 256 (256 to 256) | 366 (366 to 371) | 1.43x |
| Text, 10 levels deep | 1KB | 237 (237 to 237) | 320 (319 to 323) | 1.35x |
| Text, 10 levels deep | 10KB | 260 (260 to 260) | 367 (367 to 368) | 1.41x |
| Text, 10 levels deep | 100KB | 263 (263 to 263) | 367 (367 to 367) | 1.40x |
| Text, 10 levels deep | 1MB | 264 (264 to 264) | 359 (359 to 359) | 1.36x |
| Text, 10 levels deep | 8MB | 259 (259 to 259) | 358 (358 to 358) | 1.38x |
| Random bytes, flat | 100B | 122 (122 to 126) | 265 (265 to 266) | 2.18x |
| Random bytes, flat | 1KB | 262 (262 to 262) | 579 (579 to 580) | 2.21x |
| Random bytes, flat | 10KB | 260 (260 to 260) | 573 (573 to 573) | 2.20x |
| Random bytes, flat | 100KB | 264 (264 to 264) | 577 (577 to 577) | 2.19x |
| Random bytes, flat | 1MB | 257 (257 to 257) | 572 (572 to 572) | 2.22x |
| Random bytes, flat | 8MB | 256 (256 to 256) | 571 (571 to 571) | 2.23x |
| Text, 80 levels deep | 10KB | 235 (235 to 235) | 337 (336 to 338) | 1.43x |

### Disk, documents loaded, without MongoDB's journal

| Documents | Size | KalkiDB, MB | MongoDB, MB | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 122 (121 to 126) | 51.3 (51.0 to 51.5) | 0.42x |
| Text, flat | 1KB | 262 (262 to 262) | 170 (169 to 172) | 0.65x |
| Text, flat | 10KB | 260 (260 to 260) | 174 (173 to 174) | 0.67x |
| Text, flat | 100KB | 264 (264 to 264) | 167 (167 to 167) | 0.63x |
| Text, flat | 1MB | 257 (257 to 257) | 157 (157 to 157) | 0.61x |
| Text, flat | 8MB | 256 (256 to 256) | 156 (156 to 161) | 0.61x |
| Text, 10 levels deep | 1KB | 237 (237 to 237) | 110 (109 to 113) | 0.46x |
| Text, 10 levels deep | 10KB | 260 (260 to 260) | 157 (157 to 158) | 0.60x |
| Text, 10 levels deep | 100KB | 263 (263 to 263) | 158 (158 to 158) | 0.60x |
| Text, 10 levels deep | 1MB | 264 (264 to 264) | 149 (149 to 149) | 0.57x |
| Text, 10 levels deep | 8MB | 259 (259 to 259) | 149 (149 to 149) | 0.57x |
| Random bytes, flat | 100B | 122 (122 to 126) | 55.7 (55.5 to 55.8) | 0.46x |
| Random bytes, flat | 1KB | 262 (262 to 262) | 265 (265 to 265) | 1.01x |
| Random bytes, flat | 10KB | 260 (260 to 260) | 258 (258 to 258) | 0.99x |
| Random bytes, flat | 100KB | 264 (264 to 264) | 263 (262 to 263) | 0.99x |
| Random bytes, flat | 1MB | 257 (257 to 257) | 257 (257 to 257) | 1.00x |
| Random bytes, flat | 8MB | 256 (256 to 256) | 256 (256 to 256) | 1.00x |
| Text, 80 levels deep | 10KB | 235 (235 to 235) | 127 (126 to 128) | 0.54x |

### Disk, after the updates

| Documents | Size | KalkiDB, MB | MongoDB, MB | KalkiDB is better by |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 155 (155 to 159) | 304 (304 to 305) | 1.96x |
| Text, flat | 1KB | 371 (362 to 388) | 566 (561 to 569) | 1.52x |
| Text, flat | 10KB | 378 (369 to 386) | 573 (572 to 576) | 1.52x |
| Text, flat | 100KB | 373 (357 to 373) | 522 (517 to 529) | 1.40x |
| Text, flat | 1MB | 359 (343 to 367) | 527 (495 to 527) | 1.47x |
| Text, flat | 8MB | 360 (344 to 368) | 551 (551 to 551) | 1.53x |
| Text, 10 levels deep | 1KB | 321 (320 to 346) | 435 (433 to 435) | 1.36x |
| Text, 10 levels deep | 10KB | 352 (340 to 352) | 531 (530 to 534) | 1.51x |
| Text, 10 levels deep | 100KB | 365 (356 to 382) | 524 (523 to 525) | 1.44x |
| Text, 10 levels deep | 1MB | 364 (363 to 364) | 433 (410 to 456) | 1.19x |
| Text, 10 levels deep | 8MB | 373 (373 to 389) | 530 (526 to 530) | 1.42x |
| Random bytes, flat | 100B | 155 (155 to 159) | 310 (310 to 311) | 2.00x |
| Random bytes, flat | 1KB | 362 (354 to 371) | 842 (840 to 842) | 2.32x |
| Random bytes, flat | 10KB | 369 (369 to 386) | 832 (832 to 832) | 2.25x |
| Random bytes, flat | 100KB | 382 (365 to 382) | 798 (756 to 815) | 2.09x |
| Random bytes, flat | 1MB | 351 (351 to 383) | 805 (794 to 829) | 2.29x |
| Random bytes, flat | 8MB | 368 (352 to 368) | 827 (771 to 859) | 2.25x |
| Text, 80 levels deep | 10KB | 340 (327 to 344) | 465 (465 to 468) | 1.37x |

### With compression turned on, documents loaded

One run each: KalkiDB with `--compress` on btrfs, MongoDB with zstd. KalkiDB compresses only full files of 64 MB, so the newest 64 MB or less are not compressed; with more data the share of those gets small.

| Documents | Size | KalkiDB, MB | MongoDB, MB | MongoDB without its journal, MB |
| --- | ---: | ---: | ---: | ---: |
| Text, flat | 100B | 77.4 | 247 | 37.4 |
| Text, flat | 1KB | 157 | 315 | 105 |
| Text, flat | 10KB | 141 | 324 | 114 |
| Text, flat | 1MB | 143 | 280 | 70.7 |
| Text, 10 levels deep | 1KB | 105 | 276 | 66.1 |
| Text, 10 levels deep | 10KB | 136 | 315 | 105 |
| Text, 10 levels deep | 1MB | 151 | 286 | 75.9 |
| Random bytes, flat | 10KB | 260 | 573 | 258 |

[All scenarios](../scenarios.md) · [the numbers for programs](data/document-sizes.json) · [the scripts](../../tests/bench/scenarios/document-sizes/)
