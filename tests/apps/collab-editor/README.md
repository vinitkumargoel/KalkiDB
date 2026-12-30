# A collaborative document editor

One application, run with the same workload on KalkiDB and on MongoDB 9.0.9, each a replica set of three members: many people edit the same documents,
some offline, every edit goes into an ordered log, and several application servers keep their own copies up to date by change streams alone.

Run on 30 December 2026 with commit `88cfc914` (an ordinary release build), driver `mongodb` 8.0.0, both servers in the image `mongo:9.0.9` on one machine with 4 cores.

## What was found

No edit was lost, repeated or put in the wrong order, and no stored document differed. These differ:

| | What | Which matters to whom |
| --- | --- | --- |
| 1 | **Change events name another path** when `$[]` or `$[x]` matches several items of an array and only one of them changes. KalkiDB says `blocks.0.done: true`, MongoDB gives the whole item, `blocks.0: {...}`. With `$unset`, KalkiDB has `blocks.0.draft` in `removedFields` where MongoDB has `blocks.0` in `updatedFields` | programs that look for certain paths in `updateDescription`. Both descriptions lead to the same document |
| 2 | **Change events with nothing in them**: a `$push` whose `$slice` or `$sort` leaves the array as it was, and an `$unset` of an item that is `null` already. MongoDB names the field with its value, KalkiDB sends an empty `updateDescription` | programs that expect at least one field |
| 3 | *Fixed.* **Edits of very large documents were slower with pre-images on.** One small edit of a 14 MB document with `w: "majority"`: about 150 ms, MongoDB 50 ms. Each edit wrote the whole document twice, as it was before and after. Now the log says what is new and how to take it back: 7 to 10 ms, MongoDB 46 to 48 ms on the same machine. With a stream open that asks for both images: 36 and 77 ms | editors that keep pre-images for version history |
| 4 | *Fixed.* **One read in a snapshot session kept the whole log for five minutes**, whatever `--oplogSize` says. 500 edits of a 5 MB document with pre-images: the folder grew to 4.7 GB, and to 1.3 GB without that read (MongoDB: 2.6 GB both times, measured on a set of one member with the read). A start after a kill read all of it: 5.5 s with 7 GB, 0.45 s with 1 GB. Now the same edits take 69 MB with and without the read, and where much is written whole, snapshots keep at most twice the size of the oplog, or 2 GB if that is more | applications that read in snapshots all the time and edit large documents |

1 and 2 are in `bugs.js`, 3 in `speed.js`, 4 in `disk.js`. What keeps 3 and 4 from coming back: `images_small_records.py` and `snapshot_keeps_log.py` in
[tests/bugs](../../bugs), and `tests/disk/smallset.py`. [limits.md](../../../docs/limits.md) says what is kept, and for how long.

Differences that are no fault of KalkiDB:

- `{txnNumber: {$exists: false}}` as a filter of a change stream: MongoDB leaves out inserts that a driver may repeat, although their events have no `txnNumber`. KalkiDB gives them.
- An update without a sort may change another one of several matches, and `updateMany` may change them in another order, when two indexes fit.
- `$unset` or `$project` of a field of a change event and then `$set` of the same field: MongoDB puts it back in its old place, KalkiDB at the end.
- Upserts put the fields of the filter in another order. MongoDB's order is random.
- The words of some errors, when a stream is given a token of another stream or a document gets too large.
- With 1,000 change streams open, an edit took 7.4 ms on KalkiDB and 5.0 on MongoDB, but those who watched saw it after 11 ms and not 36.

## What was run

| Program | What it does | Result |
| --- | --- | --- |
| `compare.js` | one seeded history of edits, offline merges, comments, snapshots, permissions, searches and restores. All answers, documents and events of four change streams are compared, and the documents with a model | 21 histories, 28,000 answers: the same |
| `tree.js` | outlines with blocks in blocks and every kind of update, also in transactions; each change event must lead from the image before to the one after | documents the same, 1 and 2 above |
| `streams.js` | random filters and shapes on change streams, from random places | 1,190 streams: 11 differ, all as listed above |
| `resume.js` | streams that go on after each event of a history, on each member, also inside a transaction and inside an event of over 16 MB; wrong, old and foreign tokens | no event lost or repeated |
| `crowd.js` | 4 or 5 processes with 6 or 8 users each on 6 documents, while members are killed, frozen and stepped down. Then: the log has no hole, it gives the stored documents, each replica and each consumer saw every edit once, all members are the same | 39,000 edits on KalkiDB in 7 runs: nothing wrong |
| `restart.js` | all members killed at once, twice; then a primary that is alone takes writes and is killed | nothing confirmed lost, members the same |
| `odd.js` | transactions over 16 MB, tailable logs, GridFS, JavaScript, text search, time series, views, documents at the limit of 16 MB | only wording and the order of upserted fields |
| `watchers.js` | a change stream for each open document, up to 1,000 | every event once |

## Running it

Needs Docker, Node.js 20 or later and `cargo build --release` (or `KALKIDB=<binary>`).

```bash
npm install
node bugs.js                      # differences 1 and 2, on new servers of its own
node disk.js kalkidb snapshot     # difference 4; also on its own servers. mongodb and none for the other cases
node up.js                        # for all below: two sets of three, on ports 27100 to 27102 and 27200 to 27202
node speed.js                     # difference 3
node compare.js 1 250 5           # first seed, steps, how many seeds
node tree.js 1 120 5
node streams.js 1 300
node resume.js
node crowd.js kalkidb 45 mix      # or mongodb; none, stepdown, kill, freeze or mix
node restart.js kalkidb
node odd.js
node watchers.js kalkidb 1000
```

`docker rm -f $(docker ps -aqf name=collab-)` takes the servers away.
