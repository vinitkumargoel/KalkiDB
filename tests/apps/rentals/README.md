# A holiday rental marketplace on KalkiDB and MongoDB

One application (`market.js`), the same data and the same steps on MongoDB 9.0.9 and on KalkiDB `6b9da90` (0.1.71, plain release build), on 30 December 2026.
Guests search by map, dates, price, amenities and words at once. Each night of a listing is a document with a unique key, so that nobody can book it twice, and bookings, moves and cancellations are transactions.
Prices follow rules for each night, payouts are in eight currencies, reviews in 13 languages, and listings lie on both sides of the 180th meridian.

## What was found

`node repro.js` shows each with both answers. **All of these are fixed since** except 7, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before. None of it loses data that was stored or breaks a booking.

| | What | MongoDB | KalkiDB | |
| --- | --- | --- | --- | --- |
| 1 | `$geoNear` on a view that has any stage besides `$match` | refuses, code 40603 | **ignores the stage without an error**: all documents of the view, not by distance, no `distanceField`, no `maxDistance`, no `query` | wrong answer |
| 2 | `$geoIntersects` and `$geoWithin` on indexed areas (polygons, lines) | reads each document once: 10,288 for 7,324 found, 52 ms | reads it once for each key: 142,701, 184 ms | slow |
| 3 | Text search with an excluded word (`beach -quiet`), 3,000 found, in Turkish / French / German | 17 / 12 / 13 ms | 116 / 67 / 48 ms. English is fine: 7 ms against 10 | slow |
| 4 | `scoreDetails` of `$rankFusion` and `$scoreFusion` | lists the inputs by name | lists them as they were written | small |
| 5 | `$indexStats` and `$planCacheStats` on a view | refuse, code 40602 | give the collection's indexes, and an empty list. `$listCatalog` fails with 166 instead of 40602 | small |
| 6 | `$text` or `$near` without the index it needs, beside a condition that nothing can meet (`{$in: []}`, or an empty range on an indexed field) | code 27 or 291 | an empty answer | small |
| 7 | Storing some outlines with several corners at a pole under a 2dsphere index | code 510, "geometry produced no index cells" | stores and finds them | small |

**1.** It is the same in `$lookup` and `$unionWith` on such a view, and before `$out` and `$merge`, which then store the wrong documents. A key without an index gives no error either. On a view with
nothing but `$match`, KalkiDB gives the right nearest documents, where MongoDB refuses too. From reading the code: `stored` in `src/pipeline/agg.rs` puts the view's stages in front of the others, but `geonear::placed`
(`src/pipeline/stages/geonear.rs`), which refuses a `$geoNear` that is not first, has only seen each part alone. `open` then looks for `$geoNear` in the first place only, and `GeoNear::each` passes on what it gets. Checking the joined stages again should be enough, and would settle 5 as well.

**2.** An area has about 5 to 20 keys in the index. `explain` shows as many documents as keys. For points, which have one key, KalkiDB is faster than MongoDB. Lists (`amenities: {$in: [...]}`) also show one document for each key in `explain`; those were not slow.
The larger the piece of the map, the worse: with 24,000 areas 1.7 ms against 2.4 for a small one, 50 to 70 ms against 17 to 21 for a large one.

**3.** To leave out a word, every word of each found document is stemmed. English has code of its own (`src/language/stem/english.rs`), all others go through the interpreter in `src/language/stem.rs`. This is the likely cause, not measured with a profiler. Quoted phrases have a part of it.

## What was run

| Program | What it does | Result |
| --- | --- | --- |
| `day.js` | a season: 21 kinds of steps, every answer and then all data and indexes compared | 5,300 answers, no difference |
| `fuzz.js` | random searches, facets, reports, joins with calendars, windows, money, dates, languages and edits, with changing sets of indexes | 66,000 answers: 6 |
| `near.js` | views, collections with a default collation, ranks of several searches together, `$merge`, gaps in calendars, mixed bulk writes | 31,000 answers: 1 and 4 |
| `places.js` | areas across the 180th meridian, at the poles, with holes, that touch themselves; stored, searched with and without an index, measured from | 30,000 answers: 7 |
| `scale.js` | 60,000 listings: which searches are slower or read more | 1,400 searches, the same answers: 2 and 3 |
| `crowd.js` | 24 guests fight over 60 listings while hosts change prices, others page through results, an auditor adds up in snapshots, and a change stream feeds a copy of the calendar. `KILL` kills the server meanwhile | every rule held, also after 2 kills |

`crowd.js` checks that no night is sold twice, that each confirmed booking has all of its nights, that a listing nobody touched comes exactly once in every set of pages, that sorted and nearest results stay in order, and that no change event is missing or doubled.

Not faults: the order of equally near listings, the last digits of sums, the order of fields after an upsert, and the dump of the query in error 291. Windows over months differ because MongoDB's are wrong at the ends of long months, which was known.

## How fast

