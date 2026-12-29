# Stability over long runs: KalkiDB and MongoDB 9.0.9

> **Fixed after these measurements:** KalkiDB gives back most of the memory of its indexes after mass deletes. [Before and after](after-the-fixes.md)

Neither database slowed down under sustained inserts, updates and deletes. KalkiDB did 7.4 times the work, and gave disk space back by itself after a mass delete; MongoDB did so
only when told to `compact`. KalkiDB had latency spikes of up to 146 ms at a steady load, and kept more memory than it needed after the deletes.

Measured on 29 December 2026: **two rounds**, not three, because each turn takes about 26 minutes. Each figure is the middle of the two (their mean), with both in brackets.

## 15 minutes at full speed, 64 connections

A quarter inserts, half updates, a quarter deletes, on 2 million documents. The number of documents stays the same.

| | KalkiDB | MongoDB | |
| --- | ---: | ---: | ---: |
| Operations a second | 102,600 (102,300 / 103,000) | 13,900 (13,700 / 14,000) | 7.4x |
| In the first 3 minutes | 94,300 (89,400 / 99,100) | 12,400 (12,500 / 12,200) | |
| In the last 3 minutes | 106,800 (112,900 / 100,700) | 13,900 (13,800 / 14,000) | |
| Slowest 5 seconds | 67,900 (67,500 / 68,300) | 9,300 (9,200 / 9,400) | |
| Slowest 1% take at least | 1.9 ms (2.0 / 1.8) | 20.0 ms (20.0 / 20.0) | 10x |
| Longest single one | 38 ms (42 / 34) | 292 ms (105 / 479) | |
| Own memory, start to end | 66 to 105 MB | 1,070 to 1,430 MB | |
| Disk, start to end | 1.02 to 1.53 GB | 1.54 to 2.16 GB | |

- **Memory:** KalkiDB's rose fast for 3 minutes, then by about half a megabyte a minute until the end. 15 minutes are too short to say where it stops.
  MongoDB's is mostly its cache, which filled up and stayed at about 1.4 GB. The system's file cache comes on top for both: up to 1.6 GB for KalkiDB and 2.0 GB for MongoDB.
- **Disk:** both grew in the first minutes and then went up and down within a range: at most 1.61 GB for KalkiDB, 2.23 GB for MongoDB.
- In the 15 minutes KalkiDB did 92 million operations and MongoDB 12.5 million, so KalkiDB had far more to clean up.

## 7 minutes at the same load: 8,000 operations a second

This is 8% of what KalkiDB can do here, and 58% of what MongoDB can. Latency counts from the moment an operation was due.

| | KalkiDB | MongoDB |
| --- | ---: | ---: |
| Half are answered within | 0.04 ms (0.04 / 0.04) | 0.09 ms (0.10 / 0.09) |
| Slowest 1% take at least | 0.18 ms (0.17 / 0.19) | 71 ms (66 / 77) |
| Slowest 0.1% take at least | 18 ms (0.6 / **35**) | 159 ms (150 / 168) |
| Longest single one | 106 ms (66 / 146) | 406 ms (392 / 421) |
| Worst 5 seconds, slowest 1% | 51 ms (7 / **95**) | 179 ms (154 / 205) |
| Processor cores used | 0.20 | 1.13 |
| Written to disk | 5 MB/s | 32 MB/s |

- **KalkiDB is not free of stalls.** The first round had two, of 50 and 66 ms. The second had about ten, of up to 146 ms, most of them in the last 2 minutes. We don't know yet whether the database or the machine's disk
  caused them. MongoDB had such stalls throughout both rounds.

## After deleting 80% of the documents

1.6 million of 2 million deleted one by one in random order, then 2 minutes of rest. What is left is 169 MB of documents.

| | KalkiDB | MongoDB |
| --- | ---: | ---: |
| Deletes a second | 109,500 (112,600 / 106,400) | 18,100 (18,200 / 18,000) |
| Disk before | 1,339 MB (1,335 / 1,343) | 2,008 MB (1,997 / 2,020) |
| Disk 2 minutes after | 246 MB (242 / 251) | 1,842 MB (1,792 / 1,891) |
| Disk after `compact` | 246 MB, nothing left to do | 546 MB (552 / 540), of which 210 MB journal |
| Own memory with 2 million documents, freshly loaded | 49 MB | 1,061 MB |
| Own memory after the deletes | **86 MB** (87 / 85) | 1,421 MB (1,409 / 1,432) |

- **KalkiDB gave back 82% of its disk space** by itself, within 35 to 40 seconds. MongoDB keeps the space for new documents, and says that 1.3 GB of it can be used again. Its `compact` took
  about 2 seconds here. It can also do this in the background (`autoCompact`), which is off by default and was not tested.
- **KalkiDB does not give back memory.** Its index of `_id`s even grew during the deletes, and only a restart shrinks it in part ([issue 165](https://github.com/vinitkumargoel/KalkiDB/issues/165)).
- After every turn both had exactly the documents they should have, no operation failed, and neither ran out of memory.

## How this was measured

- KalkiDB main at 21a66c9, tuned build; MongoDB 9.0.9 (image `mongo:9`). Both with default settings, as one server, in a container with 2 cores and 4 GB. The client had the other 2 cores of the
  same machine: a virtual one, Intel Xeon at 2.3 GHz, ext4. The host took 0.3 to 0.5% of the processor time for others.
- Both answer a write before it is on disk (`w: 1`, `j: false`), so a power cut may lose the last 100 ms.
- Documents of 421 bytes on average, with ascending `_id`s and one more index. Updates change the length of a document. All text is random letters, which compress less than real text; that is to
  MongoDB's disadvantage in disk space, as it compresses by default.
- The databases took turns: KalkiDB, MongoDB, MongoDB, KalkiDB. Each began empty.
- Not measured: runs of hours or days, replica sets, `j: true`, and a third round.

The numbers for programs have the course over time every 30 seconds.

[All scenarios](../scenarios.md) · [the numbers for programs](data/stability.json) · [the scripts](../../tests/bench/scenarios/stability/)
