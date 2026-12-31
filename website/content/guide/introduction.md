---
title: What KalkiDB is
seo: "AI-first database: MongoDB and S3 compatible | KalkiDB"
description: "An AI-first database server in Rust: MongoDB-compatible documents, S3-compatible file storage, and MCP and HTTP built in."
group: Start here
order: 1
---

KalkiDB is an AI-first database that is MongoDB-compatible and S3-compatible, with MCP and HTTP built in, in one server written in Rust.

- **AI-first.** Agents such as Claude Code, Codex and Cursor work with your data over MCP (Model Context Protocol, the way AI agents use outside tools). The database is the MCP server. At first an agent only reads; you hide fields, approve changes and see what was changed.
- **MongoDB-compatible.** It stores documents: records that look like JSON objects, kept in groups called collections. It speaks the protocol of MongoDB 9.0, so MongoDB's drivers (the libraries your code calls) and tools work with it.
- **S3-compatible.** It keeps images, documents and backups too, and speaks the protocol of Amazon's S3.
- **Ready for serverless.** Cloudflare Workers, Vercel Functions, AWS Amplify and anything else that sends web requests reach it over HTTP.

## Five ways into one server

| Way in | For | Turn it on with |
| --- | --- | --- |
| [MongoDB's protocol](connect.md) | your application, `mongosh` | on, port 27017 |
| [MCP](ai-agents.md) | AI agents | `--auth --mcp 29017` |
| [HTTP](http-api.md) | serverless functions, any language | `--auth --http 30017` |
| [S3's protocol](files.md) | files: `aws`, boto3, `rclone` | `--auth --s3 31017` |
| [Dashboard](dashboard.md) | you, in a browser | on, port 28017 |

All of them at once:

```bash
kalkidb --dbpath ./data --auth --mcp 29017 --http 30017 --s3 31017
```

`--auth` makes every program sign in. The first time, open <http://localhost:28017> and make the first user. The ports answer only the same machine until you [let others in](security.md#let-other-machines-in).

## Try the database

In KalkiDB's [shell](shell.md), a prompt for typing commands, this stores a document and finds it again:

```js title="shell"
db.birds.insertOne({ name: "heron", legs: 2 })
db.birds.find({ legs: 2 })
```

The answer to the second line is the document, with an `_id` that the database gave it:

```text
[ { _id: ObjectId('…'), name: 'heron', legs: 2 } ]
```

As a MongoDB alternative written in Rust, it is tested against the real one: of 561 tested features, 538 give MongoDB's answer in every case: 14,369 of 14,423 cases. An application usually only needs another address. [What differs from MongoDB](limits.md)

## What else it does

| You want to | Use | Guide |
| --- | --- | --- |
| Store and query documents | any MongoDB driver | [Documents](documents.md), [Aggregation](aggregation.md) |
| Make queries fast | indexes, and columns that come by themselves | [Indexes](indexes.md), [Performance](performance.md) |
| Change several documents or none | transactions | [Transactions](transactions.md) |
| React to changes | change streams | [Change streams](change-streams.md) |
| Script it, or let an agent with a terminal use it | `kalkidb find`, `kalkidb update` and 21 more | [Command line](command-line.md) |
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
3. [Connect your application](connect.md), [connect an AI agent](ai-agents.md) or [move your data from MongoDB](move-from-mongodb.md)
