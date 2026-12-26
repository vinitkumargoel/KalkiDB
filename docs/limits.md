# Limits and differences from MongoDB

What to know before you move an application over. [compatibility.md](compatibility.md) counts what works, feature by feature.

## Clusters

- **Sharding is new.** It works and passes tests that kill servers while chunks move, but it had faults that lost writes until shortly before,
  and nobody has used it for real yet. [sharding.md](sharding.md) says how it works and where it differs.
- **Under writes that never pause**, moving a chunk may not finish for as long as they go on, and `reshardCollection` may fail with code 46 when chunks
  move all the time too. Neither loses data: try again when there is less to do.
- **Replica sets** work (`--replSet`, with `--keyFile` when users sign in), but a MongoDB server cannot be a member of one.
  [replication.md](replication.md) lists where they differ. After a failover, a snapshot session may be refused as too old,
  which MongoDB would go on with.

## Data and memory

- **Indexes live in memory** and are rebuilt at start, so start-up time and memory grow with the data. 2.5 million
  documents with one extra index took 2.1 seconds. A million of them with one extra index take 23 MB.
- **Only sorts go to disk.** A sort that needs more than 100 MB, or more than an eighth of a small machine's memory, goes on in a file without a
  name in the data folder, unless `allowDiskUse` is false. On a `mongos` router it can't. Every other stage, such as `$group`, and the results of a pipeline
  that ends in one of these stages may hold 512 MB, and all of them together a third of the machine's memory; past that the query fails.
  The memory goes back to the system about a second after the query.
- No compression of data files.
- At most 512 GB of data files.
- Without `j: true`, a power cut can lose up to the last 100 ms of writes, the same as MongoDB's own setting. A crash of the
  database alone loses nothing that was answered.

- **When memory is nearly full**, new documents and indexes are refused with code 146: once what has to stay in memory, which is indexes above all, takes 70% of what the
  machine or the container has. Reads, updates and deletes go on, and the server can start again. Big queries are refused when the whole server has taken 75%.
- **A damaged file** is noticed at a start, by `validate`, by the cleaner and by the copy to a new member, not by each read. [recovery.md](recovery.md) says what to do.
- **What stays open costs disk.** A transaction or a snapshot keeps every version that has been written since it began; the space is free a few seconds after it
  ends. `noCursorTimeout` cursors end with their session, 30 minutes after the client last used it.

## Crowds

What a 4-core machine with 16 GB does when far more is asked of it than it can do. Nothing here stops the server or loses a write.

- **128 commands at a time** may work for long or wait, of which 32 may use one collection. Status commands, `killOp` and those that end a
  transaction come first, in about 2 seconds beside 200 endless queries. Others wait until one ends, so set `maxTimeMS` on queries that users can start.
- **Hundreds of sorts whose clients have gone** end at their next look, but can hold up others for 1 to 3 seconds.
- **While the disk stands still**, a quarter of the open connections wait for it. New ones are answered.
- **Change streams that wait** slow each write to what they watch: 0.02 ms for 10 of them, nearly 1 ms for 100, 50 to 100 ms for 1,000.
- **Updates of many documents go on** when their client has gone, as in MongoDB.
- **There is no limit on open cursors and sessions.** A million idle sessions cost little, but are only forgotten after 30 minutes.
- **A limit on a process's memory** (`ulimit -v`, `RLIMIT_DATA`) is a poor fit: each running command reserves a stack of 16 MB and uses little of it. Use a control group, as containers do.
  Below 256 MB, run few heavy queries at a time.

## Features

- **The dashboard** shows one server. It has no alerts, no restore button and no view across a cluster, and forgets its history when the server
  restarts. [dashboard.md](dashboard.md) says what it keeps.
- **JavaScript** (`$where`, `$function`, `$accumulator`) runs on a small engine of our own. It has no `Proxy`, typed arrays,
  `with` or async generators, and `eval` sees global variables only. One call may take 60 seconds and 100 MB.
- **Names of collections:** a user who may list databases or collections, but not read them, can also use `$listCatalog` and `$listClusterCatalog`, for which MongoDB
  asks for more rights. They show names and options, never documents.
- **There is no cache of plans**: each query is planned anew. A sort for which one index has the order and another the matches
  tries the first for about as long as the second would take, and then changes over; `explain` tries it too. `$planCacheStats` lists the queries that several indexes could
  serve, with the plan each gets now. `$queryStats` counts a sample of one query in a hundred, up to the first batch of each.
- **Won't be added:** FIPS mode, version 1 certificates, `tlsCertificateSelector`, and the parts of `serverStatus` that describe
  MongoDB's own storage engine and locks. The log goes to standard error, so there is no log rotation.
