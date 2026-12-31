---
title: Work with documents
description: "Insert, find, update and delete documents with MongoDB's methods: examples in the shell, every query and update operator, and write concern."
seo: "Insert, find, update and delete documents | KalkiDB"
group: Work with data
order: 10
---

A document is one record, written like a JSON object, and documents live in collections. The examples are for the [shell](shell.md), where `db.books` is the collection `books`; it is made by the first insert. Run them from top to bottom, as each goes on with what the ones above have stored. Drivers have the same methods, sometimes with other capitals: `insert_one` in Python, `InsertOne` in Go.

## Insert documents

```js title="shell"
db.books.insertOne({ _id: 1, title: "Gitanjali", year: 1910, tags: ["poems"], stock: 3 })
db.books.insertMany([
  { _id: 2, title: "Godan", year: 1936, tags: ["novel", "hindi"], stock: 0 },
  { _id: 3, title: "Malgudi Days", year: 1943, tags: ["stories"], stock: 7, author: { name: "R. K. Narayan" } },
])
```

- Without an `_id`, a document gets an `ObjectId`.
- An `_id` that is there already is refused with code 11000.
- `insertMany` stops at the first error. With `{ ordered: false }` it goes on with the rest.
- A document holds up to 16 MB and 100 levels.

## Find documents

```js title="shell"
db.books.find({ year: { $gte: 1930 } })
db.books.findOne({ title: "Godan" })
db.books.find({ "author.name": "R. K. Narayan" })      // a field inside a field
db.books.find({ tags: "novel" })                       // an array that has this value
db.books.find({ $or: [{ stock: 0 }, { year: { $lt: 1920 } }] })
db.books.find({ title: /^god/i })                      // a regular expression
```

A filter is a document that says what to look for. `{ year: { $gte: 1930 } }` finds Godan and Malgudi Days:

```text
[
  { _id: 2, title: 'Godan', year: 1936, tags: [ 'novel', 'hindi' ], stock: 0 },
  { _id: 3, title: 'Malgudi Days', year: 1943, tags: [ 'stories' ], stock: 7, author: { name: 'R. K. Narayan' } }
]
```

Shape the answer with a projection (the fields to show: `1` shows, `0` hides), `sort` (`-1` is largest first), `skip` and `limit`:

```js title="shell"
db.books.find({}, { title: 1, year: 1, _id: 0 }).sort({ year: -1 }).skip(1).limit(10)
```

### Query operators

| To ask | Operators |
| --- | --- |
| Compare | `$eq` `$ne` `$gt` `$gte` `$lt` `$lte` `$in` `$nin` |
| Combine | `$and` `$or` `$nor` `$not` |
| Is the field there, and what type | `$exists` `$type` |
| Arrays | `$all` `$elemMatch` `$size` |
| Text and patterns | `$regex` `$text` |
| Compare two fields of a document | `$expr` |
| Numbers and bits | `$mod` `$bitsAllSet` `$bitsAnySet` `$bitsAllClear` `$bitsAnyClear` |
| Places | `$geoWithin` `$geoIntersects` `$near` `$nearSphere` |
| By a schema, a script or by chance | `$jsonSchema` `$where` `$sampleRate` |
| Shape arrays in the answer | `$slice` `$elemMatch` `$` `$meta` in the projection |

```js title="shell"
db.books.find({ $expr: { $gt: ["$year", { $add: ["$stock", 1935] }] } })
db.books.find({ tags: { $all: ["novel", "hindi"] } })
```

### Count and list values

```js title="shell"
db.books.countDocuments({ stock: { $gt: 0 } })
db.books.estimatedDocumentCount()                      // of the whole collection, at once
db.books.distinct("tags")
```

## Read many results

A `find` gives its answer in batches. The shell shows 20 documents, and `it` shows the next. In a program, loop over the cursor and the driver fetches the rest as you go:

```js tab="Node.js"
for await (const book of books.find({ year: { $gte: 1930 } })) {
  console.log(book.title);
}
```

```python tab="Python"
for book in books.find({"year": {"$gte": 1930}}):
    print(book["title"])
```

