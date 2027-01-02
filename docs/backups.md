# Backups

Start the server with `--backupTo` and it saves itself, all the time, on another disk or machine. If this one is lost, you lose
seconds of data, and any moment of the last 7 days can be brought back.

| | `--backupTo` | `createBackup` | `mongodump` |
| --- | --- | --- | --- |
| Runs | by itself, all the time | when you call it | when you call it |
| What you can lose | about 10 seconds | everything since the last one | everything since the last one |
| What you get | any moment of the last days | a copy of the data directory at one moment | the documents and index definitions, for KalkiDB or MongoDB |
| [Files](files.md) stored over S3's protocol | saved | saved | **not saved**, only their names. Use `aws s3 sync` or one of the others |
| Where it goes | another disk or machine, or S3, encrypted if you like | the same disk first, then anywhere | anywhere |
| Restoring | `restoreBackup`, `kalkidb restore --from` | start a server on it | `mongorestore` into a running server |

## Saving all the time

```bash
openssl rand -base64 48 > /etc/kalkidb/backup.key     # only if it is to be encrypted. Keep a copy of this file elsewhere!
kalkidb --dbpath /data --replSet rs0 --backupTo /mnt/backup/shop --backupKey /etc/kalkidb/backup.key
```

`/mnt/backup/shop` is an empty directory on another disk or, better, another machine: anything that can be mounted. It must exist, so that a disk that
isn't mounted is noticed. It can also be [a bucket](#to-s3): `--backupTo s3://my-bucket/shop`. The server then sends every change there every 10 seconds, and makes a full backup every day.

| Option | |
| --- | --- |
| `--backupEvery <seconds>` | how often changes are sent (default: 10). So much can be lost with the machine |
| `--backupFull <hours>` | how often a full backup is made (default: 24). The more often, the faster a restore |
| `--backupKeep <days>` | any moment of so many days can be brought back (default: 7). What is older is deleted, also when there is no room for a new one |
| `--backupKey <file>` | encrypt everything with the secret in this file. **Without that file nobody can read the backup, you included** |

- **It needs `--replSet`,** if only as a set of one member (then `rs.initiate()` once). Without it there is no log of changes, and only the full backups are made.
- **A full backup sends only the data files that have changed** since the last one, and everything is compressed.
- **Give all members of a replica set the same `--backupTo`,** if they can all reach it. One of them saves, and when it is lost, another goes on after one and a half minutes. When it comes back with an empty data folder, another that still has all changes goes on at once, and nothing is missing. Only what a majority has is saved, so a restore never brings back what a failover had undone.
  A member that is kept behind the others (`secondaryDelaySecs`) saves only if no other can. A member that is cut off from the others goes on saying how old its newest change is, so `secondsBehind` grows.
- **Each set needs a place of its own.** Two that save to the same one, such as a copy of the cluster that somebody started with the options of the real one, would mix up what belongs to whom. The log warns of it.
- **When the place can't be reached,** the database goes on, says so, and catches up later. An `s3://` place that falls silent is noticed within about a minute. The log holds the last `--oplogSize` megabytes of changes (990). If more are
  written meanwhile, a new full backup is made, and the moments before it are missing.
- **An older state of the data never spoils the backup.** When you start a server on restored data with the same `--backupTo`, it begins a new line there. The old one stays until you delete its folder in `lines/`.
- **Make a full backup now,** before something risky: `db.adminCommand({ createBackup: 1 })`.
- **[Files](files.md) are saved too,** each byte once: a file's content is in the backup before the change that names it. Without `--replSet` they come with the full backups.
  They hardly get smaller, so reckon with their full size. A member of a set that takes over the saving sends only those that the backup lacks. While much is to be sent, as the first time, the database's changes don't wait
  for it: `changesSavedUpTo` says how far those are, `fileBytesToSend` what is left, and `savedUpTo` up to when both are there. A restore to a later moment names the files that had not come yet, and brings back all else.

### To S3

```bash
export AWS_REGION=eu-central-1 AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…
kalkidb --dbpath /data --replSet rs0 --backupTo s3://my-bucket/shop --backupKey /etc/kalkidb/backup.key
```

The bucket must exist. What follows its name is a folder of your choice in it. Everything else on this page works with `s3://` as it does with a directory, `list`, `verify` and `restore` too.

