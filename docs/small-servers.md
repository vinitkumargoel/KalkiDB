# On a small server

What to expect from the smallest server one can rent, with 1 core, 1 GB of memory and a 50 GB SSD or NVMe drive, and how MongoDB 9.0.9 does there.

**In short:** KalkiDB does 1.6 to 20 times MongoDB's work on one core, and leaves most of the memory to your application. The lead is small when the
disk sets the pace, or when an application on the same server uses most of the core. MongoDB starts faster, compresses its data without being asked to ([ours does with an option](compression.md)), takes any number of indexes,
and has years of production use behind it, which KalkiDB has not.

## Which to take

- **KalkiDB** for projects that you can restore from a [backup](backups.md), above all when the application runs on the same server.
- **MongoDB** when a fault nobody has met yet would cost more than a slow page. Its [notes for production](https://www.mongodb.com/docs/manual/administration/production-notes/)
  ask for two cores, and for a processor with AVX, which not every cheap server has.

## Setting it up

- **Leave `--threads` alone.** The server runs four event loops also on one core, and they take turns. With `--threads 1`, a disk that stood still for 3 seconds
  kept all of 10 clients that only read waiting for those 3 seconds. With four loops, 7 or 8 of the 10 waited 27 ms at most.
- **Count your indexes**, because they [must fit in memory](limits.md#data-and-memory). With 1 GB, 655 MB may go to them. Reckon with 10 bytes for each document and 13 more for each
  index on it, or 25 where the index is on text such as a name or an e-mail address. Long text takes more.
- **Set a memory limit** if the application runs beside it in containers. The server goes by the limit that it sees.
- **[Files](files.md) through `--s3`** need little memory, as they are read and sent piece by piece, but they share the disk: watch the free room.
- **Set `j: true`** on writes that must survive a power cut. On this server that makes 500 inserts a second one after the other, or 10,000 from 64 clients.

| Documents | With 1 index besides `_id` | With 3 | With 6 |
| ---: | ---: | ---: | ---: |
| 1 million | 23 MB | 49 MB | 88 MB |
| 5 million | 115 MB | 245 MB | 440 MB |
| 10 million | 230 MB | 490 MB | 880 MB: too much |

## Speed

500,000 documents of 291 bytes, which fit in memory. Work done in a second, the middle one of three rounds:

| Work | KalkiDB | MongoDB | |
| --- | ---: | ---: | ---: |
| Read by `_id`, 1 client | 33,600 | 16,100 | 2.1x |
| Read by `_id`, 64 clients | 98,100 | 19,000 | 5.2x |
| Insert, 1 client | 27,900 | 12,600 | 2.2x |
| Insert, 64 clients | 77,500 | 13,900 | 5.6x |
| Update, 1 client | 29,100 | 5,960 | 4.9x |
| Update, 64 clients | 79,300 | 5,540 | 14x |
| Half reads, half updates, 64 clients | 66,700 | 8,040 | 8.3x |
| Insert with `j: true`, 1 client | 593 | 479 | 1.2x |
| Insert with `j: true`, 64 clients | 10,300 | 7,710 | 1.3x |
| Sorted list of 20 by an index, 1 client | 20,500 | 8,320 | 2.5x |
| Sorted list of 20 by an index, 16 clients | 31,800 | 9,960 | 3.2x |
| Total over 500 documents | 8,140 | 598 | 14x |
| Import in batches of 500, documents | 295,000 | 184,000 | 1.6x |
| Read 100 documents at a time, documents | 321,000 | 131,000 | 2.5x |
| Update 100 documents at a time, documents | 186,000 | 9,500 | 20x |
| Page of a Node.js application on the same core, 1 visitor | 896 | 686 | 1.3x |
| The same, 16 visitors | 1,400 | 1,210 | 1.2x |

The slowest 1% of reads by `_id` take at least this long:

| Clients | KalkiDB | MongoDB |
| ---: | ---: | ---: |
| 1 | 0.05 ms | 0.10 ms |
| 4 | 0.24 ms | 0.27 ms |
| 16 | 0.37 ms | 1.11 ms |
| 64 | 1.23 ms | 5.14 ms |
| 256 | 4.20 ms | 26.33 ms |

Rounds of the same server differ by up to a third, those of the web application up to twofold. Read its two rows as "about the same".

### With more data than memory

8 million documents, 2.5 GB, one round on each kind of disk. The core is the limit here and not the disk, so an NVMe drive gains little with many clients.

| Work in a second | KalkiDB, SSD | MongoDB, SSD | KalkiDB, NVMe | MongoDB, NVMe |
| --- | ---: | ---: | ---: | ---: |
| Read by `_id`, 1 client | 6,630 | 1,340 | 7,430 | 2,030 |
| Read by `_id`, 64 clients | 31,600 | 5,390 | 31,000 | 6,830 |
| Sorted list of 20 older ones, 1 client | 800 | 175 | 1,070 | 314 |
| Read 100 at a time, documents | 36,300 | 2,080 | 44,600 | 3,380 |
| Update, 64 clients | 22,900 | 2,210 | 20,600 | 2,760 |
| Insert, 64 clients | 73,400 | 6,700 | 71,100 | 9,730 |

## Memory, disk and bad days

| | KalkiDB | MongoDB |
| --- | ---: | ---: |
| Own memory, idle | 2 MB | 80 MB |
| Own memory, after the work on 500,000 documents | 31 MB | 394 MB |
| Own memory, 8 million documents and one more index | 205 MB | 447 to 454 MB |
| Disk, 8 million documents, KalkiDB without `--compress` | 2.5 GB | 1.5 GB |
| Start with 8 million documents | 3.1 to 6.5 s | 0.8 to 1.4 s |
| Start after a kill | 6.5 to 9.8 s | 0.9 to 1.4 s |
| Confirmed inserts lost by the kill | 0 | 48 to 143 |
| Search all 8 million without an index | 4 to 8 s | 8 to 13 s |
| Group 8 million different values | 18 to 29 s, once about 90 to 170 s | 134 to 163 s |

- **Reports wait for short commands.** While four clients read all the time, a report over 500,000 documents takes 0.024 s instead of 0.006, once the fields that it
  reads are in [columns](columns.md). MongoDB's took 0.16 s, and the reads beside it fell from 23,900 to 956 a second. Here they went from 39,600 to 36,000.
- **When a column doesn't fit:** a query that groups 8 million different values tried to make a [column](columns.md) once, and that one took 5 to 6 times as long as the others. Since commit
  `9625c25` it doesn't: four in a row took 8.3 to 9.1 s on 29 December, on another machine than the table's ([issue 153](https://github.com/vinitkumargoel/kalkidb/issues/153)).
- **Too many indexes:** with about 8.5 million documents, the fifth index besides `_id` was refused with code 146. Reads and writes went on. New documents are refused too once they
  would take the indexes past the limit. MongoDB built all seven that we asked for, and then took about 1,400 inserts a second.
- **The kill** ended the program and not the machine. A power cut can cost either of them the last 100 ms of writes, or more if the disk can't keep up.

## How this was measured

- On 27 December 2026, with commit `91e13ce` and MongoDB 9.0.9, both with their default settings. Both answer a write before it is on disk, except where the table says otherwise.
- KalkiDB's figures for 500,000 documents, and for its memory and the grouping, are for the tuned build of commit [`21a66c9`](https://github.com/vinitkumargoel/kalkidb/commit/21a66c9fc08d4d220f8f19954437dfbd611e5a12). They were brought to the first machine on 29 December:
  `91e13ce` and the new build took turns on another, faster one, and each figure is the published one times new / old. So they are estimates, as in [benchmarks.md](benchmarks.md#how-kalkidbs-figures-were-brought-up-to-date).
  With more data than memory, one round could not tell the two builds apart in the requests, so those figures are still those of `91e13ce`.
- Not on a rented server: each ran in a container with one core of a Xeon at 2.1 GHz and 874 MB, as Linux needs about 150 MB for itself. The clients had other cores of the
  same machine, so no network adds its delay.
- The disks were simulated. The SSD takes 60 microseconds for a read and 1 ms to make a write safe, the NVMe drive 40 microseconds and 0.2 ms.
- A cheap server shares its core and its disk with other customers. Expect less there, and trust the comparison more than the numbers.
- `_id`s ascend, as drivers make them. With random ones MongoDB is slower.

`tests/bench/small.py` does all of this on a disk of your choice, and its first lines say how.
