---
title: What KalkiDB is
description: One small program that MongoDB's drivers already know how to talk to, and what you can do with it.
group: Start here
order: 1
---

KalkiDB is a document database. It is one program, written in Rust, and it speaks the protocol of MongoDB 9.0. MongoDB's drivers, `mongosh`, `mongodump` and `mongorestore` work with it, so an application usually only needs another address.

```js title="shell"
db.birds.insertOne({ name: "heron", legs: 2 })
db.birds.find({ legs: 2 })
```

## What is in the program

Everything below is part of the same file. The parts you don't turn on don't listen anywhere.

| You want to | Use | Guide |
| --- | --- | --- |
| Store and query documents | any MongoDB driver | [Documents](documents.md), [Aggregation](aggregation.md) |
| Make queries fast | indexes, and columns that come by themselves | [Indexes](indexes.md), [Performance](performance.md) |
| Change several documents or none | transactions | [Transactions](transactions.md) |
| React to changes | change streams | [Change streams](change-streams.md) |
| Type commands | `kalkidb shell` | [The shell](shell.md) |
| Script it, or let a coding agent use it | `kalkidb find`, `kalkidb update` and 20 more | [Command line](command-line.md) |
| Look around in a browser | the dashboard, on port 28017 | [Dashboard](dashboard.md) |
| Let AI agents in, with approvals | `--mcp` | [AI agents](ai-agents.md) |
| Use it from serverless functions | `--http` | [HTTP API](http-api.md) |
| Store files, as with Amazon S3 | `--s3` | [Files](files.md) |
| Run it without a server | the libraries for Python, Node.js, Rust and C | [Embedded](embedded.md) |
| Survive a lost machine | `--backupTo`, `--replSet` | [Backups](backups.md), [Replica sets](replica-sets.md) |
| Spread data over machines | `--shardsvr`, `--configdb` | [Sharding](sharding.md) |

The [feature list](features.md) names every command, stage and operator.

## Before you rely on it

> [!WARNING]
> KalkiDB is in beta, and nobody has run it in production yet. Try it with data you have a copy of, and keep a [backup](backups.md).

- **A single server** is the best tested way to run it. Sharding and file storage are the newest parts.
- **Indexes must fit in memory.** Documents don't have to.
- **A power cut can lose the last 100 ms of writes,** as with MongoDB's defaults. Write with `j: true` what must not be lost.
- **Linux** is the system to use. The builds for Windows and macOS are experimental.

[All limits and differences from MongoDB](limits.md)

## Where to start

1. [Install it](install.md)
2. [Store and find your first documents](first-steps.md)
3. [Connect your application](connect.md), or [bring your data from MongoDB](move-from-mongodb.md)
