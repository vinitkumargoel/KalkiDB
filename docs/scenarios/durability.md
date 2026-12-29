# Writes at each durability level: KalkiDB and MongoDB

> **Fixed after these measurements:** one client's confirmed inserts are faster. [Before and after](after-the-fixes.md)

29 December 2026. Medians, with the slowest and fastest round in brackets. 3 rounds, or 8 for the three `j: true` rows with 1 document and 1 or 8 clients (updates: 1 client).

- **KalkiDB is ahead** at every level, except in the rows below: 1.46 to 7.8 times MongoDB's rate.
- **They are level** when 1 or 8 clients send one document at a time with `j: true`. The disk sets the pace there. "Level" marks rows where the ranges of the two overlap.
- **KalkiDB lost no row clearly.** Its worst is 0.98x, within the noise, on the simulated slower disk. But its rate falls with more clients when batches are large: from about 1,038,000 documents/s with 8 clients to 524,000 with 256 (`w: 1`, 100 a request). MongoDB's falls much less.

## Read this before publishing

- **This disk is quicker to confirm than most.** The virtual disk's file system is mounted `nobarrier`: a sync hands the data to the virtual disk, but no command tells the disk to empty its own cache (the kernel counted 0 such commands). Both servers get the same treatment, but a sync takes about 0.1 ms here. Real disks are often slower.
- With 1 ms added to each sync, one document at a time is level at 1 and 8 clients, and KalkiDB's lead with 64 clients shrinks from 3.0x to 1.1x. So don't publish the `j: true` leads without naming the disk.
- p99 is measured up to 200 ms.
- Each cell runs for 3 s on a new folder, so MongoDB's checkpoint each minute and KalkiDB's cleaning of old files play no part.

## Does each level do what it says?

| Level | A reply promises | Server | Replies after a completed sync, of 200 | Confirmed writes lost in a simulated power cut |
| --- | --- | --- | ---: | ---: |
| `w: 1`, single server | In memory; on disk within about 100 ms | MongoDB | 0 | 314 of 21,038 |
| `w: 1`, single server | In memory; on disk within about 100 ms | KalkiDB | 0 | 408 of 20,539 |
| `j: true`, single server | On disk | MongoDB | 200 | 0 of 1,441 |
| `j: true`, single server | On disk | KalkiDB | 200 | 0 of 20,507 |
| `w: 1`, one-member replica set | In memory; on disk within about 100 ms | MongoDB | 0 | 512 of 19,108 |
| `w: 1`, one-member replica set | In memory; on disk within about 100 ms | KalkiDB | 0 | 307 of 19,943 |
| `w: "majority"`, one-member replica set | On disk | MongoDB | 200 | 0 of 1,459 |
| `w: "majority"`, one-member replica set | On disk | KalkiDB | 200 | 0 of 19,502 |

- Traced with `strace`, one client. In the power cut, 16 clients write, the server is killed, and it starts again on only what had been synced. The `w: 1` rows show that the test does notice losses. MongoDB confirmed fewer writes on disk in this test because the test copies its large journal file at each sync; that is not its speed.
- The power cut is simulated above the disk. It says nothing about the disk's own cache.

## Inserts, `w: 1`, single server

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 18,060 (17,584 to 18,382) | 38,269 (37,937 to 38,776) | 2.12x | 0.08 | 0.05 |
| 1 | 8 | 53,043 (44,961 to 54,743) | 170,614 (164,636 to 172,926) | 3.22x | 0.23 | 0.12 |
| 1 | 64 | 47,395 (41,868 to 47,815) | 295,230 (282,766 to 295,693) | 6.23x | 1.73 | 0.49 |
| 1 | 256 | 44,165 (38,598 to 46,448) | 308,328 (294,982 to 318,229) | 6.98x | 7.84 | 1.67 |
| 100 | 1 | 216,936 (199,002 to 221,135) | 622,779 (611,170 to 681,275) | 2.87x | 2.27 | 0.30 |
| 100 | 8 | 359,243 (342,678 to 365,790) | 1,038,182 (994,086 to 1,084,501) | 2.89x | 11.34 | 2.23 |
| 100 | 64 | 357,085 (330,616 to 382,756) | 624,136 (568,091 to 781,133) | 1.75x | 81.10 | 32.54 |
| 100 | 256 | 306,042 (293,356 to 328,396) | 524,335 (514,322 to 995,645) | 1.71x | 200 or more | 101.52 |
| 1,000 | 1 | 255,939 (246,665 to 259,599) | 578,075 (558,559 to 771,218) | 2.26x | 12.93 | 1.81 |
| 1,000 | 8 | 393,368 (378,035 to 445,205) | 958,944 (829,649 to 1,117,402) | 2.44x | 104.28 | 18.95 |
| 1,000 | 64 | 372,271 (328,040 to 422,601) | 635,969 (597,576 to 637,282) | 1.71x | 200 or more | 169.00 |
| 1,000 | 256 | 368,930 (363,167 to 386,958) | 537,232 (528,031 to 571,442) | 1.46x | 200 or more | 200 or more |

