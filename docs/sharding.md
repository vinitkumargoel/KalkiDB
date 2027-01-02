# Sharding: how it works

Sharding is the newest part of KalkiDB. Earlier builds could lose a confirmed write when a chunk moved; those faults are fixed, and
the tests in `tests/chaos` now move thousands of chunks, under load and while servers are killed, without losing one. It has had no
real use yet, so try it beside your data before you rely on it.

A sharded cluster is one program in three parts, as in MongoDB: shards (`--shardsvr --replSet <name>`), config servers
(`--configsvr --replSet <name>`) and routers (`--configdb <name>/<host>`). A router keeps no data and needs no `--dbpath`. Shards and
config servers are ordinary replica sets, so everything in [replication.md](replication.md) holds for each of them.

    kalkidb --configsvr --replSet config --port 27019 --dbpath /data/config
    kalkidb --shardsvr --replSet a --port 27018 --dbpath /data/a
    kalkidb --configdb config/localhost:27019 --port 27017

Run `replSetInitiate` on the first two, then `sh.addShard("a/localhost:27018")` on the router. A server without these options takes
one branch per command for all of this and no memory.

## Who knows what

- **The config servers** keep the truth in the collections that MongoDB uses: `config.shards`, `databases`, `collections`, `chunks`, `tags` and
  `settings`. Only their primary changes them, one change at a time for each namespace.
- **A router** learns where a collection is when it is first asked about it, and keeps that. It says in each command which version it went by.
- **A shard** compares that version with its own idea and asks the config servers when they differ. A router that is behind gets
  `StaleConfig` and learns anew. So nobody reads or writes a document where it no longer, or not yet, belongs, and nobody has to be told of a
  change in time for it to be safe.

## Commands at a router

- A filter on the shard key goes to the shards that can have matches, everything else to all of them. Sorted answers are merged as they
  come in; `skip` and `limit` are done at the router, which asks each shard for no more than it needs. While there is
  more to skip, it asks for larger batches, of up to about 256 KB from each shard.
- **Pipelines** are cut in two: stages that look at one document at a time, `$sort`, `$limit`, `$geoNear` and the first half of `$group` run on the
  shards, the rest at the router. A `$limit` behind `$project`, `$set`, `$unset`, `$replaceRoot` or `$lookup` reaches the shards too. For a `$group` that
  only the router can do, such as one with `$push`, and for a `$bucketAuto` or a `$facet`, the shards of a sharded collection send no fields but those it
  reads. Output that may need whole documents (`$$ROOT`, `$meta`) gets them, as does a `$facet` with a branch that can give documents as they are, or one
  that ends in a `$project` when a stage before it, in the branch or ahead of the `$facet`, may compute fields.
  A sorted page with an inclusion projection gets them too: from a `find` on several shards, and from `$sort`, `$skip`, `$limit`, `$project` on a sharded
  collection, where nothing but `$match`, `$sort` and `$limit` runs on the shards and nothing but `$skip` and `$limit` stands before the `$project`. The
  shards send `_id`, what the projection reads, the fields inside which it computes others and the fields of the sort, each as a whole. Exclusions,
  `$slice`, `$elemMatch`, the positional `$`, `$$ROOT`, `$meta`, a `find` with `$near` and names that begin with `$` get whole documents.
  If one shard has all that a pipeline reads, it gets the pipeline as a whole. `explain` shows what each shard does, and under `splitPipeline` what goes to them and what is left to the router. `$out`, `$merge`, `$lookup`, `$graphLookup` and `$unionWith` reach any collection, sharded or not.
  A `$lookup` at the router asks the shards for each document, but only once in a batch for documents with the same key and the same `let` variables.
  It keeps up to 1 MB of answers for this; when they are more, it starts over. So what others write while a batch is made may be missed for a key that came
  before, never for longer than that batch. A pipeline or view with `$rand`, `$sample`, scripts or statistics is asked for every document.
  A `$graphLookup` keeps answers in the same way, for each list of links that documents follow at one level.
  What `$meta` knows of a document (its text score, its distance) comes along from the shard when a stage at the router asks for it. The scripts of a `mapReduce`
  run at the router.
