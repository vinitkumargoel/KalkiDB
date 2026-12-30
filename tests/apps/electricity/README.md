# Electricity metering and billing on KalkiDB and MongoDB

A supplier that runs unchanged on both databases: smart meters that send half-hourly readings (a time series, late, doubled and missing), tariffs with three
versions, tiers and price bands by local time, estimates for holes, corrections, solar feed-in credits, bills with exact decimals, billing again with
cancelled versions and a ledger, payments sent twice, outages traced through the grid, and customers in eight time zones over the end of summer time.
`billing.py` is the application; it does not know which server it talks to.

Run on 30 December 2026 with KalkiDB `6b9da90` (ordinary release build), MongoDB 9.0.9 and PyMongo.

```bash
cargo build --release && pip install pymongo
cd tests/apps/electricity
python3 servers.py ../../../target/release/kalkidb     # both servers, empty, on 27501 and 27502. Leave it running
python3 repro.py                                       # the differences below, each as small as it gets
python3 run.py --seed 1 --customers 40                 # the supplier's month: every answer and all data compared
python3 dates.py --each 120                            # 38 date expressions in 518 time zones, around the changes of the clocks. --known lists number 4 too
python3 fuzz.py --seed 1 --seconds 60                  # random reports, corrections and mass changes; --txn in transactions and snapshots
python3 busy.py ../../../target/release/kalkidb        # starts a server of its own: 16 clients, 3 kills, then the books are checked
python3 crowd.py 27502 1 2 2 2 2 2 2 4                 # number 6, on two cores: see there
python3 bench.py ../../../target/release/kalkidb       # starts its own, one at a time. Needs root for the limit on memory
```

## Bugs in KalkiDB

**All of these are fixed since**; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

None loses or changes stored data. 1 and 2 give a wrong answer without an error, 3 either that or a reply that can't be read. All are new.

**1. The day on which a country ends summer time for good begins an hour late.** Midnight of 30 October 2022 in Mexico City was 05:00 UTC. `$dateTrunc` by day says 06:00, for the
whole day, and by week for the whole week from that Sunday. Reports by local day or week get a wrong date in that group, and readings of the first hour stand before the start of their
own day. `$dateFromString` and `$dateFromParts` are an hour late too for local times from midnight to the change. Found in Mexico (six zones, 2022), Hermosillo 1998, Jamaica 1983 and Barbados 1980.
Bissau 1975, Monrovia 1972 and Danmarkshavn 1996, which changed their offset for good, have a start of the day before midnight instead.
*Cause, from reading the code:* after the last change of a zone, `Table::last` in `src/types/zone.rs` answers with the rule for the years to come, whose `at` is `i64::MIN`, and not
with the time of that change. In `Zone::utc` the test `local - next.offset >= next.at` is then always true, and `skipped` always false.

**2. `distinct` with `$lt` or `$lte` and an index also gives `NaN`.** `distinct("kwh", {kwh: {$lte: 0}})` lists `NaN` if any document has it, though `find`, `count` and `distinct` without the index don't.
*Likely cause:* `Leap` in `src/engine/distinct.rs` takes the index range as exact, and `NaN` sorts before all numbers in it. Not tried.

**3. `distinct` by a later field of an index gives a broken value, or a reply that no driver can read.** With an index on `{kwh: 1, meter: 1}`, a document with `kwh` 1E+300 and `distinct("meter", {kwh: {$gt: 0}})`, PyMongo
stops with `InvalidBSON: invalid boolean value`; with 1E-6100 the list holds the text `\x1b`, which nobody stored. It takes a `Decimal128` that is not exactly a double and is extremely large or small: about 27,000
of ordinary sizes (kWh, money, prices, results of divisions) gave no wrong answer.
*Cause:* `Leap::read` in `src/engine/distinct.rs` passes over the first field with `decode(…, DOUBLE)`, which takes 10 or 12 bytes and doesn't look at the flag behind them that says 18 more follow. What
comes next is read from the middle of the number. Mostly that fails and the document is read instead, but some of those bytes look like the start of a value. `encoded_len` does look at the flag.

### Small differences

