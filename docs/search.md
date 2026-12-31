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

`similarity` is `cosine`, `euclidean` or `dotProduct`, with up to 8192 dimensions. Every vector that passes the filter is compared, so the
result is always the true nearest ones: `numCandidates` is checked but changes nothing. `$rankFusion` and `$scoreFusion` combine both kinds of
search.

## How it differs from Atlas

- **There is no search engine beside the database.** A search index is only its definition. Each query reads the collection (`$search` twice, to
  count how common the words are), so its time grows with the number of documents. On 4 cores, with 100,000 documents, `$search` over a field of
  40 words took 1.4 s and `$vectorSearch` over vectors of 768 dimensions 0.7 s. A `filter` of a `$vectorSearch` can use an ordinary index.
- **Results are current.** A document can be found as soon as it is written, and an index is ready as soon as it is made.
- **A `$search` or `$vectorSearch` that names an index that isn't there is an error,** where Atlas returns nothing.
- **Not supported:** sharded clusters, custom analyzers, synonyms, `embeddedDocuments`, `moreLikeThis`, `queryString`, `geoShape` and `geoWithin`
  in `$search`, function scores, `scoreDetails`, stored source, `searchSequenceToken` paging, `$$SEARCH_META`, and search indexes on views and
  time series. `$lookup` with `localField` can't have a search in its pipeline; use `let`.
- `mongodump` doesn't take search indexes along, as with Atlas. They are kept in `config.searchIndexes`, so backups of the server have them, and
  `restoreBackup` makes them anew for the collections it restores.
