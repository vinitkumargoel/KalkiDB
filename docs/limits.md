# Limits and differences from MongoDB

What to know before you move an application over. [compatibility.md](compatibility.md) counts what works, feature by feature.

## Clusters

- **Sharding is new.** It works and passes tests that kill servers while chunks move, but it had faults that lost writes until shortly before,
  and nobody has used it for real yet. [sharding.md](sharding.md) says how it works and where it differs.
- **Under writes that never pause**, moving a chunk may not finish for as long as they go on, and `reshardCollection` may fail with code 46 when chunks
  move all the time too. Neither loses data: try again when there is less to do.
- **Replica sets** work (`--replSet`, with `--keyFile` when users sign in), but a MongoDB server cannot be a member of one.
  [replication.md](replication.md) lists where they differ. After a failover, a snapshot session may be refused as too old,
  which MongoDB would go on with. [What each failure does](high-availability.md)

## Data and memory

- **Indexes live in memory**, so memory grows with the data: a million documents with one extra index take 23 MB. They are also saved in the data
  folder, in a file `<number>.idx` for each collection of 10,000 documents or 64 MB or more, so that a start need not build them again. When the data is
  larger than memory, collections from 100 documents on have such a file.
- **After a normal stop, a start takes milliseconds** however much data there is. The server leaves its indexes the way they lie in memory, and a file `start` that says
  what the data files looked like. The next start reads the parts of the indexes that somebody asks for. So the first requests wait for the disk a little more often
  than later ones, and memory grows as the indexes are used. On a disk that is slow to find things, such as a hard disk, the server reads all of the
  indexes in the background right after the start, which takes seconds. Until then writes and reads there wait longer.
  Documents with small changes that were not written whole yet (see below) are put together again first, which takes longer the more of them there are.
