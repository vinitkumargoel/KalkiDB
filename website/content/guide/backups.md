---
title: Backups
description: "Back up KalkiDB, its documents and S3 files, to a disk or to S3 within seconds, restore to any moment and undo a mistake."
seo: "Back up and restore, point in time | KalkiDB"
group: Run it
order: 41
---

| | `--backupTo` | `createBackup` | `mongodump` |
| --- | --- | --- | --- |
| Runs | all the time, by itself | when you call it | when you call it |
| You can lose | about 10 seconds | all since the last one | all since the last one |
| You get | any moment of the last days | a copy of one moment | documents and indexes, for MongoDB too |
| [Files](files.md) | saved | saved | **not saved** |

Take `--backupTo` for anything that matters. It saves documents and stored [files](files.md) together.

## Back up all the time

Make a key once, then start the server with it:

```bash
openssl rand -base64 48 > /etc/kalkidb/backup.key
kalkidb --dbpath /data --replSet rs0 --backupTo /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
```

Then start the set once, [with the name](transactions.md#turn-them-on) by which applications reach the server.

- `/mnt/backup/shop` is an empty directory that exists already, on another disk or, better, another machine.
- `--backupKey` encrypts everything. **Keep a copy of the key file elsewhere: without it nobody can read the backup, you included.**
- `--replSet` makes the server a [replica set](replica-sets.md), which may have just this one member. It keeps the log of changes that point in time restore needs. Without it, only the daily full backups are made.
- Keep the options you already use, such as `--auth` and `--s3`. With `--auth`, a replica set needs `--keyFile` too.

| Option | |
| --- | --- |
| `--backupEvery <seconds>` | how often changes are sent (default: 10) |
| `--backupFull <hours>` | how often a full backup is made (default: 24) |
| `--backupKeep <days>` | how far back you can go (default: 7) |

### Back up to S3

```bash
export AWS_REGION=eu-central-1 AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…
kalkidb --dbpath /data --replSet rs0 --backupTo s3://my-bucket/shop --backupKey /etc/kalkidb/backup.key
```

On EC2, ECS and EKS the role of the machine is used when there are no keys. For another service that speaks S3, set `AWS_ENDPOINT_URL_S3`. Turn on versioning in the bucket, so that nobody who gets into the server can wipe out the backup.

### Is it working?

```js title="shell"
db.serverStatus().kalkidb.backup
```

The answer has these fields, among others:

```text
{ to: '/mnt/backup/shop', state: 'ok', savedUpTo: ISODate('…'), secondsBehind: 4, lastFullBackup: ISODate('…'), encrypted: true }
```

`state` should be `ok`. `waiting` means that the first full backup isn't done yet, or that another member does the saving. With `failing`, read `message`. Let your monitoring look at `state` and `secondsBehind`. Check the backup itself once a week:

```bash title="run backup"
kalkidb backup list --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
kalkidb backup verify --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
```

`list` shows which moments can be brought back. `verify` reads everything, stored files too, and ends with 0 only if all is well (`echo $?` shows it).

## Stored files (S3) in backups

- `--backupTo` sends files too, each byte once. They hardly get smaller, so reckon with their full size. `createBackup` copies them as well.
- While many files are on their way, as the first time, `db.serverStatus().kalkidb.backup` shows `fileBytesToSend`.
- `mongodump` does **not** have file contents. To copy files elsewhere, use `aws s3 sync`.

## The machine is lost

Install KalkiDB on a new one, make the backup directory and your key file reachable (or set the `AWS_…` variables), and restore into a directory that is empty or doesn't exist:

```bash title="run restore"
kalkidb restore --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key --dbpath /data/new
```

It ends with a summary like this:

```text
Restored to /data/new: the newest data in the backup.
  entries of the oplog applied:  6
  the last one:                  2026-12-31T10:44:58.465Z (ts 1798713898:1)
Start a server on it:  kalkidb --dbpath /data/new --replSet rs0
```

Then start a server on the result, with the other options you had before, such as `--auth`, `--keyFile` and `--s3`:

```bash
kalkidb --dbpath /data/new --replSet rs0 --backupTo /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
```

Start the set anew with `rs.initiate`, as `restore` tells you, check your data, and add the other members, empty, with `rs.add()`.

If `restore` stops and names files whose content is missing, `--evenDamaged` restores all the rest. If files were still on their way when the server was lost, it restores the newest data, names them and ends with status 3. [Rules that delete old files](file-buckets.md) start again a minute after the server does: remove them at once if you need files that are overdue.

## Undo a mistake

Someone dropped a collection, or an update hit everything. This needs `--backupTo` and `--replSet`. The log of changes (`local.oplog.rs`) lists what was done, newest first. Find the moment:

```js title="shell"
db.getSiblingDB("local").oplog.rs.find({ op: "c", ns: "shop.$cmd" }).sort({ $natural: -1 })    // drops
db.getSiblingDB("local").oplog.rs.find({ op: "d", ns: "shop.orders" })                         // deletes
```

Each entry has a `ts`, shown as `Timestamp({ t: 1798293900, i: 3 })`. Give the mistake's own `ts` as `t:i`, here `1798293900:3`, or a time with its zone such as `2026-12-26T14:05:00+05:30`. Everything before it comes back:

```bash
kalkidb restore --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key --before 1798293900:3 --dbpath /data/restored
```

It names the first change that it left out, so you can see whether that is the mistake:

```text
  the first one left out:        2026-12-31T10:44:55.436Z (ts 1798713895:1): shop { drop: "orders" }
```

Then start a second server on the result and copy back only what was lost:

```bash
kalkidb --dbpath /data/restored --port 27117
mongodump --port 27117 --db shop --collection orders --archive | mongorestore --port 27017 --archive
```

With sign-in on, give both tools `-u`, `--passwordFile` and `--authenticationDatabase admin`. For a deleted stored file, start the second server with `--auth --s3 31117` as well, and copy it over with `aws s3 cp`.

## A copy by hand

```js title="shell backupdir"
db.adminCommand({ createBackup: 1, backupDir: "/data/backup-monday" })
```

It answers with `ok: 1` and how many `bytes` the copy has. This takes milliseconds while the server goes on working. It has to be on the same file system as the data, so it doesn't protect from a broken disk until you copy it elsewhere. Inside the data directory, its name has to begin with `backup`. To restore, start a server on a copy of it.

With `--backupTo`, `db.adminCommand({ createBackup: 1 })` makes a full backup there now, for example before an update.

> [!WARNING]
> Don't copy the files of a running server with `cp` or `rsync`. The copy may not start, or lack documents.

## A cluster

Give the config servers and each shard a `--backupTo` of their own. `kalkidb backup common --from … --from …` finds the newest moment that all have, and prints the commands to restore it.

## Test a restore before you need it

Restore a backup now and then, and start a server on it with another `--port`. That is the only full proof. Then read [what to do when something breaks](recovery.md).
