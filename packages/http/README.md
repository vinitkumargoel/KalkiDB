# KalkiDB over HTTP

MongoDB's queries from Cloudflare Workers, and everywhere else that has `fetch`. The methods are those of MongoDB's driver, and types for TypeScript are included.

```js
import { connect } from "@kalkidb/http";

const db = connect("https://db.example.com", env.KALKIDB_KEY).db("shop");
await db.collection("orders").insertOne({ item: "tea", amount: 2 });
const orders = await db.collection("orders").find({ amount: { $gt: 1 } }).limit(20).toArray();
```

[How to open the server, get a key and set up a domain](../../docs/http.md)

It isn't on npm yet: `npm install && npm pack` in this directory makes `kalkidb-http-0.171.0.tgz`, which `npm install <path>` puts into any project.

`connect` opens nothing, so you can call it in each request or keep one client for all. There is nothing to close.

| Option | |
| --- | --- |
| `headers` | sent with each request, such as those of Cloudflare Access |
| `retries` | how often a command is sent once more after the connection failed, 2 unless you say otherwise. A server that is busy is asked up to 8 times more, unless this is 0 |
| `timeoutMS` | how long one request may take, 125,000 unless you say otherwise |
| `fetch` | used in the place of the global one |
| `insecure` | lets the key go over `http://` to another machine, where others could read it |

## Several operations in one request

```js
const client = connect("https://db.example.com", env.KALKIDB_KEY);
const [order, stock] = await client.batch((c) => [
  c.db("shop").collection("orders").insertOne({ item: "tea" }),
  c.db("shop").collection("stock").findOneAndUpdate({ item: "tea" }, { $inc: { left: -1 } }),
], { transaction: true });
```

The function starts the operations with the client `c`, and gives them back in a list, without `await`. They run one after another, up to the first that fails, and `batch` throws its error.
`ordered: false` runs the others too: then look at each operation's own promise. With `transaction`, all of them are done, or none. Then the server has to be a replica set, and an operation may not need several commands, such as a `bulkWrite` that inserts and deletes.
If the answer gets lost, a transaction that writes is not sent again: `e.uncertain` is true.

## When something goes wrong

- **`MongoServerError`** comes from the database, with MongoDB's `code`: 11000 for a value that is there already, 13 for something the key may not do.
- **`NetworkError`** means that no answer came. Reads are tried again before that. Writes are too, if they change one document each and the server is a replica set, which knows them again and does
  them once. Otherwise `e.uncertain` is true: the write may have been done, so look before you repeat it.

## What is different from the driver

- There are no change streams.
- `dropDatabase`, `admin().listDatabases()`, `serverStatus()`, `buildInfo()` and `validateCollection()` are refused, whatever the key may do. `rename`, `stats` and capped collections need a key that may manage collections.
- With a key for single collections, `collections()` gives those. `listCollections()` needs `{ nameOnly: true, authorizedCollections: true }`, and `isCapped()` and `options()` don't work.
- `signal` ends the wait for an answer. A write that was sent may be done all the same.
- In a session outside of a transaction, writes are numbered apart from it, so that several can be sent at once.
- Outside of `batch`, each command is a request of its own, and each part of a long result too.
- Transactions need a replica set, and each step of one is a request. `batch` needs only one for all.

## Build it

`driver.js` and `index.d.ts` are made from the package for Node.js: `npm run build`. The tests need a server program, `cargo build --release`, or its path in `KALKIDB_BINARY`:

```bash
npm install
npm test
```

It is tested in Node.js, Deno, Bun and Cloudflare's runtime (`workerd`).