**4. An hour that comes twice.** Made from text or parts, 02:30 on 5 April 2026 in Hobart is the first of the two in MongoDB and the second in KalkiDB. In Sydney, with the same clocks, both take the second. This concerns the zones
that had summer time at 0:00 UTC on 1 January 1970, such as Tasmania and Chile (Hobart, Macquarie, Santiago, Punta Arenas, Coyhaique, Easter Island). MongoDB's library seems to begin with what was true at time 0. It is always so in these zones, but MongoDB's
answer is no more right than KalkiDB's, so it matters only to who compares.

**5. `$dateAdd` and `$dateSubtract` that end in an hour that comes twice**, in zones whose data call winter the special time (Dublin, Casablanca), and rarely in others whose rules changed between the two dates. From the day before in summer
MongoDB gives the second hour in Dublin and the first in London, KalkiDB the first in both. KalkiDB's is the more sensible one.

### MongoDB is the odd one

- `$fill` with `locf` after `$densify` with fixed bounds leaves holes behind the last value of a partition (the last one of `repro.py`). KalkiDB fills them.
- `deleteMany` on a time series now and then removes more readings than the same filter finds: 87 instead of 16 in one case. `fuzz.py` counts this. KalkiDB always removed what it found.
- `count` and `aggregate` with `$lt` on a field of mixed types in a time series missed a few readings that `find` finds.

Not counted: which of two equal numbers (`0` and `-0`) names a group, the last digits of sums and deviations, sums over windows through which a number like 1E+300 has gone, how far an `updateMany` got before its error,
which of several mistakes is reported, the order among equal sort keys, and the order of fields in documents of a time series.

### Speed

**6. Two busy clients often share one core while the other is idle.** KalkiDB ties each connection to an event loop, and long aggregations run on that loop. On two cores, two clients that each ran the roll-up without `$merge` (about 4 ms of
processor time) got either about 435 a second together or about 230, the speed of one client. In 12 trials 5 were slow, and MongoDB had none; an earlier 6 trials had 3, in which one loop did all the work and one core was used. With 4 clients
some get a third of the others' speed. MongoDB is slower in total (about 137), but always gains from the second client.

| Roll-up without `$merge`, a second | 1 client | 2 clients, 6 trials of 2.5 s each | 4 clients |
| --- | ---: | --- | ---: |
| KalkiDB, 1st run | 226 | 230 432 228 231 441 225 | 456 |
| KalkiDB, 2nd run | 222 | 433 429 436 231 440 428 | 442 |
| MongoDB, 1st run | 78 | 138 138 139 136 140 135 | 134 |
| MongoDB, 2nd run | 74 | 134 136 133 138 137 139 | 131 |

It matters with few connections and heavy work, as reports are; with many connections the loops should fill more evenly (it was not measured which loop each landed on). *Where to look:* the choice of the loop for a connection, `src/network/net/round.rs`.
To see it: `taskset -c 0,1 python3 servers.py ../../../target/release/kalkidb`, then `python3 crowd.py 27502 1 2 2 2 2 2 2 4`, and with 27501 for MongoDB. The last line is the table above.

## What held

- `run.py`: 4 suppliers with 40 customers and 83,000 to 89,000 readings each, about 550 answers for each: no difference but the last digits of a deviation and the order of fields in readings.
- `fuzz.py`: about 70,000 answers in 13 runs with different seeds, some with earlier versions of the program. All differences that were looked into are explained above. Some, where the servers failed in different ways or only one failed, were not looked into.
- `busy.py`: once on each server, 25 seconds, 16 clients, 3 times `kill -9`. No answered payment or reading lost, no payment booked twice, ledger = open bills in 3,100 snapshots, and the copy made from the change stream was equal.

## How fast

1,000 customers, 2,003,760 readings, one server at a time on the same 2 cores with a limit of 4 GB, clients on the other 2 cores of the same machine. Same data and indexes, write concern `w: "majority", j: true` on both,
replica sets of one member, other settings as they come. Median of 3 rounds in turns, 6 seconds for each operation. Milliseconds.

