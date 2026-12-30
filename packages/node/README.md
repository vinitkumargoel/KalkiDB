# KalkiDB for Node.js

MongoDB's queries on a local directory, inside your program. There is no server to start, and the methods are those of MongoDB's driver.

```js
const { MongoClient } = require("kalkidb");

const client = await MongoClient.connect("./data");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
await birds.createIndex({ name: 1 }, { unique: true });
console.log(await birds.findOne({ name: "heron" }));
await client.close();
```

Existing code mostly needs another `require` and a directory in the place of the address. Types for TypeScript are included. ([`packages/client`](../client/README.md) has the same methods for a server.) Short
commands run at once, and longer ones on threads of the package's own. When short ones follow each other for more than 2 milliseconds,
the next answer lets the event loop go on first, so timers and sockets get their turn during a long loop.

- **Transactions and change streams:** `MongoClient.connect("./data", { transactions: true })`. The data keeps this once it is on.
- **Certainty:** a write is safe from a crash of your program at once, and from a power cut within a tenth of a second.
  `await client.flush()` waits for the disk, and the option `j: true` does so for every write.
- **One process at a time** can have a directory open. Workers of `node:cluster` are processes: use one, or a server.

[What differs from a server](../../docs/embedded.md)

## Build it

It needs Linux, Node.js 20.19 or later, Rust and a C compiler; there are no ready-made packages yet.

```bash
cd packages/node
npm install
npm run build
npm test
```
