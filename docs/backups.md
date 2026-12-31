# Backups

There are two ways to back up a server while it is in use:

| | `createBackup` | `mongodump` |
| --- | --- | --- |
| What you get | a copy of the data directory | the documents and index definitions, for KalkiDB or MongoDB |
| Speed | milliseconds, whatever the size | reads every document |
| Holds | the whole server at one moment | what each collection held when its turn came |
| Restoring | start a server on it | `mongorestore` into a running server |
| Where it goes | the same disk first, then anywhere | anywhere |

## Making one

```js
db.adminCommand({ createBackup: 1, backupDir: "/data/backup-monday" })
```

The [dashboard](dashboard.md) does the same with **Back up now** on its Backups page.

`backupDir` is an absolute path on the server's machine to a directory that does not exist yet, or is empty, or just a name that begins with
`backup`, for a directory inside the data directory. The answer says how many `bytes` the
backup has and how many of them were copied (`copiedBytes`). Percona's MongoDB has a command of the same name.

- **Writes go on meanwhile.** The backup holds every write that was confirmed before the command, and may hold some that came during it.
- **It must be on the same file system and mount** as the data directory, because the two share files. It may be inside the data directory, where its
  name has to begin with `backup`.
- **It does not protect from a broken disk until you copy it elsewhere**, for example with `rsync -a /data/backup-monday other-machine:/backups/`.
  Nothing changes in it, so take your time.
- **It takes almost no space at first,** at most 64 MB. As the server cleans up old files, the backup keeps them, up to the full size of the data at
  that moment. Delete backups you have copied.
- **The first start on it is fast,** because the saved indexes come along (the `.idx` files, [more](limits.md#data-and-memory)). A backup made by an
  older version lacks them, and a server of another version than the one that saved them can't use them. The first start then builds the indexes,
  which takes about 4 times as long.
- With `--auth` it takes the right `fsync`, which the roles `hostManager`, `clusterAdmin` and `root` have. The files belong to the server's system
  user, and nobody else can read them.
- A backup in the making is called `<backupDir>.partial`. If the server dies meanwhile, that directory stays: delete it.
- In a sharded cluster, back up each shard and the config servers. Their backups are not of the same moment.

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
- **In a sharded cluster** each shard can be restored only for itself. There is no moment common to all.

In one run on a 4-core machine, applying 500,000 updates to a backup with 1 million documents took 1.7 seconds in all.

## How it works

Data files are only added to, and a full one (64 MB) is never written to again. So a backup needs a second name for each full file (a hard link), a
copy of the newest file up to the last write on disk, and the catalog of that moment. That is what a power cut at that moment would leave behind.
The one thing that used to shorten an older file, undoing writes after a failover, now writes a new file instead.

With 1 million documents (330 to 500 MB) and clients updating them all the time, a backup took 5 to 55 ms. The slowest insert during a backup took
5 ms, and the slowest at other times 15 ms.