- A **write** without the shard key that is for one document looks for it first and then changes it where it was found. When a change of its shard key gives
  a document to another shard, it is deleted here and inserted there in one transaction.
- A **`bulkWrite`** for which only errors are listed (`errorsOnly`, as drivers ask unless told otherwise, or `w: 0`) sends neighbouring updates or deletes of one
  collection together. Those for many documents, by a pipeline or with a collation go one at a time, and so do all others.
- **Rights** are checked at the router, with the users and roles that the config servers keep. Shards trust the router, which signs in with the key file.
- **Secondaries** answer once they have got as far as the moves that the router knows of, so a read with `readPreference: "secondary"` leaves out the same documents as one at the primary.
- **Addresses:** routers, shards and config servers follow each other's members as these change, and write down where they are. So a set can get new servers one by one, and a later restart finds them. A command that a
  new primary can't have got yet is not sent twice: it gets an error that drivers know as one to try again.
- **Past the router:** at a shard itself, a user needs the right `issueDirectShardOperations` (the role `directShardOperations`) for everything that reads or changes data, or gets code 13.
  Such commands don't know which chunks are where, so they miss documents and see ones that are being moved.
- **Config servers that can't be reached:** a router goes on for half a minute with the users and roles that it knows. Then it refuses everybody until it hears of
  them again, because somebody may have lost their rights since.
- **A shard's own first user** has to be made before `addShard`. Once it belongs to a cluster, the exception for the same machine is over, because others may be users of the cluster.

## Moving a chunk

1. The config servers note the change and tell both shards.
2. The new shard copies the documents, then follows the changes: it asks for each document that changed again. What it has is nobody's yet, so it
   leaves it out of every answer.
3. When little is left, writes to the chunk are held back at the old shard, the last changes and the records of retryable writes come over, and then reads
   are held back as well.
4. The config servers commit, and everyone goes on with the new version.
5. The old shard deletes its copy after `orphanCleanupDelaySecs`, and not before the queries that began earlier have ended. What waits to be
   deleted is noted with the collection's id, so a new name changes nothing about it. A member that hung and could not say what it was reading ends
   such queries (175 QueryPlanKilled) once it hears of the deletes.

If anyone in this fails, the change is undone simply because it was not committed: who takes over asks, and clears away what was copied. A shard key is
changed in the same way (`reshardCollection`), with the copies going to a new collection that then takes the name.

What was decided about whole collections (a new shard key, a new name, a drop) is noted by the config servers in the same commit, and then carried out on every
shard. If a shard can't be reached for that, whoever is primary goes on trying. Nothing else changes the collection before it is done, as that shard still
has the old one under the name.

A new sharded collection begins with a chunk for each of its **zones**, on a shard of that zone. `reshardCollection` for a collection with zones wants the `zones` for the new key, as in MongoDB,
and a refused one leaves nothing behind. The last index that a shard key needs can't be dropped or hidden.
When somebody changes the indexes or options of a collection while it is copied for a new shard key or to another shard, that is refused or begins again, as the copy would lack them.

The **balancer** is a thread at the primary of the config servers. It empties shards that are to be removed (`removeShard` is done only when no transaction needs that shard any more; for an empty shard whose members are all gone for good there is `lost: true`, which goes on without asking it), brings chunks to the shards of their zones,
and evens out sizes. `balancerStart`, `balancerStop`, the active window and the chunk size work as in MongoDB.

## One moment on all shards

- Every message carries the newest cluster time its sender knows, clients included. So all clocks are at least as far as what anyone has seen.
- **Transactions** open on a shard with the first statement that goes there. A `snapshot` transaction reads at one time everywhere.
- A transaction with another read concern sees each shard as it is when it gets there. So a shard refuses it (272 MigrationConflict, to be tried again) when
  something came there after the transaction began: it may have read the same document elsewhere, before others changed it.
