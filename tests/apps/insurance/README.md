# An insurance company on KalkiDB and MongoDB

Policies and claims on made-up customers, run with the same code and the same steps on both databases. Every policy has versions in two times: when something is true, and when
the company recorded it. Nothing is overwritten, so a correction to the past rewrites later versions and books the difference. There are rating tables that are corrected afterwards as well, mid-term
changes, pro-rata refunds, renewals, claims with reserves and payments in stages, a quota share and three layers of reinsurance, and 20 actuarial reports. All money is `Decimal128`, worked out in the database.

```bash
cargo build --release && cd tests/apps/insurance && npm install      # also needs Docker
./servers.sh start mongodb; ./servers.sh start kalkidb               # MongoDB 9.0.9 on 27517, KalkiDB on 27518, each a set of one member
node repro.js                                                        # the differences 1 to 4
node run.js 1 1500; node fill.js 60; node lookups.js                 # number 5
```

| Program | What it does |
| --- | --- |
| `run.js [seed] [steps]` | years of business, one step after another: every answer, all documents, indexes and change events are compared |
| `fuzz.js [seed] [seconds] [kinds]` | random date and price arithmetic, windows, joins, filters, updates and `$merge` over the data of `run.js 1`. `MODE=snapshot` or `txn`, `DATA_SEED=big` for the data of `fill.js`, `SLOW=1 WORKERS=1` lists what is slower, `ONLY=<number>` repeats one |
| `crowd.js <server> [seconds] [clients] [kills]` | many clerks on 12 policies, an auditor in snapshots, and `kill -9`. Then the rules in `reports.js` are checked |
| `benchmark.sh [rounds] [copies]` | the benchmark below. First `run.js 1` and `node seedfile.js` |

`app.js` and `reports.js` are the application and don't know which server they talk to. `KALKIDB=control node run.js` compares MongoDB with itself, and finds nothing.

## What was found on 30 December 2026

KalkiDB at `6b9da90` (ordinary release build), MongoDB 9.0.9, Node.js driver 8.0.0.

**All of these are fixed since** except 2, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

### 1. Updates with a pipeline can store the other one of two equal values

`{$set: {reserve: {$max: [0, "$zero"]}}}` on `zero: 0.00` stores the number `0` in MongoDB and the decimal `0.00` in KalkiDB. It happens with `$max`, `$min`, `$setUnion`, `$setIntersection` and `$sum` when a constant stands
before a field, in `updateOne`, `findOneAndUpdate`, `bulkWrite` and the `whenMatched` of `$merge`. The values are equal, but the stored type or number of decimals differs, and `$sum` of doubles can differ in its last digit (`0.6` and `0.6000000000000001`).
A change event can then name a field on one server and not on the other. In the claims system every reserve that comes down to zero shows it: 7 runs, 7 with this difference and no other.

**Cause:** MongoDB moves constants behind the fields when it optimizes a pipeline that reads, but not in an update. `read_mixed` in `src/language/arith.rs` always moves them. In `aggregate` and `find` both agree.

### 2. A window over months can hold documents after its end

With `range: [0, 1], unit: "month"`, the windows of 30 January 20:00 and 31 January 08:00 end on 28 February, at 20:00 and at 08:00: the later document has the earlier end. KalkiDB keeps the end of the document before, so the second window
also holds what happened on 28 February at 12:00. Sums and counts are too large, without an error. By the calendar the counts are 4 2 3 2 1. KalkiDB gives 4 **3** 3 2 1, and MongoDB 4 **0** 3 2 1, which is worse: this is where
[factory-erp](../factory-erp/README.md) called KalkiDB right, but its case had nothing between the two ends.

**Cause:** `bounds` in `src/pipeline/stages/window.rs` looks for the end from the last one on (`skip(self.hi, ...)`) and never goes back.

### 3. An error in a value that no window reaches is not reported

`{$sum: {$first: "$v"}, window: {documents: [5, 6]}}` on two documents where `v` is a number: MongoDB fails with 28689, KalkiDB answers 0. It works a value out only when a window needs it. For the same reason another of two errors may be reported.

### 4. The sign of zero in `$multiply`

`0 * -4 * -3.5` is `0.0` in MongoDB and `-0.0` in KalkiDB, and `0 * -4 * 4.0` is the other way round, when whole numbers come before a double. It shows in `$toString`. Hardly matters.

### 5. Slow: a `$lookup` with a variable that its pipeline does not use runs again for every document

