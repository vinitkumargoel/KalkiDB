---
title: Limits and differences
description: "What differs from MongoDB and from Amazon's S3, what is missing, and how large documents, files and data may be."
seo: "Limits and differences from MongoDB | KalkiDB"
---

This page is what to know before you rely on KalkiDB. Of the 561 features that are compared with MongoDB 9.0.9, 538 give the same answer in every case and 23 differ in part. In single cases that is 14,369 of 14,423 (26 December 2026). [Look up a feature](/mongodb-compatibility#features). What is left out on purpose isn't among the 561, and stands [below](#what-is-missing-from-the-database).

## Know this before you rely on it

- **It is new.** Nobody has run it in production yet. Sharding and file storage are the newest parts.
- **Indexes must fit in memory.** Past three quarters of it, new documents are refused.
- **Some big queries must fit in memory too.** Sorts, `$group`, `$setWindowFields`, `$fill`, `$bucketAuto` and `$sample` go to disk. Other stages may hold 512 MB.
- **After a crash, a start reads and checks all data.** That takes under a second for a gigabyte in the cache, and about 10 seconds for each on a hard disk. After a normal stop it takes milliseconds.
- **A power cut can lose the last 100 ms of writes,** as with MongoDB's own setting, and a second or two if the disk can't keep up. Writes with `j: true` are on the disk when they are answered. A crash of the program alone loses nothing that was answered.
- **Sets and clusters can't mix** KalkiDB with MongoDB servers.

## Size limits

| | |
| --- | --- |
| A document | 16 MB, 100 levels |
| Data files of a server | 512 GB (256 GB on a Raspberry Pi 3 or 4) |
| Commands that work for long at a time | 128, of which 32 in one collection |
| A transaction | 60 seconds, unless `transactionLifetimeLimitSeconds` says otherwise |
| A call of JavaScript | 60 seconds and 100 MB |
| A stored file | 5 GB in one request, more in up to 10,000 parts of 5 MB to 5 GB |
| Name of a file, of a bucket | 1,024 bytes; 3 to 63 small letters, digits, dots and dashes |
| S3 requests at a time | 256. Past that the answer is 503, and programs try again |

Free space on the disk: data files can be up to half as large again as the data, because the room of deleted documents is only taken back when it pays.

## What is missing from the database

- Queryable Encryption (`createEncryptedCollection`). Client-side field level encryption works.
- An index behind `$search`. It [works](search.md#search-with-atlass-commands), but each query reads the whole collection. `$vectorSearch` has an index, but not for searches with a filter. They don't work in a sharded cluster.
- FIPS mode.
- The parts of `serverStatus` about MongoDB's own storage engine.
- `Proxy`, typed arrays and `with` in server-side JavaScript.

## What is missing from the S3 file storage

It speaks S3's protocol, but it is not all of Amazon's S3, and it is new (end of December 2026).

- Access lists beyond `private`, and [bucket policies](file-buckets.md#make-a-folder-public-with-a-bucket-policy) beyond public reading.
- Storage classes of Amazon by name. Old files can [move to cheaper storage](file-buckets.md#move-old-files-to-cheaper-storage) that you name yourself.
- Encryption with your own keys, and signatures of version 2.
- Replication to elsewhere, and sharded clusters.
- Files live on the disks of your server or replica set, not in several data centres. A [backup](backups.md) elsewhere is up to you.

A request to change something it can't do is refused with `NotImplemented`, and nothing is changed. [Every S3 action by name](s3-compatibility.md)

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
| [File storage](files.md) | no clusters, not in `mongodump` |
| [Libraries](embedded.md) | Linux only, no users, no replication, no ready-made packages |
| Windows and macOS | experimental, without `--compress` |
