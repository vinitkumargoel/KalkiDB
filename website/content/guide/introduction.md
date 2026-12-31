---
title: What KalkiDB is
description: "KalkiDB is one server written in Rust with a MongoDB-compatible database and S3-compatible file storage. What works, and what to know first."
seo: "MongoDB and S3 in one server, in Rust | KalkiDB"
group: Start here
order: 1
---

KalkiDB is one server, written in Rust, that gives you both a MongoDB-compatible database and S3-compatible file storage.

- **The database** stores documents: records that look like JSON objects, kept in groups called collections. It speaks the protocol of MongoDB 9.0, so MongoDB's drivers (the libraries your code calls), `mongosh`, `mongodump` and `mongorestore` work with it. An application usually only needs another address.
- **The file storage** keeps images, documents and backups. It speaks the protocol of Amazon's S3, so S3 libraries and `aws s3` work with it. It is off until you [turn it on](files.md).

In KalkiDB's [shell](shell.md), a prompt for typing commands, this stores a document and finds it again:

```js title="shell"
db.birds.insertOne({ name: "heron", legs: 2 })
db.birds.find({ legs: 2 })
```

The answer to the second line is the document, with an `_id` that the database gave it:

```text
[ { _id: ObjectId('…'), name: 'heron', legs: 2 } ]
```

Of 561 tested features, 538 give MongoDB's answer in every case: 14,369 of 14,423 cases. [What differs](limits.md)

## What you can do with one server

Everything below is in the same program. The parts you don't turn on don't listen anywhere.

| You want to | Use | Guide |
| --- | --- | --- |
| Store and query documents | any MongoDB driver | [Documents](documents.md), [Aggregation](aggregation.md) |
| Make queries fast | indexes, and columns that come by themselves | [Indexes](indexes.md), [Performance](performance.md) |
| Change several documents or none | transactions | [Transactions](transactions.md) |
| React to changes | change streams | [Change streams](change-streams.md) |
| Type commands | `kalkidb shell` | [The shell](shell.md) |
| Script it, or let a coding agent use it | `kalkidb find`, `kalkidb update` and 21 more | [Command line](command-line.md) |
| Look around in a browser | the dashboard, on port 28017 | [Dashboard](dashboard.md) |
| Let AI agents in, with approvals | `--mcp` | [AI agents](ai-agents.md) |
| Use it from serverless functions | `--http` | [HTTP API](http-api.md) |
| Store files, as with Amazon S3 | `--s3` | [Files](files.md) |
| Run it without a server | the libraries for Python, Node.js, Rust and C | [Embedded](embedded.md) |
| Survive a lost machine | `--backupTo`, `--replSet` | [Backups](backups.md), [Replica sets](replica-sets.md) |
| Spread data over machines | `--shardsvr`, `--configdb` | [Sharding](sharding.md) |

The [feature list](features.md) names every command, stage and operator.

## Is it ready for production?

> [!WARNING]
> KalkiDB is in beta, and nobody has run it in production yet. Try it with data you have a copy of, and keep a [backup](backups.md).

- **A single server** is the best tested way to run it. Sharding and file storage are the newest parts.
- **Indexes must fit in memory.** An index is what makes a search fast. Documents don't have to fit.
- **A power cut can lose the last 100 ms of writes,** as with MongoDB's defaults. Write with [`j: true`](documents.md#how-safe-is-a-write) what must not be lost.
- **Linux** is the system to use. The builds for Windows and macOS are experimental.

[All limits and differences from MongoDB](limits.md)

## Start in three steps

1. [Install KalkiDB](install.md)
2. [Store and find your first documents](first-steps.md)
3. [Connect your application](connect.md), or [move your data from MongoDB](move-from-mongodb.md)
