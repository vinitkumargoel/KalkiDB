---
title: Backups
description: Save every change elsewhere within seconds, bring any moment back, and undo a mistake.
group: Run it
order: 41
---

| | `--backupTo` | `createBackup` | `mongodump` |
| --- | --- | --- | --- |
| Runs | all the time, by itself | when you call it | when you call it |
| You can lose | about 10 seconds | all since the last one | all since the last one |
| You get | any moment of the last days | a copy of one moment | documents and indexes, for MongoDB too |
| [Files](files.md) | saved | saved | **not saved** |

Take `--backupTo` for anything that matters.

## Save all the time

```bash
openssl rand -base64 48 > /etc/kalkidb/backup.key
kalkidb --dbpath /data --replSet rs0 --backupTo /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
```

Then start the set once, [with the name](transactions.md#turn-them-on) by which applications reach the server.

- `/mnt/backup/shop` is an empty directory that exists already, on another disk or, better, another machine.
- `--backupKey` encrypts everything. **Keep a copy of the key file elsewhere: without it nobody can read the backup, you included.**
- Without `--replSet` there is no log of changes, and only the daily full backups are made.

| Option | |
| --- | --- |
| `--backupEvery <seconds>` | how often changes are sent (default: 10) |
| `--backupFull <hours>` | how often a full backup is made (default: 24) |
| `--backupKeep <days>` | how far back you can go (default: 7) |

### To S3

```bash
export AWS_REGION=eu-central-1 AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…
kalkidb --dbpath /data --replSet rs0 --backupTo s3://my-bucket/shop --backupKey /etc/kalkidb/backup.key
```

On EC2, ECS and EKS the role of the machine is used when there are no keys. For another service that speaks S3, set `AWS_ENDPOINT_URL_S3`. Turn on versioning in the bucket, so that nobody who gets into the server can wipe out the backup.

### Is it working?

```js title="shell"
db.serverStatus().kalkidb.backup
```

Let your monitoring look at `state`, which should be `ok`, and `secondsBehind`. Check the backup itself once a week:

```bash title="run backup"
kalkidb backup list --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
kalkidb backup verify --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
```

`verify` reads everything, and ends with 0 only if all is well.

## The machine is lost

On a new one:

```bash title="run restore"
kalkidb restore --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key --dbpath /data/new
```

Start a server on the result with the same `--replSet` and `--backupTo`, and start the set anew with `rs.initiate`, as `restore` tells you.

## Undo a mistake

Someone dropped a collection, or an update hit everything. Find the moment in the log of changes:

```js title="shell"
db.getSiblingDB("local").oplog.rs.find({ op: "c", ns: "shop.$cmd" }).sort({ $natural: -1 })    // drops
db.getSiblingDB("local").oplog.rs.find({ op: "d", ns: "shop.orders" })                         // deletes
```

Take the `ts` of the mistake, as `t:i`, or a time with its zone. Everything before it comes back:

```bash
kalkidb restore --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key --before 1798293900:3 --dbpath /data/restored
```

It says what the first change left out was, so you can see whether that is the mistake. Then start a second server on the result and copy back only what was lost:

```bash
kalkidb --dbpath /data/restored --port 27117
mongodump --port 27117 --db shop --collection orders --archive | mongorestore --port 27017 --archive
```

## A copy by hand

```js title="shell backupdir"
db.adminCommand({ createBackup: 1, backupDir: "/data/backup-monday" })
```

This takes milliseconds while the server goes on working. It has to be on the same file system as the data, so it doesn't protect from a broken disk until you copy it elsewhere. Inside the data directory, its name has to begin with `backup`. To restore, start a server on a copy of it.

With `--backupTo`, `db.adminCommand({ createBackup: 1 })` makes a full backup there now, for example before an update.

> [!WARNING]
> Don't copy the files of a running server with `cp` or `rsync`. The copy may not start, or lack documents.

## A cluster

Give the config servers and each shard a `--backupTo` of their own. `kalkidb backup common --from … --from …` finds the newest moment that all have, and prints the commands to restore it.

## Try it before you need it

Restore a backup now and then, and start a server on it. That is the only full proof.
