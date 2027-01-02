# An analytics warehouse on KalkiDB and MongoDB

A star schema that is loaded day by day inside the database: customers and products whose history is kept (slowly changing dimensions), orders joined with both as they
were at that moment, late and repeated rows, roll-ups with `$merge`, tables rebuilt with `$out`, views on views five deep, and 34 reports: cohorts, funnels, sessions,
retention, percentiles, baskets, windows, cubes and pipelines of 268 stages. `warehouse.py` is the application and doesn't know which server it talks to.

```bash
cargo build --release && pip install pymongo
cd tests/apps/warehouse
./servers.sh start 4g 2            # both in containers with equal limits: MongoDB on 27117, KalkiDB on 27118. Empties $DATA (default /tmp/warehouse)
python3 repro.py                   # each finding below, as small as it gets; or repro.py 2 for one
```

| Program | What it does |
| --- | --- |
| `days.py --days 40 --orders 300` | loads the same days into both, and compares every report and every table |
| `fuzz.py --seed 1` | random reports: nested joins, views, windows, facets, unions. Each is asked again on KalkiDB as a chain of views, in a snapshot or with stages that go to disk. `--rows 20000 --flat` for larger tables without joins |
| `loads.py --seed 1` | random `$merge` and `$out` into tables with unique indexes, validators, collations and caps, also when they fail half way |
| `limits.py` | pipelines, expressions, joins and views at their limits, and loads into what they read |
| `shapes.py` | 53 shapes of reports over 200,000 rows: time, and how many documents each server reads |
| `shrink.py 1 145` | makes report 145 of `fuzz.py --seed 1` as short as it goes while KalkiDB is still slower |
| `analysts.py kalki 60 16` | loaders and analysts at once on one server, and rules that must hold. `--kill "<command>"` kills it meanwhile |
| `big.py`, `crowd.py kalki` | 3 million sales and 3 million events: heavy reports on both, then many at once |
| `bench.sh` | the benchmark below, about 35 minutes |

## What was found on 30 December 2026

