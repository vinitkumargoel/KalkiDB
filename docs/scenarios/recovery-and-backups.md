# KalkiDB and MongoDB: recovery, import and backup

> **Fixed after these measurements:** a copy of the files has the saved indexes too, so the first start from it is faster and the copy larger. [Before and after](after-the-fixes.md)

29 December 2026. KalkiDB main at 21a66c9 (tuned build), MongoDB Community 9.0.9 (Docker image mongo:9.0.9, its program run without a container), tools 100.20.1.
Figures are medians of 3 rounds, with the lowest and highest in brackets. "Better" compares medians.

**Where KalkiDB wins:** starts after a kill, writes that survive a kill with default settings, batch imports, mongorestore, and backups that don't stop writes.
**Where MongoDB wins:** clean starts from 5 million documents on, starting on a restored copy of the files at 5 million, and the size of its files at 5 million.
**No real difference:** mongoimport with 4 workers and mongodump's time and size. There the tool is the bottleneck.

## Time to first answer

Seconds from starting the program until a document is found by `_id`. "Cold" means that the system's file cache was emptied first, as after a reboot.

### After a clean stop

KalkiDB reads all data at a start, so its time grows with the data. MongoDB's does not.

| Documents | MongoDB | KalkiDB | Better |
| --- | ---: | ---: | --- |
| 100,000, warm | 0.45 (0.308 to 0.474) | 0.0414 (0.0409 to 0.0551) | KalkiDB 10.9x |
| 100,000, cold | 0.453 (0.427 to 0.485) | 0.0544 (0.0537 to 0.0568) | KalkiDB 8.3x |
| 1 million, warm | 0.346 (0.317 to 0.553) | 0.219 (0.216 to 0.317) | KalkiDB 1.6x |
| 1 million, cold | 0.51 (0.502 to 0.563) | 0.269 (0.264 to 0.302) | KalkiDB 1.9x |
| 5 million, warm | 0.335 (0.328 to 0.561) | 0.94 (0.9 to 1.00) | MongoDB 2.8x |
| 5 million, cold | 0.497 (0.461 to 0.525) | 1.20 (1.19 to 1.26) | MongoDB 2.4x |
| 20 million, warm | 0.465 (0.375 to 0.631) | 3.90 (3.81 to 3.94) | MongoDB 8.4x |
| 20 million, cold | 0.628 (0.53 to 0.744) | 5.39 (5.14 to 5.79) | MongoDB 8.6x |

### After a kill (SIGKILL) at the 300,000th confirmed write

Half inserts, half updates, 64 connections, after a flush. Both databases had the same number of writes to recover. MongoDB took longer to make them (9 to 40 s, against 2 to 5 s).

| Documents | MongoDB | KalkiDB | Better |
| --- | ---: | ---: | --- |
| 100,000, warm | 1.84 (1.78 to 1.97) | 0.158 (0.157 to 0.175) | KalkiDB 11.7x |
| 100,000, cold | 2.02 (2.01 to 2.41) | 0.182 (0.182 to 0.189) | KalkiDB 11.1x |
| 1 million, warm | 3.87 (3.28 to 5.05) | 1.30 (1.14 to 1.39) | KalkiDB 3.0x |
| 1 million, cold | 4.67 (4.30 to 5.73) | 1.31 (1.26 to 1.40) | KalkiDB 3.6x |
| 5 million, warm | 11.73 (10.82 to 12.16) | 2.75 (2.70 to 2.94) | KalkiDB 4.3x |
| 5 million, cold | 14.38 (13.12 to 15.98) | 3.15 (2.88 to 3.59) | KalkiDB 4.6x |
| 20 million, warm | 27.10 (27.04 to 27.25) | 7.09 (6.78 to 8.11) | KalkiDB 3.8x |
| 20 million, cold | 33.27 (31.30 to 33.52) | 8.38 (8.00 to 9.91) | KalkiDB 4.0x |

## Are confirmed writes still there after a kill?

128 connections inserted numbered documents and set counters, beside 64 connections of other writes, on 1 million documents. The server was killed after 5 to 8 seconds,
and every confirmed write was looked for. 3 kills per row and database.

| Durability asked for | MongoDB: lost of confirmed | KalkiDB: lost of confirmed |
| --- | ---: | ---: |
| nothing said (the default) | 439 of 442,900 (3 of 3 kills) | 0 of 1,967,954 (0 of 3 kills) |
| `w: 1, j: false` | 842 of 381,030 (3 of 3 kills) | 0 of 1,852,302 (0 of 3 kills) |
| `j: true` | 0 of 264,402 (0 of 3 kills) | 0 of 1,080,993 (0 of 3 kills) |

- MongoDB loses the newest writes by design here: a single server keeps up to 100 ms of its journal in its own memory. With `j: true` it lost none.
  A MongoDB replica set waits for the journal by default (from its documentation, not measured here). So say "a single server with default settings", not "MongoDB loses data".
