# A sensor monitoring platform on KalkiDB and MongoDB

The same application (`app.py`) runs on both servers and every answer is compared: 120 devices at 6 sites that send late, doubled and missing
readings, a time series, roll-ups with `$merge`, gap filling, percentiles, window functions, alert rules and retention.
Run on 30 December 2026 with commit 88cfc91 (plain release build) and MongoDB 9.0.9 in containers with equal limits.

```bash
cargo build --release && pip install pymongo
cd tests/apps/sensormon
./servers.sh start 4g 2       # memory and cores for each. MongoDB on 27117, KalkiDB on 27118. Empties $DATA (default /tmp/sensormon)
python3 repro.py              # each difference below, as small as it gets; or repro.py 4 for one
python3 main.py --hours 9     # the application, 410 operations compared
python3 fuzz.py --seed 1      # random reports
python3 buckets.py 27117 27118   # random time series from the first to the second and back, as mongodump and mongorestore copy them
```

## What was found

The numbers are those of `repro.py`, before anything was fixed.

| | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| **1** | `$setWindowFields` or `$fill` over 4 million readings, with `allowDiskUse` and 4 GB of memory | 8.4 s | fails, code 292: over 512 MB and can't go to disk. With 1 GB it already fails at 2 million |
| **2** | `storageSize` of a time series, for each reading | 2.4 bytes | 105 bytes. In another run (`size.py`) 2.3 and 165 |
| **3** | Change the metadata of 1 million readings in a time series | 0.08 s | 2.8 s |
| **3** | Delete half of 1 million readings from a time series | 0.22 s | 0.72 s |
| 4 (fixed) | `$densify` by `m.d` where `m` is missing | new documents have `m: {}` | they have no `m` |
| 5 | `collStats` of a time series | 42 fields on buckets | only `bucketsNs` |
| 6 | Hint `{t: 1}` on a time series with an index and a partial TTL index on `t` | works | code 27 |
| 7 | Array as `_id` in a time series | accepted | code 53 |
| 8 | Insert into a time series in a transaction | the command fails with 263 | a write error with 263, without `codeName` |
| 9 | `findOneAndDelete` on a time series with retryable writes | refused, 7308305 | works |
| 10 | `collMod` with `timeseriesBucketsMayHaveMixedSchemaData` | accepted | unknown field |

- 1 is in [limits.md](../../../docs/limits.md) as a limit. The 500 partitions had 8,000 readings each, so holding one partition at a time would do.
  With 1 GB the message says to try again when fewer large operations run, though no other ran.
- 2 and 3 are not in the docs, which name only small differences for time series. The likely reason, not checked in the source, is that readings are stored one by one and not in
  compressed buckets. `--compress` helps: with 3 million readings the whole folder took 38 MB instead of 471 MB.
- Reports over a whole time series were slower too: the average for each of 100 devices over 1 million readings took 160 ms instead of 32, one hour of them 49 instead of 3 (`size.py`).
- `main.py` also shows a few other wordings of errors, error 72 instead of 7314600 for a refused `findOneAndUpdate`, 31082 instead of 12093200 for `$search`, approximate percentiles that differ slightly, and indexes on
  measurements that KalkiDB builds where MongoDB refuses mixed arrays.

### Fixed since

- **2:** data files with time series are compressed without being asked ([how](../../../docs/compression.md#time-series)): 9 bytes for each reading in a test with 2 million.
- **3:** no fix. The time goes into the keys, index and log entries of each reading, as in an ordinary collection, which takes as long. MongoDB changes whole buckets. It is in [compatibility.md](../../../docs/compatibility.md#time-series-have-no-buckets) now, as is **5**.
- **7, 8, 9** and **10** answer as MongoDB does.
- `mongodump` and `mongorestore` lost all readings between the two servers, as `rawData` was accepted and ignored. `buckets.py` checks that they come back as they were: 1.3 million random readings in 1,100 time series did.

## What held

- `fuzz.py`: about 12,500 random reports in the last three runs. 45 differed: other number types for equal values, rounding of `$covarianceSamp` over windows with huge numbers, and queries where only MongoDB gave an error.
- `stress.py`, 10 processes for 40 to 45 seconds: writers, two roll-ups, dashboards, index builds, retention and a change stream. No reading lost, and indexes, time series and stream agreed.
  KalkiDB took 68,000 readings a second into each of two collections with 2 GB, MongoDB 8,900. With 512 MB KalkiDB went on, while MongoDB, with its default cache, was ended by the system for lack of memory.
- `crash.py`: 4 times SIGKILL while 4 processes wrote. No acknowledged write lost on either; KalkiDB was up again after 0.6 seconds, MongoDB after 3 to 10. Power cuts were not tried.
- `ttl.py`: the same readings expired on both.
- `stall.py`: beside index builds, roll-ups and large deletes no insert waited more than 25 ms. A full `validate` holds up inserts for as long as it runs, on both.
