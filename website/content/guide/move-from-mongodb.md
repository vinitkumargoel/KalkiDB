---
title: Move from MongoDB
description: "Migrate from MongoDB to KalkiDB with mongodump and mongorestore: copy the data, compare both, test your application, and go back if needed."
seo: "Migrate from MongoDB with mongodump | KalkiDB"
---

Try KalkiDB beside MongoDB first, on a copy of your data. Nothing in steps 1 to 5 changes your MongoDB server. You need [KalkiDB](install.md), and `mongodump` and `mongorestore` from MongoDB's Database Tools.

**Stay with MongoDB for now** if your application needs Queryable Encryption or FIPS mode, because they aren't there, or fast Atlas Search or `$vectorSearch` over large collections, because [each query reads the whole collection](search.md#search-with-atlass-commands). For anything else, [look up the feature](/mongodb-compatibility#features).

> [!NOTE]
> KalkiDB is in beta, and nobody has run it in production. Keep MongoDB, or a copy of the data, until you are sure.

## 1. Start KalkiDB on another port

MongoDB keeps port 27017, so KalkiDB takes the next one:

```bash
kalkidb --dbpath ./kalkidb-data --port 27018
```

If your application uses transactions or change streams, start it as a [replica set of one member](transactions.md#turn-them-on).

## 2. Copy a database with mongodump

`shop` stands for your database. The first command reads it from MongoDB, and the second writes it into KalkiDB:

```bash
mongodump --uri mongodb://localhost:27017 --db shop --archive |
  mongorestore --uri mongodb://localhost:27018 --archive
```

Leave out `--db shop` to copy all databases. If your MongoDB asks for a sign-in, put name and password into its address.

| | |
| --- | --- |
| Documents, indexes, views, collection options | come along |
| Time series | come along, with all readings |
| Files in GridFS | come along, because they are documents |
| Users | don't come along with `--db`: [make them anew](security.md#give-each-application-a-user) |

## 3. Check that the data arrived

List the collections with their numbers of documents, and look at the fields and indexes of one:

```bash
kalkidb collections shop --port 27018
kalkidb describe shop.orders --port 27018
```

`dbHash` gives a checksum for each collection. Open a shell on each server, with `kalkidb shell shop --port 27018` and with `mongosh shop`, and run:

```js title="shell"
db.runCommand({ dbHash: 1 }).collections
```

Equal checksums mean equal documents.

## 4. Run your application's tests

Point the tests at `mongodb://localhost:27018`. Then look at two pages of the [dashboard](dashboard.md) at `http://localhost:28018`:

- **Overview** warns when a query needs an index.
- **Slow queries** shows what took over 100 ms, and why.

## 5. Read how KalkiDB differs from MongoDB

[Limits and differences](limits.md) is short. These come up most:

- **An address that isn't this machine's needs `--auth`.** MongoDB starts and only warns.
- **Indexes live in memory.** Reckon with about 10 bytes for each document, and 13 to 25 more for each index on it.
- **A set or cluster can't mix** KalkiDB and MongoDB servers, so you can't move by adding a member.
- **Few features differ in part:** [23 of the 561 that are compared](/mongodb-compatibility#differs), most of them in replies about the server.

## 6. Switch your application over

1. Stop writes to MongoDB.
2. Copy the data once more, into an empty KalkiDB, and compare the checksums as in step 3.
3. Change the address in your application, and start it.
4. Turn on [`--backupTo`](backups.md) from the first day.

## Go back to MongoDB

The same tools work the other way. Stop writes to KalkiDB first, and restore into an empty database, because `mongorestore` skips documents whose `_id` is there already:

```bash
mongodump --uri mongodb://localhost:27018 --db shop --archive |
  mongorestore --uri mongodb://localhost:27017 --archive
```

> [!NOTE]
> `mongodump` doesn't take the content of [files stored over S3's protocol](files.md). Copy those with `aws s3 sync`.

Next: [make a backup of the new server](backups.md).
