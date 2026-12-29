# Response times at fixed request rates: KalkiDB and MongoDB 9.0.9

**In short:** at 10,000 mixed requests a second, held for 130 seconds with checkpoints and cleaning going on, 99% of KalkiDB's answers came within 0.20 ms
and MongoDB's within 3.5 ms. The slowest single answer took 15 ms and 60 ms (medians of three rounds; the worst of any round were 33 and 72 ms).
KalkiDB also keeps its times at rates where MongoDB falls behind. At low rates of plain reads the two are close.

Requests are sent on a fixed schedule, and each response time counts from the moment the request was due. A request that waits behind a stall
therefore counts with its whole wait, which ordinary benchmarks hide.

## Where KalkiDB does not win

- **Slowest single read at low rates:** a tie within the noise. At 5,000 and 30,000 reads a second MongoDB's median maximum was lower (3.8 against 4.6 ms, and 7.0 against 10 ms).
- **Reads at 20,000 a second:** MongoDB's p99 and p99.9 were slightly lower (0.09 against 0.11 ms, 0.38 against 0.51 ms).
- **Writes confirmed on disk (`j: true`):** the typical time is the same up to 10,000 a second, because the disk sets it. The lead is only in the slow tail and at higher rates.
- **150,000 writes a second is too much for KalkiDB on two cores:** half of them took over 63 ms, and one round fell behind. Mixed work at that rate has a p99 of 25 ms.
- **KalkiDB has stalls too:** up to 33 ms at 10,000 mixed requests a second, in the worst of three rounds.

## The highest rate at which 99% of requests are answered in time

| Work | Limit | KalkiDB | MongoDB |
| --- | ---: | ---: | ---: |
| Reads by `_id` | 1 ms | 150,000+ | 40,000 |
| Reads by `_id` | 5 ms | 150,000+ | 40,000 |
| Writes (half inserts, half updates) | 1 ms | 60,000 | below 2,000 |
| Writes (half inserts, half updates) | 5 ms | 100,000 | 10,000 |
| Mixed (half reads, half writes) | 1 ms | 100,000 | 2,000 |
| Mixed (half reads, half writes) | 5 ms | 100,000 | 10,000 |
| Writes confirmed on disk (`j: true`) | 1 ms | below 500 | below 500 |
| Writes confirmed on disk (`j: true`) | 5 ms | 40,000+ | 2,000 |

A + means that no higher rate was tested. Only the listed rates were tested, so the true limit lies between one and the next.

## Reads by `_id`

Milliseconds, KalkiDB / MongoDB.

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 0.06 / 0.11 | 0.14 / 0.24 | 0.25 / 0.54 | 1.14 / 1.50 | 2.67 / 2.90 | 3.45 / 3.36 |
| 5,000 | 0.03 / 0.08 | 0.11 / 0.23 | 0.20 / 0.60 | 1.09 / 1.93 | 4.61 / 3.80 | 19 / 14 |
| 10,000 | 0.03 / 0.05 | 0.06 / 0.09 | 0.12 / 0.19 | 0.53 / 0.80 | 3.55 / 4.30 | 3.66 / 6.35 |
| 15,000 | 0.03 / 0.04 | 0.04 / 0.07 | 0.10 / 0.16 | 0.46 / 0.47 | 3.46 / 7.75 | 14 / 24 |
| 20,000 | 0.03 / 0.04 | 0.04 / 0.07 | 0.11 / 0.09 | 0.51 / 0.38 | 4.03 / 5.19 | 5.13 / 5.33 |
| 30,000 | 0.03 / 0.05 | 0.05 / 0.08 | 0.12 / 0.24 | 1.10 / 2.94 | 10 / 6.97 | 11 / 8.26 |
| 40,000 | 0.03 / 0.05 | 0.04 / 0.15 | 0.12 / 0.48 | 1.06 / 9.47 | 4.10 / 15 | 17 / 15 |
| 60,000 | 0.03 / 60 | 0.04 / 105 | 0.06 / 110 | 0.32 / 112 | 3.68 / 113 | 5.18 / 274 |
| 100,000 | 0.03 / 3,942* | 0.05 / 5,896* | 0.09 / 6,033* | 0.60 / 6,089* | 4.66 / 6,095* | 5.81 / 6,396* |
| 150,000 | 0.03 / – | 0.06 / – | 0.11 / – | 0.62 / – | 4.65 / – | 6.34 / – |

