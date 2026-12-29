# Multi-document transactions: KalkiDB against MongoDB 9.0.9

KalkiDB committed 1.4 to 10.7 times as many transactions a second in all 30 cases. The lead is smallest (1.4x) when all updates of a transaction go in one command, and
largest when many clients fight over the same few documents. There is one draw: totals over all accounts, read in a snapshot beside many writers, come equally fast from both.
All totals were correct after each of the 300 runs (6.4 million commits), on both.

29 December 2026. Medians of five rounds in which the servers took turns, with (min–max).

### On disk before the answer (`w: "majority"`, the default of both)

| Work | MongoDB, commits/s | KalkiDB, commits/s | KalkiDB is | p50 ms, MongoDB / KalkiDB | p99 ms, MongoDB / KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 updates, 1 client | 1,666 (1,320–1,864) | 3,275 (2,442–3,751) | 2.0x | 0.53 / 0.28 | 1.49 / 0.67 |
| 2 updates, 4 clients | 3,968 (2,980–4,298) | 7,480 (6,868–8,256) | 1.9x | 0.90 / 0.50 | 2.09 / 1.08 |
| 2 updates, 16 clients | 6,819 (6,068–7,944) | 18,273 (17,285–19,350) | 2.7x | 2.13 / 0.82 | 4.66 / 1.72 |
| 2 updates, 64 clients | 7,740 (6,788–7,813) | 28,674 (22,964–31,620) | 3.7x | 7.23 / 2.04 | 17 / 5.93 |
| 2 updates, 128 clients | 6,066 (4,046–7,900) | 28,934 (24,073–33,187) | 4.8x | 19 / 4.17 | 47 / 9.09 |
| 10 updates, 16 clients | 2,456 (1,241–2,644) | 6,134 (5,302–6,317) | 2.5x | 5.97 / 2.50 | 13 / 5.93 |
| 100 updates, 16 clients | 326 (260–338) | 858 (814–928) | 2.6x | 47 / 19 | 129 / 25 |
| 100 updates in one command, 16 clients | 1,010 (884–1,054) | 1,427 (1,198–1,798) | 1.4x | 14 / 11 | 39 / 27 |
| Transfer: read, 2 updates, insert; 64 clients | 4,276 (3,540–5,041) | 19,538 (13,316–20,173) | 4.6x | 14 / 3.03 | 40 / 7.34 |

### Answer before the disk (`w: 1, j: false`)

| Work | MongoDB, commits/s | KalkiDB, commits/s | KalkiDB is | p50 ms, MongoDB / KalkiDB | p99 ms, MongoDB / KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 updates, 1 client | 4,472 (4,325–4,748) | 10,629 (9,824–11,343) | 2.4x | 0.21 / 0.09 | 0.35 / 0.15 |
| 2 updates, 4 clients | 9,936 (9,254–10,217) | 22,570 (21,322–24,648) | 2.3x | 0.38 / 0.17 | 0.68 / 0.36 |
| 2 updates, 16 clients | 9,564 (7,419–10,001) | 31,318 (29,989–33,922) | 3.3x | 1.40 / 0.50 | 9.90 / 0.97 |
| 2 updates, 64 clients | 9,025 (7,057–10,831) | 32,618 (30,530–35,761) | 3.6x | 6.85 / 1.86 | 17 / 3.42 |
| 2 updates, 128 clients | 8,998 (7,274–10,652) | 31,002 (30,520–37,116) | 3.5x | 12 / 3.71 | 30 / 7.39 |
| 10 updates, 16 clients | 2,881 (1,872–3,257) | 8,410 (8,079–8,982) | 2.9x | 5.00 / 1.94 | 14 / 2.96 |
| 100 updates, 16 clients | 292 (256–370) | 997 (787–1,030) | 3.4x | 53 / 16 | 102 / 22 |
| 100 updates in one command, 16 clients | 986 (944–1,150) | 1,482 (1,472–1,792) | 1.5x | 14 / 11 | 40 / 21 |
| Transfer: read, 2 updates, insert; 64 clients | 5,985 (4,448–6,286) | 21,094 (17,416–21,924) | 3.5x | 10 / 2.93 | 17 / 4.91 |

## Many clients on the same few accounts

64 clients, 2 updates each, on disk before the answer. Two transactions that write the same document can't both go on: both servers refuse one at once
(`WriteConflict`) and the client starts it again. Latency includes all retries.

