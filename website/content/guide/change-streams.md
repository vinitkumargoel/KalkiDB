---
title: Change streams
description: Let a program hear of every insert, update and delete as it happens, and miss none.
group: Work with data
order: 16
---

A change stream tells a program what changed, in order. Use it to refresh a cache, feed a search engine, or show changes live. It needs a replica set, as [transactions](transactions.md#turn-them-on) do; one member is enough.

## Watch from the terminal

```bash
kalkidb watch shop.orders --seconds 30
```

## In Node.js

```js
const stream = orders.watch([{ $match: { operationType: "insert" } }]);
for await (const change of stream) {
  console.log(change.fullDocument);
}
```

## In Python

```python
with orders.watch(full_document="updateLookup") as stream:
    for change in stream:
        print(change["operationType"], change.get("fullDocument"))
```

You can watch a collection, a database (`db.watch()`) or everything (`client.watch()`).

## What a change says

| Field | |
| --- | --- |
| `operationType` | `insert`, `update`, `replace`, `delete`, `drop`, `rename`, `invalidate` and others |
| `documentKey` | the `_id` of the document |
| `fullDocument` | the whole document, for inserts and replacements. For updates ask for it with `fullDocument: "updateLookup"` |
| `updateDescription` | which fields an update set and removed |
| `_id` | the resume token |

## Miss nothing

Keep the `_id` of the last change that you have dealt with, and go on from there after a restart:

```js
const stream = orders.watch([], { resumeAfter: lastToken });
```

That works as long as the change is still in the server's log of changes, which holds 990 MB unless `--oplogSize` says otherwise. After that you get `ChangeStreamHistoryLost`, and have to read the collection anew.

## See what was there before

```js title="shell"
db.createCollection("prices", { changeStreamPreAndPostImages: { enabled: true } })
```

With `fullDocumentBeforeChange: "whenAvailable"`, each change then also has the document as it was.

## What it costs

A stream that waits costs next to nothing until something is written. Ten of them slow each write to what they watch by about 0.02 ms, a hundred by nearly 1 ms. So let one program watch and pass changes on, rather than opening one stream for each visitor.

To be told of new **files**, a bucket can also [send a web request](file-buckets.md#tell-a-program-of-new-files).
