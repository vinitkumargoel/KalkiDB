---
title: Move from MongoDB
description: Copy your data over, run your application against the copy, compare, and go back if you need to.
group: Start here
order: 5
---

Try KalkiDB beside MongoDB first. Nothing here changes your MongoDB server.

## 1. Start KalkiDB on another port

```bash
kalkidb --dbpath ./kalkidb-data --port 27018
```

If your application uses transactions or change streams, start it as a [replica set of one member](transactions.md#turn-them-on).

## 2. Copy a database

```bash
mongodump --uri mongodb://localhost:27017 --db shop --archive |
  mongorestore --uri mongodb://localhost:27018 --archive
```

Documents, indexes, collection options and views come along. Users don't: [make them anew](security.md#give-each-application-a-user).

## 3. Compare

```bash
kalkidb collections shop --port 27018
kalkidb describe shop.orders --port 27018
```

`dbHash` gives a checksum for each collection on both servers. Equal checksums mean equal documents:

```js title="shell"
db.runCommand({ dbHash: 1 }).collections
```

## 4. Run your application's tests

Point the tests at `mongodb://localhost:27018`. Then look at two pages of the [dashboard](dashboard.md) at `http://localhost:28018`:

- **Overview** warns when a query needs an index.
- **Slow queries** shows what took over 100 ms, and why.

## 5. Read the list of differences

[Limits and differences](limits.md) is short. These come up most:

- **An address that isn't this machine's needs `--auth`.** MongoDB starts and only warns.
- **Indexes live in memory.** Reckon with about 10 bytes for each document, and 13 to 25 more for each index on it.
- **A set or cluster can't mix** KalkiDB and MongoDB servers, so you can't move by adding a member.
- **Queryable Encryption, FIPS mode and Atlas Search** aren't there. Client-side field level encryption works.

## 6. Change over

1. Stop writes to MongoDB.
2. Copy the data once more, into an empty KalkiDB.
3. Change the address in your application, and start it.
4. Turn on [`--backupTo`](backups.md) from the first day.

## Go back

The same tools work the other way:

```bash
mongodump --uri mongodb://localhost:27018 --db shop --archive |
  mongorestore --uri mongodb://localhost:27017 --archive
```

> [!NOTE]
> `mongodump` doesn't take the content of [files stored over S3's protocol](files.md). Copy those with `aws s3 sync`.
