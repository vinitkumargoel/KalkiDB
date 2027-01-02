# Compatibility

Every feature is run on KalkiDB and on a real MongoDB 9.0.9, and the full answers are compared, along with what is stored afterwards
([how](../tests/harness/README.md)). A feature **works** if every one of its cases gives MongoDB's answer. It is **partly** there if some do.

14,369 of 14,423 cases give the same answer (26 December 2026, commit [`d0a6768`](https://github.com/vinitkumargoel/kalkidb/commit/d0a6768a39c9e8a72192f69d4fb7fddb9493ab50)).
Two of them, a time limit across batches and a `wtimeout` of -1, depend on timing: they failed in the full run and passed when repeated alone.

| Area | Works | Partly | Not yet | Cases passed |
| --- | ---: | ---: | ---: | ---: |
| Reading and writing | 12 | 1 | 0 | 680 of 683 |
| Other commands | 68 | 10 | 0 | 1,830 of 1,860 |
| Query and projection operators | 37 | 0 | 0 | 774 of 774 |
| Update operators | 23 | 0 | 0 | 955 of 955 |
| Aggregation stages | 43 | 0 | 0 | 693 of 693 |
| Accumulators | 25 | 0 | 0 | 380 of 380 |
| Window functions | 36 | 0 | 0 | 569 of 569 |
| Expression operators | 170 | 0 | 0 | 4,137 of 4,137 |
| Aggregation variables | 7 | 0 | 0 | 16 of 16 |
| Index types and options | 13 | 5 | 0 | 734 of 742 |
| Collection types, validation and collation | 16 | 2 | 0 | 721 of 724 |
| BSON types | 25 | 0 | 0 | 471 of 471 |
| Users and security | 43 | 1 | 0 | 792 of 795 |
| Large features and tools | 17 | 4 | 0 | 1,554 of 1,561 |
| Moving an application (what breaks in practice) | 3 | 0 | 0 | 63 of 63 |
| **Total** | **538** | **23** | **0** | **14,369 of 14,423** |

## What is only partly there

Most of these are details in replies about the server. Three can change which documents a query finds, all of them only when `hint` forces an index: multikey indexes,
wildcard indexes and covered queries.

| Feature | What differs |
| --- | --- |
| `explain` | names another index or shows other bounds for some queries |
| `buildInfo` | says `opentelemetry: false` |
| `create` | a refused view doesn't leave a `system.views` collection behind |
| `validate` | one field of the reply is missing (`fastCountType`) |
| `serverStatus` | lacks the parts about MongoDB's own storage engine and locks; its `kalkidb` part tells [what operations waited for](slow.md) |
| `profile` | a recorded query lacks fields such as `execStats` and `cpuNanos` |
| `setQuerySettings` | choosing the engine `sbe` changes nothing |
| `removeQuerySettings` | outside the `admin` database it is refused, with another answer |
| `applyOps` | an `_id` index that it creates has version 2, not 1 |
| `replSetGetStatus` | two fields are missing, such as `electionCandidateMetrics` |
| `replSetReconfig` | a call without a configuration gets another error code |
| Multikey (arrays) | with an index forced by `hint`, a search for `null` at a position in an array (`a.0`) finds more documents than MongoDB does |
| Wildcard | answers when forced for a query where MongoDB refuses |
| Compound wildcard | `explain` writes the key in another way |
| Collation | a duplicate key error shows the plain value of a document, not the encoded one |
| Covered queries | with an index forced by `hint`, `{"a.b": {$gte: MinKey}}` leaves out some documents that MongoDB returns |
| Time series | order of fields, the type of one `ok`, and [no buckets](#time-series-have-no-buckets) |
| Default collation of a collection | the same difference in duplicate key errors |
| SCRAM-SHA-256 | an unknown user is refused one step later in the exchange |
| Replication | building an index is an entry of its own in the oplog |
| Sharding | order of fields in an upserted or merged document, order of documents that a sort calls equal, and one error code |
| `mongosh` | the sharding helpers |
| `mongostat` | no `dirty` and `used` columns: there is no cache for them to describe |

### Time series have no buckets

MongoDB stores up to 1,000 readings of a time series together, in a bucket. KalkiDB stores each reading by itself and compresses the data files instead ([how](compression.md#time-series)). Clients notice this only here:

- **`mongodump` and `mongorestore`** copy buckets (`rawData: true`). KalkiDB makes them for whoever reads that way, and takes them apart when they are written, so backups go from MongoDB to KalkiDB, from KalkiDB to MongoDB and back
  with all readings. `find`, `aggregate`, `count`, `distinct`, `insert` and `createIndexes` know `rawData`, and `update` and `delete` for one bucket by its `_id`. To change
  or delete buckets in any other way, or to explain that, is refused with code 72, as is `listIndexes` with `rawData`.
- **Continuous sync from MongoDB 9**, and `mongorestore --oplogReplay`, send what changes in a bucket, not the readings. To follow that, KalkiDB keeps each bucket it was given beside the readings, in
  `config.seriesBuckets.<UUID of the time series>`. It costs about as much disk as the buckets have in MongoDB, and goes when the time series is dropped. When the sync is over and nothing will be replayed
  any more, the collection can be dropped. A time series that an older version of KalkiDB restored has no such buckets, and a change to one of them is refused: restore it again before the sync begins.
- **From KalkiDB to MongoDB** a time series goes with `mongodump` without `--oplog`. The oplog of KalkiDB tells of single readings, which MongoDB does not take for a time series.
- **Changing the metadata of very many readings** (`updateMany` on the `metaField`) takes as long as in an ordinary collection, about 3 seconds for a million readings, and deleting half of them 0.7. MongoDB changes whole buckets, in 0.1 and 0.2 seconds.
- **`collStats`** has no numbers about buckets, such as `bucketCount`.

### Small things that MongoDB's own tests look at

These were found by running MongoDB's and DocumentDB's test suites ([how](testing.md)), and are left as they are:

- **Change streams:** several indexes built by one `createIndexes` on a collection with documents are several events, not one. A rename to another
  database is one event. There are no `startIndexBuild` events.
- **Sorting and grouping without `allowDiskUse`:** a large sort or `$group` works where MongoDB refuses it for its limit on memory.
- **Profiler:** the updates that `$merge` makes have no entries of their own, and `writeConcern`, `resolvedViews` and `queues` are missing. An
  operation that had to wait has one field more, [`waits`](slow.md).
- **Regular expressions:** the options `(*LIMIT_MATCH)`, `(*LIMIT_RECURSION)` and `(*BSR_ANYCRLF)` at the start of a pattern are refused.
- **Scripts:** `ArrayBuffer` and typed arrays do not exist in server-side JavaScript.
- **Documents over 16 MB:** between two stages of a pipeline MongoDB allows 100 MB in one array of `$lookup`, `$graphLookup` or `$facet` and 16 MB in one text. Here it is
  512 MB for a whole document and 64 MB for a text. Copies count each time, where MongoDB counts what they share once, so `$concatArrays` of the same 90 MB six times fails only here. The limit of `distinct` on a view is a little different, too.
- **`null` among the values of `distinct`:** for documents without the field MongoDB gives `null` where it reads an index, and nothing where it reads
  the documents. KalkiDB goes by the same rule, wherever it reads. It differs for `distinct` with a filter on a view, for the filter
  `{a: {$gte: MinKey}}`, and by an index with a collation, where MongoDB's `null` comes and goes with the order of the documents.
- **A field that a document has twice:** a projection such as `{a: 1, g: 1}` stops in MongoDB after two fields, so a second `a` hides `g`. Here `g`
  is kept.
- **The sort key under a collation:** `{$meta: "sortKey"}` gives the same keys as MongoDB, which often are not valid UTF-8, so a driver may have to
  be told to accept them. When the sort of a pipeline goes along an index with that collation, MongoDB encodes its keys twice. Here they are the
  same with and without an index.
- **Comparisons with `MinKey` and `MaxKey`:** `{a: {$gt: MinKey}}` finds documents without `a`, too. In MongoDB it no longer does once there is a
  sparse, partial or wildcard index on `a`. Here it does.
- **Names with a dot in them and wildcard indexes:** such a field has no key in a wildcard index, so with one `{a: {$exists: true}}` doesn't find
  `{a: {"x.y": 1}}`, here as in MongoDB.
- **The order of fields after a stage writes over one that was there:** with a `$setWindowFields`, a `$lookup` or a `$match` between such a stage and a
  `$project`, a field may come at another place than in MongoDB, whose own order depends on which of its engines runs the stage.
- **`dbStats` with time series collections:** `objects` counts measurements. MongoDB counts its buckets, which do not exist here.
- **Words of errors:** codes and texts are MongoDB's, but some texts leave out what only tells of its insides: the dump of the query in an error about a `hint`, and
  how far the scan of a failed index build got. `updateUser` that is not allowed shows `customData` as `"xxx"`, because errors end up in logs.
- **Time series:** `findAndModify` works with retryable writes too, where MongoDB refuses it.
- **The score of a text in `$redact`:** `$redact` and the stages behind it can read `{$meta: "textScore"}`. In MongoDB it is silently missing there
  when no stage before `$redact` asked for it, so that a `$redact` by the score drops everything.
- **The locale `zh@collation=stroke`:** always works. MongoDB takes it only until somebody uses `zh_Hant`, which is the same order, and refuses it
  from then on, until it is started again.
- **Numbers:** a decimal `NaN` may come back without its minus sign.
- **Not there:** `splitVector`, `$listCachedAndActiveUsers`, `local.startup_log`, tables of MongoDB's internals such as `$_internal...` stages, and
  the commands for Queryable Encryption's upkeep (`compactStructuredEncryptionData`).

## Every feature

All of these work, except the ones listed above as partly there.

<details>
<summary><b>Reading and writing</b> (13)</summary>

`find`, `insert`, `update`, `delete`, `findAndModify`, `aggregate`, `count`, `distinct`, `getMore`, `killCursors`, `bulkWrite`, `mapReduce`, `explain`

</details>

<details>
<summary><b>Other commands</b> (78)</summary>

`buildInfo`, `hello`, `isMaster`, `ping`, `whatsmyuri`, `connectionStatus`, `collMod`, `collStats`, `dbStats`, `dataSize`, `create`, `drop`, `dropDatabase`, `createIndexes`, `dropIndexes`, `listCollections`, `listIndexes`, `listDatabases`, `listCommands`, `renameCollection`, `validate`, `compact`, `reIndex`, `convertToCapped`, `cloneCollectionAsCapped`, `dbHash`, `currentOp`, `killOp`, `serverStatus`, `top`, `hostInfo`, `getLog`, `getCmdLineOpts`, `connPoolStats`, `dropConnections`, `features`, `lockInfo`, `filemd5`, `fsync`, `fsyncUnlock`, `profile`, `getParameter`, `setParameter`, `logRotate`, `setFeatureCompatibilityVersion`, `planCacheClear`, `planCacheSetFilter`, `planCacheListFilters`, `planCacheClearFilters`, `setQuerySettings`, `removeQuerySettings`, `getDefaultRWConcern`, `setDefaultRWConcern`, `getClusterParameter`, `setClusterParameter`, `setUserWriteBlockMode`, `autoCompact`, `validateDBMetadata`, `dbCheck`, `rotateCertificates`, `applyOps`, `startSession`, `endSessions`, `refreshSessions`, `killSessions`, `killAllSessions`, `killAllSessionsByPattern`, `replSetGetStatus`, `replSetGetConfig`, `replSetFreeze`, `replSetResizeOplog`, `replSetInitiate`, `replSetReconfig`, `replSetStepDown`, `replSetMaintenance`, `replSetSyncFrom`, `replSetAbortPrimaryCatchUp`, `shutdown`

Also there, but not part of the comparison: `createSearchIndexes`, `updateSearchIndex`, `dropSearchIndex` and `listSearchIndexes` ([in part](search.md)).

</details>

<details>
<summary><b>Query and projection operators</b> (37)</summary>

`$eq`, `$ne`, `$gt`, `$gte`, `$lt`, `$lte`, `$in`, `$nin`, `$and`, `$or`, `$nor`, `$not`, `$exists`, `$type`, `$expr`, `$jsonSchema`, `$mod`, `$regex`, `$text`, `$where`, `$comment`, `$all`, `$elemMatch`, `$size`, `$bitsAllClear`, `$bitsAllSet`, `$bitsAnyClear`, `$bitsAnySet`, `$sampleRate`, `$geoWithin`, `$geoIntersects`, `$near`, `$nearSphere`, `$ (projection)`, `$elemMatch (projection)`, `$slice (projection)`, `$meta (projection)`

</details>

<details>
<summary><b>Update operators</b> (23)</summary>

`$currentDate`, `$inc`, `$mul`, `$min`, `$max`, `$rename`, `$set`, `$unset`, `$setOnInsert`, `$ (positional)`, `$[] (all elements)`, `$[name] (filtered)`, `$addToSet`, `$pop`, `$pull`, `$pullAll`, `$push`, `$each`, `$position`, `$slice`, `$sort`, `$bit`, `Update with a pipeline`

</details>

<details>
<summary><b>Aggregation stages</b> (43)</summary>

`$addFields`, `$set`, `$unset`, `$bucket`, `$bucketAuto`, `$count`, `$facet`, `$densify`, `$fill`, `$documents`, `$geoNear`, `$graphLookup`, `$group`, `$indexStats`, `$collStats`, `$planCacheStats`, `$limit`, `$skip`, `$match`, `$sort`, `$sortByCount`, `$lookup`, `$out`, `$merge`, `$project`, `$redact`, `$replaceRoot`, `$replaceWith`, `$sample`, `$setWindowFields`, `$unionWith`, `$unwind`, `$currentOp`, `$listLocalSessions`, `$listSessions`, `$listClusterCatalog`, `$querySettings`, `$queryStats`, `$changeStream`, `$changeStreamSplitLargeEvent`, `$rankFusion`, `$score`, `$scoreFusion`

Also there, but not part of the comparison: `$search`, `$searchMeta`, `$vectorSearch` and `$listSearchIndexes` ([in part](search.md)).

</details>

<details>
<summary><b>Accumulators</b> (25)</summary>

`$sum`, `$avg`, `$min`, `$max`, `$count`, `$first`, `$last`, `$push`, `$addToSet`, `$setUnion`, `$concatArrays`, `$mergeObjects`, `$stdDevPop`, `$stdDevSamp`, `$top`, `$topN`, `$bottom`, `$bottomN`, `$firstN`, `$lastN`, `$minN`, `$maxN`, `$median`, `$percentile`, `$accumulator`

</details>

<details>
<summary><b>Window functions</b> (36)</summary>

`$sum`, `$avg`, `$min`, `$max`, `$push`, `$first`, `$last`, `$stdDevPop`, `$stdDevSamp`, `$count`, `$covariancePop`, `$covarianceSamp`, `$addToSet`, `$setUnion`, `$concatArrays`, `$mergeObjects`, `$rank`, `$denseRank`, `$documentNumber`, `$shift`, `$derivative`, `$integral`, `$expMovingAvg`, `$locf`, `$linearFill`, `$minMaxScaler`, `$top`, `$topN`, `$bottom`, `$bottomN`, `$firstN`, `$lastN`, `$minN`, `$maxN`, `$median`, `$percentile`

</details>

<details>
<summary><b>Expression operators</b> (170)</summary>

`$abs`, `$add`, `$subtract`, `$multiply`, `$divide`, `$mod`, `$ceil`, `$floor`, `$round`, `$trunc`, `$exp`, `$ln`, `$log`, `$log10`, `$pow`, `$sqrt`, `$sigmoid`, `$sin`, `$cos`, `$tan`, `$asin`, `$acos`, `$atan`, `$sinh`, `$cosh`, `$tanh`, `$asinh`, `$atanh`, `$degreesToRadians`, `$radiansToDegrees`, `$acosh`, `$atan2`, `$rand`, `$bitAnd`, `$bitOr`, `$bitXor`, `$bitNot`, `$and`, `$or`, `$not`, `$cmp`, `$eq`, `$ne`, `$gt`, `$gte`, `$lt`, `$lte`, `$cond`, `$ifNull`, `$switch`, `$arrayElemAt`, `$arrayToObject`, `$objectToArray`, `$concatArrays`, `$filter`, `$in`, `$indexOfArray`, `$isArray`, `$map`, `$range`, `$reduce`, `$reverseArray`, `$size`, `$slice`, `$sortArray`, `$zip`, `$firstN`, `$lastN`, `$minN`, `$maxN`, `$first`, `$last`, `$sum`, `$avg`, `$min`, `$max`, `$stdDevPop`, `$stdDevSamp`, `$median`, `$percentile`, `$top`, `$topN`, `$bottom`, `$bottomN`, `$setDifference`, `$setEquals`, `$setIntersection`, `$setIsSubset`, `$setUnion`, `$allElementsTrue`, `$anyElementTrue`, `$concat`, `$split`, `$strLenBytes`, `$strLenCP`, `$strcasecmp`, `$substr`, `$substrBytes`, `$substrCP`, `$toLower`, `$toUpper`, `$indexOfBytes`, `$indexOfCP`, `$trim`, `$ltrim`, `$rtrim`, `$replaceOne`, `$replaceAll`, `$regexFind`, `$regexFindAll`, `$regexMatch`, `$dateAdd`, `$dateSubtract`, `$dateDiff`, `$dateTrunc`, `$dateFromParts`, `$dateToParts`, `$dateFromString`, `$dateToString`, `$year`, `$month`, `$week`, `$dayOfMonth`, `$dayOfWeek`, `$dayOfYear`, `$hour`, `$minute`, `$second`, `$millisecond`, `$isoDayOfWeek`, `$isoWeek`, `$isoWeekYear`, `$tsSecond`, `$tsIncrement`, `$convert`, `$toBool`, `$toDate`, `$toDecimal`, `$toDouble`, `$toInt`, `$toLong`, `$toObjectId`, `$toString`, `$toUUID`, `$toArray`, `$toObject`, `$type`, `$isNumber`, `$subtype`, `$bsonSize`, `$binarySize`, `$serializeEJSON`, `$deserializeEJSON`, `$getField`, `$setField`, `$unsetField`, `$mergeObjects`, `$let`, `$literal`, `$meta`, `$function`, `$toHashedIndexKey`, `$hash`, `$hexHash`, `$similarityCosine`, `$similarityDotProduct`, `$similarityEuclidean`, `$createObjectId`, `$createUUID`, `$currentDate`

</details>

<details>
<summary><b>Aggregation variables</b> (7)</summary>

`$$ROOT`, `$$CURRENT`, `$$REMOVE`, `$$KEEP, $$DESCEND, $$PRUNE`, `$$NOW`, `$$CLUSTER_TIME`, `$$USER_ROLES`

</details>

<details>
<summary><b>Index types and options</b> (18)</summary>

Single field, Compound, Multikey (arrays), Hashed, Wildcard, Compound wildcard, Text, 2dsphere, 2d, Unique, Sparse, Partial, Hidden, Collation, Expiring (TTL), prepareUnique, One index for each part of $or, Covered queries

</details>

<details>
<summary><b>Collection types, validation and collation</b> (18)</summary>

Capped, Tailable cursors, Clustered, Time series, Views, Validator with $jsonSchema, Validator with query operators, validationLevel, validationAction, bypassDocumentValidation, Pre- and post-images, Default collation of a collection, Collation: language order, Collation: strength, Collation: numericOrdering, Collation: caseLevel, caseFirst, Collation: alternate, maxVariable, backwards, Collation: simple

</details>

<details>
<summary><b>BSON types</b> (25)</summary>

double, string, object, array, binData, undefined, objectId, bool, date, null, regex, dbPointer, javascript, symbol, javascriptWithScope, int, timestamp, long, minKey, maxKey, decimal, decimal: exact comparison, decimal: arithmetic, Documents up to 16 MB, 100 levels of nesting

</details>

<details>
<summary><b>Users and security</b> (44)</summary>

SCRAM-SHA-1, SCRAM-SHA-256, createUser, updateUser, dropUser, dropAllUsersFromDatabase, grantRolesToUser, revokeRolesFromUser, usersInfo, createRole, updateRole, dropRole, dropAllRolesFromDatabase, grantPrivilegesToRole, revokePrivilegesFromRole, grantRolesToRole, revokeRolesFromRole, rolesInfo, invalidateUserCache, logout, Access control (--auth), Built-in role: read, Built-in role: readWrite, Built-in role: dbAdmin, Built-in role: dbOwner, Built-in role: userAdmin, Built-in role: readAnyDatabase, Built-in role: readWriteAnyDatabase, Built-in role: dbAdminAnyDatabase, Built-in role: userAdminAnyDatabase, Built-in role: clusterMonitor, Built-in role: clusterManager, Built-in role: hostManager, Built-in role: clusterAdmin, Built-in role: backup, Built-in role: restore, Built-in role: root, Custom roles, TLS connections, x.509 sign-in, Built-in role: enableSharding, Built-in role: directShardOperations, Built-in role: searchCoordinator, Built-in role: __system

</details>

<details>
<summary><b>Large features and tools</b> (20)</summary>

Transactions, Retryable writes, Change streams, Sessions with causal consistency, Snapshot reads, Read and write concerns, Replication, Wire compression: snappy, Wire compression: zlib, Wire compression: zstd, GridFS (through a driver), Stable API, Exhaust cursors, maxTimeMS, mongodump and mongorestore, mongoexport and mongoimport, mongofiles, mongosh, mongostat, mongotop

</details>

## Beside DocumentDB

The open source DocumentDB 1.3.0 ran the 1,385 cases there were at commit e62d1e1, over 554 features. The stricter cases added since then haven't been run on it,
so its figures can't be set beside the ones at the top of this page. KalkiDB's figures for the same cases are from an early commit, aac8f3e.

| | Works | Partly | Not at all |
| --- | ---: | ---: | ---: |
| DocumentDB 1.3.0 | 310 | 93 | 151 |
| KalkiDB at aac8f3e | 356 | 36 | 162 |

Leaving out differences in form only, such as the order of fields, DocumentDB has 320, 83 and 151. It has transactions and text and geo queries, which
KalkiDB didn't have at that commit but has now.

<details>
<summary><b>DocumentDB by area</b></summary>

| Area | Works | Partly | Not at all |
| --- | ---: | ---: | ---: |
| Reading and writing | 0 | 11 | 2 |
| Other commands | 12 | 27 | 39 |
| Query and projection operators | 33 | 3 | 1 |
| Update operators | 23 | 0 | 0 |
| Aggregation stages | 20 | 12 | 11 |
| Accumulators | 20 | 2 | 3 |
| Window functions | 28 | 2 | 6 |
| Expression operators | 133 | 14 | 23 |
| Aggregation variables | 5 | 0 | 2 |
| Index types and options | 3 | 10 | 5 |
| Collection types, validation and collation | 3 | 3 | 12 |
| BSON types | 23 | 2 | 0 |
| Users and security | 1 | 1 | 38 |
| Large features and tools | 6 | 6 | 9 |

</details>