- When a transaction wrote on several shards, one of them sees it through (two-phase commit). The others promise, which their majority has on disk. Then the
  one in charge writes down that it is committed, and at which time. That note alone decides. A shard that promised and hears nothing asks; without a note
  the answer is no, for good.
- A read at a time for which there is a promise waits until it is known what came of it, so a transaction appears on all shards at once.
- **Snapshot reads** of a chunk that has moved since go to the shard that had it at that time. A collection that has been resharded, dropped, renamed or moved as a whole since can't be read at the earlier time: the read fails with 246 or 272, and a driver runs the transaction again.
- **Change streams** each keep a connection to every shard. All together take half of the files that a router may open at most, and those of one user half of that; idle ones end first, and then a new one is refused (264). Raise `ulimit -n`
  for more. They follow every shard and the list of shards, and give events in the order of their times. An event waits until no shard can have an earlier
  one; a shard where nothing happens is asked to let its clock go on, which takes an empty entry in its oplog, one in 10 ms at most. For
  `fullDocument: "updateLookup"` the router asks for the documents of up to 256 updates at once.

## Updating a cluster

Config servers first, then the shards, then the routers: a new router asks shards for sums and samples in a form that older ones don't know. In each shard update the secondaries, step down, and update the last one.
Stop the balancer before (`sh.stopBalancer()`), and start it again once all is done. Programs that change several shards in one transaction had better pause until the primary of each shard is a new one.
Don't move chunks, collections or databases by hand in the meantime either. With TLS, look at the [files of authorities](security.md) first.

## What must always hold

1. A document that a write was confirmed for is found by every later read, through any router, whatever moves.
2. A document is counted once, also while its chunk moves and while copies wait to be deleted.
3. A copy is deleted only when the config servers have confirmed that the chunk belongs to another shard.
4. A transaction over several shards is committed on all of them or on none, through crashes and changes of primary.
5. A repeated retryable write is done once, also when its document has moved in between.

`tests/chaos/run.py --only pieces,shards,after-their-piece,repeats-whose` checks these while shards, config servers and routers are killed and lose power.

`--only cluster-comes-back` restores such a cluster from [its backups](backups.md#a-sharded-cluster) to moments in the middle of all this.

## Not the same as MongoDB

- A cluster cannot mix `mongod` or `mongos` with kalkidb.
- `configureQueryAnalyzer` is refused: no samples of queries are kept, so that they cost nothing. `analyzeShardKey` judges a key by the documents, and says
  nothing about reads and writes.
- `defragmentCollection` in `configureCollectionBalancing` is refused: chunks cost nothing here, so there is nothing to gain.
- A time series can't be sharded, and `reshardCollection` doesn't know `presetReshardedChunks`.
- Unknown options of sharding commands are refused. MongoDB ignores some of them.
- Commands about one replica set (`replSetGetStatus`, `fsync`, `createBackup`, `compact`, `profile`) are refused at a router: send them to the shard.
- The events of sharding commands that `showExpandedEvents` adds (`shardCollection`, `refineCollectionShardKey`, `reshardCollection`) are not in change streams.
- A document that gets a new shard key and so goes to another shard is two events in a change stream, a delete and an insert, with the same time. Which comes
  first depends on the two shards. Whoever keeps a copy by `_id` should look the document up when such a delete comes, or ask for `fullDocument: "updateLookup"`.
- A document with a MaxKey in every field of its shard key was not moved along by versions up to 0.1.71. It stays on the shard where it was, and no query finds it.
  Stop the balancer during an [upgrade](#updating-a-cluster). Later versions leave such a document alone, say so in the log, and show it again once `moveChunk` has brought the last chunk back to that shard.
- Until the old shard has deleted its copy, an `_id` that was deleted meanwhile can't be inserted there again with a shard key of that shard (11000), as in MongoDB.
  A shorter `orphanCleanupDelaySecs` ends that sooner.
- A cursor that a killed router left behind stays open for ten minutes, as in MongoDB. Until then a move back of the same chunk gives up after
  10 seconds (error 262) and has to be tried again.
