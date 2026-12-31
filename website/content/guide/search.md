---
title: Search text, places and vectors
description: Find words in texts, things near a place, and the documents most like another one.
group: Work with data
order: 13
---

## Words

A text index finds words in one or several fields in 15 languages, whatever their ending is. A collection can have one.

```js title="shell"
db.pages.insertMany([
  { title: "Bridges of Kerala", text: "A walk over old bridges and through gardens." },
  { title: "Winter garden", text: "What grows in a garden when it is cold." },
])
db.pages.createIndex({ title: "text", text: "text" }, { weights: { title: 5 } })
db.pages.find({ $text: { $search: "garden bridge" } }, { title: 1, score: { $meta: "textScore" } }).sort(
  { score: { $meta: "textScore" } }
).limit(10)
```

| Search for | Finds |
| --- | --- |
| `garden bridge` | pages with one word or the other, best first |
| `"\"old bridges\""` | exactly this phrase |
| `garden -winter` | garden, but not where winter is |

Always give a limit: then only the pages that can be among the best are read. The index lives in memory and can be larger than the text itself.

For parts of words, use a regular expression. One that is tied to the beginning (`/^bri/`) can use an ordinary index.

## Places

Store places as GeoJSON, with the **longitude first**:

```js title="shell"
db.shops.insertMany([
  { name: "Tea house", place: { type: "Point", coordinates: [73.8567, 18.5204] } },
  { name: "Book corner", place: { type: "Point", coordinates: [73.8747, 18.5289] } },
])
db.shops.createIndex({ place: "2dsphere" })
```

The nearest ones, up to 5 km away:

```js title="shell"
db.shops.find({ place: { $near: { $geometry: { type: "Point", coordinates: [73.86, 18.52] }, $maxDistance: 5000 } } })
```

With the distance in the answer, in metres:

```js title="shell"
db.shops.aggregate([{ $geoNear: { near: { type: "Point", coordinates: [73.86, 18.52] }, distanceField: "metres", key: "place" } }])
```

`$geoWithin` finds what lies inside an area, and `$geoIntersects` what touches one. For points on a flat plan, such as a game's map, there is the `2d` index.

## Vectors

Three operators compare lists of numbers, such as embeddings of texts or images. So a pipeline finds the documents most like another one:

```js title="shell"
db.notes.insertMany([
  { text: "tea with milk", v: [0.9, 0.1, 0.0] },
  { text: "train to Delhi", v: [0.0, 0.2, 0.9] },
])
db.notes.aggregate([
  { $set: { likeness: { $similarityCosine: { vectors: ["$v", [0.8, 0.2, 0.1]], score: true } } } },
  { $sort: { likeness: -1 } },
  { $limit: 5 },
  { $project: { text: 1, likeness: 1 } },
])
```

This looks at every document, so put a `$match` before it that leaves thousands of documents rather than millions. There is no vector index, and `$vectorSearch` and Atlas Search are not available.

## Several searches together

`$rankFusion` joins the results of several pipelines into one order, for example by words and by likeness.