| Variable | |
| --- | --- |
| `AWS_REGION` | the region of the bucket. Needed for Amazon |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN` | who it is. Without them the server asks for the role of its EC2 machine, ECS task or EKS pod (Pod Identity), which is safer: there is no secret to lose |
| `AWS_ENDPOINT_URL_S3` | the address of another service that speaks S3, such as `https://minio.example.com:9000`. Tested with versitygw and [another KalkiDB](tunnels.md#a-backup-on-another-server), not with others |
| `CF_ACCESS_CLIENT_ID`, `CF_ACCESS_CLIENT_SECRET` | a service token, if Cloudflare Access stands before that other service |

- **Rights it needs:** `s3:ListBucket` on the bucket, and `s3:GetObject`, `s3:PutObject`, `s3:DeleteObject` and `s3:AbortMultipartUpload` on `my-bucket/shop/*`.
- **Against attackers and mistakes, turn on versioning** and let the server have no right to `s3:DeleteObjectVersion`. What it deletes can then still be brought back, by someone with another key.
  Let a lifecycle rule remove old versions some days after `--backupKeep`. Object Lock in compliance mode is stricter still: nobody can remove a version before its time.
- **A lifecycle rule must not delete current objects:** a new full backup goes on using files of older ones. Let one end uploads that were cut short (`AbortIncompleteMultipartUpload`).
- **It does not read** `~/.aws`, tokens of an EKS service account (IRSA) or the settings of a proxy.

### Is it working?

`db.serverStatus().kalkidb.backup` says. Have your monitoring look at `state` and `secondsBehind`. The dashboard shows it on its page Server and warns on the first
page, and the log has a `WARNING` with `BACKUP`.

```js
{ to: '/mnt/backup/shop', state: 'ok', savedUpTo: ISODate('…'), secondsBehind: 4, lastFullBackup: ISODate('…'), encrypted: true, … }
```

`state` is `ok`, `failing` or `waiting`, and `message` says why. A member that leaves the saving to another one is `waiting`. So is a new backup until its first full one is done.

**Check the backup itself** once a week or so, from any machine that has the program and reaches the place:

```bash
kalkidb backup list --from /mnt/backup/shop --backupKey backup.key       # which moments can be brought back
kalkidb backup verify --from /mnt/backup/shop --backupKey backup.key     # reads everything. Ends with 0 only if all is well
```

`verify` ends with 2 if something is damaged, or if the newest data can't be brought back because changes are missing. A gap with a full backup after it, as when the log went past what
was saved, is told as a note: only the moments inside it are lost.

Both count [files](files.md) too: `verify` reads the content of all of them.

And restore it now and then: that is the only full proof.

### The machine is lost

On a new one, with the place mounted, or the variables for S3 set:

```bash
kalkidb restore --from /mnt/backup/shop --backupKey backup.key --dbpath /data
kalkidb --dbpath /data --replSet rs0 --backupTo /mnt/backup/shop --backupKey backup.key     # then rs.initiate() in mongosh
```

Then add the other members, empty, with `rs.add()`. If the newest full backup is damaged, an older one is used with more changes on top, and the command says so.
If the content of stored [files](files.md) is damaged or missing in the backup, `restore` names them and stops. With `--evenDamaged` it restores all else; those files are still listed, but can't be read until they are stored again.

Files that were still on their way to the backup when the server was lost are another case: the newest data is restored, those files are named, and `restore` ends with exit status 3. It also says which `--before` gives the last moment at which data and files are both whole.
Rules that delete old files go on after a restore, from a minute after the start, and count from the day a file was stored: files that are overdue by then go. If you need them, take the rules of their buckets away within that minute.

### A sharded cluster

Give every shard and the config servers a `--backupTo` of their own, with a folder for each:

```bash
kalkidb --configsvr --replSet config … --backupTo s3://my-bucket/config
kalkidb --shardsvr  --replSet a      … --backupTo s3://my-bucket/a
kalkidb --shardsvr  --replSet b      … --backupTo s3://my-bucket/b
```

To bring it all back, first ask for the newest moment that all have in common. It prints the restore commands too:

