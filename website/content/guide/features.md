---
title: Every feature
description: "Every command, operator, aggregation stage and index type of this MongoDB-compatible database, and its S3 file features."
seo: "All commands, operators and S3 features | KalkiDB"
---

KalkiDB is one server, written in Rust, with a MongoDB-compatible database and S3-compatible file storage. This lists what it can do, by name. Features that MongoDB has work as its [documentation](https://www.mongodb.com/docs/manual/) says, apart from [a few differences](limits.md#small-differences).

## What KalkiDB adds to MongoDB

These have no counterpart in a MongoDB server.

| Feature | Turn it on with | Guide |
| --- | --- | --- |
| Dashboard in the browser | on by itself | [Dashboard](dashboard.md) |
| Operations on the command line, in JSON | `kalkidb find` and 22 more | [Command line](command-line.md) |
| Shell inside the program | `kalkidb shell` | [The shell](shell.md) |
| AI agents, with approvals and hidden fields | `--mcp` | [AI agents](ai-agents.md) |
| HTTP API with a key for each program | `--http` | [HTTP API](http-api.md) |
| File storage with S3's protocol | `--s3` | [Files](files.md) |
| The same files over SFTP | `--sftp` | [SFTP](files.md#use-sftp-filezilla-and-scp) |
| Versions, rules, tags, websites, events and live copies for files | settings of a bucket | [Bucket settings](file-buckets.md) |
| Cheaper storage for old files | rules move them to S3, Google or Azure, and they are read as before | [Cheaper storage](file-buckets.md#move-old-files-to-cheaper-storage) |
| Jobs for many files | copy or delete them at once, on the server | [Jobs](file-buckets.md#copy-or-delete-many-files-at-once) |
| Backup of every change, to a disk or to S3, encrypted | `--backupTo` | [Backups](backups.md) |
| Going back to any moment | `kalkidb restore --before` | [Undo a mistake](backups.md#undo-a-mistake) |
| Copy of the running database | `createBackup` | [A copy by hand](backups.md#a-copy-by-hand) |
| Columns for reports, without setup | on by itself | [Performance](performance.md#queries-over-a-whole-collection) |
| What each slow operation waited for | on by itself | [Performance](performance.md#why-was-it-slow) |
| Compression in the background | `--compress` | [Performance](performance.md#save-disk-space) |
| Repair of damaged data | `--repairTo` | [Damaged files](recovery.md#damaged-files) |
| Logs without values of documents | `kalkidb logs` | [Monitoring](monitoring.md) |
| Libraries for Python, Node.js, Rust and C | the packages | [Embedded](embedded.md) |
| Faster clients for Node.js and Mongoose | the packages | [Node.js](node-clients.md) |
| HTTP client for Cloudflare Workers and other JavaScript runtimes | the package | [HTTP API](http-api.md) |
| A Docker image, packages for Linux, and downloads | | [Install](install.md) |

Sharding works as in MongoDB, with shards, config servers, routers, zones and resharding. [Sharding](sharding.md)

## S3 file storage

Turn it on with `--auth --s3 31017`. It is new, from the end of December 2026, and not available in a sharded cluster. [Store files](files.md) · [What of S3 works](s3-compatibility.md)

Put, get, head and delete · Copy and rename · Parts of a file (Range) · Multipart uploads · Lists by prefix and delimiter · Signature version 4 · Signed links · HTML form uploads · Conditional requests (If-Match, If-None-Match) · Checksums: MD5, CRC32, CRC32C, CRC64NVME, SHA-1, SHA-256, SHA-512 · Versions · Tags · CORS · Public files · Bucket quotas · Access keys for each bucket · Access rights by folder, action and condition, for keys, users and groups

There, but only in part of what Amazon's S3 does: lifecycle rules, bucket policies, static websites, access lists (only `private`), replication to other servers and notifications of events to a web address.

## AI agents over MCP

Turn it on with `--auth --mcp 29017`. [Connect an agent](ai-agents.md) · [Permissions](agent-permissions.md) · [What each tool does](mcp-tools.md)

The tools: `list_collections` `describe_collection` `find` `aggregate` `explain` `server_health` `slow_queries` `running_operations` `suggest_indexes` `read_log` `insert_documents` `update_documents` `delete_documents` `create_collection` `create_index` `drop` `check_approval`

A key for each agent · Access to single collections · Hidden fields · Approval before a change · A record of every change, with the documents before and after · Limits for time, size and calls · Keys that end on a day · Limits to some addresses · Pause one agent or all

## HTTP API

Turn it on with `--auth --http 30017`. [HTTP API](http-api.md)

Any command as JSON, at `/v1/command` · Up to 100 commands in one request, at `/v1/batch`, also as a transaction · A check that needs no key, at `/v1/health` · A key for each program, for single collections, to read, write or manage · Limits for each key · The nine actions of the former Atlas Data API · A package for JavaScript

## Operations on the command line

One command each, with JSON in and out. [Command line](command-line.md)

`status` `databases` `collections` `describe` `indexes` `find` `count` `distinct` `aggregate` `explain` `watch` `insert` `update` `replace` `delete` `create` `create-index` `drop-index` `rename` `drop` `drop-database` `run` `batch`

`kalkidb backup`, `kalkidb restore` and `kalkidb logs` need no running server, and `kalkidb shell` is a prompt.

## Reading and writing documents

The commands behind every driver's methods. [Work with documents](documents.md)

`find` `insert` `update` `delete` `findAndModify` `aggregate` `count` `distinct` `getMore` `killCursors` `bulkWrite` `mapReduce` `explain`

## Other database commands

For collections, indexes, the server and replica sets. Run them with `db.runCommand({ … })`, `db.adminCommand({ … })` or `kalkidb run`.

`buildInfo` `hello` `isMaster` `ping` `whatsmyuri` `connectionStatus` `collMod` `collStats` `dbStats` `dataSize` `create` `drop` `dropDatabase` `createIndexes` `dropIndexes` `listCollections` `listIndexes` `listDatabases` `listCommands` `renameCollection` `validate` `compact` `reIndex` `convertToCapped` `cloneCollectionAsCapped` `dbHash` `currentOp` `killOp` `serverStatus` `top` `hostInfo` `getLog` `getCmdLineOpts` `connPoolStats` `dropConnections` `features` `lockInfo` `filemd5` `fsync` `fsyncUnlock` `profile` `getParameter` `setParameter` `logRotate` `setFeatureCompatibilityVersion` `planCacheClear` `planCacheSetFilter` `planCacheListFilters` `planCacheClearFilters` `setQuerySettings` `removeQuerySettings` `getDefaultRWConcern` `setDefaultRWConcern` `getClusterParameter` `setClusterParameter` `setUserWriteBlockMode` `autoCompact` `validateDBMetadata` `dbCheck` `rotateCertificates` `applyOps` `startSession` `endSessions` `refreshSessions` `killSessions` `killAllSessions` `killAllSessionsByPattern` `replSetGetStatus` `replSetGetConfig` `replSetFreeze` `replSetResizeOplog` `replSetInitiate` `replSetReconfig` `replSetStepDown` `replSetMaintenance` `replSetSyncFrom` `replSetAbortPrimaryCatchUp` `replSetStepUp` `appendOplogNote` `shutdown`

## KalkiDB's own commands

| Command | |
| --- | --- |
| `createBackup` | a [copy of the running database](backups.md#a-copy-by-hand) |
| `manageApiKeys` | keys for the [HTTP API](http-api.md) |
| `manageS3Keys` | keys for [file storage](files.md) |
| `manageFileEvents` | [tell a program of new files](file-buckets.md#tell-a-program-of-new-files) |
| `manageFileTargets` | [send events to Kafka, Redis, PostgreSQL or RabbitMQ](file-buckets.md#send-events-to-kafka-redis-postgresql-or-rabbitmq) |
| `manageBucketCopies` | [keep a copy of a bucket on another server](file-buckets.md#keep-a-copy-on-another-server) |
| `manageFileFunctions` | services that [change files as they are read](files.md) |
| `filesStatus` | how [file storage](files.md) is doing |

## Transactions and sign-in commands

`commitTransaction` `abortTransaction` `saslStart` `saslContinue` `authenticate` `logout`

## Sharding commands

At a router. [Sharding](sharding.md)

`addShard` `removeShard` `listShards` `getShardMap` `enableSharding` `shardCollection` `reshardCollection` `refineCollectionShardKey` `analyzeShardKey` `unshardCollection` `moveCollection` `movePrimary` `split` `mergeChunks` `mergeAllChunksOnShard` `moveChunk` `moveRange` `clearJumboFlag` `addShardToZone` `removeShardFromZone` `updateZoneKeyRange` `balancerStart` `balancerStop` `balancerStatus` `balancerCollectionStatus` `configureCollectionBalancing` `checkMetadataConsistency` `flushRouterConfig` `getShardVersion`

At a shard: `shardingState`

## Query and projection operators

For filters in `find`, `update` and `$match`. [How to use them](documents.md#query-operators)

`$eq` `$ne` `$gt` `$gte` `$lt` `$lte` `$in` `$nin` `$and` `$or` `$nor` `$not` `$exists` `$type` `$expr` `$jsonSchema` `$mod` `$regex` `$text` `$where` `$comment` `$all` `$elemMatch` `$size` `$bitsAllClear` `$bitsAllSet` `$bitsAnyClear` `$bitsAnySet` `$sampleRate` `$geoWithin` `$geoIntersects` `$near` `$nearSphere` `$ (projection)` `$elemMatch (projection)` `$slice (projection)` `$meta (projection)`

Shapes and distances for places: `$geometry` `$box` `$polygon` `$center` `$centerSphere` `$minDistance` `$maxDistance`. Filters that fit every document or none: `$alwaysTrue` `$alwaysFalse`.

## Update operators

[How to use them](documents.md#update-operators)

`$currentDate` `$inc` `$mul` `$min` `$max` `$rename` `$set` `$unset` `$setOnInsert` `$ (positional)` `$[] (all elements)` `$[name] (filtered)` `$addToSet` `$pop` `$pull` `$pullAll` `$push` `$each` `$position` `$slice` `$sort` `$bit` `Update with a pipeline`

## Aggregation stages

[Aggregation](aggregation.md)

`$addFields` `$set` `$unset` `$bucket` `$bucketAuto` `$count` `$facet` `$densify` `$fill` `$documents` `$geoNear` `$graphLookup` `$group` `$indexStats` `$collStats` `$planCacheStats` `$limit` `$skip` `$match` `$sort` `$sortByCount` `$lookup` `$out` `$merge` `$project` `$redact` `$replaceRoot` `$replaceWith` `$sample` `$setWindowFields` `$unionWith` `$unwind` `$currentOp` `$listLocalSessions` `$listSessions` `$listClusterCatalog` `$querySettings` `$queryStats` `$changeStream` `$changeStreamSplitLargeEvent` `$rankFusion` `$score` `$scoreFusion`

Two more, for administrators: `$listCatalog`, and `$shardedDataDistribution` at a router.

## Accumulators

For `$group`.

`$sum` `$avg` `$min` `$max` `$count` `$first` `$last` `$push` `$addToSet` `$setUnion` `$concatArrays` `$mergeObjects` `$stdDevPop` `$stdDevSamp` `$top` `$topN` `$bottom` `$bottomN` `$firstN` `$lastN` `$minN` `$maxN` `$median` `$percentile` `$accumulator`

## Window functions

For [`$setWindowFields`](aggregation.md#running-totals-and-ranks).

`$sum` `$avg` `$min` `$max` `$push` `$first` `$last` `$stdDevPop` `$stdDevSamp` `$count` `$covariancePop` `$covarianceSamp` `$addToSet` `$setUnion` `$concatArrays` `$mergeObjects` `$rank` `$denseRank` `$documentNumber` `$shift` `$derivative` `$integral` `$expMovingAvg` `$locf` `$linearFill` `$minMaxScaler` `$top` `$topN` `$bottom` `$bottomN` `$firstN` `$lastN` `$minN` `$maxN` `$median` `$percentile`

## Expression operators

For calculating inside [aggregation](aggregation.md#expressions), `$expr` and updates with a pipeline.

`$abs` `$add` `$subtract` `$multiply` `$divide` `$mod` `$ceil` `$floor` `$round` `$trunc` `$exp` `$ln` `$log` `$log10` `$pow` `$sqrt` `$sigmoid` `$sin` `$cos` `$tan` `$asin` `$acos` `$atan` `$sinh` `$cosh` `$tanh` `$asinh` `$atanh` `$degreesToRadians` `$radiansToDegrees` `$acosh` `$atan2` `$rand` `$bitAnd` `$bitOr` `$bitXor` `$bitNot` `$and` `$or` `$not` `$cmp` `$eq` `$ne` `$gt` `$gte` `$lt` `$lte` `$cond` `$ifNull` `$switch` `$arrayElemAt` `$arrayToObject` `$objectToArray` `$concatArrays` `$filter` `$in` `$indexOfArray` `$isArray` `$map` `$range` `$reduce` `$reverseArray` `$size` `$slice` `$sortArray` `$zip` `$firstN` `$lastN` `$minN` `$maxN` `$first` `$last` `$sum` `$avg` `$min` `$max` `$stdDevPop` `$stdDevSamp` `$median` `$percentile` `$top` `$topN` `$bottom` `$bottomN` `$setDifference` `$setEquals` `$setIntersection` `$setIsSubset` `$setUnion` `$allElementsTrue` `$anyElementTrue` `$concat` `$split` `$strLenBytes` `$strLenCP` `$strcasecmp` `$substr` `$substrBytes` `$substrCP` `$toLower` `$toUpper` `$indexOfBytes` `$indexOfCP` `$trim` `$ltrim` `$rtrim` `$replaceOne` `$replaceAll` `$regexFind` `$regexFindAll` `$regexMatch` `$dateAdd` `$dateSubtract` `$dateDiff` `$dateTrunc` `$dateFromParts` `$dateToParts` `$dateFromString` `$dateToString` `$year` `$month` `$week` `$dayOfMonth` `$dayOfWeek` `$dayOfYear` `$hour` `$minute` `$second` `$millisecond` `$isoDayOfWeek` `$isoWeek` `$isoWeekYear` `$tsSecond` `$tsIncrement` `$convert` `$toBool` `$toDate` `$toDecimal` `$toDouble` `$toInt` `$toLong` `$toObjectId` `$toString` `$toUUID` `$toArray` `$toObject` `$type` `$isNumber` `$subtype` `$bsonSize` `$binarySize` `$serializeEJSON` `$deserializeEJSON` `$getField` `$setField` `$unsetField` `$mergeObjects` `$let` `$literal` `$meta` `$function` `$toHashedIndexKey` `$hash` `$hexHash` `$similarityCosine` `$similarityDotProduct` `$similarityEuclidean` `$createObjectId` `$createUUID` `$currentDate`

## Aggregation variables

Ready-made values inside expressions.

`$$ROOT` `$$CURRENT` `$$REMOVE` `$$KEEP, $$DESCEND, $$PRUNE` `$$NOW` `$$CLUSTER_TIME` `$$USER_ROLES`

## Index types and options

[Indexes](indexes.md)

Single field · Compound · Multikey (arrays) · Hashed · Wildcard · Compound wildcard · Text · 2dsphere · 2d · Unique · Sparse · Partial · Hidden · Collation · Expiring (TTL) · prepareUnique · One index for each part of $or · Covered queries

## Collection types, validation and collation

[Kinds of collections](collections.md)

Capped · Tailable cursors · Clustered · Time series · Views · Validator with $jsonSchema · Validator with query operators · validationLevel · validationAction · bypassDocumentValidation · Pre- and post-images · Default collation of a collection · Collation: language order · Collation: strength · Collation: numericOrdering · Collation: caseLevel and caseFirst · Collation: alternate, maxVariable and backwards · Collation: simple

## BSON types

[In the shell](documents.md#numbers-dates-and-other-types)

double · string · object · array · binData · undefined · objectId · bool · date · null · regex · dbPointer · javascript · symbol · javascriptWithScope · int · timestamp · long · minKey · maxKey · decimal · decimal: exact comparison · decimal: arithmetic · Documents up to 16 MB · 100 levels of nesting

## Users and security

[Security](security.md)

SCRAM-SHA-1 · SCRAM-SHA-256 · createUser · updateUser · dropUser · dropAllUsersFromDatabase · grantRolesToUser · revokeRolesFromUser · usersInfo · createRole · updateRole · dropRole · dropAllRolesFromDatabase · grantPrivilegesToRole · revokePrivilegesFromRole · grantRolesToRole · revokeRolesFromRole · rolesInfo · invalidateUserCache · logout · Access control (--auth) · Built-in role: read · Built-in role: readWrite · Built-in role: dbAdmin · Built-in role: dbOwner · Built-in role: userAdmin · Built-in role: readAnyDatabase · Built-in role: readWriteAnyDatabase · Built-in role: dbAdminAnyDatabase · Built-in role: userAdminAnyDatabase · Built-in role: clusterMonitor · Built-in role: clusterManager · Built-in role: hostManager · Built-in role: clusterAdmin · Built-in role: backup · Built-in role: restore · Built-in role: root · Custom roles · TLS connections · x.509 sign-in · Built-in role: enableSharding · Built-in role: directShardOperations · Built-in role: searchCoordinator · Built-in role: __system

## Large features and tools

[Transactions](transactions.md), [change streams](change-streams.md), [replica sets](replica-sets.md), and MongoDB's tools.

Transactions · Retryable writes · Change streams · Sessions with causal consistency · Snapshot reads · Read and write concerns · Replication · Wire compression: snappy · Wire compression: zlib · Wire compression: zstd · GridFS (through a driver) · Stable API · Exhaust cursors · maxTimeMS · mongodump and mongorestore · mongoexport and mongoimport · mongofiles · mongosh · mongostat · mongotop