## Writes (half inserts, half updates)

Milliseconds, KalkiDB / MongoDB.

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 0.06 / 0.14 | 0.16 / 0.37 | 0.35 / 1.84 | 1.55 / 4.13 | 3.35 / 6.14 | 5.21 / 16 |
| 5,000 | 0.04 / 0.09 | 0.12 / 0.26 | 0.21 / 1.52 | 1.25 / 4.03 | 4.21 / 11 | 9.07 / 18 |
| 10,000 | 0.03 / 0.06 | 0.08 / 0.34 | 0.17 / 3.70 | 1.13 / 15 | 6.58 / 29 | 22 / 30 |
| 15,000 | 0.03 / 0.07 | 0.06 / 7.66 | 0.15 / 32 | 0.83 / 48 | 2.76 / 61 | 21 / 93 |
| 20,000 | 0.03 / 0.11 | 0.06 / 59 | 0.16 / 150 | 0.97 / 200 | 3.02 / 213 | 10 / 461 |
| 30,000 | 0.03 / 288* | 0.05 / 708* | 0.28 / 728* | 2.14 / 736* | 9.19 / 752* | 9.78 / 1,023* |
| 40,000 | 0.03 / – | 0.06 / – | 0.25 / – | 1.15 / – | 5.04 / – | 6.02 / – |
| 60,000 | 0.03 / – | 0.07 / – | 0.41 / – | 2.76 / – | 8.43 / – | 12 / – |
| 100,000 | 0.03 / – | 0.17 / – | 1.07 / – | 4.69 / – | 9.55 / – | 15 / – |
| 150,000 | 63* / – | 173* / – | 209* / – | 219* / – | 226* / – | 656* / – |

## Mixed (half reads, half writes)

Milliseconds, KalkiDB / MongoDB.

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 0.06 / 0.10 | 0.14 / 0.22 | 0.37 / 0.50 | 1.65 / 2.81 | 3.11 / 8.60 | 4.12 / 12 |
| 5,000 | 0.04 / 0.08 | 0.12 / 0.22 | 0.23 / 1.40 | 1.37 / 3.26 | 2.69 / 8.16 | 17 / 9.54 |
| 10,000 | 0.03 / 0.06 | 0.08 / 0.33 | 0.15 / 4.89 | 0.83 / 17 | 5.06 / 36 | 5.36 / 51 |
| 15,000 | 0.03 / 0.06 | 0.06 / 3.39 | 0.16 / 23 | 1.66 / 42 | 8.23 / 56 | 10 / 61 |
| 20,000 | 0.03 / 0.08 | 0.06 / 35 | 0.18 / 58 | 0.86 / 75 | 5.47 / 90 | 8.02 / 134 |
| 30,000 | 0.03 / 27 | 0.06 / 151 | 0.22 / 182 | 1.28 / 194 | 7.84 / 205 | 9.51 / 250 |
| 40,000 | 0.03 / 142* | 0.05 / 313* | 0.17 / 363* | 1.64 / 379* | 7.22 / 385* | 39 / 723* |
| 60,000 | 0.03 / 2,715* | 0.05 / 4,961* | 0.15 / 5,145* | 0.67 / 5,197* | 3.14 / 5,204* | 7.94 / 5,204* |
| 100,000 | 0.03 / – | 0.10 / – | 0.32 / – | 1.69 / – | 11 / – | 20 / – |
| 150,000 | 0.07 / – | 2.69 / – | 25 / – | 37 / – | 42 / – | 54 / – |

## Writes confirmed on disk (`j: true`)

