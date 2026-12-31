---
title: Kinds of collections
description: Validation, views, time series, capped and clustered collections, and the order of languages.
group: Work with data
order: 14
---

A collection comes into being when you store the first document in it. Make it yourself when it should be more than that.

## Check what is stored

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

A document that doesn't fit is refused with code 121, and the error says why.

| Setting | |
| --- | --- |
| `validationLevel: "moderate"` | documents that didn't fit before may still be changed |
| `validationAction: "warn"` | store it all the same, and write it in the log |

Change the rules of a collection that is there:

```js title="shell"
db.runCommand({ collMod: "people", validationLevel: "moderate" })
```

## Views

A view is a pipeline with a name. It takes no room, and is worked out each time:

```js title="shell"
db.createView("adults", "people", [{ $match: { age: { $gte: 18 } } }, { $project: { email: 0 } }])
db.adults.find()
```

Views can be read, not written. Give a user a role on the view alone, and the user sees only what it shows.

## Time series

For readings that come with a time, from sensors, servers or markets:

```js title="shell"
db.createCollection("weather", { timeseries: { timeField: "at", metaField: "station", granularity: "minutes" }, expireAfterSeconds: 86400 * 365 })
db.weather.insertMany([
  { at: new Date(), station: "pune-1", temp: 27.5 },
  { at: new Date(), station: "pune-2", temp: 28.1 },
])
db.weather.aggregate([{ $group: { _id: "$station", mean: { $avg: "$temp" } } }])
```

On Linux, time series are compressed without being asked. In a test, a reading took 9 bytes instead of 109. `expireAfterSeconds` deletes old readings by itself.

## Capped collections

A capped collection has a fixed size. The oldest documents make room for new ones, and a program can wait for what comes next:

```js title="shell"
db.createCollection("events", { capped: true, size: 1048576, max: 1000 })
db.events.insertOne({ at: new Date(), what: "started" })
db.events.find().sort({ $natural: -1 }).limit(10)
```

## Clustered collections

Documents lie in the order of their `_id`, which makes ranges of `_id`s fast:

```js title="shell"
db.createCollection("log", { clusteredIndex: { key: { _id: 1 }, unique: true } })
```

## The order of languages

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

## Look after them

```js title="shell"
show collections
db.people.stats().count
db.people.renameCollection("contacts")
db.contacts.validate().valid                           // checks documents and indexes
db.contacts.drop()
```