A `$lookup` that finds the same for every document is run once. If it has a `let`, KalkiDB runs it each time, even if nothing reads the variable. MongoDB looks whether it is read.
In milliseconds, for 1, 25 and 200 outer documents, 48,000 versions:

| `$lookup` in a view | MongoDB | KalkiDB |
| --- | ---: | ---: |
| without `let` | 38 / 39 / 44 | 9 / 9 / 10 |
| `let: {p: "$_id"}`, not used | 38 / 39 / 44 | 5 / 116 / **895** |

**Cause:** `alone` in `src/pipeline/stages/lookup.rs` asks only whether `lets` is empty.

### 6. Slow: one report

"Reinsurers' shares" takes 34 ms instead of 21: `$unwind` of a list in 13,680 documents, then a `$group` by three fields, one of them from the list, with an exact decimal sum. It was the only operation of the benchmark that is slower on KalkiDB. *Since then* fields beside the list are read from [columns](../../../docs/columns.md) too, and it takes 2.5 ms.

### What held

- `run.js`: 7 histories, 72,000 comparisons. All differences are number 1.
- `fuzz.js`: about 290,000 rounds, also in snapshots and transactions and on 48,000 versions. What is left are 2 to 4, MongoDB's windows over months, and last digits of decimals after `$pow`, division or `$covarianceSamp`. Random filters, joins and updates showed no difference.
- `crowd.js`: 24 clerks for 15 seconds, and for 25 seconds with 5 times `kill -9`: no gap or overlap in any policy, the ledger equals the price of the versions, claims equal their bookings, no confirmed claim or payment missing or doubled, 629 audits in snapshots without a fault.
  About 14% of the policy changes are refused with 121 on both servers: a clerk who started earlier wants to end a version before it was recorded, which the validator forbids.

## Benchmark

3 rounds, each on new containers, one database at a time and in changing order. Each has 2 cores, 4 GB, the same 363,000 documents (48,000 versions of 18,000 policies), the same indexes, a set of one member, and writes with `w: "majority", j: true`. The
client is one Node.js process on the other 2 cores. Numbers are medians of the 3 rounds. The last column is KalkiDB's speed divided by MongoDB's, lowest and highest round.

