# An airline on KalkiDB and MongoDB

Schedules in local time that become flights in UTC in 18 time zones, seat maps, nested fare classes with overbooking, trips of several legs, seats held for a while, changes
and refunds by fare rules, new flights for everybody after a cancellation (by tier, fare and time of booking), another aircraft with another seat map, waiting lists, and miles that expire.
A booking, a payment or a move is one transaction over up to five collections. The same code runs on both servers.

Run on 30 December 2026 with KalkiDB `6b9da90` (plain release build) and MongoDB 9.0.9.

```bash
cargo build --release && pip install pymongo        # MongoDB comes from the harness's cache, or is downloaded into it
cd tests/apps/airline
python3 repro.py                                    # each difference below, as small as it gets; ends with 1 while any is there
python3 run.py --seed 1 --steps 1500                # weeks of the airline, step by step on both: every reply and all data compared
python3 fuzz.py --part dates,plans,updates --seed 1 # random dates in random zones, reports, filters, indexes and seat map updates
python3 zones.py 2015 2040                          # every time zone around every change of its clock
python3 crowd.py kalkidb --kills 3                  # 12 agents sell the same flights while the server is killed, then all rules are checked
python3 bench.py                                    # the benchmark below, about 8 minutes, as root; --reports for the 26 reports
python3 show.py                                     # where the answers of the last run.py or fuzz.py part
```

Each starts servers of its own on free ports and removes them. `run.py` and `fuzz.py` take running ones from `MONGODB` and `KALKIDB_URI`. `app.py` and `reports.py` are the airline.

## What was found

No seat was sold twice, and no booking, mile or change event was lost, on either server. These differed. **All of these are fixed since** except 6, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

| | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| **1** | **Wrong time, without an error, around the last clock change of a zone that has kept one time since** (Mexico since 2022, Cancún, Phoenix, Jamaica, Regina). The start of the day in Mexico City on 2022-10-30, by `$dateTrunc` | 05:00Z, right | 06:00Z, an hour late |
| | 00:30 there on that day, by `$dateFromParts` or `$dateFromString` | 05:30Z, right | 06:30Z, which is 01:30 there |
| | 02:30 in Cancún on 2015-02-01, a time that was skipped | 08:30Z | 07:30Z |
| **2** | The hour that comes twice each April in Chile (`America/Santiago`, `Pacific/Easter`), by `$dateFromParts`: 23:30 on 2026-04-04 | the first, 02:30Z | the second, 03:30Z |
| **3** | `$dateAdd` in days or longer that ends in an hour that comes twice, in Ireland and Morocco: 01:30 on 2027-04-25 in Dublin, less 6 months | the second, 01:30Z | the first, 00:30Z |
| **4** | Speed of `$unwind` when documents are large: a list of 0 to 2 texts in 12,000 documents of about 6 kB, then `$count` | 6 ms | 21 ms |
| **5** | Speed of `$in` with 10,000 values spread over an index of 100,000 keys, then `$count` | 14 ms, 20,000 keys read | 32 ms, 99,991 keys read |
| **6** | Order of fields when a `$match` on a computed field follows a `$lookup` | the field comes before those of the `$lookup` | order of the pipeline |

- **1** matters most: it is a wrong answer. The cause, from reading `src/types/zone.rs` and not yet tried: once the last change is past, `Table::last` answers from the rule in the file's footer, and for a zone
  without summer time `Rule::last` gives `at: i64::MIN` instead of the time of that change. In `Zone::utc` the test for the later of two equal times (`local - next.offset >= next.at`) is then always true,
  and the test for a skipped time (`c.at != i64::MIN`) always false. It concerns the days of such a last change only. Every zone that gives up summer time will have one.
- **2** and **3**: both answers are real moments with the right local time, but one hour apart. MongoDB is not consistent here either: for New York it takes the second in **2**, as KalkiDB does, and for London the first in
  **3**. Dublin and Morocco are the zones where the time zone data calls winter, or Ramadan, the exception, so MongoDB seems to go by that flag. Why it treats Chile differently is not known.
- **4** grows with the size of the documents: with small ones KalkiDB takes 2 ms and MongoDB 4. `$size` of the same list takes 0.2 ms, so reading the field is not what costs. A `$project` of the list first doesn't help.
- **5**: up to 3,000 values KalkiDB looks each one up and is faster. From some share of the index on it reads the whole index. It may be a choice, but at a tenth of the keys it is too early.
- **6** is cosmetic, and close to what [compatibility.md](../../../docs/compatibility.md) says of stages that write over a field. There the field was there before, here it is new.

