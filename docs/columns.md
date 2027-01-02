# Columns: fast answers about whole collections

A query without a fitting index has to look at every document: to count those of one city, to add up a month's sales, to find the ten
highest prices. KalkiDB keeps the fields that such queries ask for side by side in memory, one column for each field. A query then reads a few megabytes
of numbers instead of all documents. With a million documents that takes about 1 to 22 ms, where MongoDB needs 280 to 830 ms
([benchmarks](benchmarks.md)).

There is nothing to set up. Columns are made when they pay off, follow every write, and never change an answer.

## What uses them

- `find` and `count` with a filter that no index serves, `updateMany` and `deleteMany` with one, and `$match` at the start of a pipeline
- `$group`, `$count` and `$sortByCount` at the start of a pipeline or after such a `$match`, also when an index finds the documents and its keys alone decide which match.
  Sums, averages, counts, minima and maxima read the columns instead of an index that finds more than about a thirtieth of the collection, unless there is a `hint`.
  Where the columns are there already and the index would be read key by key, as one that covers the query is, a 128th is enough
- `$bucket` in the same places, by a field, with boundaries that are numbers or dates
- `$group` right after an `$unwind` of a list of documents, such as the items of orders, if it only reads fields of the items and plain fields of the document beside them. The columns then have a place for each item
- `$facet` at the start of a pipeline or after such a `$match`, if each of its pipelines begins with such a `$group`, with a `$count`, or with a `$sort` and a `$limit` of up to 1,000. All of them go through the columns together, so they see the same documents. For the `$sort` only documents are read that may be among those it wants
- two `$group` in a row that count different pairs, such as customers by month: `{_id: {month: ..., customer: "$customer"}}` and then `{_id: "$_id.month", n: {$sum: 1}}`, where one field of the pair
  holds whole numbers that lie close together, in all documents of the same type. The first may have no accumulators, the second only adds up whole numbers that are the same each time, and its key takes parts of the pair as they are
- `$group` by a field of whole numbers that lie close together, such as a customer's, if a `$sort` by the `_id`, a sum, an average or a count and a `$limit` of up to 1,000 follow, or another `$group` that only looks at the counts. The groups that are not needed are never made
- a sort with a `limit`, by one field, or by one and then another
- `distinct`

`explain` shows the same plan and numbers as before.

## When a field gets one

- The collection has at least 4,096 documents and is not capped. Queries with a collation read the documents.
- A transaction, or a snapshot, uses the columns for as long as the collection is as it sees it. Once it has changed the collection itself, or others have, it reads the documents.
- Queries have read about twice as many documents for the field as the collection has: the second full scan asks for the column.
  A thread of its own makes it then, one collection after the other, and no query waits for that. The one that asked reads the documents as before, and so do others until the
  column is there. A count, a `$group` or a sort with a limit that reads the whole collection, or a `$group` that reads a large part of an index, goes over to the columns if they are ready before it has read half of the documents or keys, as they often are.
  To make columns takes about as long as one to four scans, the more fields the longer. Where no core is to spare, that thread
  rests most of the time while queries run: they take about a tenth longer then, and the columns come later. A query that would take half as long again as the rest of that work waits for it instead. So does one that is not the first to want these columns, if waiting costs it at most a quarter more: those that follow gain by it. A further batch of a cursor never makes one. Queries that an index answers count for the few documents they read,
  and sums that are taken out of the keys of an index for eight times as many documents as keys, which take about as long.
- Where more than half of the documents have an array there, the column is dropped and not tried again for 15 minutes.
- A field with more than 60,000 different strings or ids gets one for filters only. A `$group`, sort or `distinct` by it gives up making it as soon as that shows, and
  reads the documents for the next 15 minutes without another try.
- Names with numbers in them (`items.0.price`) get none, and a value inside an array (`items.price`) is looked up in the documents each time, but for the `$unwind` above. That reads the documents too if any list has something other than documents in it, or 65,535 items or more.

A write only notes which document it changed. The next query looks at those again before it uses the column, so it finds everything that was written before it.
When more than a quarter of a collection has changed, its columns are dropped, and made again if queries go on asking for them.

## Memory

- A field with up to 60,000 different values takes 2 bytes for each document, a field with more different numbers or dates 8, and one with more different
  strings or ids 4, which only help to find a value. So ten million documents take 20 to 80 MB for each field.
- A column for a field of the items takes as much for each item, and each list 6 bytes more for every document.
- Changed documents are looked at again for the fields of lists only when a query asks for these, so that updates and other queries do not wait for it.
- All columns together take at most an eighth of the machine's or container's memory, and at most a quarter of what the indexes leave. `--columnMemory <megabytes>` sets another limit, and 0 turns columns off.
- A column that nobody asks for is dropped after 15 minutes, or after 30 seconds when others need the room. One that is in use stays, and the new one has to wait.
- They are not saved: after a restart they are made anew by the first queries that need them. Data larger than memory has [files that make this quick](#data-larger-than-memory).
- What a query works out from them for its groups counts as memory of that query, like its groups.

While a query reads columns, writers to that collection wait for a few thousandths of a second at most: it reads one part after another, and lets them in between.

`db.serverStatus().kalkidb` tells how much they hold (`columnBytes`), how often queries read them (`columnReads`), and how many values came from the files below (`columnRowsFromFiles`).

## Data larger than memory

To make a column, all documents have to be read, and a hard disk needs 4 seconds for each GB of them. So once the data takes more than half of the memory, the server writes the fields of each full data
file (64 MB) into a small file beside it, `<number>.fld`. The first query for a field then reads that field alone, and the documents only where there is no such file yet.

- A thread with the lowest priority makes them, and reads data that has left memory only while nobody else waits for the disk. With `--compress` it begins when the data is compressed.
  Until at least half of the data has them, queries read the documents.
- They have fields up to two levels deep (`address.city`), but none with values over 1 KB, no whole documents or arrays, and of fields with very many different strings only what a filter needs.
  Together they take at most a tenth of the data: with the documents of our benchmark 4.6%.
- **They hold nothing that the data files don't.** Each is checked before it is used, and one that is damaged, missing or out of date only means that the documents are read. You can delete
  them while the server is stopped and leave them out of copies of a backup. They hold values of your documents, so keep them as private as the data.
- The [libraries](embedded.md) use these files but don't make any.

## When the documents are read after all

Threads can share the reading of the documents, so columns are left aside where they would not be faster:

- `$group` with more groups than a sixteenth of the documents, or more than about 131,000, and with an expression that is neither simple arithmetic on doubles nor the sum or average of a `$dateDiff` in days or less, without a time zone, and gets that many different
  values. By a field with whole numbers that lie close together, such as the ids of customers, there may be a group for every other document, up to about 262,000,
  if only sums, averages and counts are asked for. Also when the results of its expressions take more than 16 MB, or it collects much with `$push`. KalkiDB may only notice on the way. It then
  begins again with the documents, and does so from the start the next time.
- Groups, counts, sorts and `distinct` with `$sampleRate`, `$rand` or `$where` in the filter, as each document has to be asked exactly once.
- Groups, sorts and `distinct` by a field that has an array, or a value of another type than most, in any document. Filters still use its column. (Whole numbers may be among others and doubles.)
- Sharded collections, once a shard has received documents from another one.
- More than about 2,000 documents in 260,000 of which a column can't tell whether they match, because the field lies inside arrays, say. Then other clients could
  not write for too long.
- `$group` with `$first`, `$last` or `$push` when an index finds the documents, as the order matters to these.