## Inserts, `j: true`, single server

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 6,284 (5,716 to 6,654) | 6,532 (5,949 to 6,852) | 1.04x (level) | 0.34 | 0.31 |
| 1 | 8 | 25,166 (23,972 to 26,408) | 26,021 (23,851 to 26,395) | 1.03x (level) | 0.56 | 0.56 |
| 1 | 64 | 38,382 (35,561 to 38,988) | 114,062 (113,734 to 116,692) | 2.97x | 3.02 | 0.99 |
| 1 | 256 | 38,143 (35,275 to 39,857) | 169,300 (150,134 to 169,698) | 4.44x | 20.43 | 4.27 |
| 100 | 1 | 110,354 (97,694 to 136,897) | 249,562 (189,867 to 258,623) | 2.26x | 3.88 | 0.61 |
| 100 | 8 | 340,098 (292,762 to 349,701) | 775,254 (694,423 to 831,950) | 2.28x | 11.73 | 2.06 |
| 100 | 64 | 327,339 (294,857 to 333,536) | 565,083 (555,457 to 572,423) | 1.73x | 72.99 | 33.43 |
| 100 | 256 | 301,315 (297,021 to 307,248) | 492,219 (428,615 to 501,567) | 1.63x | 200 or more | 104.33 |
| 1,000 | 1 | 199,319 (191,303 to 223,369) | 435,972 (404,980 to 443,309) | 2.19x | 17.46 | 2.92 |
| 1,000 | 8 | 330,901 (329,932 to 406,949) | 864,488 (795,632 to 1,105,846) | 2.61x | 86.65 | 16.16 |
| 1,000 | 64 | 371,365 (360,303 to 407,750) | 551,717 (530,650 to 639,718) | 1.49x | 200 or more | 190.18 |
| 1,000 | 256 | 357,094 (347,932 to 368,737) | 519,740 (490,085 to 521,307) | 1.46x | 200 or more | 200 or more |

## Inserts, `w: 1`, one-member replica set

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 15,795 (15,193 to 15,885) | 36,932 (36,654 to 37,247) | 2.34x | 0.10 | 0.05 |
| 1 | 8 | 39,976 (38,857 to 41,360) | 159,798 (154,524 to 163,439) | 4.00x | 0.34 | 0.13 |
| 1 | 64 | 37,288 (36,626 to 37,883) | 265,469 (238,325 to 269,712) | 7.12x | 4.91 | 0.50 |
| 1 | 256 | 34,759 (31,037 to 35,487) | 270,071 (269,966 to 281,403) | 7.77x | 16.45 | 1.96 |
| 100 | 1 | 177,957 (151,019 to 179,759) | 420,561 (389,510 to 618,190) | 2.36x | 2.17 | 0.49 |
| 100 | 8 | 288,611 (240,549 to 292,622) | 751,626 (661,662 to 800,274) | 2.60x | 11.95 | 3.38 |
| 100 | 64 | 245,226 (227,898 to 247,832) | 762,188 (750,633 to 871,252) | 3.11x | 77.60 | 35.86 |
| 100 | 256 | 233,649 (222,259 to 251,516) | 817,922 (562,129 to 830,945) | 3.50x | 200 or more | 54.74 |
| 1,000 | 1 | 205,935 (192,532 to 208,620) | 555,970 (526,598 to 607,596) | 2.70x | 14.40 | 2.02 |
| 1,000 | 8 | 339,842 (304,711 to 339,868) | 826,091 (772,514 to 867,722) | 2.43x | 70.52 | 22.89 |
| 1,000 | 64 | 276,126 (247,567 to 280,257) | 720,065 (712,737 to 794,104) | 2.61x | 200 or more | 148.68 |
| 1,000 | 256 | 244,763 (244,612 to 288,454) | 719,393 (657,994 to 748,668) | 2.94x | 200 or more | 200 or more |