Milliseconds, KalkiDB / MongoDB.

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | 0.43 / 0.47 | 0.91 / 0.84 | 2.19 / 2.30 | 3.88 / 6.40 | 5.26 / 13 | 14 / 15 |
| 1,000 | 0.38 / 0.41 | 0.72 / 0.92 | 1.54 / 3.02 | 3.17 / 6.17 | 4.95 / 10 | 8.34 / 18 |
| 2,000 | 0.32 / 0.30 | 0.78 / 0.83 | 2.02 / 3.58 | 4.71 / 8.35 | 9.56 / 15 | 11 / 16 |
| 5,000 | 0.20 / 0.20 | 0.43 / 1.67 | 1.34 / 8.84 | 6.08 / 59 | 13 / 68 | 13 / 71 |
| 10,000 | 0.29 / 0.28 | 0.56 / 17 | 1.55 / 44 | 5.06 / 83 | 9.38 / 90 | 12 / 102 |
| 20,000 | 0.32 / 44 | 0.73 / 201 | 2.70 / 234 | 5.06 / 247 | 10 / 254 | 15 / 270 |
| 40,000 | 0.42 / 5,045* | 1.07 / 6,951* | 3.00 / 7,211* | 9.63 / 7,247* | 14 / 7,251* | 21 / 7,314* |

## Reads and writes apart, in the mixed work

Reads:

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 0.05 / 0.08 | 0.13 / 0.21 | 0.35 / 0.50 | 1.64 / 2.52 | 3.06 / 5.15 | 3.98 / 6.90 |
| 5,000 | 0.04 / 0.07 | 0.11 / 0.20 | 0.21 / 1.31 | 1.38 / 3.11 | 2.69 / 7.07 | 17 / 7.36 |
| 10,000 | 0.03 / 0.05 | 0.08 / 0.31 | 0.14 / 4.74 | 0.99 / 17 | 4.67 / 36 | 5.36 / 49 |
| 15,000 | 0.03 / 0.05 | 0.06 / 3.32 | 0.15 / 23 | 1.73 / 42 | 7.70 / 55 | 10 / 61 |
| 20,000 | 0.03 / 0.06 | 0.05 / 35 | 0.17 / 58 | 0.88 / 75 | 5.42 / 81 | 7.92 / 134 |
| 30,000 | 0.03 / 27 | 0.05 / 151 | 0.20 / 182 | 1.25 / 194 | 7.84 / 204 | 9.49 / 250 |
| 40,000 | 0.03 / 142* | 0.05 / 313* | 0.17 / 363* | 1.64 / 379* | 6.16 / 385* | 39 / 723* |
| 60,000 | 0.03 / 2,714* | 0.05 / 4,963* | 0.15 / 5,145* | 0.69 / 5,198* | 3.08 / 5,204* | 7.85 / 5,204* |
| 100,000 | 0.03 / – | 0.10 / – | 0.31 / – | 1.71 / – | 11 / – | 18 / – |
| 150,000 | 0.07 / – | 2.66 / – | 25 / – | 37 / – | 42 / – | 54 / – |

Writes:

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 0.06 / 0.11 | 0.15 / 0.24 | 0.40 / 0.50 | 1.88 / 2.97 | 3.11 / 8.60 | 4.12 / 12 |
| 5,000 | 0.04 / 0.09 | 0.13 / 0.23 | 0.24 / 1.43 | 1.37 / 3.56 | 2.47 / 8.16 | 17 / 9.54 |
| 10,000 | 0.03 / 0.07 | 0.08 / 0.36 | 0.16 / 4.96 | 0.82 / 17 | 5.06 / 29 | 5.07 / 51 |
| 15,000 | 0.03 / 0.07 | 0.06 / 3.46 | 0.17 / 24 | 1.59 / 42 | 8.23 / 56 | 8.30 / 57 |
| 20,000 | 0.03 / 0.09 | 0.06 / 35 | 0.19 / 58 | 0.85 / 74 | 5.47 / 90 | 8.02 / 134 |
| 30,000 | 0.03 / 27 | 0.06 / 151 | 0.23 / 182 | 1.35 / 194 | 7.05 / 205 | 9.51 / 250 |
| 40,000 | 0.03 / 141* | 0.06 / 313* | 0.18 / 362* | 1.66 / 379* | 7.22 / 385* | 39 / 723* |
| 60,000 | 0.03 / 2,716* | 0.05 / 4,959* | 0.16 / 5,144* | 0.66 / 5,197* | 3.14 / 5,204* | 7.94 / 5,204* |
| 100,000 | 0.03 / – | 0.10 / – | 0.32 / – | 1.68 / – | 11 / – | 20 / – |
| 150,000 | 0.07 / – | 2.71 / – | 25 / – | 37 / – | 42 / – | 48 / – |