**All of these are fixed since** except the `$merge` that meets a duplicate, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains;
`tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

KalkiDB at `6b9da90`, ordinary release build, and MongoDB 9.0.9. **No wrong answer and no lost write was found.** What was found are reports that read far more than they have to. The times are those of
`repro.py`, with 100,000 sales. The causes come from reading the code; no fix was tried.

| | What | MongoDB | KalkiDB |
| --- | --- | ---: | ---: |
| 1 | Filter on a field that a view renames from a nested one | 0.6 ms, by the index | 18 ms, reads all |
| 1 | Join with such a view, for 50 documents | 58 ms | 751 ms, reads all 50 times |
| 2 | One `$match` on a field of a join and one of the document itself | 9 ms, 501 documents read | 142 ms, 200,000 read |
| 3 | `$lookup` with `let` and a grouped subquery, for 200 documents | 47 ms | 505 ms |
| 4 | 100 times `$set` and `$unset` | 0.6 s | 2.3 s |

1. **A filter doesn't get past the renaming of a nested field.** `[{$set: {customer: "$c.ck"}}, {$match: {customer: 7}}]` reads the whole collection though `c.ck` has an index. Most views for analysts are made of
   such renamings, and the time grows with the data: 730 times as slow as MongoDB with a million sales. It is the same with `$project`, with `$or`, behind `$unionWith`, before a `$group`, and for a `$group` by
   several fields whose key is renamed (`{store: "$_id.s"}`). A `$lookup` into such a view reads all of it for each document. A field that is not nested works (`{shop: "$store"}`).
   `Proj::origin` in `src/language/project.rs` knows only paths with one name (`p.len() == 1`).
2. **A `$match` on both sides of a join stops half way.** Behind `$lookup` and `$unwind`, `{$match: {"cu.seg": 5, store: 5}}` joins every document before it looks at `store`, which has an index. As two `$match` stages it takes 1.3 ms.
   In `src/pipeline/optimize.rs`, `joins` puts the first part into the `$lookup` and moves the rest one stage forward. But `forward` then returns false, so `advance` thinks that nothing moved and leaves the rest between the `$unwind` and the `$lookup`.
3. **A `$lookup` with `let` runs all of its pipeline for each document**, also the first stages, which need none of the variables. MongoDB keeps what these find. A simple `$group` over columns hides it, but not one behind a
   `$lookup`, `$graphLookup`, `$unionWith` or `$setWindowFields`. It is the same for a view of that kind. Without `let` the whole answer is kept (`alone` in `src/pipeline/stages/lookup.rs`).
4. **Very long pipelines take 2 to 4 times as long** from about 50 stages on, as do 100 new fields in one `$set`. The report of 268 stages in `days.py` took 951 ms where MongoDB took a third of that. With 3 million sales it didn't end within 100 seconds, MongoDB took 56. *Since then* a stage only looks at the fields it is about: a report of 136 stages takes as long as MongoDB's.

Small ones (`repro.py 5`):

5. `validate` on `system.views` fails with code 26, though `listCollections` shows it. A script that validates every collection stops there.
6. A `$merge` that meets a duplicate key goes on to its end before it fails. MongoDB stops after the batch of 1,000 rows. So 4,999 of 5,000 rows are written instead of 999. Neither promises anything here.
7. The limit of 1,000 stages doesn't count those of the view below. MongoDB counts them.
8. `collMod` that makes a ring in a chain of 20 views gives code 165 (too deep), not 5 (a ring).

Not faults: approximate percentiles differ slightly ([known](../sensormon/README.md)), which of two mistakes in a `$merge` or `$out` is told, and which rows a `$merge` that fails has written before.

### Where MongoDB is the odd one

- **`$lookup`, `$unwind`, then `{$match: {$expr: ...}}` on a joined field finds nothing** in MongoDB 9.0.9 (`repro.py 6`). KalkiDB gives the right rows.
- `$merge` into the collection it reads can meet its own new rows and copy them again. KalkiDB reads each row once.
- With 2 GB of memory and its default cache, MongoDB was ended by the system for lack of memory during a running total over 3 million sales, while small loads ran beside it. KalkiDB took 4 seconds.

## What held

- `days.py`: 40 days, 554 answers and tables, no difference.
- `fuzz.py`: about 2,300 random reports, no difference besides a time limit that only one server kept. `loads.py`: more than 1,000 random loads; all that differed is named above or had no one right order.
- `big.py`: 31 reports over 3 million rows each gave the same answers, but for approximate percentiles and the one of finding 4, which didn't end. Besides that one, only two were slower than on MongoDB, both a count of different pairs (`two_groups` 1.29 s and 0.92, `distinct_buyers` 1.17 and 0.99); with a million rows the same is 66 times as fast.
- `analysts.py`: 16 analysts, a loader and four writers into the same rows for 45 seconds, and once more with 10 analysts and KalkiDB killed (`SIGKILL`) every few seconds. Tables made with `$out` were never seen half done, no addition by `$merge` was lost, seven ways to add up the same
  snapshot agreed, and every customer had exactly one current version.
- `crowd.py`: 16 analysts with 14 of the heaviest reports at once, in 2 GB: 43 answers, all right, at most 1.1 GB used.

## Benchmark

1 million sales and 1 million events, the same data, indexes and write concern (`majority`, `j: true`) on both. Each server ran alone in a container with 4 GB and 2 cores of a 4-core machine that also ran the clients, on an empty folder, three times in turn. *Per second* is the median of the three runs, the
times are of all runs together, and *lowest and highest* compares the worst run of one with the best of the other. Each operation was asked once before the clock started, so KalkiDB's [columns](../../../docs/columns.md) were
mostly there. Operations over a second were asked only 3 to 5 times a run, so their p99 is simply the slowest.

| Operation | Clients | MongoDB, per second | KalkiDB, per second | MongoDB, median / p99 ms | KalkiDB, median / p99 ms | KalkiDB is | Lowest and highest |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| build 1 million sales ($out) | 1 | 0.23 | 0.36 | 4,391 / 4,701 | 2,756 / 2,898 | **1.59× faster** | 1.51 to 1.71 |
| build 1 million events ($out) | 1 | 0.31 | 0.65 | 3,209 / 3,294 | 1,527 / 1,625 | **2.1× faster** | 1.92 to 2.2 |
| 3 indexes over 2 million rows | 1 | 0.36 | 3.52 | 2,746 / 2,835 | 284 / 289 | **9.7× faster** | 9.2 to 10.6 |
| stage 500 raw orders (insert) | 1 | 204 | 319 | 4.8 / 6.7 | 3.1 / 5.7 | **1.57× faster** | 1.26 to 1.70 |
| customer history, about 30 changes ($merge) | 1 | 175 | 447 | 5.6 / 7.4 | 2.3 / 3.6 | **2.6× faster** | 2.1 to 2.8 |
| 500 orders to facts, joined as of their day ($merge) | 1 | 11.0 | 26.7 | 88.2 / 108 | 37.6 / 52.7 | **2.4× faster** | 2.2 to 2.5 |
| roll-ups of the days touched (2 $merge) | 1 | 9.09 | 31.7 | 111 / 132 | 32.1 / 38.0 | **3.5× faster** | 3.1 to 3.7 |
| rebuild 2 tables ($out) | 1 | 21.0 | 42.1 | 46.9 / 58.6 | 23.9 / 28.4 | **2.0× faster** | 1.69 to 2.2 |
| one customer's last 20 sales | 1 | 3,946 | 6,378 | 0.24 / 0.59 | 0.16 / 0.27 | **1.62× faster** | 1.36 to 2.0 |
| one store, one day | 1 | 929 | 4,494 | 1.1 / 1.5 | 0.22 / 0.38 | **4.8× faster** | 4.6 to 5.1 |
| revenue per day and store, 20 days | 1 | 9.67 | 348 | 101 / 115 | 2.8 / 4.7 | **36.0× faster** | 26.3 to 37.1 |
| five reports at once ($facet) | 1 | 0.78 | 43.1 | 1,278 / 1,364 | 17.4 / 21.8 | **55.2× faster** | 51.0 to 57.3 |
| totals and subtotals ($unionWith) | 1 | 2.76 | 174 | 362 / 374 | 5.6 / 7.2 | **62.9× faster** | 55.2 to 64.6 |
| percentiles by tier | 1 | 1.42 | 20.1 | 704 / 742 | 49.7 / 55.2 | **14.2× faster** | 13.9 to 14.7 |
| top products | 1 | 4.38 | 210 | 228 / 244 | 4.7 / 5.5 | **47.9× faster** | 44.5 to 48.5 |
| histogram ($bucket) | 1 | 1.98 | 141 | 506 / 564 | 7.2 / 8.7 | **71.1× faster** | 63.2 to 75.6 |
| equal buckets ($bucketAuto) | 1 | 0.64 | 1.59 | 1,566 / 1,632 | 628 / 657 | **2.5× faster** | 2.4 to 2.6 |
| cohorts and retention | 1 | 1.74 | 5.54 | 574 / 647 | 178 / 308 | **3.2× faster** | 3.0 to 3.4 |
| customer segments (RFM) | 1 | 0.86 | 4.67 | 1,168 / 1,229 | 209 / 287 | **5.4× faster** | 5.1 to 5.8 |
| best customers | 1 | 2.19 | 17.8 | 456 / 515 | 55.3 / 122 | **8.1× faster** | 7.4 to 8.7 |
| buyers per day (two $group) | 1 | 3.26 | 215 | 308 / 330 | 4.5 / 5.9 | **66.0× faster** | 59.5 to 72.8 |
| orders by size, 1 group per order | 1 | 0.35 | 2.61 | 2,882 / 2,956 | 383 / 411 | **7.5× faster** | 6.8 to 7.7 |
| funnel over 1 million events | 1 | 0.35 | 1.11 | 2,799 / 2,973 | 901 / 928 | **3.1× faster** | 3.0 to 3.2 |
| sessions from 1 million events | 1 | 0.16 | 0.39 | 6,083 / 6,333 | 2,556 / 2,662 | **2.4× faster** | 2.3 to 2.5 |
| daily, weekly, monthly active users | 1 | 0.21 | 0.24 | 4,847 / 5,048 | 4,251 / 4,286 | **1.14× faster** | 1.12 to 1.19 |
| running total per customer (window) | 1 | 0.23 | 0.70 | 4,428 / 4,551 | 1,420 / 1,475 | **3.1× faster** | 3.0 to 3.2 |
| last 30 days per sale (window) | 1 | 0.29 | 0.80 | 3,427 / 3,484 | 1,245 / 1,285 | **2.7× faster** | 2.6 to 2.8 |
| rank all sales by store (window) | 1 | 0.50 | 1.55 | 1,993 / 2,125 | 645 / 678 | **3.1× faster** | 3.0 to 3.3 |
| sort all sales, take 5 | 1 | 0.37 | 2.35 | 2,690 / 2,884 | 424 / 465 | **6.3× faster** | 5.8 to 6.8 |
| join sales with products | 1 | 0.57 | 3.42 | 1,760 / 1,781 | 290 / 309 | **6.0× faster** | 5.9 to 6.2 |
| report of 136 stages over a twelfth | 1 | 1.05 | 0.45 | 957 / 981 | 2,241 / 2,281 | **2.3× slower** | 2.3 to 2.4 |
| views on views, 5 deep | 1 | 1.07 | 2.95 | 933 / 974 | 335 / 365 | **2.8× faster** | 2.7 to 2.9 |
| view that renames a field, one customer | 1 | 2,724 | 3.73 | 0.31 / 1.4 | 266 / 278 | **730× slower** | 709 to 743 |
| joined view, filter on both sides | 1 | 14.5 | 0.67 | 68.4 / 78.7 | 1,481 / 1,584 | **21.5× slower** | 21.1 to 23.0 |
| subreport for each store ($lookup with let) | 1 | 2.24 | 1.15 | 448 / 457 | 899 / 937 | **1.95× slower** | 1.75 to 2.1 |
| one customer's last 20 sales | 16 | 12,761 | 15,699 | 1.2 / 3.1 | 0.94 / 3.2 | **1.23× faster** | 1.11 to 1.40 |
| one store, one day | 16 | 2,434 | 14,478 | 4.7 / 37.3 | 0.99 / 2.9 | **5.9× faster** | 5.0 to 6.9 |
| 16 analysts, mixed dashboards | 16 | 8.53 | 42.1 | 1,784 / 8,013 | 9.3 / 4,056 | **4.9× faster** | 4.6 to 6.2 |

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Own memory after the run | 1,437 MB | 170 MB |
| Own memory, highest | 1,752 MB | 542 MB |
| Disk, whole data folder with the log | 501 MB | 505 MB |
| Data without the log and indexes (`dbStats`) | 76 MB | 385 MB |

Own memory leaves out the files that the system keeps in memory. MongoDB's is mostly its cache, 1.5 GB by default with this limit. MongoDB compresses its data. KalkiDB does so only with `--compress`, which wasn't used.
The three slowest rows are findings 1 to 3, the report of 136 stages is finding 4.