- This is a kill of the program, not a power cut. In a power cut KalkiDB without `j: true` can lose the last 100 ms too, as its own limits page says.

## Import of 1 million documents (290 bytes each), documents a second

| Way | MongoDB | KalkiDB | Better |
| --- | ---: | ---: | --- |
| Batches of 500, 8 connections | 434,594 (412,882 to 445,434) | 1,233,046 (1,024,590 to 1,317,523) | KalkiDB 2.8x |
| The same, with an index already there | 265,252 (263,019 to 273,898) | 460,193 (404,040 to 577,701) | KalkiDB 1.7x |
| `mongoimport` | 43,453 (36,326 to 43,766) | 50,437 (48,705 to 50,822) | KalkiDB 1.2x |
| `mongoimport` with 4 workers | 63,202 (55,828 to 64,442) | 62,221 (54,373 to 63,518) | about equal |

## Backup and restore

The documents and one extra index. Restores with `mongorestore` include building the indexes. "Files" is `createBackup` and a copy with KalkiDB, and `fsyncLock`, a copy and `fsyncUnlock`
with MongoDB Community, which has no hot backup command of its own. All on the same disk. Seconds, or MB.

| Step | MongoDB | KalkiDB | Better |
| --- | ---: | ---: | --- |
| 1 million, mongodump: back up, s | 1.05 (1.02 to 1.29) | 0.935 (0.933 to 1.28) | KalkiDB 1.1x |
| 1 million, mongodump: restore, s | 11.15 (10.53 to 12.06) | 9.21 (8.71 to 11.63) | KalkiDB 1.2x |
| 1 million, mongodump: size, MB | 290 (290 to 290) | 290 (290 to 290) | about equal |
| 1 million, mongodump --gzip: back up, s | 3.57 (3.50 to 3.78) | 3.52 (3.50 to 3.72) | about equal |
| 1 million, mongodump --gzip: restore, s | 10.98 (10.60 to 15.54) | 9.52 (9.22 to 10.54) | KalkiDB 1.2x |
| 1 million, mongodump --gzip: size, MB | 89.95 (89.95 to 89.95) | 90.18 (90.18 to 90.18) | about equal |
| 1 million, files: back up, s | 0.506 (0.504 to 0.635) | 0.282 (0.281 to 0.339) | KalkiDB 1.8x |
| 1 million, files: restore to first answer, s | 1.12 (1.03 to 1.44) | 0.852 (0.839 to 0.972) | KalkiDB 1.3x |
| 1 million, files: size, MB | 501 (501 to 501) | 312 (312 to 312) | KalkiDB 1.6x |
| 5 million, mongodump: back up, s | 5.59 (5.58 to 6.21) | 4.87 (4.50 to 5.42) | KalkiDB 1.1x |
| 5 million, mongodump: restore, s | 64.79 (63.77 to 70.18) | 48.20 (47.61 to 49.87) | KalkiDB 1.3x |
| 5 million, mongodump: size, MB | 1,454 (1,454 to 1,454) | 1,454 (1,454 to 1,454) | about equal |
| 5 million, mongodump --gzip: back up, s | 18.99 (18.45 to 19.17) | 17.74 (17.48 to 18.82) | KalkiDB 1.1x |
| 5 million, mongodump --gzip: restore, s | 67.99 (63.85 to 69.63) | 48.86 (48.83 to 53.27) | KalkiDB 1.4x |
| 5 million, mongodump --gzip: size, MB | 450 (450 to 450) | 451 (451 to 451) | about equal |
| 5 million, files: back up, s | 1.49 (1.42 to 1.61) | 1.23 (1.22 to 1.29) | KalkiDB 1.2x |
| 5 million, files: restore to first answer, s | 2.04 (1.98 to 2.41) | 5.42 (4.76 to 6.71) | MongoDB 2.7x |
| 5 million, files: size, MB | 1,252 (1,252 to 1,252) | 1,560 (1,560 to 1,560) | MongoDB 1.2x |

- `createBackup` itself took 20.00 ms (18.60 to 26.70) with 5 million documents. The rest is the copy to another place.
- MongoDB refused writes for all of its file copy: 1.49 s (1.42 to 1.61) with 5 million documents, on a disk that copies about 1 GB a second. On a slower disk it is longer.
- A KalkiDB backup leaves out the saved indexes, so the first start on it builds them: 3.6 to 4.0 s instead of 0.9 to 1.0 s for the later ones, in a separate check with 5 million documents.
- MongoDB's files include its journal, which weighs more in the smaller size.

## Requests while a backup runs

5 million documents, 64 connections. The load generator had one core and the backup's client another. "Files" is an 8 s window with one whole backup and copy in it.