| Operation | Clients | MongoDB ops/s | KalkiDB ops/s | MongoDB p50 / p99 ms | KalkiDB p50 / p99 ms | KalkiDB is | Ratio in the rounds |
| --- | ---: | ---: | ---: | ---: | ---: | --- | --- |
| price a risk | 1 | 890 | 2,500 | 1.11 / 1.40 | 0.37 / 0.82 | 2.8× faster | 2.80 to 2.97 |
| price a risk | 16 | 2,457 | 7,664 | 6.28 / 14.3 | 1.55 / 6.22 | 3.1× faster | 3.04 to 3.16 |
| find the version of a day as known then | 1 | 7,143 | 10,062 | 0.13 / 0.30 | 0.09 / 0.20 | 1.4× faster | 1.35 to 1.50 |
| find the version of a day as known then | 16 | 13,150 | 15,096 | 0.99 / 3.62 | 0.84 / 3.27 | 1.1× faster | 1.13 to 1.19 |
| read a claim | 1 | 9,379 | 12,108 | 0.10 / 0.20 | 0.08 / 0.18 | 1.3× faster | 1.27 to 1.40 |
| read a claim | 16 | 12,877 | 14,287 | 1.01 / 3.56 | 0.93 / 3.37 | 1.1× faster | 1.10 to 1.16 |
| statement of one policy | 1 | 5,864 | 10,495 | 0.16 / 0.32 | 0.09 / 0.17 | 1.8× faster | 1.77 to 1.90 |
| statement of one policy | 16 | 13,745 | 15,493 | 0.88 / 3.81 | 0.82 / 3.44 | 1.1× faster | 1.12 to 1.16 |
| sell a policy (transaction) | 1 | 251 | 723 | 3.98 / 5.10 | 1.35 / 2.22 | 2.9× faster | 2.73 to 2.89 |
| sell a policy (transaction) | 16 | 873 | 1,932 | 18.2 / 24.0 | 8.05 / 13.9 | 2.2× faster | 2.16 to 2.32 |
| change a policy mid-term (transaction) | 1 | 200 | 485 | 4.97 / 7.46 | 1.96 / 3.21 | 2.4× faster | 2.37 to 2.48 |
| change a policy mid-term (transaction) | 16 | 635 | 1,235 | 24.3 / 51.2 | 12.4 / 23.4 | 1.9× faster | 1.80 to 1.98 |
| report a claim (transaction) | 1 | 676 | 1,723 | 1.50 / 2.90 | 0.61 / 1.34 | 2.5× faster | 2.46 to 2.63 |
| report a claim (transaction) | 16 | 3,191 | 3,479 | 4.63 / 12.1 | 4.65 / 10.5 | 1.1× faster | 1.09 to 1.13 |
| change a reserve (transaction) | 1 | 627 | 1,923 | 1.85 / 2.25 | 0.49 / 1.11 | 3.1× faster | 2.70 to 3.22 |
| change a reserve (transaction) | 16 | 3,797 | 4,033 | 3.97 / 9.94 | 3.48 / 8.48 | 1.1× faster | 1.01 to 1.13 |
| propose, approve and pay (3 writes, transaction) | 1 | 200 | 589 | 4.91 / 7.98 | 1.64 / 2.61 | 3.0× faster | 2.79 to 3.20 |
| propose, approve and pay (3 writes, transaction) | 16 | 984 | 1,248 | 15.4 / 37.6 | 12.0 / 22.0 | 1.3× faster | 1.18 to 1.28 |
| report: loss triangle | 1 | 50.3 | 302 | 19.8 / 21.6 | 3.00 / 21.6 | 6.0× faster | 5.30 to 6.34 |
| report: chain ladder factors | 1 | 64.7 | 1,239 | 15.4 / 17.7 | 0.79 / 1.03 | 19.2× faster | 19.05 to 19.66 |
| report: earned premium by month | 1 | 12.2 | 360 | 81.9 / 84.0 | 2.19 / 56.5 | 29.5× faster | 28.56 to 33.14 |
| report: loss ratio by product and region | 1 | 0.53 | 1.66 | 1,897 / 1,903 | 603 / 606 | 3.1× faster | 3.14 to 3.22 |
| report: restated policies | 1 | 17.0 | 33.8 | 59.7 / 64.7 | 29.4 / 37.0 | 2.0× faster | 1.79 to 2.10 |
| report: policies in force (view) | 1 | 11.1 | 40.3 | 89.5 / 94.8 | 25.1 / 25.8 | 3.6× faster | 3.47 to 3.71 |
| report: unearned premium | 1 | 28.2 | 52.7 | 35.5 / 36.6 | 18.9 / 24.1 | 1.9× faster | 1.86 to 1.88 |
| report: severity bands | 1 | 61.0 | 67.2 | 16.2 / 18.1 | 14.8 / 16.7 | 1.1× faster | 1.06 to 1.10 |
| report: reinsurers' shares | 1 | 46.6 | 29.2 | 21.4 / 22.3 | 34.3 / 35.2 | 1.6× slower | 0.62 to 0.64 |
| report: bordereau, top 25 | 1 | 25.3 | 36.7 | 39.5 / 42.1 | 27.2 / 28.6 | 1.5× faster | 1.32 to 1.51 |
| report: exposure by cover | 1 | 31.2 | 51.1 | 32.1 / 33.2 | 19.5 / 20.7 | 1.6× faster | 1.57 to 1.65 |
| batch: split all claims among reinsurers | 1 | 0.93 | 3.82 | 1,075 / 1,090 | 263 / 268 | 4.1× faster | 4.10 to 4.15 |
| batch: earn premium of all policies | 1 | 0.15 | 0.73 | 6,515 / 6,713 | 1,372 / 1,378 | 4.8× faster | 4.68 to 4.85 |

Reads by 16 clients are held back by the client itself, about 15,000 a second, so they say little about the servers. Reports and batches ran 3 to 100 times in a round, so their 99th percentile is about the slowest run; on KalkiDB
that is often the first one after writes, which reads the columns again.

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Disk after loading / after the benchmark / after a restart, MB | 278 / 688 / 395 | 132 / 530 / 484 |
| Memory of its own at these times, MB | 513 / 1,057 / 105 | 22 / 148 / 5 |
| The same with files it has mapped, MB | 602 / 1,150 / 192 | 37 / 627 / 18 |
| Loading 363,000 documents, seconds | 3.3 | 2.1 |

KalkiDB maps its data files, and the system can take that memory back. The benchmark wrote more on the faster server, as it ran for a fixed time, so the disk after it is not for the same amount of data.
