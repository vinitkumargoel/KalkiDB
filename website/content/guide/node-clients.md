---
title: Faster Node.js and Mongoose
seo: "Faster Node.js and Mongoose clients | KalkiDB"
description: "Two Node.js packages with the methods of MongoDB's driver and Mongoose, for when the driver, not the database, is the bottleneck."
group: Tools
order: 23
---

One Node.js process is busy with MongoDB's driver long before the database is. These packages send many commands in one write, and so get about ten times as many single reads and writes done under load as MongoDB's driver does with MongoDB (one Node.js process with 64 requests at a time, on one test machine). You don't need them to use KalkiDB: MongoDB's own driver works.

## Which package to use

| You use | Take |
| --- | --- |
| the `mongodb` package | `@kalkidb/client` |
| Mongoose 8 or 9 | `@kalkidb/mongoose`, beside `@kalkidb/client` |

## Install the packages

They need Node.js 20.19 or later, and aren't on npm yet. Make files of them in a copy of the repository:

```bash
cd packages/client && npm install && npm pack      # kalkidb-client-0.1.0.tgz
cd ../mongoose && npm pack                         # kalkidb-mongoose-0.1.0.tgz
```

Then, in your own project, install the files with `npm install <path to the file>`. For Mongoose, install both at once.

## Replace MongoDB's driver

With a server on `localhost:27017`, change the name of the package, and nothing else:

```js
const { MongoClient } = require("@kalkidb/client"); // instead of "mongodb"

const client = await MongoClient.connect("mongodb://localhost:27017");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
console.log(await birds.findOne({ name: "heron" })); // { _id: …, name: 'heron', legs: 2 }
await client.close();
```

It gains the more, the more requests your program handles at a time. With one at a time there is little to gain.

What it lacks: `mongodb+srv://`, X.509 sign-in, GridFS, reading from secondaries, client-side encryption and compression.

## Speed up Mongoose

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

## Handle a lost answer

`MongoNetworkError` means that no answer came. If `e.uncertain` is true, the write may have been done or not, so look before you repeat it. On a [replica set](replica-sets.md), also one of a single member, writes are sent again safely and this hardly ever happens.

**Next:** [connect your application](connect.md), or [see the speed figures](performance.md).
