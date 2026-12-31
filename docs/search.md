# Search and vector search

`$search` finds documents by their words and `$vectorSearch` by their meaning, with the commands, stages and definitions of
[Atlas Search](https://www.mongodb.com/docs/atlas/atlas-search/) and [Vector Search](https://www.mongodb.com/docs/atlas/atlas-vector-search/).
Drivers need nothing new. The dashboard manages the indexes on the tab Indexes of a collection.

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
in fewer than one of a hundred places a slightly farther document stands where a nearer one was missed.

| | |
| --- | --- |
| Speed | with 100,000 vectors of 768 dimensions on 4 cores, about 3 ms, also beside a client that writes all the time |
| Found | 99.6% of the true 10 nearest, with texts from Wikipedia and 200 queries |
| Memory | 108 bytes for each vector of 768 dimensions: one bit for each, and 12 bytes. Vectors with fewer than 512 dimensions take as much as if they had 512. `vectorBytes` in `db.serverStatus().kalkidb` tells how much all take, and `vectorReads` how many searches used them |

- **All vectors are compared one by one** with `exact: true`, with a `filter`, in collections with fewer than 2048 documents, in capped
  collections, where many documents have several vectors at the path, when there is no memory to spare, and in a transaction or snapshot that no
  longer sees the newest documents. Then the result is always the true nearest ones. With 100,000 vectors as above that took 52 ms for `float32` and
  190 ms for arrays of numbers. A `filter` can use an ordinary index, and then only what that finds is compared.
- **Store `float32` vectors.** They take about a third of the space of arrays and are compared about three times as fast. In Python that is
  `Binary.from_vector(v, BinaryVectorDtype.FLOAT32)`, in JavaScript `Binary.fromFloat32Array(new Float32Array(v))`.
- **`numCandidates` is checked but changes nothing:** how many documents have to be compared shows on the way.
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
