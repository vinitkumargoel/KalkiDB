---
title: Aggregation
description: "MongoDB-style aggregation pipelines with examples: $match, $group, $lookup joins, window functions, $facet and $merge, in 43 stages."
seo: "MongoDB aggregation pipeline guide | KalkiDB"
group: Work with data
order: 11
---

Aggregation answers questions about many documents at once: totals, averages, joins, ranks. You write a pipeline, a list of stages. Documents go into the first stage, and each stage hands its result to the next. Put `$match`, which filters, first, so that the rest has less to do.

## Group and sum with $group

Four sales, then the total and the number of orders for each month:

```js title="shell"
db.sales.insertMany([
  { day: ISODate("2026-01-05"), city: "Pune", item: "tea", n: 4, price: 5 },
  { day: ISODate("2026-01-20"), city: "Delhi", item: "tea", n: 1, price: 5 },
  { day: ISODate("2026-02-03"), city: "Pune", item: "milk", n: 6, price: 1 },
  { day: ISODate("2026-02-11"), city: "Delhi", item: "milk", n: 2, price: 1 },
])
db.sales.aggregate([
  { $match: { day: { $gte: ISODate("2026-01-01") } } },
  { $group: { _id: { $dateTrunc: { date: "$day", unit: "month" } }, total: { $sum: { $multiply: ["$n", "$price"] } }, orders: { $sum: 1 } } },
  { $sort: { _id: 1 } },
])
```

The `_id` of `$group` is what to group by, and `$dateTrunc` cuts a date to its month. A `$` before a name, as in `"$price"`, means the value of that field. The answer:

```text
[
  { _id: ISODate('2026-01-01T00:00:00.000Z'), total: 25, orders: 2 },
  { _id: ISODate('2026-02-01T00:00:00.000Z'), total: 8, orders: 2 }
]
```

## All aggregation stages by task

| To | Stages |
| --- | --- |
| Choose documents | `$match` `$limit` `$skip` `$sample` `$redact` |
| Shape them | `$project` `$set` `$addFields` `$unset` `$replaceRoot` `$replaceWith` `$unwind` |
| Order them | `$sort` `$sortByCount` |
| Group and count | `$group` `$count` `$bucket` `$bucketAuto` `$facet` |
| Join and combine | `$lookup` `$graphLookup` `$unionWith` `$documents` |
| Compare with neighbours | `$setWindowFields` |
| Fill gaps | `$densify` `$fill` |
| Places | `$geoNear` |
| Rank several searches together | `$rankFusion` `$scoreFusion` `$score` |
| Store the result | `$out` `$merge` |
| Watch for changes | `$changeStream` `$changeStreamSplitLargeEvent` |
| Look into the server | `$indexStats` `$collStats` `$currentOp` `$planCacheStats` `$queryStats` `$querySettings` `$listSessions` `$listLocalSessions` `$listClusterCatalog` |

## Accumulators

Inside `$group`, these gather the values of a group:

| To | Accumulators |
| --- | --- |
| Count and add | `$sum` `$avg` `$count` `$min` `$max` |
| Keep values | `$push` `$addToSet` `$first` `$last` `$firstN` `$lastN` |
| Keep the best | `$top` `$topN` `$bottom` `$bottomN` `$minN` `$maxN` |
| Join lists and objects | `$concatArrays` `$setUnion` `$mergeObjects` |
| Statistics | `$median` `$percentile` `$stdDevPop` `$stdDevSamp` |
| Your own | `$accumulator`, in JavaScript |

## Join collections with $lookup

`$lookup` adds to each document the documents of another collection that match it. Here each sale learns where its item comes from:

```js title="shell"
db.items.insertMany([{ _id: "tea", from: "Assam" }, { _id: "milk", from: "Anand" }])
db.sales.aggregate([
  { $lookup: { from: "items", localField: "item", foreignField: "_id", as: "about" } },
  { $set: { from: { $first: "$about.from" } } },
  { $unset: "about" },
])
```

Give the `foreignField` an [index](indexes.md) if the other collection is large or changes all the time. `$graphLookup` follows links over several steps, as from an employee to all bosses.

## Running totals and ranks

```js title="shell"
db.sales.aggregate([
  { $setWindowFields: {
    partitionBy: "$city",
    sortBy: { day: 1 },
    output: {
      soFar: { $sum: "$n", window: { documents: ["unbounded", "current"] } },
      place: { $documentNumber: {} },
    },
  } },
])
```

There are 36 window functions, such as `$rank`, `$shift`, `$expMovingAvg`, `$derivative` and `$linearFill`.

## Several results from one query with $facet

```js title="shell"
db.sales.aggregate([
  { $facet: {
    byCity: [{ $sortByCount: "$city" }],
    best: [{ $sort: { n: -1 } }, { $limit: 1 }],
    all: [{ $count: "n" }],
  } },
])
```

## Save the result with $merge or $out

`$merge` updates a collection with the result, and `$out` replaces one:

```js title="shell"
db.sales.aggregate([
  { $group: { _id: "$city", n: { $sum: "$n" } } },
  { $merge: { into: "cityTotals", whenMatched: "replace", whenNotMatched: "insert" } },
])
db.cityTotals.find()
```

## Expressions

Inside a stage, 170 operators calculate with fields.

| Kind | For example |
| --- | --- |
| Numbers | `$add` `$round` `$pow` `$log` `$sin` `$bitAnd` |
| Conditions | `$cond` `$ifNull` `$switch` |
| Text | `$concat` `$split` `$toUpper` `$replaceAll` `$regexFind` `$strLenCP` |
| Dates | `$dateAdd` `$dateDiff` `$dateTrunc` `$dateToString` `$dateFromString` |
| Arrays | `$filter` `$map` `$reduce` `$sortArray` `$zip` `$slice` |
| Sets | `$setUnion` `$setIntersection` `$setIsSubset` |
| Types | `$convert` `$toInt` `$toDate` `$toDecimal` `$type` |
| Objects | `$mergeObjects` `$getField` `$setField` `$objectToArray` |
| Statistics | `$median` `$percentile` `$stdDevPop` |
| Vectors | `$similarityCosine` `$similarityDotProduct` `$similarityEuclidean` |

[All of them by name](features.md#expression-operators)

## Run JavaScript in a pipeline

`$function`, `$accumulator`, `$where` and `mapReduce` run JavaScript. Use them only when no operator does the job, since they are much slower. One call may take 60 seconds and 100 MB. `--noscripting` turns all of them off.

```js title="shell"
db.sales.aggregate([{ $project: { word: { $function: { body: "function (s) { return s.split('').reverse().join('') }", args: ["$item"], lang: "js" } } } }])
```

## Memory and time limits for large results

- Big sorts, `$group`, `$setWindowFields`, `$fill`, `$bucketAuto` and `$sample` go to disk when they outgrow their share of memory.
- Every other stage may hold 512 MB. Past that the query fails, even with `allowDiskUse`.
- Set `maxTimeMS` for queries that users can start: `db.sales.aggregate([...], { maxTimeMS: 5000 })`.
- Queries over whole collections use [columns](performance.md#queries-over-a-whole-collection) without any setup.

Next: [make the first stage fast with an index](indexes.md).
