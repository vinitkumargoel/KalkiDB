# KalkiDB and MongoDB on server hard disks (simulated)

> **Fixed after these measurements:** writes confirmed on disk from many clients are 6 to 8 times as many, and the second search takes a third of the time. [Before and after](after-the-fixes.md)

**Every number here is simulated.** No physical hard disk was used. Both databases ran for real, on a simulated 7,200 rpm drive (8 TB) and a simulated 15,000 rpm drive (900 GB).
Measured on 29 December 2026: KalkiDB main at 21a66c9 (tuned build), MongoDB 9.0.9, Xeon at 2.3 GHz. Medians of three rounds in turns, with minimum and maximum in brackets. No errors.

## In short

- **KalkiDB is well ahead when memory does the work:** 3 to 10 times as many writes that don't wait for the disk from 64 clients, and 5 times as many reads of cached documents.
- **Confirmed writes are about even, because the disk sets the pace.** With 1 client either database does about 90 to 110 a second at 7,200 rpm. MongoDB is clearly better at updates from 16 clients (KalkiDB does 0.6 times as many).
- **Reads by id from the disk:** 1.8 to 2.4 times as fast at 7,200 rpm. At 15,000 rpm 1.3 to 1.4 times, and even with 64 clients.
- **MongoDB opens large data far sooner:** 1 to 2 seconds, where KalkiDB takes 25 to 29. It also needs 0.6 times the disk space, and is ahead at indexed queries from 16 clients and at the bulk load of large data at 7,200 rpm.
- **MongoDB's slowest 1% of cached reads are quicker** with 64 clients: 2 ms instead of 4. That is [issue 156](https://github.com/vinitkumargoel/kalkidb/issues/156).
- **Searches of all documents:** the first is even at 7,200 rpm and KalkiDB takes 1.2 times as long at 15,000, the second takes KalkiDB 4 to 6 times as long as MongoDB, and all later ones take it 0.02 seconds, where MongoDB takes 13 to 19 each time.

## Data that fits in memory

1 million documents of 291 bytes. Work in a second unless the row says otherwise. "Loses" means that MongoDB was better, "even" that the rounds overlap or the medians are within 5%.