Not faults: `America/Havana` from November 2026 on differs because the machine has newer time zone data (2026f) than MongoDB has inside (2026e), and some Brazilian zones differ in 1965, most likely for that reason too. How far an `updateMany`
got before one document refused it, which of equal places a sort puts first, and the order of fields after a stage writes over one are known.

## What was run

| Program | Result |
| --- | --- |
| `run.py`, 5 seeds, around the clock changes of March, September and October | 76,000 replies and all stored data the same, but for **6** and the order of fields in one error |
| `fuzz.py` | about 80,000 random date expressions, 10,000 lists of moments in random zones, 6,000 reports, searches and indexes, 1,000 updates of seat maps: **1** to **3**, and the order of fields |
| `zones.py`, 1900 to 2040 | 1.8 million moments: **1**, **2**, and the time zone data |
| `crowd.py`, 12 clients, 3 times `kill -9` | 147,000 actions on KalkiDB in the last run, many of them refused because a flight was full: no rule broken, in 197 snapshots during the run and at the end; the copy made from the change stream was equal. The same on MongoDB, in a shorter run with one kill |

## Benchmark

15,343 flights with seat maps (about 6 kB each), 100,000 bookings, 200,000 entries of miles. Each server ran alone, limited by control groups to 2 cores and 4 GB, with its default settings, the same indexes and
`w: "majority"` for transactions; the clients, in Python, had the other 2 cores of the machine (Intel Xeon, 4 cores). Three rounds in turns, each with a new start; figures are medians of the rounds, and `bench.json` has them all. Beyond about 10,000 a second, and for the shortest
operations with 8 clients, the Python clients are the limit and not the servers, so the difference there is larger than it looks. **Bold** means that MongoDB is ahead.

| 1 client | MongoDB /s | KalkiDB /s | | median ms, MongoDB | KalkiDB | 99% ms, MongoDB | KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Booking by code | 7,787 | 9,533 | 1.22x | 0.12 | 0.10 | 0.18 | 0.14 |
| Direct flights | 691 | 1,541 | 2.23x | 1.40 | 0.62 | 2.31 | 1.18 |
| Trips with changes | 130 | 194 | 1.49x | 7.22 | 5.35 | 18.72 | 13.13 |
| Seats together | 2,711 | 4,889 | 1.80x | 0.36 | 0.21 | 0.54 | 0.26 |
| Passengers of a flight | 3,552 | 5,639 | 1.59x | 0.26 | 0.17 | 0.54 | 0.27 |
| Passenger by name | 4,830 | 7,542 | 1.56x | 0.20 | 0.13 | 0.29 | 0.19 |
| Miles statement | 1,253 | 3,672 | 2.93x | 0.78 | 0.27 | 1.07 | 0.48 |
| Departures board | 109 | 346 | 3.17x | 8.15 | 2.77 | 21.73 | 6.55 |
| Missed connections | 1,550 | 4,916 | 3.17x | 0.62 | 0.19 | 0.95 | 0.42 |
| Hold and pay | 279 | 485 | 1.74x | 3.33 | 1.94 | 5.92 | 3.57 |
| Choose a seat | 639 | 1,115 | 1.74x | 1.58 | 0.95 | 2.75 | 1.62 |
| Delay a flight | 444 | 1,100 | 2.48x | 2.02 | 0.85 | 3.33 | 1.72 |
| Redeem miles | 560 | 1,268 | 2.27x | 1.67 | 0.75 | 2.89 | 1.22 |
| Load factor report | 16 | 28 | 1.76x | 63.68 | 36.25 | 64.86 | 38.34 |
| Booking curve report | 3 | 9 | 3.35x | 360.68 | 110.25 | 363.49 | 115.79 |

