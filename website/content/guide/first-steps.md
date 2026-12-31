---
title: First steps
description: "A five-minute tutorial: start KalkiDB, insert documents, find, update and delete them, group them, add an index and open the dashboard."
seo: "First steps: your first database | KalkiDB"
group: Start here
order: 3
---

This takes about five minutes. You start a server, store a few orders, ask questions about them and look at them in a browser.

Two words first. A **document** is one record, written like a JSON object. A **collection** is a group of documents, what an SQL database calls a table. Documents in one collection need not have the same fields.

## Before you start

KalkiDB is one program, `kalkidb`, and this page needs nothing else. Take the line that fits you:

| You have | Do this |
| --- | --- |
| nothing yet | [get the program](install.md), then start at step 1 |
| Docker | run the two commands below, then go on with step 3 |
| the Linux service from the installer or a package | it runs already: go on with step 2 |

With Docker:

```bash
docker run -d --name kalkidb -v kalkidb-data:/data \
  -p 127.0.0.1:27017:27017 -p 127.0.0.1:28017:28017 \
  -e KALKIDB_ROOT_USERNAME=admin -e KALKIDB_ROOT_PASSWORD=change-me \
  ghcr.io/vinitkumargoel/kalkidb:latest --dashboard 0.0.0.0:28017
docker exec -it kalkidb kalkidb shell shop -u admin
```

The shell asks for the password, here `change-me`.

## 1. Start the database server

```bash
kalkidb --dbpath ./data
```

It makes the directory `data` and listens on `localhost:27017`. Only programs on this machine can connect, and nobody has to sign in. Leave this terminal open: Ctrl+C stops the server.

## 2. Open the shell

In another terminal:

```bash
kalkidb shell shop
```

`shop` is the database. It doesn't have to exist: it is made when you store something. The [shell](shell.md) shows a prompt, where you type the commands below. `exit` leaves it.

## 3. Store some orders

```js title="shell"
db.orders.insertMany([
  { item: "tea", city: "Pune", amount: 2, price: 4.5, paid: true },
  { item: "milk", city: "Pune", amount: 1, price: 1.2, paid: false },
  { item: "tea", city: "Delhi", amount: 5, price: 4.5, paid: true },
  { item: "bread", city: "Delhi", amount: 3, price: 2, paid: false },
])
```

The shell answers with `acknowledged: true` and the new ids. Each document gets an `_id`, its name within the collection, unless you give one.

## 4. Find them again

```js title="shell"
db.orders.find({ item: "tea" })                                  // all orders for tea
db.orders.find({ amount: { $gte: 2 }, city: "Delhi" })           // two conditions
db.orders.find({}, { _id: 0, item: 1, amount: 1 }).sort({ amount: -1 }).limit(2)
db.orders.countDocuments({ paid: false })
```

`{ $gte: 2 }` means 2 or more. The last line answers `2`: milk and bread are not paid.

## 5. Change and delete

```js title="shell"
db.orders.updateOne({ item: "milk" }, { $set: { paid: true }, $inc: { amount: 1 } })
db.orders.deleteMany({ paid: false })
```

The first line marks the milk as paid (`$set`) and adds 1 to its amount (`$inc`). The second removes what is still unpaid, the bread.

## 6. Add up totals for each city

```js title="shell"
db.orders.aggregate([
  { $group: { _id: "$city", total: { $sum: { $multiply: ["$amount", "$price"] } } } },
  { $sort: { total: -1 } },
])
```

This is an [aggregation](aggregation.md): the documents go through stages, here grouping and sorting. It answers:

```text
[ { _id: 'Delhi', total: 22.5 }, { _id: 'Pune', total: 11.4 } ]
```

## 7. Add an index

```js title="shell"
db.orders.createIndex({ city: 1, amount: -1 })
db.orders.find({ city: "Pune" }).explain("executionStats").executionStats.totalDocsExamined
```

An [index](indexes.md) lets a query go straight to what it asks for. The answer is `2`: only the two orders of Pune were looked at, not all three.

## 8. Look at it in the browser

Open <http://localhost:28017> on the same machine. Under **Collections** you can browse and edit the orders, see which fields they have, and build indexes. With Docker, sign in as `admin`. [More about the dashboard](dashboard.md)

## Where to go next

- [Connect an AI agent](ai-agents.md) to the same database

- [Connect your application](connect.md), in Node.js, Python or another language
- [Store files over S3's protocol](files.md) on the same server
- [Everything you can do with documents](documents.md)
- [Let other machines in, safely](security.md)
- [Keep a backup](backups.md)
