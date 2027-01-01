# Search and vector search

`$search` finds documents by their words and `$vectorSearch` by their meaning, with the commands, stages and definitions of
[Atlas Search](https://www.mongodb.com/docs/atlas/atlas-search/) and [Vector Search](https://www.mongodb.com/docs/atlas/atlas-vector-search/).
Drivers need nothing new. The dashboard manages the indexes on the tab Indexes of a collection. Its tab Search tries them: by words, with what was found marked, or for documents similar to one.

## Search by words

```js
db.products.createSearchIndex("default", { mappings: { dynamic: true } })
db.products.aggregate([
  { $search: { text: { query: "rain jacket", path: "title", fuzzy: { maxEdits: 1 } } } },
  { $limit: 10 },
  { $project: { title: 1, score: { $meta: "searchScore" } } },
])
```

| What | Supported |
| --- | --- |
| Operators | `text` (with `fuzzy`), `phrase` (`slop`), `autocomplete` (`tokenOrder`, `fuzzy`), `wildcard`, `regex`, `equals`, `in`, `range`, `near` (numbers and dates), `exists`, `compound` |
| Scores | BM25, as Lucene works it out; `score: {boost: {value}}` and `{constant: {value}}` |
| Options of the stage | `index`, `highlight`, `count`, `sort` |
| `$searchMeta` | `count`, and `facet` with string, number and date facets |
| Field types | `string` (with `multi`), `autocomplete`, `token`, `number`, `date`, `boolean`, `objectId`, `uuid`, `document` |
| Analyzers | `lucene.standard`, `lucene.simple`, `lucene.whitespace`, `lucene.keyword` and `lucene.<language>` for the languages with word stems |

## Search by meaning

Store the vectors that your embedding model makes, as arrays of numbers or as BSON vectors (`float32`, `int8` or packed bits).

```js
db.products.createSearchIndex("by_meaning", "vectorSearch", { fields: [
  { type: "vector", path: "embedding", numDimensions: 1536, similarity: "cosine" },
  { type: "filter", path: "brand" },
] })
db.products.aggregate([
  { $vectorSearch: { index: "by_meaning", path: "embedding", queryVector: [...], numCandidates: 100, limit: 10, filter: { brand: "Acme" } } },
  { $project: { title: 1, score: { $meta: "vectorSearchScore" } } },
])
```

`similarity` is `cosine`, `euclidean` or `dotProduct`, with up to 8192 dimensions. `$rankFusion` and `$scoreFusion` combine both kinds of search.

The server keeps one bit for each number of a vector in memory ([RaBitQ](https://arxiv.org/abs/2405.12497)), which tells about how near it is. A
search goes through these bits, and compares only the documents that may be among the nearest, with all their numbers. So scores are exact, and
in about one of a hundred places a slightly farther document stands where a nearer one was missed.

| | 100,000 vectors | 1,000,000 vectors |
| --- | --- | --- |
| Speed, with 768 dimensions and 2 cores | 1.6 ms | 2.3 ms |
| The same with a `filter` | 0.9 to 2.0 ms | 2.4 to 7.7 ms |
| Found of the true 10 nearest | 99.6% | 99.1% |
| The index is ready after | 1 s | 9 s, and after another minute it is as fast as above |

These are texts from Wikipedia. [Beside MongoDB](benchmarks.md#vector-search) it is 2.5 to 27 times as fast, and 1.2 times with `exact: true`.

- **With a `filter`, only documents that pass it are looked at.** The server keeps the values of the definition's `filter` fields in memory as
  [columns](columns.md), so no other index is needed for them.
- **From 131,072 documents on, similar vectors form groups,** and a search goes only through the groups that are nearest, until it has seen enough.
  They are made in the background, about a minute for a million vectors. Until then a search goes through all bits, which takes 12 ms.
- **`numCandidates` matters only there:** with more than 20 times `limit`, a search goes through more groups and misses less. How many documents have to
  be compared shows on the way.
- **Memory:** 108 bytes for each vector of 768 dimensions, one bit for each and 12 bytes, and with groups about 150. Vectors with fewer than 512
  dimensions take as much as if they had 512. Making groups takes up to 400 MB more for a while. `vectorBytes` in `db.serverStatus().kalkidb` tells how much all take,
  `vectorReads` how many searches used them, and `vectorReadsInPart` how many of these went only through some groups.
- **All vectors are compared one by one** with `exact: true`, in collections with fewer than 2048 documents, in capped
  collections, where many documents have several vectors at the path, when there is no memory to spare, and in a transaction or snapshot that no
  longer sees the newest documents. Then the result is always the true nearest ones. With 100,000 vectors as above that took 28 ms for `float32`.
  If the values of a `filter` can't be kept as columns, as in collections with fewer than 4096 documents, what passes it is found as for any other query, and all of that is compared.
- **A document is found once,** with the score of its nearest vector, if it has several at the path.
- **Vectors that are far from zero and hardly differ** are compared one by one, as the bits can't tell them apart.
- **Store `float32` vectors.** They take about a third of the space of arrays and are compared several times as fast. In Python that is
  `Binary.from_vector(v, BinaryVectorDtype.FLOAT32)`, in JavaScript `Binary.fromFloat32Array(new Float32Array(v))`.
- **An index can be used at once.** Until its bits are there, about a second for 100,000 vectors, all vectors are compared. They
  follow each write, and are saved when the server stops, so the next start has them. After a crash they are made anew.

## How it differs from Atlas

- **There is no search engine beside the database.** An index for `$search` is only its definition. Each query reads the collection twice, to
  count how common the words are first, so its time grows with the number of documents. On 4 cores, with 100,000 documents, `$search` over a
  field of 40 words took 1.4 s.
- **Results are current.** A document can be found as soon as it is written, and an index is ready as soon as it is made.
- **A `$search` or `$vectorSearch` that names an index that isn't there is an error,** where Atlas returns nothing.
- **Not supported:** sharded clusters, custom analyzers, synonyms, `embeddedDocuments`, `moreLikeThis`, `queryString`, `geoShape` and `geoWithin`
  in `$search`, function scores, `scoreDetails`, stored source, `searchSequenceToken` paging, `$$SEARCH_META`, and search indexes on views and
  time series. `$lookup` with `localField` can't have a search in its pipeline; use `let`.
- `mongodump` doesn't take search indexes along, as with Atlas. They are kept in `config.searchIndexes`, so backups of the server have them, and
  `restoreBackup` makes them anew for the collections it restores.