To page through a long list, sort by an indexed field and ask for what comes after the last one you showed, as `{ _id: { $gt: lastId } }`. A large `skip` has to walk past all that it skips.

## Update documents

```js title="shell"
db.books.updateOne({ _id: 2 }, { $set: { stock: 5 }, $push: { tags: "classic" } })
db.books.updateMany({ year: { $lt: 1940 } }, { $set: { old: true } })
db.books.updateOne({ _id: 9 }, { $set: { title: "New" }, $setOnInsert: { stock: 1 } }, { upsert: true })
db.books.replaceOne({ _id: 9 }, { title: "Newer", year: 2026, stock: 1 })
```

`updateOne` changes the first document that fits, and `updateMany` all of them. The answer tells how many fitted (`matchedCount`) and changed (`modifiedCount`). `upsert` adds a document when none fits.

### Update operators

| To | Operators |
| --- | --- |
| Set and remove fields | `$set` `$unset` `$setOnInsert` `$rename` `$currentDate` |
| Calculate | `$inc` `$mul` `$min` `$max` `$bit` |
| Add to an array | `$push` `$addToSet`, with `$each` `$position` `$slice` `$sort` |
| Take out of an array | `$pull` `$pullAll` `$pop` |
| Change items of an array | `list.$` (the one that matched), `list.$[]` (all), `list.$[x]` with `arrayFilters` |

```js title="shell"
db.carts.insertOne({ _id: 1, items: [{ name: "tea", n: 1 }, { name: "milk", n: 4 }] })
db.carts.updateOne({ _id: 1 }, { $set: { "items.$[x].bulk": true } }, { arrayFilters: [{ "x.n": { $gte: 3 } }] })
```

An update can also be a small pipeline, which can read other fields:

```js title="shell"
db.books.updateMany({}, [{ $set: { label: { $concat: ["$title", " (", { $toString: "$year" }, ")"] } } }])
```

### Change one and get it back

```js title="shell"
db.books.findOneAndUpdate({ _id: 1, stock: { $gt: 0 } }, { $inc: { stock: -1 } }, { returnDocument: "after" })
```

Nobody else can take the same item in between, which makes this right for counters, stocks and queues. `findOneAndReplace` and `findOneAndDelete` work the same way.

## Delete documents

```js title="shell"
db.books.deleteOne({ _id: 9 })
db.books.deleteMany({ stock: 0 })
```

To let documents go by themselves after a time, use an [expiring index](indexes.md#expiring-documents). To undo a mistake, you need a [backup](backups.md#undo-a-mistake).

## Send many writes at once

```js title="shell"
db.books.bulkWrite([
  { insertOne: { document: { _id: 20, title: "Kanthapura", year: 1938, stock: 2 } } },
  { updateOne: { filter: { _id: 3 }, update: { $inc: { stock: 1 } } } },
  { deleteOne: { filter: { _id: 1 } } },
])
```

This saves a trip to the server and back for each write. The command `bulkWrite` does it for several collections in one go.

## How safe is a write?

The write concern says when the server may answer that a write is done.

| Write concern | Confirmed when |
| --- | --- |
| the default on a single server | it is done. A crash of the program loses nothing, a power cut up to the last 100 ms |
| `{ j: true }` | it is on the disk |
| `{ w: "majority" }` | most members of a [replica set](replica-sets.md) have it. The default there |

```js title="shell"
db.payments.insertOne({ order: 7, amount: 90 }, { writeConcern: { w: 1, j: true } })
```

## Numbers, dates and other types

All BSON types of MongoDB work, `Decimal128` with exact arithmetic too. In the shell:

```js title="shell"
db.types.insertOne({
  price: Decimal128("19.90"), views: Long("5000000000"), day: ISODate("2026-12-31T00:00:00Z"),
  id: UUID(), pattern: /tea/i, bytes: BinData(0, "aGVsbG8="),
})
```

Use `Decimal128` for money, and store images and other files as binary or in [file storage](files.md), not as base64 text.

Files larger than 16 MB go into [file storage](files.md), or into GridFS through your driver.

**Next:** [group and calculate with aggregation](aggregation.md), or [make your queries fast with indexes](indexes.md).
