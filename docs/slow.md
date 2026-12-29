# Why was it slow?

KalkiDB keeps the last 200 operations that took 100 ms or longer, and says what each had to wait for. The
[dashboard](dashboard.md) shows all of this under "Slow queries". From `kalkidb shell` or `mongosh`:

```js
db.adminCommand({ serverStatus: 1, slowOperations: 1 }).slowOperations   // the newest first
db.adminCommand({ serverStatus: 1 }).kalkidb.waits                   // all waits since the start
db.adminCommand({ serverStatus: 1 }).kalkidb.internalWork            // how long the server's own work takes
db.currentOp({ waitingFor: { $exists: true } })                          // who waits right now
```

A read that a large delete held up looks like this, shortened:

```js
{ op: "query", ns: "shop.orders", command: { find: "orders", filter: { _id: 7 } }, millis: 1893,
  waits: { collectionLock: { micros: 1892514, by: "delete" } } }
```

The rest of `millis` is time in which the operation itself ran. `by` is the command, or the work of the server, that held it up for most of that time;
`reads` if those did. The [profiler](https://www.mongodb.com/docs/manual/reference/database-profiler/) writes the same field.

`db.setProfilingLevel(0, { slowms: 20 })` changes the limit until the next start, for all databases, as in MongoDB. `--slowms 20` sets it from the start. Like MongoDB's list of running
operations, the list shows the values that others looked for, so with `--auth` it takes the right `inprog`, which `clusterMonitor` has.

## What there is to wait for

| Name | Waits for |
| --- | --- |
| `collectionLock` | another change to the collection, or reads that a change waits for |
| `catalogLock` | a collection or index being made, dropped or altered |
| `transaction` | a document or collection that an open transaction uses |
| `fsyncLock` | `fsyncUnlock`, for writes |
| `freeThread` | a thread, when 128 long commands run already; counted from 1 ms on |
| `chunkMigration` | documents on their way to another shard |
| `diskRead` | documents that are not in memory and have to come from the disk |
| `diskFlush` | the disk, for writes with `j: true`; for all writes while a flush takes longer than 250 ms |
| `otherMembers` | a majority of the replica set, or as many members as the write asked for; this includes their disks |

The last two come after the command has run. A reply that they held back for long has an entry of its own, with the command's name and
collection only.

## The server's own work

`internalWork` has the number of runs, their time, and the longest with its moment, so that it can be compared with when something was slow:
`cleaning` (one data file copied and deleted), `expiry` (one round of TTL indexes), `indexBuild`, `diskFlush`, `catalogSave`, `memoryReturn` and `compression` (one data file compressed).
Some of it happens in the middle of a command, such as an index build.

## What it does not tell

- The clock is read only when something has to wait. Tries at a busy lock of a few microseconds are not counted.
- Waits of the server's own threads are not counted, nor those of a router for its shards.
- Writes that `fsync` holds back, and replies that wait for the disk or other members, are not in `currentOp` meanwhile.
- These lists are in memory and start anew with the server. [The log files](logs.md) keep slow operations, without the values that others looked for. In a program that uses the library there is no list, but the totals are there.