```bash
kalkidb backup common --from s3://my-bucket/config --from s3://my-bucket/a --from s3://my-bucket/b     # --before asks about another moment
kalkidb restore --from s3://my-bucket/a --before 1798293900:3 --dbpath /data/a \
  --hosts config/new1:27019 --hosts a/new2:27018 --hosts b/new3:27018                                 # the same --hosts in each restore
```

`--hosts` says where each set is from now on. Leave it out if nothing has moved. Then start the config servers and the shards with the names their sets had, run `rs.initiate()` in each as
`restore` tells you, and start the routers.

- **It is one moment for the whole cluster.** What was written before it is there, what came later is not, on any shard. A transaction over several shards is there as a whole or not at all, and a chunk that
  was on its way is on one shard. The balancer need not stop for this.
- **Transactions that were being committed at that moment** are settled by the shards themselves, in a few seconds after the start. In our tests it took 8 at most. Until then you may see them on one shard only.
- **For a cluster `--before` takes a `ts`, not a time,** as each server has a clock of its own. `backup common --before <time>` turns one into the other. When the clocks don't agree, it goes by the one in the middle and says so.
- **Read what `backup common` warns of.** It says when a shard that the cluster had at that moment is missing from the list, when a set has lost its newest changes, and when one is so far behind that it holds up all others.
  Such a set is left out of the moment only if nothing of the cluster is missing without it.
- **A name in `--hosts` that the cluster doesn't have** is an error at the config servers. A shard knows only those it has dealt with, and mentions the others. One that is left out keeps its old address, with a warning.
- **After one set was restored alone,** older moments of the whole cluster can still be brought back: the commands that it prints name the right line of that set. The data remembers which moments it was brought back to, so what each set saved before and after is not mixed up.
- **A shard that is restored alone to another address** doesn't take the place of the one that the cluster has by itself: it may be a copy that somebody only wants to look at. When it is to take it, run
  `db.adminCommand({addShard: "b/new3:27018", name: "b"})` at a router after `rs.initiate()`, and don't start the old machine's server again. Config servers that are restored alone to another address
  aren't followed by the shards either: restore the shards with `--hosts` too.
- **With `--auth`,** sign in to the config servers with a user from the backup, such as your administrator, before `rs.initiate()`. The shards take it without one, from the same machine. Give all servers the key file they had, or one new one.
- **You lose up to about 25 seconds,** as a set where nothing changes says only every 10 seconds that it is up to date. While all of them were being written to it was 10 to 15.

### Someone made a mistake

