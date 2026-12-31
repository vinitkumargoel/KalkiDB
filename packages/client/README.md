# KalkiDB for Node.js servers

The fast way from Node.js to a KalkiDB server. The methods are those of MongoDB's driver, and types for TypeScript are included.

```js
const { MongoClient } = require("@kalkidb/client"); // instead of "mongodb"

const client = await MongoClient.connect("mongodb://localhost:27017");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
console.log(await birds.findOne({ name: "heron" }));
await client.close();
```

MongoDB's own driver works with KalkiDB too. But one Node.js process is busy with it long before the database is, so KalkiDB is hardly faster there than MongoDB.

| One Node.js process, 64 requests at a time, /s | MongoDB 9.0.9, its driver | MongoDB, this package | KalkiDB, MongoDB's driver | KalkiDB, this package |
| --- | ---: | ---: | ---: | ---: |
| Read by id | 15,600 | 89,200 | 18,800 | 186,000 |
| Insert | 21,900 | 77,600 | 27,400 | 228,000 |
| Update | 22,600 | 49,700 | 32,700 | 223,000 |
| 70% reads, 30% writes | 16,200 | 79,400 | 19,800 | 180,000 |
| Query for 20 documents | 5,300 | 21,400 | 5,780 | 21,800 |
| Read by id, one request at a time | 11,900 | 16,500 | 17,500 | 26,100 |
| Web server, a read for each page | 8,850 | 33,400 | 9,550 | 34,800 |

So this package on KalkiDB does about 10 times the single reads and writes of MongoDB's driver on MongoDB. With this package on both, KalkiDB is 2 to 4.5 times as fast, and level for the lists and pages.

Mongoose brings its own driver and doesn't use this package. [What it gets from KalkiDB](../../docs/benchmarks.md#with-mongoose)

[How this was measured, and why the last three gain less](../../docs/benchmarks.md#with-mongodbs-driver-and-with-our-client)

It isn't on npm yet: `npm install && npm pack` in this directory makes `kalkidb-client-0.1.71.tgz`, which `npm install <path>` puts into any project.

## Why it is faster

MongoDB's driver has a connection for each command that is on its way, and a write to the system for each. This package sends all commands that a program asks for in one turn of the event loop
in one write, over two connections, and most of the answers come back in one too. The more requests a program handles at a time, the more that saves. With one at a time, little is left to save.

The server answers the commands of one connection in their order, so a slow one would hold up those behind it. So the package keeps an eye on how long each kind of command takes, by its collection and
the fields it asks for:

- Kinds that were quick three times in a row share the two connections.
- New kinds are tried on a third one.
- Slow ones get a connection each, as in MongoDB's driver. So do transactions, writes with `j: true` or `w: "majority"`, all writes to a replica set unless they say `w: 1`, `getMore`, and
  commands of more than 64 kB or 10 documents.

A kind that turns slow holds up those behind it once, until its answer is there.

## Options

In the address or as the second argument, with the names of MongoDB's driver:

| Option | |
| --- | --- |
| `auth`, `authSource`, `authMechanism` | who signs in, with `SCRAM-SHA-256` or `SCRAM-SHA-1` |
| `tls`, `tlsCAFile`, `tlsCertificateKeyFile`, `tlsCertificateKeyFilePassword`, `tlsAllowInvalidCertificates`, `tlsAllowInvalidHostnames`, `tlsInsecure` | encryption; or `ca`, `cert`, `key`, `passphrase`, `servername` and the like, as Node.js takes them |
| `replicaSet` | the name that the set must have. Without it, the primary is found too |
| `directConnection` | stays with the server in the address, also if it isn't the primary |
| `retryReads`, `retryWrites` | on unless you say otherwise |
| `serverSelectionTimeoutMS`, `connectTimeoutMS` | 30,000 each |
| `socketTimeoutMS` | gives a connection up after so long without an answer; never unless you say otherwise |
| `heartbeatFrequencyMS` | how often it looks whether a server that owes an answer is still there, 10,000 |
| `maxPoolSize`, `waitQueueTimeoutMS` | connections for commands that need their own, 100, and how long to wait for one, for ever |
| `sharedConnections` | connections that quick commands share, 2 |
| `writeConcern`, `w`, `j`, `journal`, `wtimeoutMS` | how safe a write is before it is confirmed |
| `ignoreUndefined`, `promoteLongs`, `useBigInt64`, ... | how documents are read and written |

An option that the package doesn't know is an error, not passed over. Some that change nothing here are taken without effect, such as `minPoolSize` and `compressors`.

## When something goes wrong

- **`MongoServerError`** comes from the database, with MongoDB's `code`: 11000 for a value that is there already.
- **`MongoNetworkError`** means that no answer came. Reads are sent once more before that. Writes are too, if they change one document each and the server is a replica set, which knows them again
  and does them once. Otherwise `e.uncertain` is true: the write may have been done, so look before you repeat it.
- **`MongoServerSelectionError`** means that no server took commands for 30 seconds. Until then a command waits, so that a restart or another primary often goes unnoticed.

A change stream goes on after the last change by itself.

## What is different from MongoDB's driver

- Reads go to the primary only.
- There is no `mongodb+srv://`, X.509 sign-in, compression, client-side encryption, GridFS or events about commands, and no causal consistency in sessions.
- Mongoose needs MongoDB's driver. [`@kalkidb/mongoose`](../mongoose/README.md) puts this package beside it, so that Mongoose is fast too.
- Up to `sharedConnections` + 1 connections come on top of `maxPoolSize`.
- `signal` ends the wait for an answer. A write that was sent may be done all the same.
- In a session outside of a transaction, writes to a replica set are numbered apart from it, so that several can be sent at once.
- If two members both believe that they are the primary for a moment, the first that answers is taken. Writes with `w: "majority"` are safe from that.

## Build it

`driver.js` and `index.d.ts` are made from the [package without a server](../node/README.md): `npm run build`. The tests need a server program, `cargo build --release`, or its path in `KALKIDB_BINARY`:

```bash
npm install
npm test
```
