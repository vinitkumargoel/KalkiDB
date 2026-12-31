---
title: Performance
description: Find out why something is slow, speed up reports, save disk space and plan memory.
group: Run it
order: 45
---

## Why was it slow?

The server keeps the last 200 operations that took 100 ms or longer, and says what each one waited for. The dashboard shows them under **Slow queries**, with a proposal for an index. In the shell:

```js title="shell"
db.adminCommand({ serverStatus: 1, slowOperations: 1 }).slowOperations     // the newest first
db.adminCommand({ serverStatus: 1 }).kalkidb.waits                         // all waits since the start
db.adminCommand({ currentOp: 1, waitingFor: { $exists: true } })           // who waits right now
db.setProfilingLevel(0, { slowms: 20 })                                    // keep those from 20 ms on
```

| It waited for | Look at |
| --- | --- |
| nothing: it ran all the time | the plan. `COLLSCAN` means that [an index](indexes.md) may help |
| `collectionLock` | the command named in `by`, often a large delete or update |
| `transaction` | a transaction that stays open too long |
| `diskRead` | data that doesn't fit in memory |
| `diskFlush` | a slow disk, with writes that ask for `j: true` |
| `otherMembers` | a slow member of the replica set |
| `freeThread` | too many long commands at once |
| `catalogLock`, `fsyncLock`, `chunkMigration` | collections being changed, `fsyncUnlock`, data that moves between shards |

## Make it fast

1. **Give queries an index** that has the fields of the filter and of the sort.
2. **Ask for less:** a projection, and always a `limit`.
3. **Send many writes together** with `insertMany` or `bulkWrite`.
4. **Work with several connections.** KalkiDB's lead over MongoDB is largest under load. A single Node.js process needs [another client](node-clients.md) for that.
5. **Set `maxTimeMS`** for queries that users can start, so that one of them can't hold up the others.

## Queries over a whole collection

Reports often have no fitting index: sums over a month, counts by city, the ten highest prices. For these the server keeps the fields that are asked for side by side in memory, as columns. There is nothing to set up. The second full scan of a field makes its column, every write is taken into account, and answers never change.

They serve filters, `$group`, `$count`, `$sortByCount`, `$bucket`, `$facet`, `distinct` and sorts with a limit, in collections from 4,096 documents on.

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

Indexes may take three quarters of the machine's or container's memory. `--memoryLimit <megabytes>` sets another limit. Give a container 512 MB or more.

## Save disk space

```bash
kalkidb --dbpath /data --compress
```

Ordinary documents then take a ninth to a third of the space. The server compresses data files in the background once they are full, and those that are there already too. Reads stay about as fast while what is in use fits in memory, and become slower beyond that.

- [Time series](collections.md#time-series) are compressed without the option.
- PDFs and text in [file storage](files.md) become smaller too, photos don't.
- Versions of KalkiDB that don't know this form can't open the files.

```js title="shell"
db.serverStatus().kalkidb.bytesCompressed
```

## On a small server

1 core and 1 GB are enough for millions of documents. Leave `--threads` alone, count your indexes, and set a memory limit if your application runs beside it.
