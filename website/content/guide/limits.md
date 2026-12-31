---
title: Limits and differences
description: What differs from MongoDB, what is missing, and how large things may be.
group: Reference
order: 52
---

Of the 561 features that are compared with MongoDB 9.0.9, 538 give the same answer in every case and 23 differ in part. None is missing. In single cases that is 14,369 of 14,423 (26 December 2026).

## Know this first

- **It is in beta.** Nobody has run it in production yet.
- **Indexes must fit in memory.** Past three quarters of it, new documents are refused.
- **Some big queries must fit in memory too.** Sorts, `$group`, `$setWindowFields`, `$fill`, `$bucketAuto` and `$sample` go to disk. Other stages may hold 512 MB.
- **After a crash, a start reads and checks all data.** That takes under a second for a gigabyte in the cache, and about 10 seconds for each on a hard disk. After a normal stop it takes milliseconds.
- **Sets and clusters can't mix** KalkiDB with MongoDB servers.

## Sizes

| | |
| --- | --- |
| A document | 16 MB, 100 levels |
| Data files of a server | 512 GB (256 GB on a Raspberry Pi 3 or 4) |
| Commands that work for long at a time | 128, of which 32 in one collection |
| A transaction | 60 seconds, unless `transactionLifetimeLimitSeconds` says otherwise |
| A call of JavaScript | 60 seconds and 100 MB |
| A stored file | 5 GB in one request, more in parts |

Free space on the disk: data files can be up to half as large again as the data, because the room of deleted documents is only taken back when it pays.

## Not there

- Queryable Encryption (`createEncryptedCollection`). Client-side field level encryption works.
- Atlas Search and `$vectorSearch`. There are [text indexes and operators for vectors](search.md).
- FIPS mode.
- The parts of `serverStatus` about MongoDB's own storage engine.
- `Proxy`, typed arrays and `with` in server-side JavaScript.

## Safer than MongoDB, on purpose

- An address that isn't this machine's needs `--auth`, or `--noAuth` if you mean it.
- Options that can't do anything are refused.
- An empty password is refused.

## Small differences

- `explain` names another index or other bounds for some queries. It is also right to: KalkiDB sometimes uses [an index where MongoDB doesn't](indexes.md#where-kalkidb-does-more-than-mongodb).
- With an index forced by `hint`, a few queries on arrays, wildcard indexes and covered fields give other documents.
- Time series are stored reading by reading, not in buckets. `collStats` has no numbers about buckets.
- A few error messages have other words. The codes are the same, but for a few.
- There is no cache of plans: each query is planned anew.

## What each part can't do yet

| Part | |
| --- | --- |
| [Dashboard](dashboard.md) | shows one server, sends no alerts |
| [HTTP API](http-api.md) | no change streams, no clusters |
| [AI agents](ai-agents.md) | no OAuth, no clusters |
| [File storage](files.md) | no object lock, no clusters, not in `mongodump` |
| [Libraries](embedded.md) | Linux only, no users, no replication, no ready-made packages |
| Windows and macOS | experimental, without `--compress` |