| Measure | MongoDB | KalkiDB | Better |
| --- | ---: | ---: | --- |
| Reads, no backup, /s | 53,471 (44,177 to 54,276) | 262,098 (219,299 to 281,332) | KalkiDB 4.9x |
| Reads, no backup, slowest 1% from, ms | 2.35 (2.27 to 2.99) | 0.605 (0.512 to 0.613) | KalkiDB 3.9x |
| Reads, no backup, slowest request, ms | 7.26 (7.03 to 7.49) | 1.73 (1.36 to 6.43) | KalkiDB 4.2x |
| Reads, during mongodump, /s | 46,902 (44,780 to 47,311) | 232,445 (228,065 to 270,834) | KalkiDB 5.0x |
| Reads, during mongodump, slowest 1% from, ms | 6.50 (5.92 to 6.94) | 0.85 (0.799 to 0.949) | KalkiDB 7.7x |
| Reads, during mongodump, slowest request, ms | 10.83 (10.27 to 12.29) | 8.81 (5.65 to 8.91) | KalkiDB 1.2x |
| Reads, with a backup of the files, /s | 52,102 (51,310 to 53,571) | 278,530 (214,302 to 294,381) | KalkiDB 5.3x |
| Reads, with a backup of the files, slowest 1% from, ms | 2.28 (2.05 to 2.67) | 0.61 (0.423 to 0.907) | KalkiDB 3.7x |
| Reads, with a backup of the files, slowest request, ms | 7.35 (7.29 to 10.93) | 4.39 (3.57 to 8.41) | KalkiDB 1.7x |
| Half reads, half updates, no backup, /s | 27,434 (26,154 to 27,518) | 153,852 (137,625 to 177,439) | KalkiDB 5.6x |
| Half reads, half updates, no backup, slowest 1% from, ms | 16.41 (16.01 to 16.45) | 0.761 (0.75 to 0.822) | KalkiDB 21.6x |
| Half reads, half updates, no backup, slowest request, ms | 28.57 (28.51 to 30.82) | 4.84 (4.77 to 5.23) | KalkiDB 5.9x |
| Half reads, half updates, during mongodump, /s | 24,695 (24,564 to 25,635) | 133,743 (129,997 to 143,392) | KalkiDB 5.4x |
| Half reads, half updates, during mongodump, slowest 1% from, ms | 15.82 (15.67 to 16.85) | 1.12 (1.10 to 1.14) | KalkiDB 14.2x |
| Half reads, half updates, during mongodump, slowest request, ms | 26.46 (24.67 to 28.60) | 4.68 (2.61 to 5.73) | KalkiDB 5.7x |
| Half reads, half updates, with a backup of the files, /s | 23,135 (18,282 to 24,062) | 149,401 (144,382 to 152,907) | KalkiDB 6.5x |
| Half reads, half updates, with a backup of the files, slowest 1% from, ms | 15.57 (15.55 to 16.13) | 0.755 (0.721 to 0.77) | KalkiDB 20.6x |
| Half reads, half updates, with a backup of the files, slowest request, ms | 1,644 (1,510 to 1,732) | 34.43 (17.64 to 144) | KalkiDB 47.7x |

- During `mongodump`, throughput changed by -11% (reads) and -13% (mixed) for KalkiDB, and by -12% and -10% for MongoDB. So in relative terms a dump slows both about as much.
- KalkiDB's slowest request in the window with a file backup varied a lot: 18, 144 and 34 ms. In 15 more windows with `createBackup` alone, without the copy, it was at most 16 ms, against 13 ms without a backup.
- With one core, the load generator may hold KalkiDB's reads back, so that lead may be too small.

## Settings and method

- One 4-core virtual machine, Intel Xeon at 2.30 GHz, 15 GB of memory, Linux 6.18, ext4 on a virtual SSD (about 1 GB/s writing, 2 GB/s reading). Servers on CPUs 0 and 1, clients on 2 and 3, over loopback.
- KalkiDB with `--threads 2 --dashboard off`; everything else default for both. No memory limit for either, so MongoDB's cache could grow to 7.4 GB. Single servers, no replica set, no sign-in, no encryption.
- The databases took turns, and each round began with the other one. Documents and load are those of `tests/bench/load.c`; a copy of it also notes the slowest request and sends the kill.
- The disk ignores write barriers (`nobarrier`), so flushes are cheap here, and `j: true` would cost both more elsewhere.

## Not measured

- Power cuts, hard disks, replica sets and sharded clusters.
- Backups by file system snapshots, which need no lock in MongoDB, and the hot backups of MongoDB Enterprise and Atlas.
- `kalkidb restore` to a moment in time, and backups with 20 million documents.

[All scenarios](../scenarios.md) · [the numbers for programs](data/recovery-and-backups.json) · [the scripts](../../tests/bench/scenarios/recovery-and-backups/)
