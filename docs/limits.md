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
- **`$lookup` without an index** reads the other collection a few times, then holds the places of its values in memory: about 12 bytes for each
  document, 100 MB at most and less on a small machine. Past that, and after each change to that collection, it reads the collection again, so
  give the field an index if the collection is large or written to all the time. Unlike MongoDB, which goes on with what it read first, a
  `$lookup` finds what others write while the cursor is open.
- No compression of data files.
- At most 512 GB of data files.
- Without `j: true`, a power cut can lose up to the last 100 ms of writes, the same as MongoDB's own setting. A crash of the
  database alone loses nothing that was answered.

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