| Work | KalkiDB, 7,200 | MongoDB, 7,200 | | KalkiDB, 15,000 | MongoDB, 15,000 | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Insert confirmed on disk, 1 client | 96.4 (95.7 to 96.7) | 90.5 (87.8 to 91.8) | 1.07x | 203 (185 to 203) | 194 (194 to 196) | 1.05x even |
| Insert confirmed on disk, 16 clients | 313 (312 to 324) | 340 (274 to 354) | 0.92x even | 721 (688 to 723) | 624 (617 to 645) | 1.15x |
| Insert confirmed on disk, 64 clients | 881 (863 to 901) | 843 (791 to 953) | 1.04x even | 2,066 (2,026 to 2,084) | 1,986 (1,981 to 1,994) | 1.04x even |
| Update confirmed on disk, 1 client | 94.2 (92.9 to 95.8) | 109 (109 to 109) | 0.86x **loses** | 203 (197 to 203) | 223 (223 to 225) | 0.91x **loses** |
| Update confirmed on disk, 16 clients | 307 (306 to 315) | 501 (496 to 505) | 0.61x **loses** | 724 (711 to 726) | 1,129 (1,126 to 1,151) | 0.64x **loses** |
| Update confirmed on disk, 64 clients | 898 (874 to 984) | 865 (828 to 1,002) | 1.04x even | 2,135 (2,099 to 2,149) | 1,997 (1,951 to 2,020) | 1.07x |
| Insert, 1 client | 32,169 (30,638 to 33,124) | 13,988 (13,815 to 14,907) | 2.3x | 32,155 (31,937 to 32,708) | 15,373 (14,201 to 15,597) | 2.1x |
| Insert, 64 clients | 111,645 (106,558 to 112,735) | 27,919 (25,310 to 28,747) | 4.0x | 97,143 (94,024 to 108,744) | 29,723 (28,531 to 32,004) | 3.3x |
| Update, 1 client | 31,648 (30,941 to 31,723) | 9,187 (9,167 to 10,291) | 3.4x | 31,829 (31,294 to 33,230) | 8,518 (8,264 to 9,127) | 3.7x |
| Update, 64 clients | 113,583 (108,945 to 116,429) | 11,268 (10,965 to 11,639) | 10x | 111,276 (107,781 to 124,780) | 11,136 (10,600 to 11,752) | 10.0x |
| Read by id, 1 client | 40,462 (40,067 to 40,693) | 18,897 (18,557 to 19,313) | 2.1x | 40,631 (38,364 to 40,695) | 18,788 (18,733 to 18,976) | 2.2x |
| Read by id, 64 clients | 234,821 (214,224 to 237,480) | 43,747 (35,700 to 48,122) | 5.4x | 216,097 (211,714 to 228,198) | 44,181 (44,095 to 44,400) | 4.9x |
| Slowest 1% of reads by id, 64 clients, take at least, microseconds | 4,203 (4,194 to 4,215) | 1,746 (1,716 to 2,916) | 0.42x **loses** | 4,218 (4,201 to 4,220) | 2,024 (1,965 to 2,541) | 0.48x **loses** |
| Indexed query, 20 documents, 1 client | 25,519 (25,226 to 25,993) | 9,786 (9,387 to 10,108) | 2.6x | 24,732 (24,129 to 25,492) | 10,129 (9,770 to 10,538) | 2.4x |
| Indexed query, 20 documents, 64 clients | 105,032 (103,972 to 114,348) | 20,780 (19,050 to 21,404) | 5.1x | 97,604 (95,463 to 109,741) | 20,727 (20,617 to 21,019) | 4.7x |
| Bulk load until safe on disk, documents per second | 318,776 (237,925 to 383,436) | 146,542 (129,668 to 166,667) | 2.2x | 473,037 (369,140 to 498,753) | 315,756 (253,229 to 331,345) | 1.50x |
| Open after a cold start, seconds | 7.02 (6.89 to 8.01) | 4.75 (1.94 to 5.12) | 0.68x **loses** | 1.90 (1.87 to 1.94) | 1.35 (1.35 to 1.37) | 0.71x **loses** |
| First search of all documents, seconds | 0.039 (0.036 to 0.049) | 1.85 (1.25 to 2.46) | 47x | 0.041 (0.036 to 0.041) | 0.81 (0.78 to 0.86) | 20x |
| Second search of all documents, seconds | 0.071 (0.061 to 0.073) | 0.13 (0.13 to 0.13) | 1.85x | 0.064 (0.062 to 0.081) | 0.13 (0.12 to 0.13) | 2.0x |

- "Confirmed on disk" is `j: true`: the answer comes after the disk has the write.
- Other writes may lose the last 100 ms in a power cut, with both. Their rate, and the bulk load's, includes the time of an `fsync` command after the run.

## Data larger than memory

16 million documents: 5.1 GB for KalkiDB and 2.9 GB for MongoDB, which compresses. Each server has 2 GB.

