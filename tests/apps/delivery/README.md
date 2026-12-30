# Delivery tracking

A delivery service on both servers: 240 drivers in Berlin, New York and Fiji (on the 180th meridian), orders, zones, location pings in a time series,
assignment in transactions, reports by local time across the end of summer time, and expiry. `app.js` is the application and does not know which server it talks to.

```bash
npm install
mongod --port 27101 --dbpath /tmp/a --replSet rs0       # both empty, then replSetInitiate on each
kalkidb --port 27102 --dbpath /tmp/b --replSet rs0
node bugs.js                                            # the bugs below, each in a few lines
node run.js --seed 1 --times                            # one fixed day of work: every answer and what is stored are compared
node fuzz.js --seed 1 --rounds 800                      # random questions and writes; --txn puts them in transactions
node live.js                                            # many dispatchers at once, moving drivers, change streams, expiry
node load.js --pings 300000                             # many pings, then reports; --rate 5000 gives both servers the same load
python3 crash.py ../../../target/release/kalkidb        # kills KalkiDB (only) while it writes, 6 times; needs pymongo
```

Run on 30 December 2026 with MongoDB 9.0.9 and KalkiDB `88cfc91`.

## Bugs in KalkiDB

1. **`distinct` on a time series gives a `null` that nobody stored**, once the field has an index and the call has no filter. A measurement without the
   field counts as `null`. Without the index, with a filter, or on MongoDB there is no `null`. (Ordinary collections give the `null` in both servers.)
   `leap` in `src/engine/distinct.rs` treats a time series like any other collection.
2. **`$geoNear` and `$near` are out of order while documents move.** The order is decided first and each document is read again later, so one that moved in between
   keeps its old place in the list but shows its new distance: 111 m, 111,319 m, 334 m. With 100 drivers that moved about 3,000 times a second in all,
   517 of 2,295 searches were out of order. One that moved past `maxDistance` or no longer fits the `query` is left out as it should be.
   MongoDB keeps the order, but gives some drivers twice or not at all in that situation, which KalkiDB never did.
   See `more` in `src/engine/exec/near.rs`, and `written` in `src/pipeline/stages/geonear.rs`.

## Differences that are no bugs of KalkiDB

- MongoDB's `deleteMany` with a time range on a time series removed measurements outside of the range once (`fuzz.js`, seed 23 of an earlier version). KalkiDB removed the right one.
- MongoDB loses the `distanceField` of `$geoNear` on the metadata of a time series when a `$project` follows. KalkiDB keeps it.
- For an outline with several corners at a pole, MongoDB finds other points with an index than without. KalkiDB finds the same with both.
- Documents that a sort calls equal, equally near ones, and the last digit of sums and deviations depend on the order in which an index is read.
- The message of a `$geoNear` without an index (code 291) leaves out MongoDB's description of the query.
