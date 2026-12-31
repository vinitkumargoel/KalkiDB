---
title: What KalkiDB is
seo: "AI-first database: MongoDB and S3 compatible | KalkiDB"
description: "What KalkiDB is: one server for AI agents over MCP, MongoDB-compatible documents, S3-compatible files and an HTTP API for serverless."
group: Start here
order: 1
---

KalkiDB is an AI-first database, written in Rust, that gives you MongoDB-compatible documents, S3-compatible file storage, MCP for AI agents and an HTTP API for serverless apps in one server.

> [!WARNING]
> KalkiDB is in beta, and nobody has run it in production yet. Try it with data you have a copy of, and keep a [backup](backups.md).

## What you get in one server

- **AI agents over MCP.** MCP (Model Context Protocol) is how AI agents use outside tools. Claude Code, Codex and Grok Build (formerly Cursor) connect to the database itself. At first an agent only reads; you hide fields, approve changes and see what was changed.
- **MongoDB-compatible documents.** A document is a record that looks like a JSON object, and a collection is a group of them. KalkiDB speaks the protocol of MongoDB 9.0, so MongoDB's drivers (the libraries your code calls) and tools work with it.
- **S3-compatible file storage.** Images, documents and backups, over the protocol of Amazon's S3.
- **An HTTP API for serverless.** Cloudflare Workers, Vercel Functions, AWS Amplify and anything else that sends web requests can use the database.

"AI-first" means that agents connect to the database itself, carefully. It does not mean vector search: KalkiDB can [compare vectors](search.md#vector-similarity-search), but has no vector index.

## Five ways in

| Way in | For | Port in this guide | Turn it on with |
| --- | --- | --- | --- |
| [MCP](ai-agents.md) | AI agents | 29017 | `--auth --mcp 29017` |
| [MongoDB's protocol](connect.md) | your application, `mongosh` | 27017 | on by itself |
| [S3's protocol](files.md) | files: `aws`, boto3, `rclone` | 31017 | `--auth --s3 31017` |
| [HTTP](http-api.md) | serverless functions, any language | 30017 | `--auth --http 30017` |
| [Dashboard](dashboard.md) | you, in a browser | 28017 | on by itself |

MCP, HTTP and S3 are off until you switch them on, and each needs `--auth`. All of them at once:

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

## How compatible is it with MongoDB?

It is tested against a real MongoDB. Of 561 tested features, 538 give MongoDB's answer in every case, and 23 differ in part: 14,369 of 14,423 cases give the same answer. An application usually only needs another address. [What differs from MongoDB](limits.md)

## Find your way

| You want to | Use | Read |
| --- | --- | --- |
| Store and query documents | any MongoDB driver | [Documents](documents.md), [Aggregation](aggregation.md) |
| Make queries fast | indexes, and columns that come by themselves | [Indexes](indexes.md), [Performance](performance.md) |
| Search words, places or vectors | `$text`, `$near`, similarity operators | [Search](search.md) |
| Change several documents or none | transactions | [Transactions](transactions.md) |
| React to changes | change streams | [Change streams](change-streams.md) |
| Keep data in shape | schemas, views, time series | [Kinds of collections](collections.md) |
| Look at data and manage it in a browser | the dashboard | [Dashboard](dashboard.md) |
| Work from a terminal, or a script | `kalkidb find`, `kalkidb update` and 21 more | [Command line](command-line.md), [The shell](shell.md) |
| Run it inside your program, without a server | libraries for Python, Node.js, Rust and C | [Embedded](embedded.md) |
| Survive a lost machine | `--backupTo`, `--replSet` | [Backups](backups.md), [Replica sets](replica-sets.md) |
| Spread data over machines | `--shardsvr`, `--configdb` | [Sharding](sharding.md) |

The [feature list](features.md) names every command, stage and operator.

## What to know before you rely on it

- **A single server** is the best tested way to run it. Sharding and file storage are the newest parts.
- **Indexes must fit in memory.** An index is what makes a search fast. Documents don't have to fit.
- **A power cut can lose the last 100 ms of writes,** as with MongoDB's defaults. Write with [`j: true`](documents.md#how-safe-is-a-write) what must not be lost.
- **Linux** is the system to use. The builds for Windows and macOS are experimental.

[All limits and differences from MongoDB](limits.md)

## Start here

1. [Install KalkiDB](install.md)
2. [Store and find your first documents](first-steps.md)
3. [Connect your application](connect.md), [connect an AI agent](ai-agents.md) or [move your data from MongoDB](move-from-mongodb.md)
