---
title: Performance
description: "Find slow queries and add the right index, speed up reports, plan memory and save disk space for documents and files."
seo: "Fix slow queries and plan memory | KalkiDB"
group: Run it
order: 45
---

## What to expect

Measured side by side with MongoDB 9.0.9 on one machine, with 1 million documents:

| Work | KalkiDB | MongoDB |
| --- | ---: | ---: |
| Reads by id a second, 64 connections | 330,600 | 49,400 |
| Indexed queries a second | 176,300 | 24,200 |
| Inserts a second | 279,700 | 37,700 |
| Own memory, documents loaded | 12 MB | 598 MB |

The gain shows under load; with one connection it is about 2 times. [How it was measured, and all the figures](/numbers)

## Why was it slow?

The server keeps the last 200 operations that took 100 ms or longer, and says what each one waited for. The dashboard shows them under **Slow queries**, with a proposal for an index. `--slowms <n>` changes what counts as slow. In the shell (with `--auth`, sign in as a user with the role `clusterMonitor` or `root`):

```js title="shell"
db.adminCommand({ serverStatus: 1, slowOperations: 1 }).slowOperations     // the newest first
db.adminCommand({ serverStatus: 1 }).kalkidb.waits                         // all waits since the start
db.adminCommand({ currentOp: 1, waitingFor: { $exists: true } })           // who waits right now
db.setProfilingLevel(0, { slowms: 20 })                                    // keep those from 20 ms on
```

To see how one query runs, add `.explain("executionStats")`. `COLLSCAN` means that every document was read, `IXSCAN` that an index was used:

```js title="shell"
db.orders.insertOne({ city: "Pune" })
db.orders.find({ city: "Pune" }).explain("executionStats").queryPlanner.winningPlan     // stage: 'COLLSCAN'
db.orders.createIndex({ city: 1 })                                                     // city_1
db.orders.find({ city: "Pune" }).explain("executionStats").queryPlanner.winningPlan     // FETCH, fed by an IXSCAN
```

Then read what the slow operation waited for:

| It waited for | Look at |
| --- | --- |
| nothing: it ran all the time | the plan. `COLLSCAN` means that [an index](indexes.md) may help |
| `collectionLock` | the command named in `by`, often a large delete or update |
| `transaction` | a transaction that stays open too long |
| `diskRead` | data that doesn't fit in memory |
| `diskFlush` | a slow disk, with writes that ask for `j: true` |
| `otherMembers` | a slow member of the replica set |
| `freeThread` | 128 long commands running already |
| `catalogLock`, `fsyncLock`, `chunkMigration` | collections being changed, `fsyncUnlock`, data that moves between shards |

The server's own work, such as cleaning old files, expiring documents and building indexes, is in `serverStatus().kalkidb.internalWork`, with the longest run and its time. Compare it with when something was slow.

## Speed up slow queries

1. **Give queries an index** that has the fields of the filter and of the sort.
2. **Ask for less:** a projection, and always a `limit`.
3. **Send many writes together** with `insertMany` or `bulkWrite`.
4. **Work with several connections.** KalkiDB's lead over MongoDB is largest under load. A single Node.js process needs [another client](node-clients.md) for that.
5. **Set `maxTimeMS`** for queries that users can start, so that one of them can't hold up the others.

## Queries over a whole collection

Reports often have no fitting index: sums over a month, counts by city, the ten highest prices. For these the server keeps the fields that are asked for side by side in memory, as columns. There is nothing to set up. The second full scan of a field makes its column, every write is taken into account, and answers never change.

They serve filters, `$group`, `$count`, `$sortByCount`, `$bucket`, `$facet`, `distinct` and sorts with a limit, in collections from 4,096 documents on.

- A count or group that is still reading goes over to the column, if that is ready before half is read.
- A column nobody asks for is dropped after 15 minutes, and none are saved across a restart.
- Data larger than memory gets small field files beside the data, so that the first query reads one field, not every document.
- A field takes 2 to 8 bytes for each document.
- All columns together take at most an eighth of the memory. `--columnMemory <megabytes>` sets another limit, and 0 turns them off.
- Fields inside arrays mostly get none.

```js title="shell"
db.serverStatus().kalkidb.columnReads
```

## Plan the memory

| What | Takes |
| --- | --- |
| Each document | about 10 bytes, for its `_id` |
| Each index on it | 13 bytes more, or 25 for text such as a name |
| Columns | up to an eighth of the memory |
| Documents | none that must be there. The system keeps the ones in use in its cache |
| Each [stored file](files.md) | about 140 bytes, however large it is |

Indexes may take three quarters of the machine's or container's memory. `--memoryLimit <megabytes>` sets another limit. Give a container 512 MB or more.

## Save disk space

```bash
kalkidb --dbpath /data --compress
```

Ordinary documents then take a ninth to a third of the space. In one test, a million documents of 291 bytes went from 319 MB to 63 MB. The server compresses data files in the background once they are full, and those that are there already too. Reads stay about as fast while what is in use fits in memory, and become slower beyond that.

- [Time series](collections.md#time-series) are compressed without the option.
- PDFs and text in [file storage](files.md) become smaller too, and parts that many files share, such as a logo, are kept once. Photos don't shrink.
- On Linux, `--no-compress` keeps time series uncompressed as well.
- Versions of KalkiDB that don't know this form can't open the files.

```js title="shell"
db.serverStatus().kalkidb.bytesCompressed
```

## Run it on a small server

1 core and 1 GB are enough for millions of documents.

- Leave `--threads` alone. Four event loops take turns on one core, so a disk that stalls doesn't silence every client.
- Count your indexes: they must fit in memory. With 1 GB, about 655 MB may go to them.
- Set a memory limit if your application runs beside it in containers.
- Set `j: true` on writes that must survive a power cut.