| 8 clients | MongoDB /s | KalkiDB /s | | median ms, MongoDB | KalkiDB | 99% ms, MongoDB | KalkiDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Booking by code | 16,499 | 19,197 | 1.16x | 0.48 | 0.41 | 1.14 | 1.11 |
| Direct flights | 1,530 | 3,083 | 2.01x | 4.77 | 2.57 | 12.52 | 3.96 |
| Trips with changes | 255 | 439 | 1.73x | 29.12 | 14.02 | 70.23 | 67.30 |
| Seats together | 7,195 | 16,131 | 2.24x | 1.17 | 0.46 | 1.74 | 0.94 |
| Passengers of a flight | 10,708 | 10,772 | 1.01x | 0.72 | 0.73 | 1.75 | 1.52 |
| Passenger by name | 16,868 | 18,094 | 1.07x | 0.46 | 0.44 | 0.91 | 1.26 |
| Miles statement | 3,122 | 10,691 | 3.42x | 2.38 | 0.71 | 5.07 | 1.40 |
| Departures board | 184 | 613 | 3.33x | 39.48 | 12.44 | 94.20 | 21.66 |
| Missed connections | 3,409 | 13,705 | 4.02x | 2.33 | 0.57 | 4.37 | 1.27 |
| Hold and pay | 1,162 | 1,428 | 1.23x | 6.80 | 5.37 | 10.00 | 9.26 |
| Choose a seat | 2,600 | 2,981 | 1.15x | 3.12 | 2.61 | 5.01 | 5.37 |
| Delay a flight | 2,053 | 4,093 | 1.99x | 3.83 | 1.87 | 6.04 | 3.42 |
| Redeem miles | 2,161 | 3,129 | 1.45x | 3.23 | 2.45 | 18.21 | 4.33 |
| Load factor report | 31 | 55 | 1.75x | 255.80 | 140.80 | 300.18 | 236.28 |
| Booking curve report | 6 | 18 | 2.95x | 1388.68 | 457.11 | 1557.19 | 549.15 |

One operation is a whole action: `Hold and pay` is two transactions with 10 commands or so, `Choose a seat` one with a read before it. Searches vary from round to round, as each picks other routes and dates.

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Loading the data | 14 s | 9 s |
| Own memory after the run | 953 MB | 104 MB |
| Memory with mapped files | 1,045 MB | 880 MB |
| Disk after loading | 339 MB | 267 MB |
| Disk after the three rounds | 562 MB | **865 MB** |

KalkiDB's folder grew more: by about 5 kB for each writing action, MongoDB's by 3. It also did half as many actions again in the same time (122,000 and 80,000), and writes a flight whole, with its seat map, when it changes in a transaction.

### The 26 reports, one client, ms

| Report | MongoDB | KalkiDB | |
| --- | ---: | ---: | ---: |
| Load by route and local month | 51.5 | 33.6 | 1.53x |
| Departures by local hour and offset | 23.5 | 24.6 | 0.95x |
| Block time on the clock | 60.5 | 39.0 | 1.55x |
| Days that are not 24 hours | 34.0 | 36.4 | **0.94x** |
| Weeks and quarters | 50.8 | 34.0 | 1.49x |
| Money by day and running total | 173.3 | 44.6 | 3.88x |
| Booking curve | 342.5 | 98.6 | 3.47x |
| Fares by class | 244.2 | 214.0 | 1.14x |
| Overbooked flights and what it may cost | 20.8 | 27.9 | **0.75x** |
| Full economy | 27.4 | 16.5 | 1.67x |
| Connections at risk | 1,167.7 | 284.2 | 4.11x |
| Hubs | 21.1 | 0.9 | 23.26x |
| Seat wishes met | 0.4 | 0.2 | 1.93x |
| Same name on one flight | 1,655.1 | 285.7 | 5.79x |
| Members by age | 9.1 | 4.4 | 2.05x |
| Miles ledger against accounts | 96.1 | 29.6 | 3.25x |
| Fastest climbers | 1,481.7 | 502.0 | 2.95x |
| A day on one aircraft type | 66.9 | 40.2 | 1.66x |
| Board | 52.1 | 26.2 | 1.98x |
| Changes of plan | 86.1 | 60.6 | 1.42x |
| Round trips | 216.9 | 173.6 | 1.25x |
| Codeshares | 20.7 | 33.0 | **0.63x** |
| A seat's neighbours | 140.7 | 88.0 | 1.60x |
| Network by hops | 0.6 | 0.2 | 2.44x |
| Dates as text | 13.2 | 2.4 | 5.59x |
| One month on, and back | 15.5 | 2.8 | 5.47x |

`Codeshares` is **4**. `Overbooked flights` is an `$expr` with `$map` over a list in each flight, which reads all documents on both.