## 130 seconds at a constant rate, with checkpoints and cleaning

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 0.03 / 0.06 | 0.08 / 0.27 | 0.20 / 3.54 | 1.60 / 34 | 15 / 60 | 33 / 72 |
| 60,000 | 0.03 / – | 0.06 / – | 0.25 / – | 2.04 / – | 17 / – | 18 / – |

Reads only:

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 0.03 / 0.05 | 0.08 / 0.24 | 0.19 / 3.48 | 1.62 / 34 | 15 / 60 | 31 / 69 |
| 60,000 | 0.03 / – | 0.05 / – | 0.24 / – | 2.07 / – | 17 / – | 18 / – |

Writes only:

| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 0.03 / 0.07 | 0.09 / 0.29 | 0.22 / 3.62 | 1.58 / 34 | 14 / 60 | 33 / 72 |
| 60,000 | 0.03 / – | 0.06 / – | 0.25 / – | 2.01 / – | 14 / – | 18 / – |

## What happened in the background

- MongoDB made 2 checkpoints in each 130-second run, of 0.6 s at most. Most of its slowest moments fell outside them, so checkpoints are not the main cause. What is was not looked into.
- KalkiDB cleaned 1 data file in each run at 10,000 a second and 6 at 60,000, each in 142 ms at most. At 60,000 many of the slowest moments came near a cleaning, at 10,000 they did not.
- In 44% of the half seconds MongoDB had a p99 over 1 ms, KalkiDB in 3% (10,000 a second, all rounds). `steady_timelines` in the JSON has p50, p99 and maximum for each half second, which suits an animation.

## How it was measured

- **Machine:** virtual, 4 cores of an Intel Xeon at 2.30 GHz, 15 GB of memory, Linux 6.18. The server had cores 0 and 1 and at most 8 GB, the client cores 2 and 3, over loopback with 64 connections.
- **Versions:** KalkiDB main at 21a66c9, the tuned build. MongoDB 9.0.9 from Docker Hub. Both ran in the same container image, with their default settings, without users, encryption or a replica set.
- **Data:** 1 million documents of about 290 bytes, loaded anew for each kind of work and round. It fits in memory.
- **Durability:** the same for both: a power cut may lose the last 100 ms, except with `j: true`.
- **Rounds:** 3, in which the servers took turns going first. Each rate ran for 2 s of warm-up and 10 s of measuring. Tables have the medians of the three rounds; the JSON has minimum and maximum too.
- **An asterisk** means that the server fell behind (under 98% answered in time) in at least one round. Its times then grow with the length of the test, so quote them only as "could not keep up".
- **Before the 130-second runs** half of all documents were updated, so that KalkiDB had something to clean.
- No request failed.

## Limits

- Requests and answers share one machine with other tenants. The client itself was sometimes held up for a few milliseconds, which is in both servers' times, so differences between maximums of a few milliseconds mean nothing.
- The p99.9 at 500 to 2,000 requests a second rests on 5 to 20 requests in each round.
- The disk is virtual, its file system does not flush the drive's cache, and it confirms a write in 0.15 ms. The `j: true` figures do not carry over to real disks.
- Not measured: data larger than memory, replica sets, encrypted connections, queries by other indexes, and MongoDB in the 130-second run at 60,000 a second, which it cannot sustain.

[All scenarios](../scenarios.md) · [the numbers for programs](data/latency.json) · [the scripts](../../tests/bench/scenarios/latency/)