## Inserts, `w: "majority"`, one-member replica set

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 3,686 (3,265 to 4,190) | 5,390 (4,643 to 5,894) | 1.46x | 0.65 | 0.46 |
| 1 | 8 | 11,699 (11,479 to 12,661) | 23,796 (23,508 to 24,846) | 2.03x | 1.60 | 0.67 |
| 1 | 64 | 22,710 (22,249 to 25,286) | 99,602 (87,274 to 103,907) | 4.39x | 8.02 | 1.17 |
| 1 | 256 | 23,524 (21,775 to 25,085) | 146,403 (134,598 to 149,622) | 6.22x | 23.82 | 6.01 |
| 100 | 1 | 99,398 (87,079 to 101,301) | 198,957 (166,769 to 203,353) | 2.00x | 2.68 | 0.88 |
| 100 | 8 | 239,215 (234,611 to 251,714) | 623,820 (622,118 to 646,722) | 2.61x | 12.63 | 2.59 |
| 100 | 64 | 221,817 (207,163 to 233,159) | 585,453 (566,517 to 587,263) | 2.64x | 80.20 | 38.30 |
| 100 | 256 | 215,876 (203,985 to 234,259) | 440,027 (397,084 to 594,973) | 2.04x | 200 or more | 100.73 |
| 1,000 | 1 | 173,655 (160,296 to 181,518) | 417,769 (414,259 to 468,437) | 2.41x | 13.63 | 3.20 |
| 1,000 | 8 | 305,899 (286,735 to 326,881) | 971,029 (872,332 to 979,947) | 3.17x | 68.91 | 17.94 |
| 1,000 | 64 | 291,507 (278,990 to 307,156) | 771,825 (761,942 to 777,186) | 2.65x | 200 or more | 121.24 |
| 1,000 | 256 | 260,785 (258,240 to 281,257) | 693,790 (668,464 to 741,365) | 2.66x | 200 or more | 200 or more |

## Updates of one document, single server

`w: 1`:

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 15,401 (14,586 to 15,632) | 34,281 (33,436 to 34,768) | 2.23x | 0.10 | 0.05 |
| 1 | 64 | 36,453 (32,797 to 37,045) | 183,168 (159,032 to 187,304) | 5.02x | 2.16 | 1.04 |

`j: true`:

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 5,924 (4,942 to 6,071) | 6,015 (4,393 to 6,649) | 1.02x (level) | 0.36 | 0.36 |
| 1 | 64 | 28,913 (27,550 to 29,889) | 91,331 (89,386 to 91,694) | 3.16x | 4.15 | 1.39 |

## Simulated slower disk: 1 ms added to each sync

`j: true`, single server, 3 rounds. This is not a measurement of a real disk.

| Documents per request | Clients | MongoDB, documents/s | KalkiDB, documents/s | KalkiDB against MongoDB | MongoDB p99, ms | KalkiDB p99, ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 710 (709 to 726) | 741 (727 to 782) | 1.04x | 1.77 | 1.75 |
| 1 | 8 | 3,126 (3,015 to 3,163) | 3,064 (2,981 to 3,083) | 0.98x (level) | 2.99 | 3.12 |
| 1 | 64 | 21,222 (20,863 to 21,283) | 23,284 (22,775 to 23,357) | 1.10x | 3.81 | 3.38 |
| 100 | 1 | 50,864 (50,336 to 52,392) | 61,651 (59,678 to 62,897) | 1.21x | 2.50 | 2.04 |
| 100 | 8 | 210,112 (205,201 to 210,573) | 263,166 (259,812 to 263,525) | 1.25x | 7.67 | 3.69 |
| 100 | 64 | 348,993 (334,129 to 352,873) | 641,478 (607,803 to 881,894) | 1.84x | 69.41 | 23.67 |

## Why confirmed inserts are slower than at d0a6768

After each sync KalkiDB checks whether its data file was deleted. That check also asks for the file's times, and each insert then costs two device writes instead of one. With a check that leaves out the times, and the same binaries otherwise, the old speed is back:

| Inserts/s, `j: true`, median | d0a6768 | 21a66c9 | 21a66c9, check without times |
| --- | ---: | ---: | ---: |
| Library, 1 thread | 12,672 | 7,748 | 12,605 |
| Library, 4 threads | 14,715 | 10,053 | 14,749 |
| Server, plain build, 1 client | 10,298 | 6,330 | 9,688 |
| Server, tuned build, 1 client | not built | 6,654 | 9,488 |

KalkiDB was not changed, and the last column is not a published speed. Details: [issue 149](https://github.com/vinitkumargoel/KalkiDB/issues/149).

## Setup

- **date:** 2026-12-29
- **cpu:** Intel Xeon at 2.30 GHz (family 6, model 167), 4 virtual cores
- **memory gib:** 15
- **kernel:** 6.18.44
- **filesystem:** ext4 without a journal, mounted nobarrier, on a virtual disk
- **kalkidb:** 0.1.1, main at 21a66c9, profile-guided build (`tools/tuned.sh`), --threads 2
- **mongodb:** 9.0.9, official image mongo:9.0.9, defaults (WiredTiger), run natively in a chroot
- **placement:** server on CPUs 0-1, load generator on CPUs 2-3, loopback; no memory limit on either
- **client:** tests/bench/load.c, extended with the batch size and w: majority; one request at a time per connection
- **data:** about 290 bytes a document, 10 fields, random _ids; each cell starts with a new data folder and 200,000 documents, then runs 3 s
- **order:** both servers one after the other for each cell; who goes first alternates
- **device flush commands seen:** 0

**Not measured:** `w: 0`, replica sets of several members, batches with updates, encrypted connections, signed-in users, and rounds longer than 3 s.

[All scenarios](../scenarios.md) · [the numbers for programs](data/durability.json) · [the scripts](../../tests/bench/scenarios/durability/)
