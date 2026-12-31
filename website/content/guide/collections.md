---
title: Kinds of collections
description: "Set up schema validation, views, time series, capped and clustered collections, and collations that sort text as a language does."
seo: "Schema validation, views and time series | KalkiDB"
group: Work with data
order: 14
---

A collection is a group of documents. It comes into being when you store the first document in it. Make it yourself, with `createCollection` or `createView`, when it should be more than that.

## Validate documents with a JSON schema

A validator is a rule that every new or changed document has to meet. This one asks for a name and an email, and a whole number of 0 or more as age:

```js title="shell"
db.createCollection("people", {
  validator: { $jsonSchema: {
    required: ["name", "email"],
    properties: {
      name: { bsonType: "string", minLength: 1 },
      email: { bsonType: "string", pattern: "@" },
      age: { bsonType: "int", minimum: 0 },
    },
  } },
})
db.people.insertOne({ name: "Ann", email: "ann@example.com", age: 30 })
```

A document that doesn't fit, such as `{ name: "Bo" }` without an email, is refused with `Document failed validation`, code 121, and the error says why.

| Setting | |
| --- | --- |
| `validationLevel: "moderate"` | documents that didn't fit before may still be changed |
| `validationAction: "warn"` | store it all the same, and write it in the log |

Change the rules of a collection that is there:

```js title="shell"
db.runCommand({ collMod: "people", validationLevel: "moderate" })
```

## Views: save a query under a name

A view is a pipeline with a name. It takes no room, and is worked out each time:

```js title="shell"
db.createView("adults", "people", [{ $match: { age: { $gte: 18 } } }, { $project: { email: 0 } }])
db.adults.find()
```

The `find` shows Ann without her email. Views can be read, not written. Give a user a role on the view alone, and the user sees only what it shows.

## Time series

A time series collection is for readings that come with a time, from sensors, servers or markets. `timeField` names the field with the time, and `metaField` the field that says where a reading comes from:

```js title="shell"
db.createCollection("weather", { timeseries: { timeField: "at", metaField: "station", granularity: "minutes" }, expireAfterSeconds: 86400 * 365 })
db.weather.insertMany([
  { at: new Date(), station: "pune-1", temp: 27.5 },
  { at: new Date(), station: "pune-2", temp: 28.1 },
])
db.weather.aggregate([{ $group: { _id: "$station", mean: { $avg: "$temp" } } }])
```

On Linux, time series are compressed without being asked. In a test, a reading took 9 bytes instead of 109. `expireAfterSeconds` deletes old readings by itself.

## Capped collections with a fixed size

A capped collection has a fixed size, here 1 MB or 1,000 documents. The oldest documents make room for new ones, and a program can wait for what comes next:

```js title="shell"
db.createCollection("events", { capped: true, size: 1048576, max: 1000 })
db.events.insertOne({ at: new Date(), what: "started" })
db.events.find().sort({ $natural: -1 }).limit(10)
```

A tailable cursor stays open and gives new documents as they arrive, as `tail -f` does for a file. In the shell:

```js
const cursor = db.events.find().tailable({ awaitData: true })
```

## Clustered collections, ordered by _id

Documents lie in the order of their `_id`, which makes ranges of `_id`s fast:

```js title="shell"
db.createCollection("log", { clusteredIndex: { key: { _id: 1 }, unique: true } })
```

## Sort text by language with a collation

Plain comparison goes by bytes, so `Z` comes before `a`. A collation sorts as people do:

```js title="shell"
db.createCollection("cities", { collation: { locale: "en", strength: 1 } })
db.cities.insertMany([{ name: "Zürich" }, { name: "agra" }, { name: "Delhi" }])
db.cities.find({ name: "zurich" })                     // finds Zürich
db.cities.find().sort({ name: 1 })
```

| `strength` | Tells apart |
| --- | --- |
| 1 | letters only |
| 2 | letters and accents |
| 3 | capitals too. The default |

`numericOrdering: true` puts `item 9` before `item 10`. A collation can also be given to a single query or [index](indexes.md#the-kinds).

## List, rename and drop collections

```js title="shell"
show collections
db.people.stats().count
db.people.renameCollection("contacts")
db.contacts.validate().valid                           // checks documents and indexes
db.contacts.drop()
```

**Next:** [change several documents together in a transaction](transactions.md).
