# KalkiDB for Mongoose

Mongoose, several times faster. Your models, schemas, hooks and queries stay as they are.

**It is not on npm yet**, and neither is `@kalkidb/client`. Run `npm pack` in `packages/client` and in `packages/mongoose` of this repository, and install both files together:

```bash
npm install ./kalkidb-client-<version>.tgz ./kalkidb-mongoose-<version>.tgz        # beside mongoose, which stays installed
```

It works with Mongoose 8 and 9. Use 9: Mongoose 8 brings a version of the `mongodb` driver with a serious fault that is not fixed for it.

Then load it once, where your program starts:

```js
import "@kalkidb/mongoose";          // or: require("@kalkidb/mongoose")
```

That is all. The other files go on with `import mongoose from "mongoose"`, and so do plugins. The address in `mongoose.connect` can stay too: this works with KalkiDB and with MongoDB.

If you would rather not touch the code, start it with `node --import @kalkidb/mongoose server.js`. And if you want to change the imports, `import mongoose, { Schema } from "@kalkidb/mongoose"` gives you the same
Mongoose, with its types for TypeScript.

## How much faster

One Node.js process, 64 requests at a time, with Mongoose 9.14.1:

| Operations per second | MongoDB 9.0.9 | with this package | KalkiDB | with this package |
| --- | ---: | ---: | ---: | ---: |
| `findById` | 14,000 | 71,500 | 16,100 | 73,400 |
| `findById` with `lean()` | 16,200 | 96,700 | 19,400 | 115,000 |
| `create` | 11,800 | 33,400 | 13,200 | 34,100 |
| `updateOne` | 20,400 | 62,300 | 27,400 | 127,000 |
| `findById`, a change, and `save()` | 5,110 | 27,700 | 6,170 | 29,700 |
| 70% `findById`, 15% `updateOne`, 15% `create` | 9,560 | 50,700 | 9,990 | 50,000 |
| `find` with an index, 20 documents | 2,620 | 6,820 | 2,640 | 7,050 |

These are medians of three rounds of `tests/bench/mongoose.js` on a machine with 4 cores, two for the database and two for Node.js. The fewer requests your program handles at a time, the less there is to gain.

## What it does

This is not a copy of Mongoose. It uses the one that you have, and MongoDB's driver below it, which connects, watches the servers and tells of events as before. Only the everyday operations take another way,
over [`@kalkidb/client`](../client/README.md), which sends many commands in one write:

| Fast | As before, through MongoDB's driver |
| --- | --- |
| `find`, `findOne`, `findById`, `exists`, `populate`, `lean` | everything with a session, so also transactions |
| `create` and `save` of a document | `insertMany`, `bulkWrite`, `bulkSave`, and `create` with `ordered` |
| `updateOne`, `updateMany`, `replaceOne`, `deleteOne`, `deleteMany` | `cursor()`, `for await` and `eachAsync` |
| `findOneAndUpdate`, `findOneAndReplace`, `findOneAndDelete` | reading from secondaries |
| `countDocuments`, `estimatedDocumentCount`, `distinct`, `aggregate` | change streams, indexes, `$out`, `$merge`, `explain`, and all else |

An option that the package doesn't know sends the operation through the driver, so nothing is passed over in silence.

A few settings of the connection keep all of it on the driver: `monitorCommands`, `autoEncryption`, `serverApi`, `proxyHost`, sign-in other than by password, and several routers of a sharded cluster.
`mongodb+srv://` addresses work: the driver looks up the servers, and the fast way takes them from there.

## Is it on?

```js
import { status } from "@kalkidb/mongoose/fast";

status(mongoose.connection); // { ready: true, why: undefined, fast: 1204, driver: { session: 12 } }
```

`fast` and `driver` count the operations, the second by what kept them there. `why` says what keeps the whole connection off the fast way.

## What is different

- **Tools that watch MongoDB's driver**, such as OpenTelemetry's instrumentation for `mongodb`, don't see the fast operations. Those that watch Mongoose do. With `monitorCommands: true` the driver does all the work and
  tells of each command.
- **More connections:** up to three, and as many as `maxPoolSize` for slow operations, come on top of the driver's.
- **Order:** writes that you don't wait for may arrive in another order than before. Neither way promises one.
- **Mongoose 7 and older** are not supported: the package says so when it is loaded.

## How it is tested

`npm test` compares about 90 calls with what MongoDB's driver answers, errors included, for Mongoose 9 and 8, and loses connections, servers and answers. It needs a server program, `cargo build --release`, or its path in
`KALKIDB_BINARY`:

```bash
npm install --no-save ../client
npm test
```

`node suite.js <address>` runs Mongoose's own tests on an empty server, over the fast way (with `--stock`: without). In December 2026:

| Mongoose's own tests that pass | Plain Mongoose | With this package |
| --- | ---: | ---: |
| 9.14.1, MongoDB 9.0.9 | 5,334 of 5,334 | 5,334 of 5,334 |
| 9.14.1, MongoDB 9.0.9, replica set | 5,107 of 5,107 | 5,107 of 5,107 |
| 9.14.1, KalkiDB | 5,334 of 5,334 | 5,332 to 5,334 of 5,334 |
| 8.24.15, MongoDB 9.0.9 | 4,333 of 4,333 | 4,333 of 4,333 |

Some fail now and then. Those of change streams do so without the package too: they write before their stream is open. Those of `updatedAt` count on a write that takes longer than a millisecond, and with KalkiDB and this package it often doesn't.
