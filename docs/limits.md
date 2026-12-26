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

- **Indexes live in memory**, so memory grows with the data: a million documents with one extra index take 23 MB. They are also saved in the data
  folder, in a file `<number>.idx` for each collection of 10,000 documents or more, so that a start need not build them again.
- **A start still reads and checks all data**, so it takes longer as the data grows: 0.6 seconds for 3 million documents (0.9 GB, in the system's cache)
  with three extra indexes. It takes 4.5 seconds when it has to build them. That is so on the first start of another version of SandpiperDB, after
  most documents of a collection changed shortly before a crash, after a power cut or a rollback took the newest changes, and when a file is missing
  or damaged. Geo indexes are always built.
- The `.idx` files take about 40 bytes for each of those documents. They hold nothing that the data files don't, so you can delete them while the
  server is stopped and leave them out of backups. They hold values of your documents, so keep them as private as the data.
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