A dropped collection, or an update that hit everything. Find the moment as [below](#undoing-a-mistake) (step 2), restore to a directory of its own and copy back what was lost:

```bash
kalkidb restore --from /mnt/backup/shop --before 1798293900:3 --dbpath /data/restored        # or --before 2026-12-26T14:05:00+05:30
```

It says what the first change left out was, so you can see whether that is the mistake.

If the server's clock was ahead for a while and was set right later, some times came twice. Then `restore` takes no time that could mean two moments, and names the `ts` of each instead.

### What it costs

Measured on a 4-core machine with 4 clients that insert orders of about 500 bytes, everything on one disk, the mean of two runs each of 6 and 8 seconds:

| | without | with `--backupTo` |
| --- | ---: | ---: |
| Inserts one at a time, per second | 7,870 | 7,384 |
| Inserts 1,000 at a time, per second | 224,250 | 223,313 |

The difference is no larger than between two runs of the same kind. With 1.8 million such documents (1,008 MB of data files):

| | |
| --- | ---: |
| The backup: two full ones and all changes | 413 MB |
| A full backup | 2.1 s |
| Server killed and its data deleted under load: writes lost | the last 8.0 s |
| Restore | 2.2 s |
| Start on it | 1.6 s |
| `verify` | 2.7 s |

### What is looked at again

- **Data files that are in the archive already** are not sent again with each full backup. So each is read back once within the days of `--backupKeep`, and all of them when you ask for a full backup (`createBackup: 1` without
  a directory). One that is damaged there is sent again, and the log says so.
- **Of damaged data no backup is made,** neither there nor with `createBackup`, as no server could start from it. Files are checked again before they are sent for the first time. The log and the answer name the file.

### What it does not do yet

- **Google Cloud Storage and Azure** have no support of their own. Mount them, or copy the directory there (`rclone`). Its files are never changed, only added and deleted, except for `writer`.
- **Whoever can write to the place can delete the backup.** Against attackers, let the other machine take snapshots of it, or copies that this one can't reach. In S3, [versioning](#to-s3) does it.

## A copy of the data directory

```js
db.adminCommand({ createBackup: 1, backupDir: "/data/backup-monday" })
```

In the dashboard, this is **Back up now** on the page Server, under Backup.

`backupDir` is an absolute path on the server's machine to a directory that does not exist yet, or is empty, or just a name that begins with
`backup`, for a directory inside the data directory. The answer says how many `bytes` the
backup has and how many of them were copied (`copiedBytes`). Percona's MongoDB has a command of the same name.

- **Writes go on meanwhile.** The backup holds every write that was confirmed before the command, and may hold some that came during it.
- **It must be on the same file system and mount** as the data directory, because the two share files. It may be inside the data directory, where its
  name has to begin with `backup`.
- **It does not protect from a broken disk until you copy it elsewhere**, for example with `rsync -a /data/backup-monday other-machine:/backups/`.
  Nothing changes in it, so take your time.
- **It takes almost no space at first,** at most 64 MB, and up to 256 MB more if there are [files](files.md). As the server cleans up old files, the backup keeps them, up to the full size of the data at
  that moment. Delete backups you have copied.
- **The first start on it is fast,** because the saved indexes come along (the `.idx` files, [more](limits.md#data-and-memory)). A backup made by an
  older version lacks them, and a server of another version than the one that saved them can't use them. The first start then builds the indexes,
  which takes about 4 times as long.
- With `--auth` it takes the right `fsync`, which the roles `hostManager`, `clusterAdmin` and `root` have. The files belong to the server's system
  user, and nobody else can read them.
- A backup in the making is called `<backupDir>.partial`. If the server dies meanwhile, that directory stays: delete it.
- In a sharded cluster, back up each shard and the config servers. Their backups are not of the same moment. [`--backupTo`](#a-sharded-cluster) brings them all to one.

## Restoring into a running server

The dashboard does this under "Restore" on the page Backups, and so does a command:

```js
db.adminCommand({ restoreBackup: 1, before: ISODate("2026-12-26T14:05:00+05:30"), database: "shop", suffix: "_before" })
db.adminCommand({ restoreBackup: 1, backupDir: "backup-monday" })     // a copy that createBackup made
db.adminCommand({ restoreStatus: 1, moments: true })                  // how far it is, and which moments there are
```

The databases of the backup come back **under new names**, as `shop_before`, and nothing that is there is written over: if one of
those names is taken, the restore stops before it writes. Look at the copy, and take from it what was lost.

| Field | |
| --- | --- |
| `backupDir` | a copy that `createBackup` made: an absolute path, or the name of one inside the data directory. Without it, the backup of `--backupTo` |
| `before` | changes from this moment on are left out. Only with `--backupTo`, and without it you get the newest data |
| `database`, `collection` | only this database, or this collection of it |
| `suffix` | what is added to each database's name (default: `_restored`) |

- **Left out:** the databases `admin`, `local` and `config`, so users and settings, and the content of [stored files](files.md).
  For these, and when the server is lost, use `kalkidb restore`, [below](#restoring).
- **Indexes and time series come without `expireAfterSeconds`,** or the server would delete the old documents of the copy right away.
- **It takes room and memory:** a process of its own reads the backup into `restore-stage` inside the data directory, which it deletes
  at the end, and holds it in memory as a server would.
- A restore that fails takes away what it had made. One that the server is stopped in the middle of leaves the new databases half
  full: delete them.
- With `--auth` it takes a user who may read and write every database and has the cluster right `applyOps`, such as `root`.

## Restoring

Copy the backup and start a server on the copy:

```bash
cp -r /data/backup-monday /data/restored
kalkidb --dbpath /data/restored
```

You can also start on the backup itself. The server then goes on writing there, so it is no longer a backup.

The backup of a member of a replica set belongs to that set, so start it with the same `--replSet`. To add a member without copying everything over the
network, start it on a backup of another member and add it with `rs.add()`.

## Undoing a mistake

With `--backupTo` this takes [one command](#someone-made-a-mistake). Without it, two backups made with `createBackup` do.

Someone dropped a collection, or an update hit every document. `kalkidb restore` makes a new data directory with the data as it was just before
that. It takes a backup from before the mistake and applies the changes made after it, up to the moment you name. This needs a server that runs
with `--replSet`, if only as a set of one member, because only then does it keep a log of changes.

**1. Make a backup now.** It holds the log of what happened since the last one. Do it soon, because the server keeps only the newest changes.

```js
db.adminCommand({ createBackup: 1, backupDir: "/data/backup-now" })
```

**2. Find the moment.** If you know the time, use that. Otherwise look for the mistake in the log and take its `ts`:

```js
db.getSiblingDB("local").oplog.rs.find({ op: "c", ns: "shop.$cmd" }).sort({ $natural: -1 })   // drops and other commands
db.getSiblingDB("local").oplog.rs.find({ op: "d", ns: "shop.orders" })                        // deletes; "u" are updates
// { op: 'c', ns: 'shop.$cmd', o: { drop: 'orders' }, ts: Timestamp({ t: 1798293900, i: 3 }), ... }
```

**3. Restore.** Changes from the moment on are left out, so give the `ts` of the mistake itself as `t:i`, or a time with its zone:

```bash
kalkidb restore --backup /data/backup-monday --changes /data/backup-now \
  --before 1798293900:3 --dbpath /data/restored        # or --before 2026-12-26T14:05:00+05:30
```

It says what the first change left out was, so you can see whether that is the mistake. Neither backup is changed. If anything is wrong, it says so and
leaves no directory behind.

**4. Look at the result and use it.** Start a server of its own on it, with another port:

```bash
kalkidb --dbpath /data/restored --port 27117 --replSet rs0     # then rs.initiate() in mongosh
```

What was written after the mistake is not in it. So you often want to copy back only what was lost, for example a dropped collection:

```bash
mongodump --port 27117 --db shop --collection orders --archive | mongorestore --port 27017 --archive
```

To use the restored data in place of the old, let it begin a new set and add empty members to that. Don't add it to the old set: it would copy the
mistake from the other members.

**What to know:**

- **How far back you can go** depends on your backups. Any moment between two backups can be restored if the log in the later one reaches back to the
  earlier one. The log holds the last `--oplogSize` megabytes of changes (990 unless you set it). If there is a gap, the command says so: make backups more often, or keep a longer log.
- **It needs space** for the restored data. On the file system of the backup, files are shared until the server cleans them up.
- **Changes made while the server ran without `--replSet`** are not in the log, so they are missing, and nothing can tell you.
- **Documents that expire** (TTL) are deleted again soon after a server starts on the result. `--setParameter ttlMonitorEnabled=false` prevents that.
- **Changes of users and roles** are restored too, but don't show in `local.oplog.rs`. Name their moment by its time.
- **Times** are those of the server that made the change.
- **In a sharded cluster** use [`--backupTo`](#a-sharded-cluster).

In one run on a 4-core machine, applying 500,000 updates to a backup with 1 million documents took 1.7 seconds in all.

## How it works

**`--backupTo`:** the changes are the records of the replication log, up to what a majority has and what is on the disk, in files of about 8 MB. A full backup is a `createBackup`
whose files are sent one by one. They are named by a hash of what is in them, so that a file that is there already isn't sent again. Every megabyte has a checksum, or with a key AES-256-GCM, which also notices
files that were cut short, swapped or made up. A restore fetches the newest full backup before the moment, and applies the changes after it as a secondary does.

**A cluster:** every message between its servers carries the newest `ts` that the sender knows, and what the receiver writes next gets a later one. So a change from before the moment never depends on one from after it, and
all sets cut at the same `ts` are what the cluster would have if all of it had lost power then. From there it goes on as it does after a power cut.

**`createBackup`:** data files are only added to, and a full one (64 MB) is never written to again. So a backup needs a second name for each full file (a hard link), a
copy of the newest file up to the last write on disk, and the catalog of that moment. That is what a power cut at that moment would leave behind.
The one thing that used to shorten an older file, undoing writes after a failover, now writes a new file instead.

With 1 million documents (330 to 500 MB) and clients updating them all the time, a backup took 5 to 55 ms. The slowest insert during a backup took
5 ms, and the slowest at other times 15 ms.