Three runs of `bench.sh`, each database alone and in turns, in a container with 2 cores and 4 GB, on new volumes of the same disk, with the same data (30,000 listings, 447,000 documents in all) and the same 24 indexes. Writes wait
until they are on the disk (`w: "majority"`, `j: true`). 16 clients at once from one Node.js process on the other 2 cores, 2 seconds for each operation after 0.4 seconds to warm up; loading and reports have one client. The numbers are the medians of the three runs, "ratio" is KalkiDB's rate divided by MongoDB's.

| Operation | MongoDB, a second | KalkiDB, a second | KalkiDB is | MongoDB median / p99, ms | KalkiDB median / p99, ms | Ratio in each run |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| load documents | 170,920 | 208,621 | **1.2x** faster |  |  | 1.22, 1.22, 1.22 |
| search: map, dates, price, amenity | 437 | 1,603 | **3.7x** faster | 36.8 / 60.8 | 9.94 / 16.9 | 3.47, 3.61, 3.83 |
| search: nearest 20 with dates | 53.2 | 178 | **3.3x** faster | 280 / 572 | 91.6 / 113 | 3.21, 3.20, 3.35 |
| search: words, best first | 448 | 1,709 | **3.8x** faster | 37.4 / 67.2 | 9.34 / 14.2 | 3.96, 3.82, 3.81 |
| search: delivery area on the map | 355 | 202 | 1.8x slower | 45.0 / 64.8 | 75.0 / 150 | 0.59, 0.58, 0.57 |
| facet counts for a map | 722 | 1,508 | **2.1x** faster | 21.3 / 38.8 | 10.6 / 13.6 | 2.14, 2.16, 2.06 |
| next page of results | 148 | 3,608 | **24.5x** faster | 110 / 155 | 3.07 / 11.9 | 22.91, 27.01, 24.46 |
| calendar of a listing | 8,495 | 11,287 | **1.3x** faster | 1.73 / 4.66 | 1.05 / 4.59 | 1.32, 1.35, 1.33 |
| reviews in a language's order | 710 | 6,073 | **8.6x** faster | 23.0 / 30.2 | 1.70 / 7.92 | 8.14, 9.41, 8.22 |
| search in reviews | 421 | 1,949 | **4.6x** faster | 38.1 / 57.5 | 8.30 / 9.48 | 4.78, 4.63, 4.50 |
| book a stay (transaction) | 1,724 | 1,783 | the same | 9.12 / 20.7 | 10.2 / 22.9 | 0.98, 1.11, 0.99 |
| cancel a stay (transaction) | 4,836 | 6,522 | **1.3x** faster | 3.05 / 7.69 | 2.25 / 4.88 | 1.30, 1.64, 1.37 |
| change a price | 12,393 | 17,185 | **1.4x** faster | 1.06 / 6.66 | 0.80 / 2.41 | 1.28, 1.39, 1.63 |
| write a review, update stars | 4,054 | 6,878 | **1.7x** faster | 3.44 / 17.0 | 1.99 / 5.11 | 1.78, 1.54, 2.05 |
| report: occupancy by city and week | 0.20 | 1.30 | **6.5x** faster | 4,134 / 4,134 | 761 / 766 | 6.50, 7.00, 6.50 |
| report: payouts of a month | 1.00 | 5.60 | **5.6x** faster | 969 / 993 | 180 / 185 | 5.50, 5.90, 5.60 |

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Own memory after the run, without the system's file cache | 576 MB | 74 MB |
| Disk after a normal stop | 338 MB, of which 200 are journal files made in advance | 256 MB |
| Building the 24 indexes | 4.9 s | 0.6 s |

- The search by delivery area is the one that is slower: finding 2.
- The next page is sorted by a price that has no index of its own. MongoDB sorts all live listings each time, so an index would help it most there.
- The reports ran only 1 to 15 times a run, so their 99th percentile is just the slowest one.
- It is one small virtual machine, and the client shares it. The ratios of the three runs are close to each other, the absolute numbers will differ elsewhere.

## Run it

```bash
npm install
docker run -d --network host mongo:9.0.9 --port 27501 --bind_ip 127.0.0.1 --replSet rs0
kalkidb --port 27502 --dbpath /tmp/rentals --replSet rs0 --dashboard off      # both empty; MONGODB and KALKIDB set other addresses
node repro.js                                   # ends with 1 while there are differences; repro.js 1a for one
node day.js 1 1500                              # seed, steps
node fuzz.js 1 45; node near.js 1 40; node places.js 1 40          # seed, seconds. ONLY=text,near picks kinds of fuzz.js and near.js, ERRORS=1 lists what fails on both
node crowd.js kalkidb 25                        # KILL="command that kills and restarts it"
node scale.js load 60000; node scale.js 1 45    # nothing else should run beside the second
./bench.sh 3; node bench-table.js               # starts servers of its own; bench-2026-12-30.jsonl has the runs above
```

The programs drop and fill databases named `rentals_...`.
