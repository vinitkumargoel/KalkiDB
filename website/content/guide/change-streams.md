---
title: Change streams
description: "Watch inserts, updates and deletes as they happen with change streams, from the terminal, Node.js or Python, and resume after a restart."
seo: "Change streams: watch data changes | KalkiDB"
group: Work with data
order: 16
---

A change stream tells a program what changed, in order. Use it to refresh a cache, feed a search engine, or show changes live. It needs a replica set, as [transactions](transactions.md#turn-them-on) do; one member is enough, so [turn that on](transactions.md#turn-them-on) first.

## Watch changes from the terminal

```bash
kalkidb watch shop.orders --seconds 30
```

While it waits, change something from another terminal:

```bash
kalkidb insert shop.orders '{"item": "tea"}'
```

After 30 seconds `watch` ends and shows the changes it saw, with a `resumeToken` from which the next run can go on.

## Watch changes from your application

With a `client` that is [connected](connect.md#connect-from-your-language), the loop waits for the next change and runs until you stop the program:

```js tab="Node.js"
const orders = client.db("shop").collection("orders");
const stream = orders.watch([{ $match: { operationType: "insert" } }]);
for await (const change of stream) {
  console.log(change.fullDocument);
}
```

```python tab="Python"
orders = client.shop.orders
with orders.watch(full_document="updateLookup") as stream:
    for change in stream:
        print(change["operationType"], change.get("fullDocument"))
```

You can watch a collection, a database (`db.watch()`) or everything (`client.watch()`).

## What a change event contains

| Field | |
| --- | --- |
| `operationType` | `insert`, `update`, `replace`, `delete`, `drop`, `rename`, `invalidate` and others |
| `documentKey` | the `_id` of the document |
| `fullDocument` | the whole document, for inserts and replacements. For updates ask for it with `fullDocument: "updateLookup"` |
| `updateDescription` | which fields an update set and removed |
| `_id` | the resume token, a mark of the place in the stream |

## Resume after a restart

Keep the `_id` of the last change that you have dealt with, and go on from there after a restart:

```js
const stream = orders.watch([], { resumeAfter: lastToken });
```

That works as long as the change is still in the server's log of changes, which holds 990 MB unless `--oplogSize` says otherwise. After that you get `ChangeStreamHistoryLost`, and have to read the collection anew.

## Get the document as it was before

Turn this on for each collection:

```js title="shell"
db.createCollection("prices", { changeStreamPreAndPostImages: { enabled: true } })
```

Then ask for it when you watch. Each update, replacement and delete has it in `fullDocumentBeforeChange`:

```js
const stream = db.collection("prices").watch([], { fullDocumentBeforeChange: "whenAvailable" });
```

## What change streams cost

A stream that waits costs next to nothing until something is written. Ten of them slow each write to what they watch by about 0.02 ms, a hundred by nearly 1 ms. So let one program watch and pass changes on, rather than opening one stream for each visitor.

To be told of new **files**, a bucket can also [send a web request](file-buckets.md#tell-a-program-of-new-files).

**Next:** [who may do what](security.md).