| All 64 clients draw from | MongoDB, commits/s | KalkiDB, commits/s | KalkiDB is | p50 ms, MongoDB / KalkiDB | p99 ms, MongoDB / KalkiDB | conflicts per commit, MongoDB / KalkiDB | most retries of one transaction, MongoDB / KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| own accounts, retry at once | 7,740 (6,788–7,813) | 28,674 (22,964–31,620) | 3.7x | 7.23 / 2.04 | 17 / 5.93 | 0.0 / 0.0 | 0 / 0 |
| 1,000 accounts, retry at once | 5,410 (5,003–5,844) | 28,408 (24,967–30,248) | 5.2x | 10 / 2.06 | 34 / 6.23 | 0.2 / 0.1 | 6 / 32 |
| 100 accounts, retry at once | 2,198 (1,377–2,262) | 14,998 (14,183–16,544) | 6.8x | 18 / 3.25 | 137 / 17 | 2.0 / 1.6 | 31 / 34 |
| 10 accounts, retry at once | 208 (183–250) | 2,227 (2,006–2,570) | 10.7x | 189 / 18 | 1,286 / 153 | 28.4 / 29.9 | 246 / 454 |
| 2 accounts, retry at once | 30 (24–32) | 284 (225–334) | 9.6x | 899 / 144 | 2,470 / 990 | 217.9 / 306.0 | 288 / 2,521 |
| 100 accounts, retry with the drivers' pause | 2,034 (1,878–2,697) | 19,666 (17,588–21,500) | 9.7x | 16 / 1.49 | 222 / 22 | 1.4 / 0.5 | 19 / 10 |
| 10 accounts, retry with the drivers' pause | 1,715 (1,049–1,928) | 8,704 (7,370–9,022) | 5.1x | 7.42 / 1.70 | 662 / 77 | 2.1 / 1.1 | 20 / 17 |
| 2 accounts, retry with the drivers' pause | 1,120 (830–1,348) | 4,562 (4,010–4,794) | 4.1x | 6.78 / 1.22 | 888 / 201 | 2.5 / 1.4 | 21 / 20 |
| 1,000 accounts, 10 updates each, retry at once | 234 (194–274) | 1,848 (1,588–2,064) | 7.9x | 157 / 21 | 1,226 / 184 | 12.1 / 12.8 | 126 / 247 |

- With retry at once, most work under heavy contention is wasted on both: 2 accounts leave KalkiDB 1% of its speed without conflicts, and MongoDB 0.4%.
  The pause that MongoDB's drivers make in `withTransaction` helps both a lot with 10 or 2 accounts, and MongoDB more, so the lead there falls from about 10x to 4 to 5x. With 100 accounts it helps only KalkiDB.
- With retry at once on 2 accounts, KalkiDB had more conflicts for each commit (306 against 218), and one transaction was retried 2,521 times: it answers refusals faster, so clients try more often.
- Transactions still conflicting when a run ended were given up and are not in the latencies, so the slowest cases look a little better than they are, on both.

## Totals in a snapshot, beside writers

Two Python clients add up all 100,000 accounts in snapshot transactions, beside 64 clients with transfers among 1,000 accounts. Three rounds.

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Totals/s, nobody writes | 37.2 (37.2–38.0) | 120.8 (119.0–171.0) |
| Totals/s, beside the writers | 15.2 (12.8–15.7) | 14.9 (14.0–17.8) |
| Commits/s, no readers | 4,348 (4,326–4,784) | 20,434 (19,148–20,701) |
| Commits/s, beside the readers | 2,535 (2,431–2,567) | 8,226 (7,830–8,244) |

**KalkiDB's weak spot:** its totals become 8 times slower beside writers, MongoDB's 2.4 times, so its lead in reading is gone. Its commits fall by 60%, MongoDB's by 42%; it still commits 3.2 times as many.
None of the 3,115 totals was wrong.

## How it was measured

- **Machine:** cloud VM, 4 cores of an Intel Xeon at 2.30 GHz, 15 GB, Linux 6.18.44, ext4 on a virtual disk (`fdatasync` takes 0.09 ms, which is fast). The server had 2 cores and the clients the other 2.
- **Servers:** KalkiDB 0.1.1, main at `21a66c9`, tuned build, `--threads 2`. MongoDB 9.0.9, official Docker image, default settings. Both ran in that image with 8 GB.
- **Replica set:** MongoDB needs one for transactions, and so does KalkiDB. Both ran as a set of one member, so nothing was sent to other machines.
- **Data:** 100,000 accounts of about 250 bytes, all in memory. "2 updates" moves money between two accounts, one command for each update and one for the commit. Without contention each client has accounts of its own.
- **Client:** one C program for both, one connection per client, the next transaction once the last is answered. 0.5 s of warm-up, then 2 s measured per case; the cases came in another order each round.
- **Durability:** with `majority`, one client made one `fdatasync` per commit on both, counted with `strace`. With `w: 1`, both flushed about every 100 ms.
- **Check:** after each run the balances must add up to the start, and the number of changes must be that of the confirmed commits.
- **Spread:** within a case, MongoDB's rounds differ by up to 2.1 times and KalkiDB's by up to 1.5 times, so small differences between rows mean little.
- An earlier set of rounds was cut off when the machine stopped in round 2. It is not used; all five rounds were run again.
- **Not measured:** sets of several members, sharded clusters, more data than memory, slow disks, power cuts, and speed through real drivers, which would be the bottleneck and make the lead smaller.

[All scenarios](../scenarios.md) · [the numbers for programs](data/transactions.json) · [the scripts](../../tests/bench/scenarios/transactions/)