| Work | KalkiDB, 7,200 | MongoDB, 7,200 | | KalkiDB, 15,000 | MongoDB, 15,000 | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read by id, 1 client | 225 (225 to 228) | 99.6 (98.9 to 109) | 2.3x | 296 (281 to 401) | 208 (193 to 232) | 1.42x |
| Read by id, 16 clients | 713 (711 to 728) | 302 (266 to 358) | 2.4x | 1,052 (1,015 to 1,644) | 833 (617 to 833) | 1.26x |
| Read by id, 64 clients | 899 (870 to 929) | 494 (443 to 566) | 1.82x | 1,440 (1,400 to 1,973) | 1,434 (1,255 to 1,442) | 1.00x even |
| Slowest 1% of reads by id, 64 clients, take at least, microseconds | 196,464 (182,583 to 204,786) | 350,663 (292,671 to 486,568) | 1.78x | 180,205 (155,209 to 183,592) | 146,565 (145,104 to 200,948) | 0.81x even |
| Read 100 documents by id at a time, documents per second | 552 (542 to 556) | 153 (138 to 158) | 3.6x | 875 (864 to 1,157) | 369 (283 to 376) | 2.4x |
| Indexed query, 20 documents, 1 client | 27.6 (27.3 to 27.8) | 16.4 (15.7 to 17.3) | 1.68x | 43.5 (43.0 to 45.6) | 27.3 (27.2 to 34.9) | 1.59x |
| Indexed query, 20 documents, 16 clients | 46.0 (44.3 to 46.3) | 51.0 (49.8 to 52.3) | 0.90x **loses** | 63.3 (59.4 to 84.9) | 89.4 (87.0 to 115) | 0.71x **loses** |
| Insert, 64 clients | 77,841 (76,555 to 82,582) | 26,828 (22,398 to 27,444) | 2.9x | 83,910 (80,716 to 88,607) | 24,686 (22,541 to 26,628) | 3.4x |
| Insert confirmed on disk, 64 clients | 904 (883 to 926) | 780 (774 to 1,034) | 1.16x even | 2,075 (2,064 to 2,090) | 1,830 (1,797 to 1,845) | 1.13x |
| Update, 64 clients | 649 (642 to 657) | 404 (375 to 419) | 1.61x | 1,158 (1,146 to 1,511) | 1,040 (906 to 1,045) | 1.11x |
| Update confirmed on disk, 64 clients | 338 (334 to 349) | 235 (235 to 285) | 1.44x | 641 (638 to 730) | 491 (477 to 549) | 1.30x |
| Half reads, half updates, 16 clients | 564 (560 to 568) | 249 (220 to 360) | 2.3x | 964 (936 to 1,278) | 748 (714 to 750) | 1.29x |
| Bulk load until safe on disk, documents per second | 352,252 (350,823 to 356,769) | 444,654 (405,947 to 477,270) | 0.79x **loses** | 439,947 (437,003 to 443,680) | 447,903 (432,327 to 455,724) | 0.98x even |
| Build an index, seconds | 29.5 (29.3 to 31.0) | 39.8 (38.2 to 41.6) | 1.35x | 31.4 (30.1 to 32.0) | 33.3 (32.0 to 35.3) | 1.06x |
| Open after a cold start, seconds | 28.5 (28.1 to 28.6) | 1.96 (1.92 to 2.00) | 0.07x **loses** | 25.4 (24.8 to 25.6) | 1.38 (1.36 to 1.45) | 0.05x **loses** |
| First search of all documents, seconds | 23.1 (22.9 to 23.3) | 24.2 (24.0 to 24.6) | 1.05x even | 19.5 (19.2 to 19.6) | 16.7 (16.2 to 17.7) | 0.86x **loses** |
| Second search (KalkiDB makes its column), seconds | 76.9 (75.8 to 78.3) | 17.7 (17.1 to 18.7) | 0.23x **loses** | 83.4 (76.5 to 99.0) | 13.4 (12.9 to 14.6) | 0.16x **loses** |
| Third search and later ones, seconds | 0.014 (0.013 to 0.017) | 18.9 (18.8 to 22.4) | 1,347x | 0.014 (0.014 to 0.019) | 13.3 (13.2 to 14.3) | 950x |
| First total over all documents, seconds | 23.6 (23.4 to 23.7) | 18.3 (17.2 to 19.2) | 0.77x **loses** | 20.0 (19.3 to 20.1) | 14.1 (13.7 to 16.0) | 0.71x **loses** |
| Second total (KalkiDB makes its columns), seconds | 81.9 (75.0 to 82.7) | 18.3 (18.1 to 19.0) | 0.22x **loses** | 79.0 (77.1 to 86.9) | 14.6 (13.6 to 16.0) | 0.19x **loses** |
| Third total and later ones, seconds | 0.073 (0.072 to 0.083) | 18.4 (17.8 to 25.4) | 251x | 0.072 (0.071 to 0.076) | 14.7 (14.0 to 15.6) | 204x |
| Disk space after the load, MB | 5,128 (5,128 to 5,128) | 2,945 (2,944 to 3,038) | 0.57x **loses** | 5,128 (5,128 to 5,128) | 2,935 (2,921 to 2,954) | 0.57x **loses** |
| Own memory at the end, MB | 614 (611 to 615) | 739 (735 to 740) | 1.20x | 624 (618 to 632) | 760 (752 to 762) | 1.22x |

