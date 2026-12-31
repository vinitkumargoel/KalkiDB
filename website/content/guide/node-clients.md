---
title: Faster Node.js and Mongoose
description: Two packages with the methods you know, for servers where MongoDB's driver is the bottleneck.
group: Tools
order: 23
---

One Node.js process is busy with MongoDB's driver long before the database is. These packages send many commands in one write, and so get about ten times as many single reads and writes done under load.

| You use | Take |
| --- | --- |
| the `mongodb` package | `@kalkidb/client` |
| Mongoose 8 or 9 | `@kalkidb/mongoose`, beside `@kalkidb/client` |

> [!NOTE]
> The packages aren't on npm yet. Make files of them in the repository: run `npm install && npm pack` in `packages/client`, and `npm pack` in `packages/mongoose`. Then install the files with `npm install <path>`.

## Instead of MongoDB's driver

Change the name of the package, and nothing else:

```js
const { MongoClient } = require("@kalkidb/client"); // instead of "mongodb"

const client = await MongoClient.connect("mongodb://localhost:27017");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
await client.close();
```

It gains the more, the more requests your program handles at a time. With one at a time there is little to gain.

What it lacks: `mongodb+srv://`, X.509 sign-in, GridFS, reading from secondaries, client-side encryption and compression.

## With Mongoose

Load it once, where your program starts. Models, schemas and hooks stay as they are:

```js
import "@kalkidb/mongoose";
```

Or don't touch the code at all:

```bash
node --import @kalkidb/mongoose server.js
```

`find`, `findOne`, `save`, `create`, `updateOne`, `deleteOne`, `countDocuments`, `aggregate` and their kind become fast. Sessions, transactions, cursors, change streams and `bulkWrite` go through MongoDB's driver as before.

See whether it is on:

```js
import { status } from "@kalkidb/mongoose/fast";
console.log(status(mongoose.connection)); // { ready: true, fast: 1204, driver: { session: 12 } }
```

## When an answer gets lost

`MongoNetworkError` means that no answer came. If `e.uncertain` is true, the write may have been done or not, so look before you repeat it. On a [replica set](replica-sets.md), also one of a single member, writes are sent again safely and this hardly ever happens.
