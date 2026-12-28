# Columns: fast answers about whole collections

A query without a fitting index has to look at every document: to count those of one city, to add up a month's sales, to find the ten
highest prices. KalkiDB keeps the fields that such queries ask for side by side in memory, one column for each field. A query then reads a few megabytes
of numbers instead of all documents. With a million documents that takes about 1 to 5 ms, where MongoDB needs 200 to 600 ms
([benchmarks](benchmarks.md)).

There is nothing to set up. Columns are made when they pay off, follow every write, and never change an answer.

## What uses them

- `find` and `count` with a filter that no index serves, `updateMany` and `deleteMany` with one, and `$match` at the start of a pipeline
- `$group`, `$count` and `$sortByCount` at the start of a pipeline or after such a `$match`, also when an index finds the documents and its keys alone decide which match.
  Sums, averages, counts, minima and maxima read the columns instead of an index that finds more than about a thirtieth of the collection, unless there is a `hint`
- a sort with a `limit`, by one field, or by one and then another
- `distinct`

`explain` shows the same plan and numbers as before.

## When a field gets one

- The collection has at least 4,096 documents and is not capped. Transactions and queries with a collation read the documents.
- Queries have read about twice as many documents for the field as the collection has: the second full scan makes the column. That query takes longer
  than the others, about as long as a scan without one. Queries that an index answers count for the few documents they read.
- Names with numbers in them (`items.0.price`) get none, and a value inside an array (`items.price`) is looked up in the documents each time.

A write only notes which document it changed. The next query looks at those again before it uses the column, so it finds everything that was written before it.
When more than a quarter of a collection has changed, its columns are dropped, and made again if queries go on asking for them.

## Memory

- A field with up to 60,000 different values takes 2 bytes for each document, a field with more different numbers or dates 8, and one with more different
  strings or ids 4, which only help to find a value. So ten million documents take 20 to 80 MB for each field.
- All columns together take at most an eighth of the machine's or container's memory, and at most a quarter of what the indexes leave. `--columnMemory <megabytes>` sets another limit, and 0 turns columns off.
- A column that nobody asks for is dropped after 15 minutes, or after 30 seconds when others need the room. One that is in use stays, and the new one has to wait.
- They are not saved: after a restart they are made anew by the first queries that need them.

`db.serverStatus().kalkidb` tells how much they hold (`columnBytes`) and how often queries read them (`columnReads`).

## When the documents are read after all

- More groups or combinations of values than about a million, or an expression whose results take more than 16 MB: the documents count the memory for that, and can go on on disk.
- More than about 2,000 documents in 260,000 of which a column can't tell whether they match, because the field lies inside arrays, say. Then other clients could
  not write for too long.
- `$group` with `$first`, `$last` or `$push` when an index finds the documents, as the order matters to these.