- **After a crash, a start reads and checks all data**, so it takes longer as the data grows: 0.6 seconds for 3 million documents (0.9 GB, in the system's cache)
  with three extra indexes. It is the same when a data file is not the one it was, as in a copy that did not keep the times of the files (`cp -a` and `rsync -a` do), and on
  a backup. It takes 4.5 seconds when it has to build the indexes. That is so on the first start of another version of KalkiDB, after
  most documents of a collection changed shortly before a crash, after a power cut or a rollback took the newest changes, and when a file is missing
  or damaged. Geo indexes are always built then.
- **On a hard disk** a start after a crash takes as long as reading all data does, about 10 seconds for each GB. When the indexes have to be built and the data is
  larger than memory, it reads the data more than once and takes about three times as long.
- **Documents that are not in memory** cost a hard disk about 10 ms each, so it finds a hundred or a few hundred of them in a second. Others need not wait
  meanwhile: reads of what is in memory and inserts go on. Inserts stay fast when `_id`s grow with time, as `ObjectId`s, counters and version 7
  UUIDs do. With random ones about one insert in 100 has to look at an old document, once there are ten million. The first range query or sort on `_id` reads the whole collection once, and again after a crash.
- The `.idx` files are compressed. Measured with a million documents they took 8 bytes for each with an index on two fields, and 10 with one on an array of four strings, and they take up to half as much again after changes. They are written while the server stops, so give it
  the time: about a second for 20 million documents on an SSD. If it is killed meanwhile, nothing is lost, and the next start is as after a crash. They and `start` hold nothing that the data files don't, so you can delete them while the
  server is stopped and leave them out of copies of a backup. The first start then builds the indexes. They hold values of your documents, so keep them as private as the data.
- All cores build the indexes, also those of a single collection. That needs memory for a moment beside what the indexes keep: opening 3 million
  documents with 3 extra indexes that were not saved took up to 390 MB instead of 209 MB on 4 cores. When too little is left, large indexes are built one after the other.
- `createIndexes` uses all cores that have nothing else to do and holds keys in memory to sort them: at most a sixteenth of the memory that is free, and never more than
  192 MB, beside the index itself. With 1 million documents that was 28 MB for a number and 116 MB for an array of strings. Collections that are capped are read by one core.
- **New documents are refused when indexes fill the memory**, with code 146, instead of the system ending the server, which could then not start
  again. The limit is three quarters of the machine's or container's memory and leaves at least 128 MB of it, or half of a machine with less than 256 MB. `--memoryLimit <megabytes>` sets
  another, and 0 turns it off. Reads, deletes and updates that need no more index memory go on. The log warns from 90% on. Only indexes and the
  table of `_id`s count, not queries, so a limit close to the machine's memory can still be too much. Changes that a secondary copies are never refused.
- **Small changes in large documents** are written without the rest of the document, from 4 KB on. It makes no difference which command or operator they come
  from. When more than a quarter of a document is new, it is written whole. So are all changes in transactions, in sharded clusters and in capped collections.
- In a replica set the other members get only what is new, too, once all of them run a version that knows this. Replacements are written whole.
- **Pre- and post-images** are not stored: the log says how to take a small change back, and what the document was made from. The files with what
  it was made from may be up to half the size of the oplog older than the oplog itself, and stay for that long. When the disk is nearly full they go, and the oldest
  changes then have no images. The same holds for what a repeated `findAndModify` is answered with. A larger change, and one of a document below 4 KB,
  brings the document before it along. In a transaction the new document is written whole, but the one before only if much of it has changed. A member that makes its
  first copy may have no images for changes made during that.
- On Linux, a document changed that way takes 4 KB of memory or a little more, up to a 32nd of the machine's in all. One that got longer or shorter, and in a
  replica set and on other systems each one that was changed, is kept in memory whole, up to an eighth of the machine's in all. When that is used up, documents are written whole, and in the background those that were changed the longest ago.
  `db.serverStatus().kalkidb` tells how many pages of 4 KB there are (`changedPages`) and how many bytes such documents take (`resizedBytes`).
- **Older versions can't open the data** once such a change was made. They say so and change nothing. `--repairTo` of this version writes a copy without such changes, which they can open.
- **Fields that whole collections are searched by take memory too**, up to an eighth of the machine's: [columns](columns.md) say when, and how to change it.
- **Vector search indexes are kept in memory:** one bit for each dimension of a vector and 12 bytes more, or about 50 in large collections. The values of their `filter` fields are kept as [columns](columns.md). They count as [indexes](search.md#search-by-meaning), and are not made when there is no room for them.
- **A damaged document keeps its data file.** The cleaner names it in the log and leaves the file as it is, until the document is replaced as a whole or deleted. Until then reading it is an error, and so is an update of some of its fields.
- **Stages that need all documents go to disk** when they outgrow their share of memory: a sort or `$sample` at 100 MB, and a `$group`, `$setWindowFields`, `$fill` or
  `$bucketAuto` at 400 MB, or any of them earlier on a small machine, at an eighth of its memory. They go on in a file without a name in the data folder, unless `allowDiskUse`
  is false. On a `mongos` router they can't.
  The file can grow larger than the data that is read. All such files together may take half of the free disk; past that a query fails with code 14031. One group still has to fit in memory.
  A window partition need not: about 24 bytes for each of its documents have to, and what the functions keep of the window. Which of several documents with equal sort values comes first
  may be another one on disk than in memory, so sort a window by something unique if that matters. Every other stage, and the results of a pipeline
  that ends in one of these stages, may hold 512 MB, and all of them together a third of the machine's memory; past that the query fails.
- **Between two stages a document may be larger than 16 MB:** up to 512 MB, as long as there is memory. One array that `$push`, `$addToSet` and their kind gather may have 100 MB, as in MongoDB.
  A text that an expression makes may have 64 MB there. Only what leaves the pipeline, to a client or a collection, has the limit of 16 MB.
  The memory goes back to the system about a second after the query.
- **`$lookup` without an index** reads the other collection a few times, then holds the places of its values in memory: about 12 bytes for each
  document, 100 MB at most and less on a small machine. Past that, and after each change to that collection, it reads the collection again, so
  give the field an index if the collection is large or written to all the time. Unlike MongoDB, which goes on with what it read first, a
  `$lookup` finds what others write while the cursor is open.
- **Replies that clients read too slowly** wait in memory, at most a sixth of the machine's (and at least 64 MB) for all clients together. Past that the
  connections of the slowest readers are closed (on a machine with less than 256 MB past a quarter of the memory), and the log names them: first who has kept the most memory for the longest time, where all
  that have waited for ten seconds count as equally slow. One client alone is never closed for this. `--replyMemory` sets another limit, in megabytes.
- **A large `$group` or `$count` uses more than one core**, up to half of the machine's for all of them together, so that short commands beside
  them keep the others. It does so when it reads a whole collection of 16,000 documents or more, and only `$match`, `$project`, `$set`, `$unset`,
  `$unwind` or `$replaceRoot` come before it. It stays on one core when an index is read, in snapshots and transactions, on capped collections, inside
  `$facet`, with JavaScript, with `$top`, `$bottom` and their kind, and once its groups go to disk.
- **Messages that clients have only sent in part** count too. When they and the running commands take more than half of what the indexes leave, further ones are closed, and the log says so.
  Long values, and lists of values for `$in`, count towards what a command holds: code 292 says that the server has too little memory left for it now.
- **Large commands share that third.** The more sorts and groups of 4 MB or more run at once, the sooner each goes to disk: they get equal parts of
  what the other commands leave, never less than 4 MB, and those that already run give some back when another one starts. With one or a few, nothing changes. When the
  indexes take more than a third of the memory, all commands together get half of what is left instead. A command that may not go to
  disk, and stages that can't, still fail when the memory is used up.
- **A document holds 16 MB at most**, as in MongoDB, and every change to one writes all of it again. [Images and websites](images-and-websites.md) says
  what that means for large files.
- **A text index lives in memory too**, and can take more than the text itself: 1.4 times as much in one test.
- **Stored files on several drives** (`--filesOn`) are out of reach while the one server that uses the drives is away, also where the drives are in other machines: [drives.md](drives.md#drives-in-other-machines).
- **Data files and stored files are compressed only with `--compress`**, apart from those of time series, and once they are full. [compression.md](compression.md) says how much it saves and what it costs.
- At most 512 GB of data files. Where the system gives a program less address space, it is less, and the log says how much at the start: 256 GB with the kernel of
  64-bit Raspberry Pi OS on a Pi 3 or 4.
- **Going back to an older version** works while the format of the data files is the same. Data files say which format and features they
  need, and a version that doesn't know them refuses to start, says so, and leaves the data as it is.
  Versions from before December 27, 2026 open older data only until a newer version has written to it. They then say that a file is not one of theirs.
- Without `j: true`, a power cut can lose up to the last 100 ms of writes, the same as MongoDB's own setting. A crash of the
  database alone loses nothing that was answered. When the disk can't keep up and a flush takes longer than 250 ms, all writes wait for the disk,
  so that a power cut takes a second or two at most and not all that has piled up. A program that uses the library has to use `j: true` for that.

- **When memory is nearly full**, big queries that cannot go to disk are refused: once the whole server has taken seven eighths of what the machine or the container has.
- **A damaged file** is noticed by a start after a crash, by a check in the background, by `validate`, by backups, by the cleaner, by the copy to a new member and by whatever reads a document to store it again
  (updates, `$out`, `$merge`, the oplog), not by each `find`. [recovery.md](recovery.md) says what to do.
  Damage in an `.idx` file is noticed when that part is needed. The server then stops and says so, and its next start builds the indexes from the documents.
- **A sort gives documents as they were when it found their order**, also those that others change or remove before they are given, as in MongoDB. For that the
  server keeps a copy of each such document in memory until the query or its cursor ends. All copies together may take a 32nd of the machine's memory (at least 8 MB,
  at most 256 MB). Past that the oldest are let go, and those documents come in their old places as they are now, or not at all if they are gone. When the order is that of an index,
  what was removed or does not match any more is left out.
- **When the disk of a replica set's member is nearly full,** the oplog gives way, however large `--oplogSize` is: its oldest segments that hold deleted or replaced
  documents go, until there is room again. The newest eighth stays, as does what other members have yet to read and what `minRetentionHours` of `replSetResizeOplog` asks for. A change stream that
  goes on from longer ago then gets `ChangeStreamHistoryLost`. So a member that is down can keep deleted documents on the disk: start it again, or remove it from the set.
- **Deletes on a full disk** go on, `deleteMany` and transactions that only delete too, until half of the spare space (128 MB, or a quarter of a small disk) is used up. If they are
  refused then, the cleaner is at work: try again after a few seconds.
- **What stays open costs disk.** A transaction or a snapshot keeps every version that has been written since it began; the space of a transaction is free a few seconds
  after it ends. A snapshot stays readable for 5 minutes (`minSnapshotHistoryWindowInSeconds`), unless that would keep more than twice the size of the oplog
  (`--oplogSize`; at least 2 GB) beside the oplog, or the disk is nearly full: the oldest snapshots go then, and a session that still reads one gets `SnapshotTooOld`. `noCursorTimeout` cursors end with their session, 30 minutes after the client last used it.
  Each read by an index in it also looks at every document that others have deleted since, or given other keys in any index.

## Crowds

What a 4-core machine with 16 GB does when far more is asked of it than it can do. Nothing here stops the server or loses a write.

- **128 commands at a time** may work for long or wait, of which 32 may use one collection. Status commands, `killOp` and those that end a
  transaction come first. Others wait until one ends, so set `maxTimeMS` on queries that users can start: it counts while they wait too.
- **Long commands take turns** once there are more than two for each core, so short ones beside them wait less. Beside 128 of the worst queries we know, a read by `_id`
  waited 1 to 6 seconds at worst.
- **Hundreds of sorts whose clients have gone** end at their next look, but can hold up others for 1 to 3 seconds.
- **While the disk stands still**, those who write wait for it, and now and then a reader whose command had just begun. With one core some of those who only read wait too, up to a quarter of all connections. New ones are answered.
- **Change streams that wait** slow each write to what they watch: 0.02 ms for 10 of them, nearly 1 ms for 100, 50 to 100 ms for 1,000. Streams whose first stage is a `$match` for values of one field, such as `{"fullDocument.channel": "c1"}` or an `$in` of up to 256, only hear of documents with such a value: 4,000 listeners to 200 channels leave room for some 400 messages a second, each in a transaction.
- **Updates of many documents go on** when their client has gone, as in MongoDB.
- **One user can't take all threads:** when others wait, users take turns, and one gets three quarters of the threads at most.
- **Set `defaultMaxTimeMS`**, for example `db.adminCommand({setClusterParameter: {defaultMaxTimeMS: {readOperations: 60000}}})`, when users can start queries of their own. There is no limit otherwise, as in MongoDB.
- **Sessions** take up to 1/32 of the memory (`maxSessions` sets a number). Beyond that, new ones are refused with code 261. They are forgotten after 30 minutes without use.
- **Users and roles** are kept in memory and in one file, which each change writes anew, so changes take longer the more there are. The users and roles of one database may take
  32 MB, `customData` included: some 50,000 ordinary users. Those of `admin` and `$external`, where keys are, have no such limit. All together may take 1 GB.
  In a replica set the members tell each other only what has changed once all users and roles take more than 256 KB and all members run a version that knows this.
  Older versions can't open the data after such a change: they say so and change nothing.
- **Who shares the doors** for files, programs and agents shares what they have: one key or user can't have all the memory there, all places for queries over files, or all file jobs that wait.
  Transactions are the exception, as in MongoDB: a user can open as many as the server allows.
- **Open cursors** have no fixed limit. Where MongoDB would keep them all, the ones that have been idle longest are ended when a command would otherwise fail for lack of memory; their clients get code 43.
- **Transactions:** `maxConcurrentMultiDocumentTransactions` is obeyed. One more is refused with an error that drivers try again.
- **Wrong passwords:** after 10 for one name from one address within a minute, each further one for that name waits 1 to 2 seconds before it is looked at, a right one too. After 30 from the
  address for any names, 2 for a name are enough. All names that have not signed in there within a day then share 10 tries a second, and after 100 they share 4. Who has signed in there waits
  less than a second, and only for wrong ones of the same name. Other addresses notice nothing of it. Behind a proxy or NAT all have one address, so give what must always get in one of its own, or [name the proxy](tunnels.md).
- **A limit on a process's memory** (`ulimit -v`, `RLIMIT_DATA`) is a poor fit: each running command reserves a stack of 16 MB and uses little of it. Use a control group, as containers do.
  The server counts them, so large queries go to disk earlier there, or end with code 292 when many run at once.
  The stacks also leave less for indexes, so new documents are refused earlier, with code 146: with 256 MB and one client that writes, once the indexes take about 90 MB.
  Below 256 MB, run few heavy queries at a time, and send no more than about 40 MB in one message.

## Safer than MongoDB, on purpose

Setups that rely on these have to say so. [security.md](security.md) has the whole picture.

- **An address other than this machine's needs `--auth`**, required client certificates, or `--noAuth`, which says that everyone may come in. MongoDB starts and warns.
- **Options that can't do anything are refused:** an empty value, TLS options without `--tlsMode`, one that is given twice under any of its names, and parameters that stand for a protection
  that KalkiDB doesn't have (`opensslCipherConfig`, `opensslCipherSuiteConfig`, `tlsWithholdClientCertificate`, `maxNumActiveUserIndexBuilds`, a `clusterAuthMode` other than `keyFile`).
- **An empty password** is refused with every way to sign in.
- **A schema's `encrypt`** only takes what a client's encryption can have made. MongoDB takes any value that carries its mark.

## Features

- **The dashboard** shows one server. It sends no alerts, no restore button and no view across a cluster, and forgets its history when the server
  restarts. [dashboard.md](dashboard.md) says what it keeps.
- **HTTP** has no change streams, and can't be used with sharded clusters. [http.md](http.md#not-yet) has the rest.
- **Files** ([files.md](files.md)) can't be used with sharded clusters, and `mongodump` doesn't have their content.
- **AI agents** need a key in a header (no OAuth yet), and can't use sharded clusters. [mcp.md](mcp.md) has the rest.
- **JavaScript** (`$where`, `$function`, `$accumulator`) runs on a small engine of our own. It has no `Proxy`, typed arrays,
  `with` or async generators, and `eval` sees global variables only. One call may take 60 seconds and 100 MB.
- **No encrypted collections (Queryable Encryption).** `createEncryptedCollection` is refused with code 6346402. The older field level encryption works: the driver does it, and the server only checks a schema's `encrypt`.
- **An index can serve a query that leaves out its first field.** With an index on `{status: 1, day: 1}` and a filter on `day` alone, MongoDB reads
  the whole collection. KalkiDB looks up the day under each status when there are few of them: at most one for every 1,024 documents, and never more
  than 1,000. `explain` then shows an `IXSCAN` with `[MinKey, MaxKey]` for `status` and the bounds of `day`, and without a sort the documents come in the
  order of that index. Collections of fewer than 1,000 documents and capped ones are read as in MongoDB. A hint of `{$natural: 1}` asks for the scan.
- **An index can serve a sort by more fields than it has.** For the first documents by `{ts: 1, _id: 1}`, an index on `ts` is read until enough are found and
  `ts` changes, and `explain` shows an `IXSCAN` below the `SORT`, where MongoDB sorts the whole collection. That needs a limit of at most 1,000, a
  collection of at least 1,000 documents, and few that share the last `ts`; in transactions and snapshots it is not done.
- **There is no cache of plans**: each query is planned anew. A sort for which one index has the order and another the matches
  tries the first for about as long as the second would take, and then changes over; `explain` tries it too. `$planCacheStats` lists the queries that several indexes could
  serve, with the plan each gets now. `$queryStats` counts a sample of one query in a hundred, up to the first batch of each.
- **Won't be added:** FIPS mode, version 1 certificates, `tlsCertificateSelector`, and the parts of `serverStatus` that describe
  MongoDB's own storage engine and locks. What is logged is [not the same](logs.md).

## Answers that differ on purpose, or hardly ever

What the applications in [`tests/apps`](../tests/apps/README.md) met and what stays as it is.

- **A window over months** that ends on the last day of a shorter month has all documents of that day. MongoDB leaves it empty for the later of two such days, as 30 and 31 January with `range: [0, 1]`.
- **`$rank` before a `$sort` by more fields** gives equal values equal ranks. MongoDB puts the two sorts together and gives them different ones.
- **`findAndModify` whose positional projection fails** (`fields: {"list.$": 1}`) changes nothing. MongoDB answers with the error and has changed the document all the same.
- **`$merge` that meets a duplicate key** has written what came before it, on both. When the duplicate is in the first batch, MongoDB stops there; KalkiDB carries out the rest of the documents it had already read.
- **An update that gives `_id` another type of number**, such as 0.0 for 0, is told in change streams with the new `_id` as `documentKey`, not with the old one.
- **Outlines with several corners at a pole** are stored and found. MongoDB refuses some of them under a 2dsphere index with code 510.
- **A `$match` on a computed field behind a `$lookup`** leaves the order of fields as the pipeline says. MongoDB computes that field first, and puts it in front.
- **A tailable `find` with `batchSize: 0`** on an empty capped collection leaves the cursor open, where MongoDB gives a finished one. `find` doesn't know `$_requestResumeToken`.
- **`$graphLookup` and `$lookup` with exactly 1,000 stages** of their own work. MongoDB adds one of its own and refuses them.
- **Through a router**, `createIndexes` has no `raw` and `commitQuorum` in its answer, `count` no `shards`, and an error in a transaction no `recoveryToken`. A `txnNumber` that is too old is an error of the command (225), not of each write.
- **The words of some errors** differ. Codes are the same but for a few that come from inside MongoDB.