- KalkiDB makes a column in memory on the second search by a field. That one is slow on a hard disk, and the later ones need no disk.
- With `--columnMemory 0` (one round, 7,200 rpm) searches took 24, 24 and 24 s one after the other, and totals 24, 24 and 24 s.
- The slow second search is in [issue 153](https://github.com/vinitkumargoel/kalkidb/issues/153).
- The columns are gone after a restart, or after 15 minutes without use.
- KalkiDB reads and checks all data when it opens. MongoDB opens almost at once and reads the data when it is asked for.

## How close the simulated drives are

A request costs a seek by distance, the wait for the sector to come round, and the transfer at that track's speed. The drive reorders 32 commands, reads ahead,
and has a write cache that a flush has to empty. fio measured:

| | Simulated 7,200 | Published | Simulated 15,000 | Published |
| --- | ---: | ---: | ---: | ---: |
| Reading in order, outer tracks, MB/s | 249 | 249 (Exos 7E8 8 TB) | 300 | 300 (Exos 15E900) |
| Reading in order, inner tracks, MB/s | 121 | not found | 150 | 210 |
| Random 4 KB reads, one at a time, /s | 77 | 82, worked out from seek and rotation | 199 | 204, worked out the same way |
| Random 4 KB reads, 256 waiting, /s | 163 | 155 and 245, two drives measured | 511 | not found |
| Random 4 KB writes, 256 waiting, /s | 261 | 234 and 205, the same two | 652 | not found |
| 4 KB appended and flushed each time, /s | 120 | 120 turns a second | 249 | 250 turns a second |

Sources: [Exos 7E8](https://www.seagate.com/www-content/datasheets/pdfs/exos-7-e8-data-sheet-DS1957-1-1709GB-en_AS.pdf), [Exos 15E900](https://www.seagate.com/www-content/datasheets/pdfs/exos-15-e-900DS1958-2-1710US-en_US.pdf),
[seek times of an older 15,000 rpm drive](https://homeappliance.manualsonline.com/manuals/mfg/seagate/st9300653ss.html?p=19), measurements of a [Seagate 6 TB](https://www.storagereview.com/review/seagate-enterprise-capacity-6tb-3-5-hdd-review-v-4)
and an [HGST 4 TB](https://www.storagereview.com/review/hgst-ultrastar-7k4000-enterprise-sas-hdd-review), whose 8.0 ms seek the model uses.

What it does not show:

- **The 15,000 rpm drive is too slow on its inner tracks** (150 instead of 210 MB/s). The databases were on the outer ones.
- **The second search depends on the simulation most.** It makes over a million 4 KB reads, which take about 0.07 ms each here. We found no published figure for that, so a real drive may differ.
- **The data lies together at the start of an empty disk**, so seeks are short: 174 random reads a second instead of 77. On a full disk both databases would do fewer.
- **No RAID controller.** One with a battery confirms writes at once, and the rows confirmed on disk would be many times higher for both.
- **2 GB of memory is small for a server.** What counts is the data's size beside it. The clients ran on the same machine, so no network adds its delay.
- **ext4 for both.** MongoDB recommends XFS, which we did not try.
- Not measured: 10,000 rpm drives, RAID, replica sets, a start after a crash.

## On a real disk

`real-disk.sh <KalkiDB binary> <new folder on the disk>` in [`tests/bench/scenarios/hard-disks/`](../../tests/bench/scenarios/hard-disks/) runs the same test on a real server, about 90 minutes for three rounds. We tried the script here in a much shortened form, not on a physical hard disk.
`one.sh` repeats a simulated run, `hdd.cpp` is the drive, and `calib.sh` the fio check. The simulator's scripts expect to be in `/root/hdd`.

KalkiDB's main has changed since 21a66c9, also for confirmed inserts and bulk loads. These numbers don't include that.

[All scenarios](../scenarios.md) · [the numbers for programs](data/hard-disks.json) · [the scripts](../../tests/bench/scenarios/hard-disks/)
