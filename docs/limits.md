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
- **New documents are refused when indexes fill the memory**, with code 146, instead of the system ending the server, which could then not start
  again. The limit is three quarters of the machine's or container's memory and leaves at least 128 MB of it. `--memoryLimit <megabytes>` sets
  another, and 0 turns it off. Reads, deletes and updates that need no more index memory go on. The log warns from 90% on. Only indexes and the
  table of `_id`s count, not queries, so a limit close to the machine's memory can still be too much. Changes that a secondary copies are never refused.
- **A damaged document keeps its data file.** The cleaner names it in the log and leaves the file as it is, until the document is replaced or deleted.
- **Only sorts go to disk.** A sort that needs more than 100 MB, or more than an eighth of a small machine's memory, goes on in a file without a
  name in the data folder, unless `allowDiskUse` is false. On a `mongos` router it can't. Every other stage, such as `$group`, and the results of a pipeline
  that ends in one of these stages may hold 512 MB, and all of them together a third of the machine's memory; past that the query fails.
  The memory goes back to the system about a second after the query.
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
- **There is no cache of plans**: each query is planned anew. `$planCacheStats` lists the queries that several indexes could
  serve, with the plan each gets now. `$queryStats` counts a sample of one query in a hundred, up to the first batch of each.
- **Won't be added:** FIPS mode, version 1 certificates, `tlsCertificateSelector`, and the parts of `serverStatus` that describe
  MongoDB's own storage engine and locks. The log goes to standard error, so there is no log rotation.
