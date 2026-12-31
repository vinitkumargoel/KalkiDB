---
title: Indexes
description: "Create single, compound, unique, TTL, text and geo indexes, check with explain that a query uses one, and reckon the memory they need."
seo: "Database indexes: create and check them | KalkiDB"
group: Work with data
order: 12
---

An index is a sorted list of the values of some fields, which the database keeps up to date. Without a fitting index, a query looks at every document. With one, it goes straight to those that match.

## Create an index

`createIndex` names the fields, with `1` for rising and `-1` for falling order. Here are 2,000 users to try it on:

```js title="shell"
for (let i = 0; i < 2000; i++) db.users.insertOne({ name: "user" + i, email: `u${i}@example.com`, city: ["Pune", "Delhi", "Agra"][i % 3], age: i % 90 })
db.users.createIndex({ city: 1, age: -1 })
db.users.find({ city: "Pune" }).sort({ age: -1 }).limit(5)
```

This index finds a city and has its people in the order of their age already. Every collection also has an index on `_id` from the start.

## Choose the order of fields in a compound index

1. First the fields that the query compares with a single value.
2. Then the field that it sorts by.
3. Then those with a range, such as `$gt`.

## The kinds

| Kind | Make it with | For |
| --- | --- | --- |
| Single field | `{ email: 1 }` | one field |
| Compound | `{ city: 1, age: -1 }` | several together |
| Multikey | `{ tags: 1 }`, on an array | each item of the array. It comes by itself |
| Unique | `{ email: 1 }, { unique: true }` | no value twice |
| Partial | `{ email: 1 }, { partialFilterExpression: { age: { $gt: 18 } } }` | only some documents, so it stays small |
| Sparse | `{ phone: 1 }, { sparse: true }` | only documents that have the field |
| Expiring (TTL) | `{ seen: 1 }, { expireAfterSeconds: 3600 }` | [deleting old documents](#expiring-documents) |
| Text | `{ title: "text" }` | [searching for words](search.md) |
| 2dsphere, 2d | `{ place: "2dsphere" }` | [places](search.md#places) |
| Hashed | `{ _id: "hashed" }` | spreading documents over shards |
| Wildcard | `{ "$**": 1 }`, `{ "data.$**": 1 }` | fields whose names you don't know beforehand |
| With a collation | `{ name: 1 }, { collation: { locale: "en", strength: 2 } }` | comparing without capitals |
| Hidden | `{ hidden: true }` | trying what happens without it, before you drop it |

```js title="shell"
db.users.createIndex({ email: 1 }, { unique: true })
db.users.createIndex({ name: 1 }, { collation: { locale: "en", strength: 2 } })
db.users.find({ name: "USER7" }).collation({ locale: "en", strength: 2 })
```

One index can also answer a query alone, without reading the documents, when it has every field that the query asks about and shows (a covered query). Each part of an `$or` can use an index of its own.

## See whether it is used

`explain` tells how the server worked out a query:

```js title="shell"
db.users.find({ city: "Agra", age: { $gt: 80 } }).explain("executionStats").executionStats
```

`totalDocsExamined`, the documents looked at, should be close to `nReturned`, the documents found. In the plan, `IXSCAN` reads an index and `COLLSCAN` the whole collection. `$indexStats` tells how often each index was used:

```js title="shell"
db.users.aggregate([{ $indexStats: {} }, { $project: { name: 1, "accesses.ops": 1 } }])
```

The [dashboard](dashboard.md) shows the same, and says which index a slow query is missing.

## List, hide and drop indexes

```js title="shell"
db.users.getIndexes()
db.users.hideIndex("city_1_age_-1")
db.users.unhideIndex("city_1_age_-1")
db.users.dropIndex("city_1_age_-1")
```

## Expiring documents

```js title="shell"
db.sessions.createIndex({ seen: 1 }, { expireAfterSeconds: 3600 })
db.sessions.insertOne({ user: "ann", seen: new Date() })
```

A document goes about an hour after the time in `seen`. With `expireAfterSeconds: 0` the field itself says when, so each document can have a time of its own.

## Index a large collection

`createIndex` on a collection that has documents builds the index from them, using the cores that have nothing else to do. From a terminal it is one command:

```bash
kalkidb create-index shop.orders '{"city": 1, "amount": -1}'
```

## How much memory indexes need

> [!WARNING]
> Indexes must fit in memory. When they reach three quarters of the machine's or container's memory, new documents are refused with code 146. Reading and deleting go on.

Reckon with 10 bytes for each document, 13 more for each index on it, and 25 where the index is on text such as a name. So 10 million documents with three indexes take about half a gigabyte. Text indexes take more: up to one and a half times the text.

## Where KalkiDB does more than MongoDB

- **It can leave out the first field.** With an index on `{ status: 1, day: 1 }`, a query for `day` alone uses it too, if there are few different values of `status`.
- **It can help a longer sort.** For the first documents by `{ ts: 1, _id: 1 }`, an index on `ts` is enough.

**Next:** [search text, places and vectors](search.md).
