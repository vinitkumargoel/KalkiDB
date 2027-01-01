---
title: Search text, places and vectors
description: "Full-text search with $text, nearby places with 2dsphere indexes and GeoJSON, and Atlas's $search and $vectorSearch."
seo: "Text search, geo search, vector similarity | KalkiDB"
---

Three kinds of search go beyond exact values: words in text, places near a point, and lists of numbers that are alike.

## Full-text search for words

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

Both pages are found, Bridges of Kerala first. The `score` says how well a page fits, and `weights` makes a word in the title count five times as much as one in the text.

The words are taken as English unless you say otherwise. The languages are Danish, Dutch, English, Finnish, French, German, Hungarian, Italian, Norwegian, Portuguese, Romanian, Russian, Spanish, Swedish and Turkish. Set one for the index with `default_language`, or `"none"` to match words as they are written:

```js title="shell"
db.artikel.createIndex({ text: "text" }, { default_language: "german" })
db.artikel.insertOne({ text: "Die Gärten blühen" })
db.artikel.find({ $text: { $search: "Garten" } })
```

| Search for | Finds |
| --- | --- |
| `garden bridge` | pages with one word or the other, best first |
| `"\"old bridges\""` | exactly this phrase |
| `garden -winter` | garden, but not where winter is |

Always give a limit: then only the pages that can be among the best are read. The index lives in memory and can be larger than the text itself.

For parts of words, use a regular expression. One that is tied to the beginning (`/^bri/`) can use an ordinary index.

## Places

Find what is near a point, or inside an area.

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

Both queries give the tea house first, as it is nearer than the book corner. `$geoWithin` finds what lies inside an area, and `$geoIntersects` what touches one. For points on a flat plan, such as a game's map, there is the `2d` index.

## Vector similarity search

A vector is a list of numbers. An embedding is a vector that an AI model makes for a text or an image, so that things with alike meaning get alike numbers. Three operators compare vectors. So a pipeline finds the documents most like another one:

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

The nearer `likeness` is to 1, the more alike: `tea with milk` comes first. The vectors here have three numbers to be short; a model's have hundreds.

This looks at every document, so put a `$match` before it that leaves thousands of documents rather than millions. For more, use `$vectorSearch`, which has an index.

## Search with Atlas's commands

`$search` and `$vectorSearch` work as in MongoDB Atlas, with the same definitions of indexes. In `mongosh`, `db.jackets.createSearchIndex()` makes an index too. Search words, with a wrong letter forgiven:

```js title="shell"
db.jackets.insertMany([
  { title: "Red rain jacket", v: [0.9, 0.1, 0.0] },
  { title: "Wool scarf", v: [0.0, 0.2, 0.9] },
])
db.runCommand({ createSearchIndexes: "jackets", indexes: [
  { name: "default", definition: { mappings: { dynamic: true } } },
] })
db.jackets.aggregate([
  { $search: { text: { query: "rain jaket", path: "title", fuzzy: { maxEdits: 1 } } } },
  { $project: { _id: 0, title: 1, score: { $meta: "searchScore" } } },
])
```

Search by meaning, with the vectors that your model makes:

```js title="shell"
db.runCommand({ createSearchIndexes: "jackets", indexes: [
  { name: "by_meaning", type: "vectorSearch", definition: { fields: [
    { type: "vector", path: "v", numDimensions: 3, similarity: "cosine" },
  ] } },
] })
db.jackets.aggregate([
  { $vectorSearch: { index: "by_meaning", path: "v", queryVector: [0.8, 0.2, 0.1], numCandidates: 10, limit: 1 } },
  { $project: { _id: 0, title: 1, score: { $meta: "vectorSearchScore" } } },
])
```

Both find the red rain jacket. An index for `$search` is only its definition, and each query reads the whole collection: with 100,000 documents on 4 cores, 40 words each took 1.4 s. One for `$vectorSearch` keeps a bit for each number in memory: with 100,000 vectors of 768 numbers a search took 1.6 ms on 2 cores, also with a `filter`, and found 99.6% of the true nearest. With `exact: true` it compares all vectors. Neither works in a sharded cluster. [What is supported of them](https://github.com/vinitkumargoel/kalkidb/blob/main/docs/search.md)

## Combine searches with $rankFusion

`$rankFusion` joins the results of several pipelines into one order: a document that stands high in more than one comes first. Here, the pages with the word `garden`, and the pages by title:

```js title="shell"
db.pages.aggregate([
  { $rankFusion: { input: { pipelines: {
    words: [{ $match: { $text: { $search: "garden" } } }, { $sort: { score: { $meta: "textScore" } } }],
    byTitle: [{ $sort: { title: 1 } }],
  } } } },
  { $project: { _id: 0, title: 1 } },
])
```

Bridges of Kerala comes first again, as it stands high in both.

**Next:** [the kinds of collections](collections.md).