| Operation | Clients | MongoDB: per second | median | p99 | KalkiDB: per second | median | p99 | KalkiDB is |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| insert readings, 1,000 at a time | 4 | 249 | 13.1 | 53.2 | 241 | 12.8 | 37.3 | as fast |
| newest reading of a meter | 8 | 7,153 | 1.09 | 1.93 | 15,649 | 0.465 | 1.39 | 2.2 times as fast |
| load curve of a meter, one day | 8 | 7,660 | 0.971 | 1.8 | 12,077 | 0.64 | 1.63 | 1.6 times as fast |
| invoice by number | 8 | 13,137 | 0.567 | 1.59 | 15,159 | 0.531 | 1.1 | 1.2 times as fast |
| bill worked out, not stored | 2 | 273 | 7.21 | 9.23 | 1,317 | 1.5 | 1.83 | 4.8 times as fast |
| open bills, 50 by due date | 8 | 1,840 | 4.27 | 8.95 | 4,290 | 1.8 | 4.2 | 2.3 times as fast |
| outages of one day, all meters | 1 | 7.39 | 136 | 139 | 14.6 | 68.1 | 73.9 | 2.0 times as fast |
| report: load curve of all, a month * | 1 | 0.503 | 1,993 | 1,998 | 18.1 | 43.3 | 684 | 36.0 times as fast |
| report: peak half hour of each day | 1 | 3.83 | 262 | 267 | 106 | 9.35 | 10.3 | 27.8 times as fast |
| report: import less export by hour * | 1 | 0.818 | 1,224 | 1,245 | 0.923 | 1,084 | 1,096 | 1.1 times as fast |
| report: rolling day by meter * | 1 | 0.104 | 9,584 | 9,584 | 0.228 | 4,390 | 4,397 | 2.2 times as fast |
| report: money (facets) | 1 | 92.7 | 10.8 | 12 | 120 | 8.32 | 8.93 | 1.3 times as fast |
| report: books (balance and rank) | 1 | 204 | 4.77 | 5.72 | 238 | 4.07 | 5.2 | 1.2 times as fast |
| insert one late reading | 8 | 5,830 | 1.29 | 2.69 | 15,305 | 0.49 | 1.14 | 2.6 times as fast |
| roll-up of a customer's month | 2 | 81.2 | 22.9 | 36.8 | 63.3 | 30.6 | 60.6 | 28% slower |
| bill again (transaction) | 2 | 160 | 12.4 | 18.1 | 265 | 7.03 | 17.7 | 1.7 times as fast |
| payment (transaction) | 8 | 2,678 | 2.91 | 4.91 | 3,129 | 2.43 | 4.9 | 1.2 times as fast |
| correct a reading | 2 | 801 | 2.44 | 3.94 | 2,841 | 0.684 | 0.991 | 3.5 times as fast |
| delete the oldest six hours of readings | 1 | 20.4 | 54.6 | 63 | 26.6 | 36.9 | 45 | 1.3 times as fast |

\* fewer than 20 runs in a round on MongoDB, so its p99 is the slowest of them.

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Bill run of all customers (roll-up and bill, 4 clients) | 17.1 s | 11.6 s |
| Disk after the load, whole folder | 379 MB | 126 MB |
| Disk after the run and a normal stop | 403 MB | 171 MB |
| Own memory after the load | 498 MB | 81 MB |
| Own memory at the end | 614 MB | 133 MB |
| Memory with mapped files at the end | 709 MB | 648 MB |

- **The clients are Python and share two cores**, so they hold back what is short: single reads and writes and the bulk load say more about them than about either server.
- **The month's load curve** took 0.7 s the first time on KalkiDB and 0.05 s from then on, once its [columns](../../../docs/columns.md) were there. MongoDB took 2 s each time.
- **Slower on KalkiDB:** only the roll-up of a customer's month with two clients, by 28%. An earlier run of the same benchmark, with the writes before the reports, had it 10% faster (77 against 85 per second),
  so this one swings. Number 6 above explains such swings with two clients; that it is the whole reason was not shown. The bill run, which does the same roll-ups with 4 clients, was faster on KalkiDB.
- The operations that write come last, and the faster server has by then written more. Their figures are less exact than those of the reads.
- MongoDB's folder includes files that it makes in advance for its journal.
