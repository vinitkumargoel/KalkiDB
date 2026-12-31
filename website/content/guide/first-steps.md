---
title: First steps
description: Start a server, store documents, find them, change them and look at them in a browser.
group: Start here
order: 3
---

This takes about five minutes. You need the program, from [any of the ways to install it](install.md).

## 1. Start a server

```bash
kalkidb --dbpath ./data
```

It makes the directory `data` and listens on `localhost:27017`. Only programs on this machine can connect, and nobody has to sign in. Ctrl+C stops it.

## 2. Open the shell

In another terminal:

```bash
kalkidb shell shop
```

`shop` is the database. It doesn't have to exist: it is made when you store something.

## 3. Store some orders

```js title="shell"
db.orders.insertMany([
  { item: "tea", city: "Pune", amount: 2, price: 4.5, paid: true },
  { item: "milk", city: "Pune", amount: 1, price: 1.2, paid: false },
  { item: "tea", city: "Delhi", amount: 5, price: 4.5, paid: true },
  { item: "bread", city: "Delhi", amount: 3, price: 2, paid: false },
])
```

Each document gets an `_id` of its own, unless you give one.

## 4. Find them again

```js title="shell"
db.orders.find({ item: "tea" })                                  // all orders for tea
db.orders.find({ amount: { $gte: 2 }, city: "Delhi" })           // two conditions
db.orders.find({}, { _id: 0, item: 1, amount: 1 }).sort({ amount: -1 }).limit(2)
db.orders.countDocuments({ paid: false })
```

## 5. Change and delete

```js title="shell"
db.orders.updateOne({ item: "milk" }, { $set: { paid: true }, $inc: { amount: 1 } })
db.orders.deleteMany({ paid: false })
```

## 6. Ask a question about all of them

```js title="shell"
db.orders.aggregate([
  { $group: { _id: "$city", total: { $sum: { $multiply: ["$amount", "$price"] } } } },
  { $sort: { total: -1 } },
])
```

## 7. Make it fast

```js title="shell"
db.orders.createIndex({ city: 1, amount: -1 })
db.orders.find({ city: "Pune" }).explain("executionStats").executionStats.totalDocsExamined
```

## 8. Look at it in the browser

Open <http://localhost:28017> on the same machine. Under **Collections** you can browse and edit the orders, see which fields they have, and build indexes.

## Where to go next

- [Connect your application](connect.md)
- [Everything you can do with documents](documents.md)
- [Let other machines in, safely](security.md)
- [Keep a backup](backups.md)
